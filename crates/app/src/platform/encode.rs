use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use recwren_core::audio_mix::{CHANNELS, RATE};
use recwren_core::geometry::Size;
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{Error, GUID, HSTRING, Interface, PWSTR, Ref, Result, implement};

use super::d3d::Gpu;

pub struct EncoderInfo {
    pub name: String,
    pub hardware: bool,
}

/// H.264 in an MP4 through the Media Foundation sink writer; hardware encoders are preferred.
pub struct Encoder {
    writer: IMFSinkWriter,
    _manager: IMFDXGIDeviceManager,
    stream: u32,
    audio: Option<u32>,
    pub info: EncoderInfo,
}

fn pack(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

unsafe fn video_type(subtype: &GUID, size: Size, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.width, size.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        Ok(t)
    }
}

unsafe fn audio_type(subtype: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        Ok(t)
    }
}

/// 48 kHz stereo AAC at 128 kbit/s next to the video when `audio` is set.
unsafe fn add_audio(writer: &IMFSinkWriter) -> Result<u32> {
    unsafe {
        let output = audio_type(&MFAudioFormat_AAC)?;
        output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
        let stream = writer.AddStream(&output)?;
        let input = audio_type(&MFAudioFormat_PCM)?;
        let block = (CHANNELS * 2) as u32;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * block)?;
        writer.SetInputMediaType(stream, &input, None)?;
        Ok(stream)
    }
}

impl Encoder {
    /// Writes to `path` as MP4 regardless of its extension.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gpu: &Gpu,
        path: &Path,
        size: Size,
        fps: u32,
        bitrate: u32,
        quality: u32,
        audio: bool,
    ) -> Result<Encoder> {
        unsafe {
            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(Error::empty)?;
            manager.ResetDevice(&gpu.device, token)?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.ok_or_else(Error::empty)?;
            attributes.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &manager)?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attributes)?;
            let output = video_type(&MFVideoFormat_H264, size, fps)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            let stream = writer.AddStream(&output)?;
            let input = video_type(&MFVideoFormat_NV12, size, fps)?;
            // Constant quality spends bits only where the screen changes, so still screens stay small.
            let mut params = None;
            MFCreateAttributes(&mut params, 2)?;
            let params: IMFAttributes = params.ok_or_else(Error::empty)?;
            params.SetUINT32(
                &CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_Quality.0 as u32,
            )?;
            params.SetUINT32(&CODECAPI_AVEncCommonQuality, quality)?;
            if writer.SetInputMediaType(stream, &input, &params).is_err() {
                writer.SetInputMediaType(stream, &input, None)?;
            }
            let audio = if audio { Some(add_audio(&writer)?) } else { None };
            writer.BeginWriting()?;
            let info = encoder_info(&writer, stream);
            Ok(Encoder {
                writer,
                _manager: manager,
                stream,
                audio,
                info,
            })
        }
    }

    /// Queues `texture` for encoding; `free` turns true once the encoder no longer reads it.
    pub fn write(&self, texture: &ID3D11Texture2D, time: i64, duration: i64, free: &Arc<AtomicBool>) -> Result<()> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)?;
            buffer.SetCurrentLength(buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
            let tracked = MFCreateTrackedSample()?;
            let sample: IMFSample = tracked.cast()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            free.store(false, Ordering::Release);
            let callback: IMFAsyncCallback = Released(free.clone()).into();
            tracked.SetAllocator(&callback, None)?;
            self.writer.WriteSample(self.stream, &sample)
        }
    }

    /// Queues interleaved 16-bit PCM starting at `time`, both in 100 ns units.
    pub fn write_audio(&self, pcm: &[i16], time: i64, duration: i64) -> Result<()> {
        let Some(stream) = self.audio else { return Ok(()) };
        if pcm.is_empty() {
            return Ok(());
        }
        unsafe {
            let bytes = (pcm.len() * 2) as u32;
            let buffer = MFCreateMemoryBuffer(bytes)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr().cast::<u8>(), data, bytes as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            self.writer.WriteSample(stream, &sample)
        }
    }

    pub fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize() }
    }
}

#[implement(IMFAsyncCallback)]
struct Released(Arc<AtomicBool>);

impl IMFAsyncCallback_Impl for Released_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(&self, _result: Ref<IMFAsyncResult>) -> Result<()> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }
}

unsafe fn encoder_info(writer: &IMFSinkWriter, stream: u32) -> EncoderInfo {
    let mut info = EncoderInfo {
        name: String::new(),
        hardware: false,
    };
    let Ok(writer) = writer.cast::<IMFSinkWriterEx>() else {
        return info;
    };
    for index in 0.. {
        let mut category = GUID::zeroed();
        let mut transform = None;
        if unsafe { writer.GetTransformForStream(stream, index, Some(&mut category), &mut transform) }.is_err() {
            break;
        }
        if category != MFT_CATEGORY_VIDEO_ENCODER {
            continue;
        }
        if let Some(attributes) = transform.and_then(|t| unsafe { t.GetAttributes() }.ok()) {
            info.hardware = unsafe { attributes.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute) }.is_ok();
            let mut name = PWSTR::null();
            let mut length = 0;
            if unsafe { attributes.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut length) }.is_ok() {
                info.name = unsafe { name.to_string() }.unwrap_or_default();
                unsafe { CoTaskMemFree(Some(name.0 as _)) };
            }
        }
    }
    if info.name.is_empty() {
        info.name = if info.hardware {
            "hardware H.264"
        } else {
            "Microsoft H.264 (software)"
        }
        .to_string();
    }
    info
}

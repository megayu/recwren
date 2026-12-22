//! Decodes an MP4 with the Media Foundation source reader into RGB32 frames for the recording check.

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Error, HSTRING, Result};

pub struct Frame {
    pub width: u32,
    pub height: u32,
    stride: i32,
    data: Vec<u8>,
}

impl Frame {
    pub fn pixel(&self, x: i32, y: i32) -> (u8, u8, u8) {
        let row = if self.stride < 0 { self.height as i32 - 1 - y } else { y };
        let at = (row as usize) * self.stride.unsigned_abs() as usize + x as usize * 4;
        (self.data[at + 2], self.data[at + 1], self.data[at])
    }
}

/// Calls `each` for every frame in decode order; returns the frame count.
pub fn frames(path: &Path, mut each: impl FnMut(&Frame)) -> Result<u32> {
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let result = read(path, &mut each);
        let _ = MFShutdown();
        result
    }
}

unsafe fn read(path: &Path, each: &mut impl FnMut(&Frame)) -> Result<u32> {
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.ok_or_else(Error::empty)?;
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attributes)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let wanted = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(stream, None, &wanted)?;
        let current = reader.GetCurrentMediaType(stream)?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        let stride = current
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|s| s as i32)
            .unwrap_or(width as i32 * 4);
        let mut count = 0;
        loop {
            let mut flags = 0;
            let mut sample = None;
            reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(count);
            }
            let Some(sample) = sample else { continue };
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
            buffer.Unlock()?;
            each(&Frame {
                width,
                height,
                stride,
                data: bytes,
            });
            count += 1;
        }
    }
}

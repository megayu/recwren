//! The audio thread: captures system sound (loopback) and the microphone from the default devices and
//! reopens them when the default device changes or is unplugged, so recording never stops for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use recwren_core::audio_mix::{CHANNELS, RATE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Result;

pub const SYSTEM: usize = 0;
pub const MICROPHONE: usize = 1;
pub const SOURCES: usize = 2;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const QUEUE: usize = 256;

pub struct Packet {
    pub source: usize,
    /// Capture time on the QPC clock in 100 ns units.
    pub hns: i64,
    /// The first packet of a device, or one after lost sound.
    pub restart: bool,
    /// Interleaved 48 kHz stereo.
    pub samples: Vec<f32>,
}

/// The QPC clock in 100 ns units, the clock WASAPI stamps packets with.
pub fn now_hns() -> i64 {
    let (mut count, mut frequency) = (0, 1);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (i128::from(count) * 10_000_000 / i128::from(frequency.max(1))) as i64
}

pub struct Audio {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub packets: Receiver<Packet>,
}

impl Audio {
    /// None when neither source is wanted.
    pub fn start(system: bool, microphone: bool) -> Option<Audio> {
        let flows: Vec<_> = [(SYSTEM, eRender, system), (MICROPHONE, eCapture, microphone)]
            .into_iter()
            .filter(|&(_, _, wanted)| wanted)
            .map(|(source, flow, _)| (source, flow))
            .collect();
        if flows.is_empty() {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (send, packets) = sync_channel(QUEUE);
        let flag = stop.clone();
        let thread = std::thread::spawn(move || run(&flows, &flag, &send));
        Some(Audio {
            stop,
            thread: Some(thread),
            packets,
        })
    }

    /// Stops capturing after a last read; the packets already queued stay readable.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(flows: &[(usize, EDataFlow)], stop: &AtomicBool, send: &SyncSender<Packet>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    {
        let devices: Option<IMMDeviceEnumerator> =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
        let mut streams: Vec<Stream> = flows
            .iter()
            .map(|&(source, flow)| Stream {
                source,
                flow,
                open: None,
                restart: true,
            })
            .collect();
        let mut checked: Option<Instant> = None;
        loop {
            let stopping = stop.load(Ordering::Acquire);
            if !stopping && checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                checked = Some(Instant::now());
                if let Some(devices) = &devices {
                    for stream in &mut streams {
                        stream.follow_default(devices);
                    }
                }
            }
            for stream in &mut streams {
                stream.read(send);
            }
            if stopping {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    unsafe { CoUninitialize() };
}

struct Open {
    id: String,
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

struct Stream {
    source: usize,
    flow: EDataFlow,
    open: Option<Open>,
    restart: bool,
}

impl Stream {
    fn follow_default(&mut self, devices: &IMMDeviceEnumerator) {
        let Ok(device) = (unsafe { devices.GetDefaultAudioEndpoint(self.flow, eConsole) }) else {
            self.open = None;
            return;
        };
        let id = unsafe {
            device.GetId().map(|id| {
                let text = id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id.0 as _));
                text
            })
        }
        .unwrap_or_default();
        if self.open.as_ref().is_some_and(|open| open.id == id) {
            return;
        }
        self.open = None;
        self.open = open(&device, self.flow, id).ok();
        self.restart = true;
    }

    fn read(&mut self, send: &SyncSender<Packet>) {
        let Some(open) = &self.open else { return };
        match drain(open, self.source, self.restart, send) {
            Ok(restart) => self.restart = restart,
            // Unplugged: the default device check opens the next one.
            Err(_) => {
                self.open = None;
                self.restart = true;
            }
        }
    }
}

/// Sends every packet the device holds; returns whether the next packet starts after lost sound.
fn drain(open: &Open, source: usize, mut restart: bool, send: &SyncSender<Packet>) -> Result<bool> {
    loop {
        if unsafe { open.capture.GetNextPacketSize() }? == 0 {
            break;
        }
        let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0);
        unsafe {
            open.capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))
        }?;
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
        let samples = if silent {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(data as *const f32, frames as usize * CHANNELS) }.to_vec()
        };
        unsafe { open.capture.ReleaseBuffer(frames) }?;
        restart |= flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
        if samples.is_empty() {
            continue;
        }
        let hns = if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
            now_hns() - i64::from(frames) * 10_000_000 / i64::from(RATE)
        } else {
            qpc as i64
        };
        let packet = Packet {
            source,
            hns,
            restart,
            samples,
        };
        restart = match send.try_send(packet) {
            Ok(()) => false,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => true,
        };
    }
    Ok(restart)
}

fn open(device: &IMMDevice, flow: EDataFlow, id: String) -> Result<Open> {
    let block = (CHANNELS * size_of::<f32>()) as u16;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: CHANNELS as u16,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if flow == eRender {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    unsafe {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok(Open { id, client, capture })
    }
}

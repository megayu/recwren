use std::mem::ManuallyDrop;

use recwren_core::geometry::{Rect, Size};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::core::{Error, Interface, Result};

use super::d3d::Gpu;

/// BT.709, limited range, which is what the H.264 stream is tagged with.
const OUTPUT_COLOR_SPACE: u32 = (1 << 2) | (1 << 4);

pub fn texture(gpu: &Gpu, size: Size, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.width,
        Height: size.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.ok_or_else(Error::empty)
}

/// Crops, scales and letterboxes the captured BGRA monitor image into NV12 with the D3D11 video processor.
pub struct Converter {
    context: ID3D11VideoContext,
    device: ID3D11VideoDevice,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    pub source: ID3D11Texture2D,
}

fn win_rect(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

impl Converter {
    pub fn new(gpu: &Gpu, monitor: Size, output: Size, fps: u32) -> Result<Converter> {
        let device: ID3D11VideoDevice = gpu.device.cast()?;
        let context: ID3D11VideoContext = gpu.context.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: fps,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: monitor.width,
            InputHeight: monitor.height,
            OutputFrameRate: rate,
            OutputWidth: output.width,
            OutputHeight: output.height,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let source = texture(
            gpu,
            monitor,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
        )?;
        unsafe {
            let enumerator = device.CreateVideoProcessorEnumerator(&desc)?;
            let processor = device.CreateVideoProcessor(&enumerator, 0)?;
            let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut input = None;
            device.CreateVideoProcessorInputView(&source, &enumerator, &view_desc, Some(&mut input))?;
            context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let input_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE::default();
            let output_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: OUTPUT_COLOR_SPACE,
            };
            context.VideoProcessorSetStreamColorSpace(&processor, 0, &input_space);
            context.VideoProcessorSetOutputColorSpace(&processor, &output_space);
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        R: 0.0,
                        G: 0.0,
                        B: 0.0,
                        A: 1.0,
                    },
                },
            };
            context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            Ok(Converter {
                context,
                device,
                enumerator,
                processor,
                input: input.ok_or_else(Error::empty)?,
                source,
            })
        }
    }

    pub fn output_view(&self, target: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorOutputView> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view = None;
        unsafe {
            self.device
                .CreateVideoProcessorOutputView(target, &self.enumerator, &desc, Some(&mut view))?
        };
        view.ok_or_else(Error::empty)
    }

    /// `crop` is relative to the monitor; `dest` is where it lands inside the output frame.
    pub fn set_rects(&self, crop: Rect, dest: Rect) {
        unsafe {
            self.context
                .VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&win_rect(crop)));
            self.context
                .VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&win_rect(dest)));
        }
    }

    /// A `blank` frame is all black, e.g. while the recorded window is minimized.
    pub fn convert(&self, output: &ID3D11VideoProcessorOutputView, blank: bool) -> Result<()> {
        // A disabled stream crashes the NVIDIA driver; a fully transparent one shows the black background.
        unsafe {
            self.context
                .VideoProcessorSetStreamAlpha(&self.processor, 0, blank, 0.0)
        };
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        let result = unsafe {
            self.context
                .VideoProcessorBlt(&self.processor, output, 0, std::slice::from_ref(&stream))
        };
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        result
    }
}

pub fn nv12_texture(gpu: &Gpu, size: Size) -> Result<ID3D11Texture2D> {
    texture(gpu, size, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)
}

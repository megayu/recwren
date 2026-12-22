use recwren_core::geometry::Size;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, Result, factory};

use super::d3d::Gpu;

/// Windows.Graphics.Capture of a whole monitor, polled from the video thread.
pub struct Capture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pub size: Size,
    /// False on Windows 10, which always draws its yellow border around captured screens.
    pub border_hidden: bool,
}

impl Capture {
    /// The capture item for `monitor`; needs no graphics device, so it can be made while one is created.
    pub fn item(monitor: HMONITOR) -> Result<GraphicsCaptureItem> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        unsafe { interop.CreateForMonitor(monitor) }
    }

    pub fn start(gpu: &Gpu, item: &GraphicsCaptureItem) -> Result<Capture> {
        let item_size = item.Size()?;
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        let device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            item_size,
        )?;
        let session = pool.CreateCaptureSession(item)?;
        let _ = session.SetIsCursorCaptureEnabled(true);
        let border_hidden = session.SetIsBorderRequired(false).is_ok();
        session.StartCapture()?;
        let size = Size::new(item_size.Width as u32, item_size.Height as u32);
        Ok(Capture {
            pool,
            session,
            size,
            border_hidden,
        })
    }

    /// Copies the newest frame since the last call into `target` (same size as the monitor).
    /// Returns false when no new frame arrived; the screen did not change.
    pub fn copy_latest(&self, gpu: &Gpu, target: &ID3D11Texture2D) -> Result<bool> {
        let mut last = None;
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            if let Some(old) = last.replace(frame) {
                let _ = old.Close();
            }
        }
        let Some(frame) = last else { return Ok(false) };
        let content = frame.ContentSize()?;
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let region = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: (content.Width as u32).min(self.size.width),
            bottom: (content.Height as u32).min(self.size.height),
            back: 1,
        };
        unsafe {
            gpu.context
                .CopySubresourceRegion(target, 0, 0, 0, 0, &texture, 0, Some(&region))
        };
        frame.Close()?;
        Ok(true)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

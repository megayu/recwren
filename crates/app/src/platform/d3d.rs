use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ERROR_UNSUPPORTED, IDXGIAdapter1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::{Error, Interface, Result};

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub adapter: String,
}

/// A device with video processing on the adapter that drives `monitor`, so frames never cross GPUs.
/// When that adapter has no video support (a display-only adapter), the other adapters are tried and
/// Windows.Graphics.Capture copies frames across.
pub fn device_for_monitor(monitor: HMONITOR) -> Result<Gpu> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut adapters = Vec::new();
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            if drives(&adapter, monitor) {
                adapters.insert(0, adapter);
            } else {
                adapters.push(adapter);
            }
            i += 1;
        }
        let mut last = Error::new(DXGI_ERROR_UNSUPPORTED, "no graphics adapter supports video processing");
        for adapter in adapters {
            match create(&adapter) {
                Ok(gpu) => return Ok(gpu),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

unsafe fn drives(adapter: &IDXGIAdapter1, monitor: HMONITOR) -> bool {
    let mut j = 0;
    while let Ok(output) = unsafe { adapter.EnumOutputs(j) } {
        if unsafe { output.GetDesc() }.is_ok_and(|d| d.Monitor == monitor) {
            return true;
        }
        j += 1;
    }
    false
}

unsafe fn create(adapter: &IDXGIAdapter1) -> Result<Gpu> {
    unsafe {
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device = device.ok_or_else(Error::empty)?;
        // Media Foundation uses the device from its own threads.
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let name = String::from_utf16_lossy(&adapter.GetDesc1()?.Description);
        Ok(Gpu {
            device,
            context: context.ok_or_else(Error::empty)?,
            adapter: name.trim_end_matches('\0').to_string(),
        })
    }
}

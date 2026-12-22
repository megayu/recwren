use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON};

const RING: [u8; 3] = [0xe6, 0xe6, 0xe6];
const BODY: [u8; 3] = [0x33, 0x33, 0x33];
const DOT_IDLE: [u8; 3] = [0xe6, 0xe6, 0xe6];
const DOT_RECORDING: [u8; 3] = [0xe8, 0x11, 0x23];

/// Tray icon drawn at runtime so the exe needs no resource compiler: a dark disc with a light ring
/// and a center dot that turns red while recording.
pub fn tray_icon(recording: bool) -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let dot = if recording { DOT_RECORDING } else { DOT_IDLE };
    let center = size as f32 / 2.0;
    let mut pixels = vec![0u32; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - center).powi(2) + (y as f32 + 0.5 - center).powi(2)).sqrt();
            let outer = (center - d).clamp(0.0, 1.0);
            if outer == 0.0 {
                continue;
            }
            let ring_width = (size as f32 / 16.0).max(1.0);
            let dot_radius = center * 0.45;
            let color = if d > center - ring_width {
                RING
            } else if d < dot_radius {
                dot
            } else {
                blend(BODY, dot, (dot_radius + 1.0 - d).clamp(0.0, 1.0))
            };
            let alpha = (outer * 255.0) as u32;
            pixels[(y * size + x) as usize] =
                alpha << 24 | u32::from(color[0]) << 16 | u32::from(color[1]) << 8 | u32::from(color[2]);
        }
    }
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len());
        let mask = CreateBitmap(size, size, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

fn blend(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| (f32::from(a[i]) * (1.0 - t) + f32::from(b[i]) * t) as u8)
}

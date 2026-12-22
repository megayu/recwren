//! Output size and bitrate per file-size preset. Values are provisional until measured (budget item 19).

use crate::geometry::{Size, fit_within};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Clear,
    Balanced,
    Small,
}

/// Small recordings are scaled down to at most 1080p; the other presets keep physical pixels.
pub fn output_size(source: Size, quality: Quality) -> Size {
    let bounds = match quality {
        Quality::Small => Size::new(1920, 1080),
        Quality::Clear | Quality::Balanced => Size::new(u32::MAX, u32::MAX),
    };
    fit_within(source, bounds)
}

/// Encoder quality from 0 to 100 for constant-quality rate control.
pub fn quality_level(quality: Quality) -> u32 {
    match quality {
        Quality::Clear => 70,
        Quality::Balanced => 55,
        Quality::Small => 40,
    }
}

/// Average bitrate in bits per second, declared in the stream header.
pub fn bitrate(size: Size, fps: u32, quality: Quality) -> u32 {
    let bits_per_pixel = match quality {
        Quality::Clear => 0.12,
        Quality::Balanced => 0.07,
        Quality::Small => 0.04,
    };
    let rate = f64::from(size.width) * f64::from(size.height) * f64::from(fps) * bits_per_pixel;
    rate.clamp(500_000.0, 80_000_000.0) as u32
}

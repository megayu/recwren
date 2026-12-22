//! Geometry in physical pixels. Every screen-to-video mapping goes through this module.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn size(self) -> Size {
        Size::new(self.width().max(0) as u32, self.height().max(0) as u32)
    }

    pub fn intersect(self, other: Rect) -> Rect {
        Rect::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        )
    }

    pub fn offset(self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.left + dx, self.top + dy, self.right + dx, self.bottom + dy)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub const fn new(width: u32, height: u32) -> Size {
        Size { width, height }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

/// Which monitor edge a taskbar window sits on and how thick it is when shown.
/// Works for auto-hidden taskbars too, whose window lies mostly outside the monitor.
pub fn taskbar_edge(monitor: Rect, taskbar: Rect) -> Option<(Edge, i32)> {
    if taskbar.is_empty() {
        return None;
    }
    let horizontal = taskbar.width() >= taskbar.height();
    let edge = if horizontal {
        if taskbar.top + taskbar.bottom < monitor.top + monitor.bottom {
            Edge::Top
        } else {
            Edge::Bottom
        }
    } else if taskbar.left + taskbar.right < monitor.left + monitor.right {
        Edge::Left
    } else {
        Edge::Right
    };
    let thickness = if horizontal { taskbar.height() } else { taskbar.width() };
    Some((edge, thickness))
}

/// The desktop area without the full taskbar strip, so the taskbar never appears even when it pops up.
pub fn exclude_taskbar(monitor: Rect, edge: Edge, thickness: i32) -> Rect {
    let mut r = monitor;
    match edge {
        Edge::Left => r.left = (monitor.left + thickness).min(monitor.right),
        Edge::Top => r.top = (monitor.top + thickness).min(monitor.bottom),
        Edge::Right => r.right = (monitor.right - thickness).max(monitor.left),
        Edge::Bottom => r.bottom = (monitor.bottom - thickness).max(monitor.top),
    }
    r
}

/// Largest size with the aspect ratio of `src` that fits in `bounds`, never upscaled, with even
/// dimensions as NV12 and H.264 require.
/// The four strips (top, bottom, left, right) of a `thickness` frame around `area`, kept inside
/// `bounds`: outside the area where there is room, otherwise along its inner edge.
pub fn frame_strips(area: Rect, bounds: Rect, thickness: i32) -> [Rect; 4] {
    let t = thickness;
    let outer = Rect::new(
        (area.left - t).max(bounds.left),
        (area.top - t).max(bounds.top),
        (area.right + t).min(bounds.right),
        (area.bottom + t).min(bounds.bottom),
    );
    let inner = Rect::new(outer.left + t, outer.top + t, outer.right - t, outer.bottom - t);
    [
        Rect::new(outer.left, outer.top, outer.right, inner.top),
        Rect::new(outer.left, inner.bottom, outer.right, outer.bottom),
        Rect::new(outer.left, inner.top, inner.left, inner.bottom),
        Rect::new(inner.right, inner.top, outer.right, inner.bottom),
    ]
}

pub fn fit_within(src: Size, bounds: Size) -> Size {
    let (sw, sh) = (u64::from(src.width), u64::from(src.height));
    let (bw, bh) = (u64::from(bounds.width), u64::from(bounds.height));
    let (w, h) = if sw <= bw && sh <= bh {
        (sw, sh)
    } else if sw * bh >= sh * bw {
        (bw, sh * bw / sw)
    } else {
        (sw * bh / sh, bh)
    };
    Size::new(even(w), even(h))
}

fn even(v: u64) -> u32 {
    (v.max(2) & !1) as u32
}

/// Where `src` lands inside `dst` when scaled uniformly and centered; the rest is black bars.
pub fn letterbox(src: Size, dst: Size) -> Rect {
    let (sw, sh) = (i64::from(src.width.max(1)), i64::from(src.height.max(1)));
    let (dw, dh) = (i64::from(dst.width), i64::from(dst.height));
    let (w, h) = if sw * dh >= sh * dw {
        (dw, sh * dw / sw)
    } else {
        (sw * dh / sh, dh)
    };
    let left = (dw - w) / 2;
    let top = (dh - h) / 2;
    Rect::new(left as i32, top as i32, (left + w) as i32, (top + h) as i32)
}

/// Where the `visible` part of `window` lands when the whole window is scaled into `dest`, so a
/// partly off-screen window keeps its place and proportions and the missing part stays black.
pub fn place_visible(window: Rect, visible: Rect, dest: Rect) -> Rect {
    let scale = |v: i32, from: i32, span: i32, to: i32, out: i32| {
        to + (i64::from(v - from) * i64::from(out) / i64::from(span.max(1))) as i32
    };
    Rect::new(
        scale(visible.left, window.left, window.width(), dest.left, dest.width()),
        scale(visible.top, window.top, window.height(), dest.top, dest.height()),
        scale(visible.right, window.left, window.width(), dest.left, dest.width()),
        scale(visible.bottom, window.top, window.height(), dest.top, dest.height()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR_4K: Rect = Rect::new(0, 0, 3840, 2160);

    #[test]
    fn taskbar_strip_is_removed_on_its_edge() {
        let cases = [
            // Bottom taskbar, 150% DPI (72 px).
            (Rect::new(0, 2088, 3840, 2160), Rect::new(0, 0, 3840, 2088)),
            // Auto-hidden bottom taskbar: only 2 px remain on screen, the full strip is still removed.
            (Rect::new(0, 2158, 3840, 2230), Rect::new(0, 0, 3840, 2088)),
            (Rect::new(0, 0, 3840, 72), Rect::new(0, 72, 3840, 2160)),
            (Rect::new(0, 0, 96, 2160), Rect::new(96, 0, 3840, 2160)),
            (Rect::new(3744, 0, 3840, 2160), Rect::new(0, 0, 3744, 2160)),
        ];
        for (taskbar, expected) in cases {
            let (edge, thickness) = taskbar_edge(MONITOR_4K, taskbar).unwrap();
            assert_eq!(exclude_taskbar(MONITOR_4K, edge, thickness), expected, "{taskbar:?}");
        }
        // Secondary monitor to the right of the primary one, taskbar at its bottom.
        let second = Rect::new(3840, 0, 6400, 1600);
        let (edge, thickness) = taskbar_edge(second, Rect::new(3840, 1528, 6400, 1600)).unwrap();
        assert_eq!(exclude_taskbar(second, edge, thickness), Rect::new(3840, 0, 6400, 1528));
    }

    #[test]
    fn output_sizes() {
        let p1080 = Size::new(1920, 1080);
        assert_eq!(fit_within(Size::new(3840, 2160), p1080), p1080);
        assert_eq!(fit_within(Size::new(2560, 1600), p1080), Size::new(1728, 1080));
        assert_eq!(fit_within(Size::new(3840, 2088), p1080), Size::new(1920, 1044));
        // Never upscaled; odd sizes become even.
        assert_eq!(fit_within(Size::new(1281, 721), p1080), Size::new(1280, 720));
        assert_eq!(
            letterbox(Size::new(1000, 500), Size::new(1000, 1000)),
            Rect::new(0, 250, 1000, 750)
        );
        assert_eq!(
            letterbox(Size::new(500, 1000), Size::new(1000, 1000)),
            Rect::new(250, 0, 750, 1000)
        );
    }

    #[test]
    fn visible_part_of_a_window_keeps_its_place() {
        let window = Rect::new(-200, 100, 800, 600);
        let dest = Rect::new(0, 0, 1000, 500);
        let cases = [
            (window, dest),
            // Left 200 px off the monitor: the first fifth of the frame stays black.
            (Rect::new(0, 100, 800, 600), Rect::new(200, 0, 1000, 500)),
            // The same window scaled to half size and letterboxed.
            (Rect::new(0, 100, 800, 350), Rect::new(100, 50, 500, 175)),
        ];
        let half = Rect::new(0, 50, 500, 300);
        assert_eq!(place_visible(window, cases[0].0, cases[0].1), cases[0].1);
        assert_eq!(place_visible(window, cases[1].0, dest), cases[1].1);
        assert_eq!(place_visible(window, cases[2].0, half), cases[2].1);
    }
}

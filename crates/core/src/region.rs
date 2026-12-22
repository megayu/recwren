//! Region picker geometry: dragging a selection inside one monitor, and remembering the last one.
//! Coordinates are physical pixels relative to the monitor.

use crate::geometry::{Rect, Size};

pub const PRESETS: [Size; 4] = [
    Size::new(800, 600),
    Size::new(1280, 720),
    Size::new(1920, 1080),
    Size::new(2560, 1440),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    /// Draw a new selection from the pressed point.
    New,
    Move,
    /// Edges that follow the mouse: left, top, right, bottom.
    Edges([bool; 4]),
}

/// What pressing at (x, y) drags; `margin` is the grab distance around the edges.
pub fn grip(selection: Option<Rect>, x: i32, y: i32, margin: i32) -> Grip {
    let Some(s) = selection else {
        return Grip::New;
    };
    if x < s.left - margin || x > s.right + margin || y < s.top - margin || y > s.bottom + margin {
        return Grip::New;
    }
    let near = |a: i32, b: i32| (a - b).abs() <= margin;
    let mut edges = [near(x, s.left), near(y, s.top), near(x, s.right), near(y, s.bottom)];
    // On a tiny selection both opposite edges are in reach: take the closer one.
    for (low, high, v, a, b) in [(0, 2, x, s.left, s.right), (1, 3, y, s.top, s.bottom)] {
        if edges[low] && edges[high] {
            edges[if (v - a).abs() <= (v - b).abs() { high } else { low }] = false;
        }
    }
    if edges.contains(&true) {
        Grip::Edges(edges)
    } else if x > s.left && x < s.right && y > s.top && y < s.bottom {
        Grip::Move
    } else {
        Grip::New
    }
}

/// The selection after dragging `grip` from `from` to `to`; it stops at the edges of `bounds`.
pub fn drag(grip: Grip, start: Rect, from: (i32, i32), to: (i32, i32), bounds: Rect) -> Rect {
    let clamp = |(x, y): (i32, i32)| (x.clamp(bounds.left, bounds.right), y.clamp(bounds.top, bounds.bottom));
    match grip {
        Grip::New => {
            let (a, b) = (clamp(from), clamp(to));
            normalized(a.0, a.1, b.0, b.1)
        }
        Grip::Move => {
            let dx = (to.0 - from.0).clamp(bounds.left - start.left, bounds.right - start.right);
            let dy = (to.1 - from.1).clamp(bounds.top - start.top, bounds.bottom - start.bottom);
            start.offset(dx, dy)
        }
        Grip::Edges([l, t, r, b]) => {
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let pick = |on: bool, v: i32, d: i32, lo: i32, hi: i32| if on { (v + d).clamp(lo, hi) } else { v };
            normalized(
                pick(l, start.left, dx, bounds.left, bounds.right),
                pick(t, start.top, dy, bounds.top, bounds.bottom),
                pick(r, start.right, dx, bounds.left, bounds.right),
                pick(b, start.bottom, dy, bounds.top, bounds.bottom),
            )
        }
    }
}

fn normalized(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

/// `size` centred on the selection (or on `bounds`) and shifted to stay inside; None if it does not fit.
pub fn preset(selection: Option<Rect>, size: Size, bounds: Rect) -> Option<Rect> {
    let (w, h) = (size.width as i32, size.height as i32);
    if w > bounds.width() || h > bounds.height() {
        return None;
    }
    let c = selection.unwrap_or(bounds);
    let left = ((c.left + c.right) / 2 - w / 2).clamp(bounds.left, bounds.right - w);
    let top = ((c.top + c.bottom) / 2 - h / 2).clamp(bounds.top, bounds.bottom - h);
    Some(Rect::new(left, top, left + w, top + h))
}

/// `[state] last_region`: monitor device path, monitor size and the rect relative to the monitor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastRegion {
    pub monitor: String,
    pub monitor_size: Size,
    pub rect: Rect,
}

impl LastRegion {
    pub fn parse(text: &str) -> Option<LastRegion> {
        let mut parts = text.rsplitn(3, '|');
        let rect: Vec<i32> = parts
            .next()?
            .split(',')
            .map(|v| v.trim().parse().ok())
            .collect::<Option<_>>()?;
        let (w, h) = parts.next()?.split_once('x')?;
        let monitor = parts.next()?.to_string();
        let monitor_size = Size::new(w.parse().ok()?, h.parse().ok()?);
        let &[left, top, right, bottom] = rect.as_slice() else {
            return None;
        };
        let rect = Rect::new(left, top, right, bottom);
        let screen = Rect::new(0, 0, monitor_size.width as i32, monitor_size.height as i32);
        (!monitor.is_empty() && !rect.is_empty() && rect.intersect(screen) == rect).then_some(LastRegion {
            monitor,
            monitor_size,
            rect,
        })
    }

    pub fn to_ini(&self) -> String {
        let r = self.rect;
        format!(
            "{}|{}x{}|{},{},{},{}",
            self.monitor, self.monitor_size.width, self.monitor_size.height, r.left, r.top, r.right, r.bottom
        )
    }

    /// The remembered rect, if the picker opens on the same monitor at the same resolution.
    pub fn on(&self, monitor: &str, size: Size) -> Option<Rect> {
        (self.monitor == monitor && self.monitor_size == size).then_some(self.rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);

    #[test]
    fn selection_stops_at_the_monitor_edges() {
        let sel = Rect::new(100, 100, 500, 400);
        assert_eq!(grip(None, 5, 5, 6), Grip::New);
        assert_eq!(grip(Some(sel), 300, 300, 6), Grip::Move);
        assert_eq!(grip(Some(sel), 50, 300, 6), Grip::New);
        assert_eq!(grip(Some(sel), 102, 97, 6), Grip::Edges([true, true, false, false]));
        let cases = [
            (Grip::New, (100, 100), (-50, 2000), Rect::new(0, 100, 100, 1080)),
            (Grip::Move, (300, 300), (5300, -4700), Rect::new(1520, 0, 1920, 300)),
            (
                Grip::Edges([false, false, true, false]),
                (500, 300),
                (3000, 300),
                Rect::new(100, 100, 1920, 400),
            ),
            // Dragging the left edge past the right one flips the selection.
            (
                Grip::Edges([true, false, false, false]),
                (100, 300),
                (700, 300),
                Rect::new(500, 100, 700, 400),
            ),
        ];
        for (g, from, to, expected) in cases {
            assert_eq!(drag(g, sel, from, to, SCREEN), expected, "{g:?}");
        }
        let near_right = Rect::new(1700, 500, 1900, 600);
        assert_eq!(
            preset(Some(near_right), Size::new(1280, 720), SCREEN),
            Some(Rect::new(640, 190, 1920, 910))
        );
        assert_eq!(preset(None, Size::new(2560, 1440), SCREEN), None);
    }

    #[test]
    fn last_region_is_kept_per_monitor_and_resolution() {
        let path = r"\?\DISPLAY#GSM5B7F#5&1a2b&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let last = LastRegion {
            monitor: path.into(),
            monitor_size: Size::new(3840, 2160),
            rect: Rect::new(100, 200, 1380, 920),
        };
        assert_eq!(LastRegion::parse(&last.to_ini()), Some(last.clone()));
        assert_eq!(last.on(path, Size::new(3840, 2160)), Some(last.rect));
        assert_eq!(last.on(path, Size::new(2560, 1440)), None);
        assert_eq!(last.on("other", Size::new(3840, 2160)), None);
        for bad in [
            "",
            "|1x1|0,0,1,1",
            "p|100x100|0,0,200,50",
            "p|100x100|0,0,0,0",
            "p|axb|0,0,1,1",
        ] {
            assert_eq!(LastRegion::parse(bad), None, "{bad}");
        }
    }
}

//! Places captured audio on the recording clock and mixes the sources into 48 kHz stereo PCM.
//!
//! Every packet carries the time it was captured, so a source that goes quiet, stalls or is replaced
//! by another device leaves silence instead of shifting later sound out of sync with the picture.

use std::collections::VecDeque;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// A packet that starts this close to where its source's last packet ended is appended back to back,
/// so clock jitter does not cause clicks.
pub const JITTER_FRAMES: i64 = RATE as i64 / 200;
/// Sound further ahead than this is dropped; it bounds the buffer to one second.
pub const MAX_AHEAD_FRAMES: u64 = RATE as u64;

/// Frame index on the recording clock for a time in 100 ns units since the recording started.
pub fn frame_at(hns_since_start: i64) -> i64 {
    hns_since_start * i64::from(RATE) / 10_000_000
}

pub struct Mixer {
    next: Vec<Option<i64>>,
    emitted: u64,
    mix: VecDeque<f32>,
}

impl Mixer {
    pub fn new(sources: usize) -> Mixer {
        Mixer {
            next: vec![None; sources],
            emitted: 0,
            mix: VecDeque::new(),
        }
    }

    /// Adds interleaved stereo `samples` from `source` captured at frame `at`. `restart` marks a new
    /// device or a gap reported by the device.
    pub fn add(&mut self, source: usize, at: i64, restart: bool, samples: &[f32]) {
        let start = match self.next[source] {
            Some(next) if !restart && (at - next).abs() <= JITTER_FRAMES => next,
            _ => at,
        };
        let count = (samples.len() / CHANNELS) as i64;
        self.next[source] = Some(start + count);
        let emitted = self.emitted as i64;
        let first = (emitted - start).clamp(0, count);
        let last = (emitted + MAX_AHEAD_FRAMES as i64 - start).clamp(first, count);
        if first == last {
            return;
        }
        let end = ((start + last - emitted) as usize) * CHANNELS;
        if self.mix.len() < end {
            self.mix.resize(end, 0.0);
        }
        let offset = ((start + first - emitted) as usize) * CHANNELS;
        let from = first as usize * CHANNELS;
        let to = last as usize * CHANNELS;
        for (slot, sample) in self.mix.range_mut(offset..end).zip(&samples[from..to]) {
            *slot += sample;
        }
    }

    /// Mixed 16-bit PCM for the frames before `until` not returned yet; missing sound is silence.
    pub fn take(&mut self, until: u64) -> Vec<i16> {
        let count = until.saturating_sub(self.emitted) as usize * CHANNELS;
        self.emitted = self.emitted.max(until);
        let mixed = self.mix.len().min(count);
        let mut out: Vec<i16> = self
            .mix
            .drain(..mixed)
            .map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
        out.resize(count, 0);
        out
    }

    /// Frame index of the first frame the next `take` returns.
    pub fn position(&self) -> u64 {
        self.emitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(value: f32, n: usize) -> Vec<f32> {
        vec![value; n * CHANNELS]
    }

    fn level(v: f32) -> i16 {
        (v * 32767.0) as i16
    }

    type Case<'a> = (&'a str, Vec<(usize, i64, bool, Vec<f32>)>, u64, Vec<(usize, i16)>);

    #[test]
    fn places_and_mixes_on_the_clock() {
        let half = level(0.5);
        let cases: Vec<Case> = vec![
            ("nothing captured is silence", vec![], 4, vec![(4, 0)]),
            (
                "before the start is dropped",
                vec![(0, -2, false, frames(0.5, 4))],
                4,
                vec![(2, half), (2, 0)],
            ),
            (
                "a gap stays silent",
                vec![(0, 2, false, frames(0.5, 2))],
                6,
                vec![(2, 0), (2, half), (2, 0)],
            ),
            (
                "jitter is absorbed",
                vec![(0, 0, false, frames(0.5, 2)), (0, 5, false, frames(0.25, 2))],
                5,
                vec![(2, half), (2, level(0.25)), (1, 0)],
            ),
            (
                "a restart follows the new time",
                vec![(0, 0, false, frames(0.5, 2)), (0, 5, true, frames(0.25, 2))],
                7,
                vec![(2, half), (3, 0), (2, level(0.25))],
            ),
            (
                "a jump beyond the jitter resyncs",
                vec![
                    (0, 0, false, frames(0.5, 2)),
                    (0, 2 + JITTER_FRAMES + 1, false, frames(0.5, 1)),
                ],
                (4 + JITTER_FRAMES) as u64,
                vec![(2, half), (JITTER_FRAMES as usize + 1, 0), (1, half)],
            ),
            (
                "sources are summed and clipped",
                vec![
                    (0, 0, false, frames(0.5, 2)),
                    (1, 0, false, frames(0.25, 1)),
                    (1, 1, false, frames(0.75, 1)),
                ],
                2,
                vec![(1, level(0.75)), (1, i16::MAX)],
            ),
            (
                "too far ahead is dropped",
                vec![(0, MAX_AHEAD_FRAMES as i64, false, frames(0.5, 2))],
                MAX_AHEAD_FRAMES + 2,
                vec![(MAX_AHEAD_FRAMES as usize + 2, 0)],
            ),
        ];
        for (name, packets, until, expected) in cases {
            let mut mixer = Mixer::new(2);
            for (source, at, restart, samples) in packets {
                mixer.add(source, at, restart, &samples);
            }
            let got = mixer.take(until);
            let want: Vec<i16> = expected
                .iter()
                .flat_map(|&(n, v)| std::iter::repeat_n(v, n * CHANNELS))
                .collect();
            assert_eq!(got, want, "{name}");
            assert_eq!(mixer.position(), until, "{name}");
        }
    }

    #[test]
    fn take_continues_where_it_stopped() {
        let mut mixer = Mixer::new(1);
        mixer.add(0, 0, false, &frames(0.5, 4));
        assert_eq!(mixer.take(1).len(), CHANNELS);
        assert_eq!(mixer.take(1), Vec::<i16>::new());
        mixer.add(0, 4, false, &frames(0.5, 1));
        assert_eq!(mixer.take(5), vec![level(0.5); 4 * CHANNELS]);
    }
}

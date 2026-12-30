//! What to read ahead, and how far.
//!
//! The server answers a link's requests in turn, so everything asked for ahead
//! delays what comes after it. The distance therefore follows the speed of the
//! link: about 0.4 seconds of it.

use std::time::Duration;

pub const CHUNK: u64 = 256 * 1024;
const NEAREST: u64 = 2 * CHUNK;
const FURTHEST: u64 = 8 << 20;
const AHEAD: f64 = 0.4;
/// A file has to be read this far in one go before anything is read ahead:
/// a scan looks at the start of each file and moves on.
const SETTLED: u64 = 1 << 20;
/// The kernel's own read-ahead can arrive slightly out of order.
const SLACK: u64 = 2 * CHUNK;

/// One open file's reading.
#[derive(Debug, Default)]
pub struct Pattern {
    end: u64,
    run: u64,
}

impl Pattern {
    /// Notes a read and returns how many bytes past it to have on the way.
    pub fn read(&mut self, offset: u64, len: u64, speed: &Speed) -> u64 {
        let end = offset + len;
        if offset.abs_diff(self.end) <= SLACK {
            self.run += end.saturating_sub(self.end);
        } else {
            self.run = len;
        }
        self.end = end;
        if self.run < SETTLED {
            0
        } else {
            speed.window().min(self.run)
        }
    }
}

/// The link's speed in bytes a second, from how long chunks took.
#[derive(Debug, Default)]
pub struct Speed(f64);

impl Speed {
    /// `bytes` arrived over `took`, during which the link was never idle.
    pub fn note(&mut self, bytes: u64, took: Duration) {
        let now = bytes as f64 / took.as_secs_f64().max(1e-6);
        self.0 = if self.0 == 0.0 {
            now
        } else {
            self.0 * 0.8 + now * 0.2
        };
    }

    pub fn window(&self) -> u64 {
        ((self.0 * AHEAD) as u64).clamp(NEAREST, FURTHEST)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_steady_reading_is_read_ahead_of() {
        let mut speed = Speed::default();
        speed.note(100 << 20, Duration::from_secs(1));
        let mut p = Pattern::default();
        // A probe: the start, then the end of a film.
        assert_eq!(p.read(0, CHUNK, &speed), 0);
        assert_eq!(p.read(9 << 30, CHUNK, &speed), 0);
        // A film.
        let mut p = Pattern::default();
        let ahead: Vec<u64> = (0..64).map(|i| p.read(i * CHUNK, CHUNK, &speed)).collect();
        assert_eq!(ahead[2], 0);
        assert_eq!(ahead[3], SETTLED);
        assert_eq!(*ahead.last().unwrap(), FURTHEST);
        // Two reads that swapped places are still steady reading.
        assert!(p.read(65 * CHUNK, CHUNK, &speed) > 0);
        assert!(p.read(64 * CHUNK, CHUNK, &speed) > 0);
        assert_eq!(p.read(0, CHUNK, &speed), 0, "a seek starts over");
    }

    #[test]
    fn a_slow_link_is_not_flooded() {
        let mut speed = Speed::default();
        speed.note(30_000_000 / 8, Duration::from_secs(1)); // 30 Mbit/s
        assert_eq!(speed.window(), 1_500_000);
        speed.note(1, Duration::from_secs(60));
        speed.note(1, Duration::from_secs(60));
        assert!(speed.window() >= NEAREST);
    }
}

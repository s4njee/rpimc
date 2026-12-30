//! The TV's modes: which one suits a film, read and set with wlr-randr while
//! cage runs (plan.md P3.4).

/// One mode the TV offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputMode {
    pub width: u32,
    pub height: u32,
    /// Refresh rate in mHz, as Wayland counts it: 23976 is 23.976 Hz.
    pub mhz: u32,
    pub current: bool,
}

/// `1920x1080@23.976`, as both wlr-randr and mpv's `--drm-mode` read it.
impl std::fmt::Display for OutputMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (hz, frac) = (self.mhz / 1000, self.mhz % 1000);
        write!(f, "{}x{}@{hz}.{frac:03}", self.width, self.height)
    }
}

const HD: (u32, u32) = (1920, 1080);
const UHD: (u32, u32) = (3840, 2160);
/// Above 24/1.001 against 24 (0.1%), below any wrong pairing.
const MAX_RATE_ERROR: f64 = 0.0015;
/// Rate errors closer than this are the same rate, rounded differently.
const SAME_RATE: f64 = 0.0002;

/// The modes `wlr-randr` lists for `connector`.
pub(crate) fn parse_modes(listing: &str, connector: &str) -> Vec<OutputMode> {
    let mut ours = false;
    let mut modes = Vec::new();
    for line in listing.lines() {
        if !line.starts_with(' ') {
            ours = line.split_whitespace().next() == Some(connector);
        } else if ours {
            modes.extend(parse_mode(line.trim()));
        }
    }
    modes
}

/// `3840x2160 px, 23.976000 Hz (preferred, current)`
fn parse_mode(line: &str) -> Option<OutputMode> {
    let (size, rest) = line.split_once(" px, ")?;
    let (width, height) = size.split_once('x')?;
    let (hz, flags) = rest.split_once(" Hz")?;
    Some(OutputMode {
        width: width.parse().ok()?,
        height: height.parse().ok()?,
        mhz: (hz.parse::<f64>().ok()? * 1000.0).round() as u32,
        current: flags.contains("current"),
    })
}

/// The mode to show a `width`x`height` film of `fps` in: 4K for films larger
/// than 1080p, at the film's rate or a multiple of it. The right rate matters
/// more than 4K: 4K60 on a TV mode list that stops at 4K30 plays at 1080p60.
/// None when no mode shows every frame for the same time.
pub fn pick_mode(modes: &[OutputMode], width: u32, height: u32, fps: f64) -> Option<OutputMode> {
    if fps <= 0.0 {
        return None;
    }
    // Encodes often crop the black bars (3840x1608), so sizes are classes.
    let sizes: &[(u32, u32)] = if width > HD.0 || height > 1088 {
        &[UHD, HD]
    } else {
        &[HD]
    };
    sizes.iter().find_map(|&size| {
        let fits: Vec<(OutputMode, f64, u32)> = modes
            .iter()
            .filter(|m| (m.width, m.height) == size)
            .filter_map(|&m| {
                let hz = f64::from(m.mhz) / 1000.0;
                let times = (hz / fps).round().max(1.0);
                let error = (hz / (fps * times) - 1.0).abs();
                (error <= MAX_RATE_ERROR).then_some((m, error, times as u32))
            })
            .collect();
        let best = fits.iter().map(|f| f.1).min_by(f64::total_cmp)?;
        fits.into_iter()
            .filter(|f| f.1 <= best + SAME_RATE)
            // Staying in the current mode spares the TV a blank second.
            .min_by_key(|(m, _, times)| (!m.current, *times))
            .map(|f| f.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "\
HDMI-A-1 \"Samsung Electric Company SAMSUNG 0x01000E00 (HDMI-A-1)\"
  Make: Samsung Electric Company
  Physical size: 1420x800 mm
  Enabled: yes
  Modes:
    3840x2160 px, 30.000000 Hz (preferred)
    3840x2160 px, 25.000000 Hz
    3840x2160 px, 24.000000 Hz
    3840x2160 px, 23.976000 Hz
    1920x1080 px, 60.000000 Hz (current)
    1920x1080 px, 59.939999 Hz
    1920x1080 px, 50.000000 Hz
    1920x1080 px, 24.000000 Hz
    1920x1080 px, 23.976000 Hz
  Position: 0,0
  Scale: 1.000000
HDMI-A-2 \"Other\"
  Modes:
    1280x720 px, 60.000000 Hz (current)
";

    fn pick(w: u32, h: u32, fps: f64) -> Option<String> {
        pick_mode(&parse_modes(LISTING, "HDMI-A-1"), w, h, fps).map(|m| m.to_string())
    }

    #[test]
    fn reads_one_connectors_modes() {
        let modes = parse_modes(LISTING, "HDMI-A-1");
        assert_eq!(modes.len(), 9);
        assert_eq!(modes.iter().filter(|m| m.current).count(), 1);
        assert_eq!(modes[5].mhz, 59940);
        assert_eq!(parse_modes(LISTING, "HDMI-A-2").len(), 1);
        assert!(parse_modes(LISTING, "DP-1").is_empty());
    }

    #[test]
    fn matches_the_films_rate() {
        let ntsc = |n: f64| n * 1000.0 / 1001.0;
        for (w, h, fps, want) in [
            (1920, 1080, ntsc(24.0), "1920x1080@23.976"),
            (1920, 800, 24.0, "1920x1080@24.000"),
            (1920, 1080, 25.0, "1920x1080@50.000"),
            (1280, 720, ntsc(30.0), "1920x1080@59.940"),
            // Already right: no switch.
            (1920, 1080, 30.0, "1920x1080@60.000"),
            (1920, 1080, 60.0, "1920x1080@60.000"),
            // Cropped 4K.
            (3840, 1608, ntsc(24.0), "3840x2160@23.976"),
            (3840, 2160, 25.0, "3840x2160@25.000"),
            // The Pi 4 without hdmi_enable_4kp60 has no 4K60.
            (3840, 2160, 60.0, "1920x1080@60.000"),
        ] {
            assert_eq!(pick(w, h, fps).as_deref(), Some(want), "{w}x{h} {fps}");
        }
    }

    #[test]
    fn no_match_is_none() {
        assert_eq!(pick(1920, 1080, 0.0), None);
        assert_eq!(pick(1920, 1080, 17.0), None);
        assert_eq!(pick_mode(&[], 1920, 1080, 24.0), None);
    }
}

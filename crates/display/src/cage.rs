use serde::Deserialize;

/// How cage and the Chromium kiosk inside it are launched.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct CageConfig {
    pub cage: String,
    pub chromium: String,
    /// HDMI connector the UI and players use, as KMS names it.
    pub connector: String,
    /// Output mode cage sets with wlr-randr before Chromium starts.
    pub output_mode: String,
    /// Wayland scale for `output_mode`. The UI is a 1080p layout: 2 on a 4K
    /// output (cage upscales it: 56.5 fps vs 43 fps at native 4K), 1 at 1080p.
    pub scale: u32,
    /// libseat backend; seatd lets cage start without a logind seat session.
    pub seat_backend: String,
    pub extra_chromium_flags: Vec<String>,
    pub wlr_randr: String,
}

impl Default for CageConfig {
    fn default() -> Self {
        Self {
            cage: "cage".into(),
            chromium: "chromium".into(),
            connector: "HDMI-A-1".into(),
            output_mode: "3840x2160@60".into(),
            scale: 2,
            seat_backend: "seatd".into(),
            extra_chromium_flags: Vec::new(),
            wlr_randr: "wlr-randr".into(),
        }
    }
}

impl CageConfig {
    /// argv for cage. Chromium runs through `sh -c` so the output mode is set
    /// inside cage's session first; wlr-randr needs cage's WAYLAND_DISPLAY.
    pub fn argv(&self, url: &str) -> Vec<String> {
        let mut chromium = vec![
            self.chromium.clone(),
            "--kiosk".into(),
            "--ozone-platform=wayland".into(),
            // Render at 1x even on a scale-2 output: the UI is a 1080p
            // layout and cage does the upscale.
            "--force-device-scale-factor=1".into(),
            "--no-first-run".into(),
            "--noerrdialogs".into(),
            "--disable-infobars".into(),
            "--password-store=basic".into(),
        ];
        chromium.extend(self.extra_chromium_flags.iter().cloned());
        chromium.push(url.into());

        let script = format!(
            "{} --output {} --mode {} --scale {}; exec {}",
            shell_quote(&self.wlr_randr),
            shell_quote(&self.connector),
            shell_quote(&self.output_mode),
            self.scale,
            chromium
                .iter()
                .map(|a| shell_quote(a))
                .collect::<Vec<_>>()
                .join(" "),
        );
        vec![
            self.cage.clone(),
            "-d".into(),
            "-s".into(),
            "--".into(),
            "sh".into(),
            "-c".into(),
            script,
        ]
    }
}

/// Single-quotes a word for sh unless it is plainly safe.
fn shell_quote(word: &str) -> String {
    let safe = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@,+".contains(&b));
    if safe {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_sets_the_mode_then_execs_chromium() {
        let argv = CageConfig::default().argv("http://127.0.0.1:8787/?bench&x=1");
        assert_eq!(argv[..6], ["cage", "-d", "-s", "--", "sh", "-c"]);
        let script = &argv[6];
        assert!(script.starts_with(
            "wlr-randr --output HDMI-A-1 --mode 3840x2160@60 --scale 2; exec chromium --kiosk"
        ));
        // The query string carries '&': it must reach Chromium quoted.
        assert!(script.ends_with("'http://127.0.0.1:8787/?bench&x=1'"));
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("plain-word"), "plain-word");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }
}

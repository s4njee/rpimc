use anyhow::{Result, bail};
use rpimc_library::Probe;
use serde::Serialize;
use ts_rs::TS;

/// How a file reaches the screen (plan.md 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Route {
    /// mpv as a Wayland window inside cage (or a desktop window).
    InCompositor,
    /// cage stops; the HDR player drives KMS; cage comes back after.
    Handoff,
}

/// PQ goes through the handoff when one is configured. HLG uses the
/// compositor's tone mapping, and profile 8.2 has an SDR base layer.
pub fn choose(probe: Option<&Probe>, handoff_available: bool) -> Result<Route> {
    let hdr = probe
        .and_then(|p| p.video.as_ref())
        .and_then(|v| v.hdr.as_deref());
    match hdr {
        // Profile 5 has no HDR10 base layer: no Pi path shows it correctly.
        Some("dv5") => bail!("Dolby Vision profile 5 can't be shown correctly on this TV path"),
        Some("hlg" | "dv8.2" | "dv8.4") => Ok(Route::InCompositor),
        Some(_) if handoff_available => Ok(Route::Handoff),
        _ => Ok(Route::InCompositor),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rpimc_library::probe::VideoStream;

    fn with_hdr(hdr: Option<&str>) -> Probe {
        Probe {
            video: Some(VideoStream {
                hdr: hdr.map(Into::into),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn routes() {
        assert_eq!(
            choose(Some(&with_hdr(None)), true).unwrap(),
            Route::InCompositor
        );
        assert_eq!(
            choose(Some(&with_hdr(Some("hdr10"))), true).unwrap(),
            Route::Handoff
        );
        assert_eq!(
            choose(Some(&with_hdr(Some("dv8"))), true).unwrap(),
            Route::Handoff
        );
        assert_eq!(
            choose(Some(&with_hdr(Some("hdr10"))), false).unwrap(),
            Route::InCompositor
        );
        assert!(choose(Some(&with_hdr(Some("dv5"))), true).is_err());
        for hdr in ["hlg", "dv8.2", "dv8.4"] {
            assert_eq!(
                choose(Some(&with_hdr(Some(hdr))), true).unwrap(),
                Route::InCompositor
            );
        }
        assert_eq!(choose(None, true).unwrap(), Route::InCompositor);
    }
}

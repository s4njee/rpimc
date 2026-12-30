//! Display ownership on the Pi.
//!
//! cage (a Wayland kiosk compositor) owns the screen and runs Chromium with
//! the UI. SDR video plays as a second Wayland window inside cage. HDR video
//! needs mpv to drive KMS itself, so the [`Supervisor`] can release the
//! display (stop cage, wait until nobody is DRM master) and restore it. It
//! also restarts cage if it dies. Measured in `spike/README.md`.

mod cage;
mod drm_master;
mod edid;
mod output;
mod process;
mod supervisor;

pub use cage::CageConfig;
pub use drm_master::{card_for_connector, display_free, set_max_bpc, wait_display_free};
pub use edid::tv_takes_hdr;
pub use output::{OutputMode, pick_mode};
pub use process::ChildGroup;
pub use supervisor::{DisplayMode, PendingDisplay, Supervisor};

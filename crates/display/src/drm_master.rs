use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

/// The `/dev/dri/cardN` that drives `connector` (e.g. HDMI-A-1). The
/// render-only V3D is a card too, and which is card0 varies.
pub fn card_for_connector(connector: &str) -> Option<PathBuf> {
    card_for_connector_in(Path::new("/sys/class/drm"), connector)
}

fn card_for_connector_in(sysfs: &Path, connector: &str) -> Option<PathBuf> {
    let suffix = format!("-{connector}");
    std::fs::read_dir(sysfs).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let card = name.strip_suffix(&suffix)?;
        card.starts_with("card")
            .then(|| PathBuf::from("/dev/dri").join(card))
    })
}

/// True when no process is DRM master on `card`, so a player can take KMS.
///
/// Opening a primary node while nobody is master makes the opener master;
/// dropping master then succeeds only for the current master. Neither step
/// needs root, unlike SET_MASTER on a node that was never master.
pub fn display_free(card: &Path) -> io::Result<bool> {
    let file = OpenOptions::new().read(true).write(true).open(card)?;
    let card = Card(file);
    match drm::Device::release_master_lock(&card) {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Sets `connector`'s "max bpc" (clamped to the property's range), so HDR
/// goes out at 12-bit; mpv never sets it and after a reboot it is 8.
/// Returns the value now set.
///
/// Changing a connector property takes DRM master. Call it while nothing
/// holds the display (after [`crate::Supervisor::release`]): the open then
/// makes this process master, without root. While cage runs it fails, as
/// it did even as root in the spike.
pub fn set_max_bpc(connector: &str, bpc: u64) -> anyhow::Result<u64> {
    use anyhow::{Context, bail};
    use drm::control::{Device as _, property};

    let path =
        card_for_connector(connector).with_context(|| format!("no DRM card drives {connector}"))?;
    let card = Card(
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?,
    );
    let handle = card
        .resource_handles()
        .context("reading KMS resources")?
        .connectors()
        .iter()
        .copied()
        .find(|&h| {
            card.get_connector(h, false).is_ok_and(|c| {
                format!("{}-{}", c.interface().as_str(), c.interface_id()) == connector
            })
        })
        .with_context(|| format!("{} has no connector {connector}", path.display()))?;

    let props = card
        .get_properties(handle)
        .context("reading connector properties")?;
    for (&prop, &current) in props.iter() {
        let info = card.get_property(prop)?;
        if info.name().to_bytes() != b"max bpc" {
            continue;
        }
        let property::ValueType::UnsignedRange(min, max) = info.value_type() else {
            bail!("{connector} \"max bpc\" is not a range");
        };
        let value = bpc.clamp(min, max);
        if value != current {
            card.set_property(handle, prop, value)
                .context("setting max bpc (is something still holding the display?)")?;
        }
        return Ok(value);
    }
    bail!("{connector} has no \"max bpc\" property")
}

/// Polls [`display_free`] until it holds or `timeout` passes.
pub async fn wait_display_free(card: &Path, timeout: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        if display_free(card)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_card_for_a_connector() {
        let dir = std::env::temp_dir().join(format!("rpimc-sysfs-{}", std::process::id()));
        for name in [
            "card0",
            "card1",
            "card1-HDMI-A-1",
            "card1-HDMI-A-2",
            "renderD128",
        ] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        assert_eq!(
            card_for_connector_in(&dir, "HDMI-A-1"),
            Some(PathBuf::from("/dev/dri/card1"))
        );
        assert_eq!(card_for_connector_in(&dir, "DP-1"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

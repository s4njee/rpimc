//! What may be mounted, and where. The root helper `rpimc-mount` runs these
//! checks on its own arguments, since sudo hands them over unfiltered: only
//! LAN hosts, plain export paths and share names, and mount points it
//! derives itself under [`MOUNT_ROOT`].

use std::net::Ipv4Addr;

pub const MOUNT_ROOT: &str = "/media/rpimc";

/// An mDNS name ("freya.local") or a private IPv4 address.
pub fn host(h: &str) -> Result<&str, String> {
    if let Ok(ip) = h.parse::<Ipv4Addr>() {
        return if ip.is_private() {
            Ok(h)
        } else {
            Err(format!("{h} is not a LAN address"))
        };
    }
    let labels_ok = h.len() <= 253
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if labels_ok && h.ends_with(".local") && h.bytes().all(|b| !b.is_ascii_uppercase()) {
        Ok(h)
    } else {
        Err(format!("{h:?} is not a .local host or LAN address"))
    }
}

/// A private IPv4 address, for a server whose name leads elsewhere.
pub fn address(a: &str) -> Result<&str, String> {
    match a.parse::<Ipv4Addr>() {
        Ok(ip) if ip.is_private() => Ok(a),
        _ => Err(format!("{a:?} is not a LAN address")),
    }
}

fn plain(part: &str, allow_space: bool) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && !part.starts_with('-')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b) || (allow_space && b == b' '))
}

/// An absolute export path of plain components ("/mnt/raid6/movies").
pub fn nfs_path(p: &str) -> Result<&str, String> {
    let inner = p
        .strip_prefix('/')
        .map(|r| r.trim_end_matches('/'))
        .unwrap_or("");
    let ok = p.len() <= 255 && !inner.is_empty() && inner.split('/').all(|c| plain(c, false));
    if ok {
        Ok(p)
    } else {
        Err(format!("{p:?} is not a plain export path"))
    }
}

/// An xsfs export's name ("anime").
pub fn export(e: &str) -> Result<&str, String> {
    if e.len() <= 80 && plain(e, false) {
        Ok(e)
    } else {
        Err(format!("{e:?} is not an export name"))
    }
}

/// A visible SMB share name ("tmp", "Films"); hidden `$` shares are refused.
pub fn smb_share(s: &str) -> Result<&str, String> {
    if s.len() <= 80 && plain(s, true) && !s.ends_with('$') {
        Ok(s)
    } else {
        Err(format!("{s:?} is not a share name"))
    }
}

/// A path component made from a share name: lower case, letters, digits
/// and dashes.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() { "share".into() } else { out }
}

/// `/media/rpimc/<host>/<share>`.
pub fn mount_point(host: &str, name: &str) -> String {
    format!("{MOUNT_ROOT}/{}/{}", slug(host), slug(name))
}

/// A mount point this system made: exactly two slug components below the root.
pub fn our_mount_point(p: &str) -> Result<&str, String> {
    let rest = p.strip_prefix(MOUNT_ROOT).and_then(|r| r.strip_prefix('/'));
    let parts: Vec<&str> = rest.map(|r| r.split('/').collect()).unwrap_or_default();
    if parts.len() == 2 && parts.iter().all(|c| !c.is_empty() && slug(c) == *c) {
        Ok(p)
    } else {
        Err(format!("{p:?} is not an rpimc mount point"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        for ok in ["freya.local", "my-nas.local", "192.168.1.99", "10.0.0.5"] {
            assert!(host(ok).is_ok(), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "example.com",
            "FREYA.local",
            "a;b.local",
            "-x.local",
            "",
            ".local",
        ] {
            assert!(host(bad).is_err(), "{bad}");
        }
        assert!(address("192.168.1.99").is_ok());
        for bad in ["8.8.8.8", "127.0.0.1", "freya.local", "10.0.0.5,rw", ""] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn paths_and_shares() {
        assert!(nfs_path("/mnt/raid6/movies").is_ok());
        assert!(nfs_path("/mnt/raid6/").is_ok());
        for bad in [
            "mnt/x",
            "/",
            "//",
            "",
            "/mnt/../etc",
            "/mnt/a;b",
            "/mnt/-o",
            "/mnt/a b",
            "/mnt//x",
        ] {
            assert!(nfs_path(bad).is_err(), "{bad}");
        }
        assert!(export("anime").is_ok());
        for bad in ["", "-o", "a/b", "..", "a b"] {
            assert!(export(bad).is_err(), "{bad}");
        }
        assert!(smb_share("TV Shows").is_ok());
        for bad in ["IPC$", "", "a/b", "..", "-o"] {
            assert!(smb_share(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mount_points() {
        assert_eq!(
            mount_point("freya.local", "TV Shows"),
            "/media/rpimc/freya-local/tv-shows"
        );
        assert_eq!(
            mount_point("192.168.1.9", "movies"),
            "/media/rpimc/192-168-1-9/movies"
        );
        assert!(our_mount_point("/media/rpimc/freya-local/movies").is_ok());
        for bad in [
            "/media/rpimc/freya-local",
            "/media/rpimc/a/../b",
            "/mnt/x/y",
            "/media/rpimc/a/b/c",
            "/media/rpimc/A/b",
        ] {
            assert!(our_mount_point(bad).is_err(), "{bad}");
        }
    }
}

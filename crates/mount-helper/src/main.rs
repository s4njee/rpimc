//! rpimc-mount: mounts and unmounts network shares for rpimc, as root.
//!
//!     rpimc-mount mount nfs <host> <export-path>
//!     rpimc-mount mount smb <host> <share>
//!     rpimc-mount mount xs <host> <path> <port>
//!     rpimc-mount mount xsync <name> <port>
//!     rpimc-mount unmount <mount-point>
//!
//! rpimc runs this through a sudoers rule for this binary alone, so every
//! argument is checked here (rpimc_shares::check): LAN hosts only, plain
//! export paths and share names, mount points this helper derives itself
//! under /media/rpimc, and fixed options (read-only, no setuid, devices or
//! exec; soft NFS so a sleeping server cannot hang the TV). It prints the
//! mount point on success. No shell is involved and the environment is
//! cleared before `mount` runs.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, ExitCode};

use rpimc_shares::check;

const MOUNT: &str = "/usr/bin/mount";
const UMOUNT: &str = "/usr/bin/umount";
const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

const NFS_OPTIONS: &str = "ro,soft,timeo=50,retrans=2,nosuid,nodev,noexec";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = if !rustix::process::geteuid().is_root() {
        Err("must run as root (through sudo)".into())
    } else {
        match args.as_slice() {
            ["mount", "nfs", host, path] => mount_nfs(host, path),
            ["mount", "smb", host, share] => mount_smb(host, share),
            ["mount", "xs", host, path, port] => mount_xs(host, path, port),
            ["mount", "xsync", slug, port] => mount_xsync(slug, port),
            ["unmount", target] => unmount(target),
            _ => Err(
                "usage: rpimc-mount mount nfs|smb <host> <path|share> | mount xs <host> <path> <port> | mount xsync <name> <port> | unmount <mount-point>"
                    .into(),
            ),
        }
    };
    match result {
        Ok(target) => {
            println!("{target}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rpimc-mount: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A folder found by zeroconf, served on a loopback port by `xs mount
/// --serve-only`, at the mount point it would have over NFS.
fn mount_xs(host: &str, path: &str, port: &str) -> Result<String, String> {
    let host = check::host(host)?;
    let path = check::nfs_path(path)?;
    mount_loopback(&check::mount_point(host, last_part(path)), port)
}

fn mount_xsync(name: &str, port: &str) -> Result<String, String> {
    let target = format!("{}/xsync/{name}", check::MOUNT_ROOT);
    mount_loopback(check::our_mount_point(&target)?, port)
}

fn mount_loopback(target: &str, port: &str) -> Result<String, String> {
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|&port| port >= 1024)
        .ok_or_else(|| "xsync requires an unprivileged loopback port".to_string())?;
    // Every loopback export has the same source, so one already here may be a
    // dead session's: it has to be unmounted, not reused.
    if mounted_source(target).is_some() {
        return Err(format!("{target} is already mounted"));
    }
    let options = format!(
        "{NFS_OPTIONS},nfsvers=3,tcp,port={port},mountport={port},nolock,noresvport,rsize=1048576,wsize=1048576"
    );
    let done = run_mount("nfs", &options, "127.0.0.1:/", target)?;
    // Best effort: without it the share still works, only slower.
    if let Err(e) = read_ahead(target) {
        eprintln!("rpimc-mount: read-ahead of {target}: {e}");
    }
    Ok(done)
}

/// Lets the kernel read 4 MB ahead, so it asks xs for whole megabytes. With
/// its usual 128 KB, overlapping small requests make xs fetch the same data
/// twice, which costs a slow link up to half its speed.
fn read_ahead(target: &str) -> Result<(), String> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
    let device = info
        .lines()
        .map(|l| l.split(' ').collect::<Vec<_>>())
        .find(|f| f.get(4) == Some(&target))
        .and_then(|f| f.get(2).copied())
        .ok_or("not in mountinfo")?;
    std::fs::write(format!("/sys/class/bdi/{device}/read_ahead_kb"), "4096")
        .map_err(|e| e.to_string())
}

/// The source mounted at `target`, if anything is (from mountinfo).
fn mounted_source(target: &str) -> Option<String> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    info.lines().find_map(|line| {
        let (pre, post) = line.split_once(" - ")?;
        let mount_point = pre.split(' ').nth(4)?;
        (mount_point == target).then(|| post.split(' ').nth(1).unwrap_or("").to_owned())
    })
}

fn run_mount(fstype: &str, options: &str, source: &str, target: &str) -> Result<String, String> {
    match mounted_source(target) {
        Some(s) if s == source => return Ok(target.to_owned()),
        Some(s) => return Err(format!("{target} already has {s} mounted")),
        None => {}
    }
    ensure_mount_directory(Path::new(target))?;
    let out = Command::new(MOUNT)
        .env_clear()
        .env("PATH", PATH)
        .args(["-t", fstype, "-o", options, source, target])
        .output()
        .map_err(|e| format!("running mount: {e}"))?;
    if out.status.success() {
        Ok(target.to_owned())
    } else {
        // Leave no empty directory that could pass for an empty share.
        let _ = std::fs::remove_dir(target);
        Err(format!(
            "mount {source}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Traverse only root-controlled directories when preparing a mount point.
fn ensure_mount_directory(target: &Path) -> Result<(), String> {
    let mut path = std::path::PathBuf::from("/");
    for part in target.iter().skip(1) {
        path.push(part);
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("creating {}: {error}", path.display())),
        }
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|error| format!("checking {}: {error}", path.display()))?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(format!(
                "{} is not a root-controlled mount directory",
                path.display()
            ));
        }
    }
    Ok(())
}

/// The name a path goes by, as `rpimc_shares::Share` has it.
fn last_part(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

fn mount_nfs(host: &str, path: &str) -> Result<String, String> {
    let host = check::host(host)?;
    let path = check::nfs_path(path)?;
    run_mount(
        "nfs",
        NFS_OPTIONS,
        &format!("{host}:{path}"),
        &check::mount_point(host, last_part(path)),
    )
}

fn mount_smb(host: &str, share: &str) -> Result<String, String> {
    let host = check::host(host)?;
    let share = check::smb_share(share)?;
    // Files belong to the user rpimc runs as (sudo says who that is).
    let id = |var: &str| -> Result<u32, String> {
        std::env::var(var)
            .ok()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| format!("{var} missing: run through sudo"))
    };
    let options = format!(
        "ro,guest,uid={},gid={},nosuid,nodev,noexec,iocharset=utf8,soft",
        id("SUDO_UID")?,
        id("SUDO_GID")?
    );
    run_mount(
        "cifs",
        &options,
        &format!("//{host}/{share}"),
        &check::mount_point(host, share),
    )
}

fn unmount(target: &str) -> Result<String, String> {
    let target = check::our_mount_point(target)?;
    if mounted_source(target).is_some() {
        let out = Command::new(UMOUNT)
            .env_clear()
            .env("PATH", PATH)
            .arg(target)
            .output()
            .map_err(|e| format!("running umount: {e}"))?;
        if !out.status.success() {
            // Busy (a scan or player reading it): detach now, release when free.
            let lazy = Command::new(UMOUNT)
                .env_clear()
                .env("PATH", PATH)
                .args(["-l", target])
                .status();
            if !lazy.is_ok_and(|s| s.success()) {
                return Err(format!(
                    "umount {target}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
    }
    let _ = std::fs::remove_dir(Path::new(target));
    Ok(target.to_owned())
}

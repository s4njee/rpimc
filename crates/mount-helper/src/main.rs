//! rpimc-mount: mounts and unmounts network shares for rpimc, as root.
//!
//!     rpimc-mount mount nfs <host> <export-path> [<address>]
//!     rpimc-mount mount smb <host> <share> [<address>]
//!     rpimc-mount prepare <host> <name>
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
            ["mount", "nfs", host, path] => mount_nfs(host, path, None),
            ["mount", "nfs", host, path, address] => mount_nfs(host, path, Some(address)),
            ["mount", "smb", host, share] => mount_smb(host, share, None),
            ["mount", "smb", host, share, address] => mount_smb(host, share, Some(address)),
            ["mount", "xsync", slug, port] => mount_xsync(slug, port),
            ["prepare", host, name] => prepare(host, name),
            ["unmount", target] => unmount(target),
            _ => Err(
                "usage: rpimc-mount mount nfs|smb <host> <path|share> [<address>] | mount xsync <name> <port> | prepare <host> <name> | unmount <mount-point>"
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

fn mount_xsync(name: &str, port: &str) -> Result<String, String> {
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|&port| port >= 1024)
        .ok_or_else(|| "xsync requires an unprivileged loopback port".to_string())?;
    let target = format!("{}/xsync/{name}", check::MOUNT_ROOT);
    let target = check::our_mount_point(&target)?;
    let options = format!(
        "{NFS_OPTIONS},nfsvers=3,tcp,port={port},mountport={port},nolock,noresvport,rsize=1048576,wsize=1048576"
    );
    run_mount("nfs", &options, "127.0.0.1:/", target)
}

/// Makes a mount point that belongs to the user rpimc runs as, so that
/// `rpimc-xsfs` can mount there without root: fusermount3 asks for that.
fn prepare(host: &str, name: &str) -> Result<String, String> {
    let target = check::mount_point(check::host(host)?, check::export(name)?);
    if mounted_source(&target).is_some() {
        return Err(format!("{target} is already mounted"));
    }
    let path = Path::new(&target);
    // One an earlier session left, if it is empty.
    let _ = std::fs::remove_dir(path);
    ensure_mount_directory(path)?;
    std::os::unix::fs::chown(path, Some(sudo_id("SUDO_UID")?), Some(sudo_id("SUDO_GID")?))
        .map_err(|e| format!("giving {target} to its user: {e}"))?;
    Ok(target)
}

/// Who called sudo.
fn sudo_id(var: &str) -> Result<u32, String> {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{var} missing: run through sudo"))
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
    // An xsfs session that ended leaves one that is not root's.
    let _ = std::fs::remove_dir(target);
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

fn mount_nfs(host: &str, path: &str, address: Option<&str>) -> Result<String, String> {
    let host = check::host(host)?;
    let server = address.map_or(Ok(host), check::address)?;
    let path = check::nfs_path(path)?;
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    run_mount(
        "nfs",
        NFS_OPTIONS,
        &format!("{server}:{path}"),
        &check::mount_point(host, name),
    )
}

fn mount_smb(host: &str, share: &str, address: Option<&str>) -> Result<String, String> {
    let host = check::host(host)?;
    let ip = match address {
        Some(address) => format!(",ip={}", check::address(address)?),
        None => String::new(),
    };
    let share = check::smb_share(share)?;
    // Files belong to the user rpimc runs as (sudo says who that is).
    let options = format!(
        "ro,guest,uid={},gid={},nosuid,nodev,noexec,iocharset=utf8,soft{ip}",
        sudo_id("SUDO_UID")?,
        sudo_id("SUDO_GID")?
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

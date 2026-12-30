//! Finding servers and their shares with the system's tools.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use tokio::process::Command;
use tracing::{debug, warn};

use crate::{Protocol, Share, address, check};

/// A resolved DNS-SD advert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advert {
    pub service: Protocol,
    pub host: String,
    pub address: String,
    /// `path=` from an `_nfs._tcp` advert's TXT record (the macOS convention).
    pub path: Option<String>,
}

/// Parses `avahi-browse -rptk` output: resolved (`=`) IPv4 lines for NFS
/// and SMB. IPv6 duplicates the same servers and is skipped.
pub fn parse_avahi(output: &str) -> Vec<Advert> {
    output
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(';').collect();
            if f.len() < 9 || f[0] != "=" || f[2] != "IPv4" {
                return None;
            }
            let service = match f[4] {
                "_nfs._tcp" => Protocol::Nfs,
                "_smb._tcp" => Protocol::Smb,
                _ => return None,
            };
            let path = f.get(9).and_then(|txt| {
                txt.split('"')
                    .find_map(|t| t.strip_prefix("path="))
                    .map(str::to_owned)
            });
            Some(Advert {
                service,
                host: f[6].to_lowercase(),
                address: f[7].to_owned(),
                path,
            })
        })
        .collect()
}

/// Export paths from `showmount -e --no-headers`.
pub fn parse_showmount(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|p| p.starts_with('/'))
        .map(str::to_owned)
        .collect()
}

/// Disk share names from `smbclient -L -g`, without hidden `$` shares.
pub fn parse_smb_shares(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| l.strip_prefix("Disk|"))
        .filter_map(|l| l.split('|').next())
        .filter(|name| !name.ends_with('$'))
        .map(str::to_owned)
        .collect()
}

async fn run(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let out = Command::new(program).args(args).kill_on_drop(true).output();
    match tokio::time::timeout(timeout, out).await {
        Ok(Ok(out)) => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(Err(e)) => {
            warn!(program, error = %e, "cannot run");
            None
        }
        Err(_) => {
            debug!(program, ?args, "timed out");
            None
        }
    }
}

/// Every NFS export and SMB share on every server zeroconf finds. A server
/// that advertises only SMB is still asked for NFS exports, so a NAS needs
/// no extra advert for its NFS side to be found.
pub async fn discover() -> Vec<Share> {
    let wait = Duration::from_secs(10);
    // avahi-browse takes one service type per run: browse both at once.
    let (nfs, smb) = tokio::join!(
        run("avahi-browse", &["-rptk", "_nfs._tcp"], wait),
        run("avahi-browse", &["-rptk", "_smb._tcp"], wait),
    );
    if nfs.is_none() && smb.is_none() {
        return Vec::new();
    }
    let adverts = parse_avahi(&format!(
        "{}{}",
        nfs.unwrap_or_default(),
        smb.unwrap_or_default()
    ));
    let mut hosts: BTreeMap<String, Vec<Advert>> = BTreeMap::new();
    for a in adverts {
        if check::host(&a.host).is_ok() {
            hosts.entry(a.host.clone()).or_default().push(a);
        }
    }

    let mut shares = Vec::new();
    for (host, adverts) in hosts {
        let mut candidates = address::addresses(&host).await;
        candidates.extend(
            adverts
                .iter()
                .filter_map(|a| a.address.parse::<Ipv4Addr>().ok())
                .filter(|a| a.is_private()),
        );
        candidates.sort();
        candidates.dedup();
        let address = address::reachable(&candidates, &[2049, 111, 445]).await;
        if address.is_none() {
            debug!(%host, ?candidates, "no address answers");
        }
        let server = address.map_or_else(|| host.clone(), |a| a.to_string());
        let share = |protocol, remote: &str| Share {
            address,
            ..Share::new(&host, protocol, remote)
        };
        let mut exports: Vec<String> = adverts.iter().filter_map(|a| a.path.clone()).collect();
        if let Some(out) = run(
            "/usr/sbin/showmount",
            &["-e", "--no-headers", &server],
            wait,
        )
        .await
        {
            exports.extend(parse_showmount(&out));
        }
        exports.sort();
        exports.dedup();
        shares.extend(
            exports
                .iter()
                .filter(|p| check::nfs_path(p).is_ok())
                .map(|p| share(Protocol::Nfs, p)),
        );
        if adverts.iter().any(|a| a.service == Protocol::Smb) {
            let target = format!("//{server}");
            if let Some(out) = run("smbclient", &["-L", &target, "-N", "-g"], wait).await {
                shares.extend(
                    parse_smb_shares(&out)
                        .iter()
                        .filter(|s| check::smb_share(s).is_ok())
                        .map(|s| share(Protocol::Smb, s)),
                );
            }
        }
    }
    shares
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from neo browsing freya.
    const AVAHI: &str = "\
+;eth0;IPv4;FREYA;_smb._tcp;local
=;eth0;IPv6;FREYA;_smb._tcp;local;freya.local;fe80::f6ac:116e:fa84:a902;445;
=;eth0;IPv4;FREYA;_smb._tcp;local;freya.local;192.168.1.99;445;
=;eth0;IPv4;Media on nas;_nfs._tcp;local;nas.local;192.168.1.20;2049;\"path=/export/media\"
=;eth0;IPv4;Printer;_ipp._tcp;local;printer.local;192.168.1.30;631;
";

    #[test]
    fn avahi_adverts() {
        let a = parse_avahi(AVAHI);
        assert_eq!(a.len(), 2);
        assert_eq!(
            (a[0].service, a[0].host.as_str(), a[0].address.as_str()),
            (Protocol::Smb, "freya.local", "192.168.1.99")
        );
        assert_eq!(a[1].path.as_deref(), Some("/export/media"));
    }

    #[test]
    fn showmount_exports() {
        let out = "/mnt/raid6/tv          *\n/mnt/raid6/movies      192.168.1.0/24\nclnt_create: RPC: timed out\n";
        assert_eq!(parse_showmount(out), ["/mnt/raid6/tv", "/mnt/raid6/movies"]);
    }

    #[test]
    fn smb_shares() {
        let out = "Anonymous login successful\nDisk|tmp|Temporary file space\nIPC|IPC$|IPC Service (Samba Server)\nDisk|print$|Printer Drivers\nSMB1 disabled -- no workgroup available\n";
        assert_eq!(parse_smb_shares(out), ["tmp"]);
    }
}

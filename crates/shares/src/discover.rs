//! Finding servers and their shares with the system's tools.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::process::Command;
use tracing::{debug, warn};

use crate::{Protocol, Share, check};

const XS_SERVICE: &str = "_xsfs._tcp";

/// A resolved DNS-SD advert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advert {
    pub service: Protocol,
    pub host: String,
    pub address: String,
    pub port: u16,
    /// `path=` in the TXT record of an `_nfs._tcp` advert (the macOS
    /// convention).
    pub paths: Vec<String>,
    /// From an `_xsfs._tcp` advert: `export=`, once for each, `addr=` and the
    /// protocol's `version=`.
    pub exports: Vec<String>,
    pub given: Vec<String>,
    pub version: String,
}

/// Parses `avahi-browse -rptk` output: resolved (`=`) IPv4 lines for xs,
/// NFS and SMB. IPv6 duplicates the same servers and is skipped.
pub fn parse_avahi(output: &str) -> Vec<Advert> {
    output
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(';').collect();
            if f.len() < 9 || f[0] != "=" || f[2] != "IPv4" {
                return None;
            }
            let service = match f[4] {
                XS_SERVICE => Protocol::Xs,
                "_nfs._tcp" => Protocol::Nfs,
                "_smb._tcp" => Protocol::Smb,
                _ => return None,
            };
            let txt = |key: &'static str| {
                let record = f.get(9).copied().unwrap_or_default();
                record
                    .split('"')
                    .filter_map(move |t| t.strip_prefix(key))
                    .map(str::to_owned)
            };
            Some(Advert {
                service,
                host: f[6].to_lowercase(),
                address: f[7].to_owned(),
                port: f[8].parse().ok()?,
                paths: txt("path=").collect(),
                exports: txt("export=").collect(),
                given: txt("addr=").collect(),
                version: txt("version=").next().unwrap_or_default(),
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

/// The exports in a host's xsfs adverts. An advert is data from the network, and
/// its parts end up on a command line, so anything unusual is dropped. The host
/// has one advert for each of its network addresses, and the server may listen
/// on any of them; `addr=` says which when it is on none of those.
fn xs_shares(host: &str, adverts: &[Advert]) -> Vec<Share> {
    let adverts = || {
        adverts
            .iter()
            .filter(|a| a.service == Protocol::Xs && a.version == "1")
    };
    let mut addresses: Vec<SocketAddr> = Vec::new();
    for (text, port) in adverts()
        .flat_map(|a| a.given.iter().map(move |g| (g, a.port)))
        .chain(adverts().map(|a| (&a.address, a.port)))
    {
        if let Ok(ip) = text.parse::<Ipv4Addr>()
            && ip.is_private()
            && !addresses.contains(&(ip, port).into())
        {
            addresses.push((ip, port).into());
        }
    }
    addresses.truncate(4);
    let mut exports: Vec<&String> = adverts().flat_map(|a| &a.exports).collect();
    exports.sort();
    exports.dedup();
    if addresses.is_empty() {
        return Vec::new();
    }
    exports
        .into_iter()
        .filter(|e| check::export(e).is_ok())
        .map(|e| Share {
            addresses: addresses.clone(),
            ..Share::new(host, Protocol::Xs, e)
        })
        .collect()
}

/// Every xsfs export, NFS export and SMB share on every server zeroconf finds. A server
/// that advertises only SMB is still asked for NFS exports, so a NAS needs
/// no extra advert for its NFS side to be found.
pub async fn discover() -> Vec<Share> {
    let wait = Duration::from_secs(10);
    // avahi-browse takes one service type per run: browse all at once.
    let (xs, nfs, smb) = tokio::join!(
        run("avahi-browse", &["-rptk", XS_SERVICE], wait),
        run("avahi-browse", &["-rptk", "_nfs._tcp"], wait),
        run("avahi-browse", &["-rptk", "_smb._tcp"], wait),
    );
    if xs.is_none() && nfs.is_none() && smb.is_none() {
        return Vec::new();
    }
    let adverts = parse_avahi(&format!(
        "{}{}{}",
        xs.unwrap_or_default(),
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
        shares.extend(xs_shares(&host, &adverts));
        let mut exports: Vec<String> = adverts
            .iter()
            .filter(|a| a.service == Protocol::Nfs)
            .flat_map(|a| a.paths.clone())
            .collect();
        if let Some(out) = run("/usr/sbin/showmount", &["-e", "--no-headers", &host], wait).await {
            exports.extend(parse_showmount(&out));
        }
        exports.sort();
        exports.dedup();
        shares.extend(
            exports
                .iter()
                .filter(|p| check::nfs_path(p).is_ok())
                .map(|p| Share::new(&host, Protocol::Nfs, p)),
        );
        if adverts.iter().any(|a| a.service == Protocol::Smb) {
            let target = format!("//{host}");
            if let Some(out) = run("smbclient", &["-L", &target, "-N", "-g"], wait).await {
                shares.extend(
                    parse_smb_shares(&out)
                        .iter()
                        .filter(|s| check::smb_share(s).is_ok())
                        .map(|s| Share::new(&host, Protocol::Smb, s)),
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
=;eth0;IPv4;freya;_xsfs._tcp;local;freya.local;192.168.1.217;7470;\"version=1\" \"export=anime\" \"export=../etc\" \"addr=192.168.1.175\" \"addr=8.8.8.8\"
=;wlan0;IPv4;freya;_xsfs._tcp;local;freya.local;192.168.1.217;7470;\"version=1\" \"export=anime\" \"export=tv\"
=;eth0;IPv4;later;_xsfs._tcp;local;freya.local;192.168.1.217;7470;\"version=2\" \"export=music\"
=;eth0;IPv4;Printer;_ipp._tcp;local;printer.local;192.168.1.30;631;
";

    #[test]
    fn avahi_adverts() {
        let a = parse_avahi(AVAHI);
        assert_eq!(a.len(), 5);
        assert_eq!(
            (a[0].service, a[0].host.as_str(), a[0].address.as_str()),
            (Protocol::Smb, "freya.local", "192.168.1.99")
        );
        assert_eq!(a[1].paths, ["/export/media"]);
    }

    #[test]
    fn xs_adverts() {
        let shares = xs_shares("freya.local", &parse_avahi(AVAHI));
        let names: Vec<&str> = shares.iter().map(|s| s.remote.as_str()).collect();
        assert_eq!(names, ["anime", "tv"]);
        assert_eq!(shares[0].id(), "freya-local/anime");
        let addresses: Vec<String> = shares[0].addresses.iter().map(|a| a.to_string()).collect();
        assert_eq!(addresses, ["192.168.1.175:7470", "192.168.1.217:7470"]);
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

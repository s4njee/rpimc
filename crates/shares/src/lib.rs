//! Network shares found by zeroconf (plan.md L1.2).
//!
//! Servers are found through mDNS/DNS-SD (`avahi-browse`): any host
//! advertising `_xsync-ssh._tcp`, `_nfs._tcp` or `_smb._tcp`. An xs advert
//! names its folder (packaging/server/share-xs.sh). The others are asked for
//! NFS exports (`showmount`, plus paths an `_nfs._tcp` advert names) and SMB
//! shares (`smbclient -L`). The same folder over several protocols is one
//! share at one mount point: xs is used first, then NFS, then SMB. Shares named like a library folder become
//! sources; mounting is done by the root helper `rpimc-mount`, which applies
//! the same checks as this crate (see [`check`]).

pub mod check;
pub mod discover;
mod network;
pub mod xs;

pub use network::{Network, Remote};

use serde::Serialize;
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Protocol {
    /// xsync over SSH.
    Xs,
    Nfs,
    Smb,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Xs => "xs",
            Self::Nfs => "nfs",
            Self::Smb => "smb",
        }
    }

    /// Which to use when a server offers a folder several ways; lowest first.
    fn rank(self) -> u8 {
        match self {
            Self::Xs => 0,
            Self::Nfs => 1,
            Self::Smb => 2,
        }
    }

    /// `remote` is a path on the server, not a share name.
    pub fn has_paths(self) -> bool {
        self != Self::Smb
    }
}

/// What a share holds, guessed from its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Kind {
    Movies,
    Shows,
    Anime,
}

/// How to log in to an xs server, from its advert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    /// None: the name of the user rpimc runs as.
    pub user: Option<String>,
    pub port: u16,
}

/// One export or share on one server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct Share {
    /// The server's mDNS name, e.g. "freya.local".
    pub host: String,
    pub protocol: Protocol,
    /// The xs or NFS export path ("/mnt/raid6/movies") or SMB share name ("tmp").
    pub remote: String,
    /// The name the share goes by: the export's last path component or the
    /// SMB share name.
    pub name: String,
    #[serde(skip)]
    #[ts(skip)]
    pub login: Option<Login>,
}

impl Share {
    pub fn new(host: &str, protocol: Protocol, remote: &str) -> Self {
        let name = match protocol {
            Protocol::Xs | Protocol::Nfs => remote
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(remote),
            Protocol::Smb => remote,
        };
        Self {
            host: host.to_owned(),
            protocol,
            remote: remote.to_owned(),
            name: name.to_owned(),
            login: None,
        }
    }

    /// The `xs mount` target: "sanjee@freya.local:/mnt/raid6".
    pub fn xs_target(&self) -> String {
        match self.login.as_ref().and_then(|l| l.user.as_ref()) {
            Some(user) => format!("{user}@{}:{}", self.host, self.remote),
            None => format!("{}:{}", self.host, self.remote),
        }
    }

    /// Names it in the API and below the mount root: "freya-local/raid6".
    pub fn id(&self) -> String {
        format!("{}/{}", check::slug(&self.host), check::slug(&self.name))
    }

    /// Where `rpimc-mount` mounts it (the helper computes the same).
    pub fn mount_point(&self) -> String {
        check::mount_point(&self.host, &self.name)
    }

    pub fn kind(&self) -> Option<Kind> {
        guess_kind(&self.name)
    }
}

/// A share's kind from its name: the folder names libraries use.
pub fn guess_kind(name: &str) -> Option<Kind> {
    let n = name.to_lowercase().replace(['_', '-', '.'], " ");
    match n.trim() {
        "movies" | "movie" | "films" | "film" => Some(Kind::Movies),
        "tv" | "tv shows" | "tvshows" | "shows" | "series" => Some(Kind::Shows),
        "anime" => Some(Kind::Anime),
        _ => None,
    }
}

/// Each mount point once, by host then name. A folder offered several ways on
/// one host goes by the best: xs, then NFS (faster than SMB on Linux, and no
/// password).
pub fn distinct(shares: &[Share]) -> Vec<Share> {
    let mut kept: Vec<Share> = Vec::new();
    let mut ordered: Vec<&Share> = shares.iter().collect();
    ordered.sort_by_key(|s| (s.host.clone(), s.protocol.rank(), s.name.to_lowercase()));
    for share in ordered {
        if !kept.iter().any(|k| k.mount_point() == share.mount_point()) {
            kept.push(share.clone());
        }
    }
    kept.sort_by_key(|s| (s.host.clone(), s.name.to_lowercase()));
    kept
}

/// The shares to use as library sources: those whose names give a kind.
pub fn choose(shares: &[Share]) -> Vec<(Share, Kind)> {
    distinct(shares)
        .into_iter()
        .filter_map(|s| s.kind().map(|kind| (s, kind)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_from_names() {
        assert_eq!(guess_kind("movies"), Some(Kind::Movies));
        assert_eq!(guess_kind("Films"), Some(Kind::Movies));
        assert_eq!(guess_kind("TV_Shows"), Some(Kind::Shows));
        assert_eq!(guess_kind("tv"), Some(Kind::Shows));
        assert_eq!(guess_kind("anime"), Some(Kind::Anime));
        for none in ["raid6", "backup", "tmp", "music", "movies-old"] {
            assert_eq!(guess_kind(none), None, "{none}");
        }
    }

    #[test]
    fn names_come_from_the_export_path() {
        assert_eq!(
            Share::new("freya.local", Protocol::Nfs, "/mnt/raid6/movies/").name,
            "movies"
        );
        assert_eq!(
            Share::new("freya.local", Protocol::Smb, "Movies").name,
            "Movies"
        );
    }

    #[test]
    fn library_shares_are_chosen_by_protocol() {
        let shares = [
            Share::new("freya.local", Protocol::Xs, "/mnt/raid6/anime"),
            Share::new("freya.local", Protocol::Smb, "movies"),
            Share::new("freya.local", Protocol::Nfs, "/mnt/raid6"),
            Share::new("freya.local", Protocol::Nfs, "/mnt/raid6/movies"),
            Share::new("freya.local", Protocol::Nfs, "/mnt/raid6/tv"),
            Share::new("freya.local", Protocol::Nfs, "/mnt/raid6/anime"),
            Share::new("freya.local", Protocol::Nfs, "/mnt/raid6/backup"),
            Share::new("freya.local", Protocol::Smb, "tmp"),
            Share::new("nas.local", Protocol::Smb, "Films"),
        ];
        let chosen: Vec<(String, Protocol, Kind)> = choose(&shares)
            .into_iter()
            .map(|(s, k)| (format!("{}:{}", s.host, s.name), s.protocol, k))
            .collect();
        assert_eq!(
            chosen,
            [
                ("freya.local:anime".into(), Protocol::Xs, Kind::Anime),
                ("freya.local:movies".into(), Protocol::Nfs, Kind::Movies),
                ("freya.local:tv".into(), Protocol::Nfs, Kind::Shows),
                ("nas.local:Films".into(), Protocol::Smb, Kind::Movies),
            ]
        );
    }
}

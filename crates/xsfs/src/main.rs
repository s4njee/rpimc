//! rpimc-xsfs: mounts a folder that an xsfs server shares, as an ordinary user.
//!
//! xsfs (s4njee/xcaliburv2, `xs/rs/xsfs`) reads a folder over TLS 1.3, with a
//! certificate on both ends. Its own client is a kernel module for x86-64 PCs;
//! this one is a FUSE program, so it runs on any Pi, and it reconnects.
//!
//! It says `ready` on stdout once the folder is mounted, and unmounts it when
//! stdin closes or a stop signal arrives. rpimc runs one for each folder.

mod ahead;
mod client;
mod fs;
mod proto;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use fuser::{Config, MountOption, Session};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::io::AsyncReadExt;
use tokio::signal::unix::{SignalKind, signal};

use client::{Link, Target};

#[derive(Parser)]
#[command(version, about = "Mounts a folder shared by xsfs-server")]
struct Args {
    /// The folder holding ca.pem, client.pem and client.key.
    #[arg(long)]
    certificates: PathBuf,
    /// Where the server listens. Repeat it to have several tried in turn.
    #[arg(long, required = true)]
    address: Vec<SocketAddr>,
    /// The name its certificate has to carry, such as freya.local.
    #[arg(long)]
    name: String,
    #[arg(long)]
    export: String,
    /// Only see whether the export can be mounted.
    #[arg(long)]
    check: bool,
    #[arg(required_unless_present = "check")]
    mountpoint: Option<PathBuf>,
}

fn tls(dir: &Path) -> Result<rustls::ClientConfig, String> {
    let at = |name: &str| dir.join(name);
    let certificates = |path: PathBuf| -> Result<Vec<CertificateDer<'static>>, String> {
        CertificateDer::pem_file_iter(&path)
            .and_then(Iterator::collect)
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let mut roots = rustls::RootCertStore::empty();
    for ca in certificates(at("ca.pem"))? {
        roots.add(ca).map_err(|e| format!("ca.pem: {e}"))?;
    }
    let key = PrivateKeyDer::from_pem_file(at("client.key"))
        .map_err(|e| format!("{}: {e}", at("client.key").display()))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_client_auth_cert(certificates(at("client.pem"))?, key)
        .map_err(|e| format!("client.pem: {e}"))
}

async fn run(args: Args) -> Result<(), String> {
    let target = Arc::new(Target {
        addresses: args.address,
        name: ServerName::try_from(args.name.clone()).map_err(|e| e.to_string())?,
        export: args.export.clone(),
        tls: Arc::new(tls(&args.certificates)?),
    });
    let demand = Link::new(target.clone());
    let root = demand.root().await?;
    let Some(mountpoint) = args.mountpoint.filter(|_| !args.check) else {
        return Ok(());
    };
    let files = fs::Fs::new(
        tokio::runtime::Handle::current(),
        demand,
        Link::new(target),
        root,
    );

    let mut options = Config::default();
    options.mount_options = vec![
        MountOption::RO,
        MountOption::NoSuid,
        MountOption::NoDev,
        MountOption::NoExec,
        MountOption::NoAtime,
        MountOption::Subtype("xsfs".into()),
        MountOption::FSName(format!("{}:/{}", args.name, args.export)),
    ];
    let at = mountpoint.clone();
    let mut session = tokio::task::spawn_blocking(move || Session::new(files, &at, &options))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("mounting {}: {e}", mountpoint.display()))?;
    let mut unmounter = session.unmount_callable();
    let mut serving = tokio::task::spawn_blocking(move || session.run());
    println!("ready");

    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    let mut stdin = tokio::io::stdin();
    let mut ignored = [0u8; 64];
    loop {
        tokio::select! {
            ended = &mut serving => {
                // Unmounted by somebody else.
                return ended.map_err(|e| e.to_string())?.map_err(|e| e.to_string());
            }
            _ = term.recv() => break,
            _ = int.recv() => break,
            read = stdin.read(&mut ignored) => if !matches!(read, Ok(1..)) { break },
        }
    }
    tokio::task::spawn_blocking(move || unmounter.unmount())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("unmounting: {e}"))?;
    // A file still open keeps a detached mount busy; it ends with this program.
    let _ = tokio::time::timeout(Duration::from_secs(2), serving).await;
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("rpimc-xsfs: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(args));
    // A read of stdin cannot be cancelled, so do not wait for it.
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rpimc-xsfs: {e}");
            ExitCode::FAILURE
        }
    }
}

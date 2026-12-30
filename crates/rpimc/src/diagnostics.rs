use std::time::Duration;

use anyhow::Result;
use rpimc_display::DisplayMode;
use rpimc_library::Library;
use rpimc_server::RecentErrors;
use tokio::process::Command;
use tracing::{Event, Level, Subscriber, field};
use tracing_subscriber::layer::{Context, Layer};

use crate::config::Config;

pub struct RecentLayer(pub RecentErrors);

impl<S: Subscriber> Layer<S> for RecentLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        if !matches!(*event.metadata().level(), Level::WARN | Level::ERROR) {
            return;
        }
        let mut fields = ErrorFields::default();
        event.record(&mut fields);
        if let Some(message) = fields.message {
            let details = fields
                .reason
                .map(|reason| format!(" · {reason}"))
                .unwrap_or_default();
            self.0
                .push(format!("{message}{details}").chars().take(600).collect());
        }
    }
}

#[derive(Default)]
struct ErrorFields {
    message: Option<String>,
    reason: Option<String>,
}

impl field::Visit for ErrorFields {
    fn record_debug(&mut self, field: &field::Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.message = Some(format!("{value:?}")),
            "error" => self.reason = Some(format!("{value:?}")),
            _ => {}
        }
    }
}

pub async fn report(config: &Config) -> Result<()> {
    println!("rpimc {}", env!("CARGO_PKG_VERSION"));
    let (mpv, ffprobe, cage, chromium) = tokio::join!(
        command(&config.player.mpv, &["--version"], None),
        command(&config.player.ffprobe, &["-version"], None),
        command(&config.display.cage.cage, &["-v"], None),
        command(&config.display.cage.chromium, &["--version"], None),
    );
    for (name, version) in [
        ("mpv", mpv),
        ("ffprobe", ffprobe),
        ("cage", cage),
        ("chromium", chromium),
    ] {
        println!("{name} {}", version.lines().next().unwrap_or("unavailable"));
    }
    if let Some(hdr) = &config.player.hdr {
        let version = command(&hdr.mpv, &["--version"], None).await;
        println!(
            "HDR player {}",
            version.lines().next().unwrap_or("unavailable")
        );
    }
    println!("Display {:?}", config.display.mode);
    if config.display.mode == DisplayMode::Cage {
        let state = command("wlr-randr", &[], Some(&config.player.wayland_display)).await;
        println!("{state}");
    }
    println!("Mounts");
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")
        .map(|data| {
            data.lines()
                .filter(|line| {
                    line.contains(" - nfs")
                        || line.contains(" - cifs ")
                        || line.contains(" - smb3 ")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if !mounts.is_empty() {
        println!("{mounts}");
    }
    for source in &config.library.sources {
        println!(
            "{} {} {}",
            source.kind.as_str(),
            source.name,
            source.path.display()
        );
    }
    println!("Scrape queue");
    match Library::scrape_queue_report(&config.library.db_path()) {
        Ok(rows) if rows.is_empty() => println!("Empty"),
        Ok(rows) => {
            for row in rows {
                println!("{row}");
            }
        }
        Err(error) => println!("Unavailable ({error})"),
    }
    Ok(())
}

async fn command(program: &str, args: &[&str], wayland: Option<&str>) -> String {
    let mut command = Command::new(program);
    command.args(args).kill_on_drop(true);
    if let Some(socket) = wayland {
        command.env("WAYLAND_DISPLAY", socket);
    }
    match tokio::time::timeout(Duration::from_secs(3), command.output()).await {
        Ok(Ok(out)) => {
            let bytes = if out.stdout.is_empty() {
                &out.stderr
            } else {
                &out.stdout
            };
            String::from_utf8_lossy(bytes).trim().to_owned()
        }
        Ok(Err(error)) => format!("unavailable ({error})"),
        Err(_) => "timed out".into(),
    }
}

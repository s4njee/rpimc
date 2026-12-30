//! Keys during the HDR handoff (plan.md P3.6). cage is down then, so nothing
//! passes the remote's keys to mpv: read them from the kernel's input devices
//! and press them in mpv over its IPC, where the same key map applies.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use evdev::{Device, EventType, KeyCode};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Bluetooth remotes sleep and come back as new devices.
const RESCAN: Duration = Duration::from_secs(2);

/// mpv key names, as they are pressed on any keyboard or remote. Reading
/// stops, and the devices are let go, when the receiver is dropped. The user
/// must be in the `input` group (packaging/pi/install.sh).
pub fn listen() -> mpsc::Receiver<&'static str> {
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        let (gone_tx, mut gone) = mpsc::channel::<PathBuf>(16);
        // Devices being read, or not worth another look.
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut warned = false;
        loop {
            let paths = input_devices();
            seen.retain(|p| paths.contains(p));
            for path in paths {
                if seen.contains(&path) {
                    continue;
                }
                match Device::open(&path) {
                    Ok(device) => {
                        seen.insert(path.clone());
                        if is_remote(&device) {
                            tokio::spawn(read(device, path, tx.clone(), gone_tx.clone()));
                        }
                    }
                    // A new device's permissions arrive a moment after it.
                    Err(e) if !warned => {
                        warned = true;
                        warn!(path = %path.display(), error = %e, "cannot read an input device; its keys won't work during HDR films");
                    }
                    Err(_) => {}
                }
            }
            tokio::select! {
                () = tx.closed() => return,
                Some(path) = gone.recv() => { seen.remove(&path); }
                () = tokio::time::sleep(RESCAN) => {}
            }
        }
    });
    rx
}

fn input_devices() -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .map(|e| e.path())
        .collect()
}

/// Has a key a viewer would press; leaves out mice and power buttons.
fn is_remote(device: &Device) -> bool {
    device
        .supported_keys()
        .is_some_and(|keys| keys.iter().any(|k| mpv_key(k).is_some()))
}

async fn read(
    mut device: Device,
    path: PathBuf,
    tx: mpsc::Sender<&'static str>,
    gone: mpsc::Sender<PathBuf>,
) {
    let name = device.name().unwrap_or("unnamed").to_owned();
    // Else the keys also type at the console's login prompt behind the film.
    if let Err(e) = device.grab() {
        warn!(%name, error = %e, "cannot grab an input device");
    }
    match device.into_event_stream() {
        Ok(mut events) => {
            info!(%name, "reading keys");
            // A key still held from the menus must not repeat into the film.
            let mut pressed = HashSet::new();
            loop {
                let event = tokio::select! {
                    () = tx.closed() => return,
                    event = events.next_event() => event,
                };
                let Ok(event) = event else { break };
                if event.event_type() != EventType::KEY {
                    continue;
                }
                let key = KeyCode::new(event.code());
                let send = match event.value() {
                    1 => {
                        pressed.insert(key);
                        true
                    }
                    2 => pressed.contains(&key) && repeats(key),
                    _ => {
                        pressed.remove(&key);
                        false
                    }
                };
                if let (true, Some(name)) = (send, mpv_key(key))
                    && tx.send(name).await.is_err()
                {
                    return;
                }
            }
        }
        Err(e) => warn!(%name, error = %e, "cannot read an input device"),
    }
    let _ = gone.send(path).await;
}

/// Held arrows keep seeking and held volume keeps going; a held Enter must
/// not flicker between play and pause.
fn repeats(key: KeyCode) -> bool {
    matches!(
        mpv_key(key),
        Some("LEFT" | "RIGHT" | "UP" | "DOWN" | "VOLUME_UP" | "VOLUME_DOWN")
    )
}

fn mpv_key(key: KeyCode) -> Option<&'static str> {
    Some(match key {
        KeyCode::KEY_ENTER | KeyCode::KEY_KPENTER | KeyCode::KEY_OK | KeyCode::KEY_SELECT => {
            "ENTER"
        }
        KeyCode::KEY_ESC | KeyCode::KEY_BACK | KeyCode::KEY_EXIT => "ESC",
        KeyCode::KEY_BACKSPACE => "BS",
        KeyCode::KEY_SPACE => "SPACE",
        KeyCode::KEY_LEFT => "LEFT",
        KeyCode::KEY_RIGHT => "RIGHT",
        KeyCode::KEY_UP => "UP",
        KeyCode::KEY_DOWN => "DOWN",
        KeyCode::KEY_PLAYPAUSE => "PLAYPAUSE",
        KeyCode::KEY_PLAY | KeyCode::KEY_PLAYCD => "PLAY",
        KeyCode::KEY_PAUSE | KeyCode::KEY_PAUSECD => "PAUSE",
        KeyCode::KEY_STOP | KeyCode::KEY_STOPCD => "STOP",
        KeyCode::KEY_FASTFORWARD => "FORWARD",
        KeyCode::KEY_REWIND => "REWIND",
        KeyCode::KEY_VOLUMEUP => "VOLUME_UP",
        KeyCode::KEY_VOLUMEDOWN => "VOLUME_DOWN",
        KeyCode::KEY_MUTE => "MUTE",
        KeyCode::KEY_A => "a",
        KeyCode::KEY_I => "i",
        KeyCode::KEY_S => "s",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_ok_and_back_work_like_a_keyboards() {
        assert_eq!(mpv_key(KeyCode::KEY_OK), mpv_key(KeyCode::KEY_ENTER));
        assert_eq!(mpv_key(KeyCode::KEY_BACK), mpv_key(KeyCode::KEY_ESC));
        assert_eq!(mpv_key(KeyCode::KEY_POWER), None);
        assert_eq!(mpv_key(KeyCode::BTN_LEFT), None);
    }

    #[test]
    fn only_seeking_and_volume_repeat() {
        assert!(repeats(KeyCode::KEY_RIGHT));
        assert!(!repeats(KeyCode::KEY_ENTER));
    }
}

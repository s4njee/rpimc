//! Route Pi remotes and controllers to either the kiosk or the active player.
//! Keyboards use Wayland until mpv takes over KMS.

use std::collections::{HashMap, HashSet};
use std::sync::Weak;
use std::time::Duration;

use evdev::{
    AbsoluteAxisCode as Axis, AttributeSetRef, BusType, Device, EventSummary, KeyCode as Key,
};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::{Inner, RemoteAction};

const DIRECTIONS: [&str; 4] = ["UP", "DOWN", "LEFT", "RIGHT"];
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_INTERVAL: Duration = Duration::from_millis(110);

/// Who has the gamepads: a program opens them itself while it runs, which an
/// exclusive grab here would prevent.
pub(crate) struct Pads {
    pub wanted: watch::Sender<bool>,
    /// Follows `wanted` once the grabs are released or allowed again.
    pub lent: watch::Sender<bool>,
}

impl Default for Pads {
    fn default() -> Self {
        Self {
            wanted: watch::Sender::new(false),
            lent: watch::Sender::new(false),
        }
    }
}

const LEAVE_POLL: Duration = Duration::from_millis(250);
/// Held this long, so a game's own use of these buttons does not leave it.
const LEAVE_POLLS: u32 = 8;

/// Waits until somebody holds the leave buttons for two seconds. Reads the
/// key state without a grab, so the program sees every press as well.
pub(crate) async fn leave_held(enabled: bool) {
    if !enabled {
        return std::future::pending().await;
    }
    let mut devices = Vec::new();
    let mut held = 0;
    let mut poll = tokio::time::interval(LEAVE_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    for tick in 0_u32.. {
        poll.tick().await;
        // Look for new devices as often as the monitor does, but not in the
        // middle of a press: replacing the list is harmless, opening is slow.
        if held == 0 && tick.is_multiple_of(LEAVE_POLLS) {
            devices = evdev::enumerate()
                .map(|(_, device)| device)
                .filter(|device| device.supported_keys().is_some_and(leaves))
                .collect();
        }
        let pressed = devices
            .iter()
            .any(|device: &Device| device.get_key_state().is_ok_and(|keys| leaves(&keys)));
        held = if pressed { held + 1 } else { 0 };
        if held >= LEAVE_POLLS {
            info!("leave buttons held");
            return;
        }
    }
}

/// Select + Start on a gamepad, Ctrl+Alt+Shift+Q on a keyboard.
fn leaves(keys: &AttributeSetRef<Key>) -> bool {
    let either = |left, right| keys.contains(left) || keys.contains(right);
    (keys.contains(Key::BTN_SELECT) && keys.contains(Key::BTN_START))
        || (keys.contains(Key::KEY_Q)
            && either(Key::KEY_LEFTCTRL, Key::KEY_RIGHTCTRL)
            && either(Key::KEY_LEFTALT, Key::KEY_RIGHTALT)
            && either(Key::KEY_LEFTSHIFT, Key::KEY_RIGHTSHIFT))
}

pub(crate) async fn monitor(player: Weak<Inner>) {
    let Some((mut wanted, lent)) = player
        .upgrade()
        .map(|player| (player.pads.wanted.subscribe(), player.pads.lent.clone()))
    else {
        return;
    };
    let mut lending = false;
    let mut readers = JoinSet::new();
    // Each device being read, and the handle that ends its reader.
    let mut active = HashMap::new();
    let mut reported = HashSet::new();
    let mut scan = tokio::time::interval(Duration::from_secs(2));
    scan.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Ok(()) = wanted.changed() => {
                lending = *wanted.borrow_and_update();
                if lending {
                    let pads: Vec<_> = active.extract_if(|_, (pad, _)| *pad).collect();
                    for (_, (_, reader)) in &pads {
                        let reader: &AbortHandle = reader;
                        reader.abort();
                    }
                    // The grab ends when the reader drops its device.
                    while !pads.iter().all(|(_, (_, reader))| reader.is_finished()) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                } else {
                    scan.reset_immediately();
                }
                lent.send_replace(lending);
            }
            _ = scan.tick() => {
                if player.strong_count() == 0 {
                    return;
                }
                let mut present = HashSet::new();
                for (path, mut device) in evdev::enumerate().filter(|(_, device)| is_remote(device)) {
                    present.insert(path.clone());
                    let pad = !is_cec(&device);
                    if active.contains_key(&path) || (pad && lending) {
                        continue;
                    }
                    // Prevent the same press from also reaching libinput or
                    // an SDL gamepad handler while cage and mpv are running.
                    if let Err(error) = device.grab() {
                        if reported.insert(path.clone()) {
                            warn!(%error, device = %path.display(), "cannot take control of remote");
                        }
                        continue;
                    }
                    info!(device = %path.display(), name = device.name(), "remote connected");
                    let player = player.clone();
                    let reader = readers.spawn({
                        let path = path.clone();
                        async move {
                            read_device(device, |key| {
                                let Some(player) = player.upgrade() else { return false };
                                dispatch(&player, key);
                                true
                            }).await;
                            path
                        }
                    });
                    active.insert(path, (pad, reader));
                }
                reported.retain(|path| present.contains(path));
            }
            Some(result) = readers.join_next(), if !readers.is_empty() => {
                if let Ok(path) = result {
                    active.remove(&path);
                }
            }
        }
    }
}

fn is_cec(device: &Device) -> bool {
    device.input_id().bus_type() == BusType::BUS_CEC
}

fn is_remote(device: &Device) -> bool {
    is_cec(device)
        || device
            .supported_keys()
            .is_some_and(|keys| keys.contains(Key::BTN_SOUTH) || keys.contains(Key::BTN_DPAD_UP))
        || device
            .supported_absolute_axes()
            .is_some_and(|axes| axes.contains(Axis::ABS_HAT0X))
}

fn dispatch(player: &Inner, key: &'static str) {
    let playback = player.playback.lock().unwrap_or_else(|e| e.into_inner());
    if playback.restarting {
        return;
    }
    if playback.stop.is_some() {
        if let Some(tx) = &*player.remote.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = tx.try_send(key);
        }
        return;
    }
    let action = match key {
        "UP" => RemoteAction::Up,
        "DOWN" => RemoteAction::Down,
        "LEFT" => RemoteAction::Left,
        "RIGHT" => RemoteAction::Right,
        "ENTER" => RemoteAction::Select,
        "ESC" | "BS" => RemoteAction::Back,
        _ => return,
    };
    let _ = player.navigation.send(action);
}

pub(crate) fn listen_keyboard(sender: mpsc::Sender<&'static str>) -> JoinSet<()> {
    let mut readers = JoinSet::new();
    for (_, device) in evdev::enumerate().filter(|(_, device)| !is_remote(device)) {
        if !device.supported_keys().is_some_and(|keys| {
            [Key::KEY_ENTER, Key::KEY_OK, Key::KEY_UP, Key::KEY_PLAYPAUSE]
                .iter()
                .any(|key| keys.contains(*key))
        }) {
            continue;
        }
        let sender = sender.clone();
        readers.spawn(async move {
            read_device(device, |key| {
                let _ = sender.try_send(key);
                !sender.is_closed()
            })
            .await;
        });
    }
    readers
}

#[derive(Default)]
struct HeldDirections {
    buttons: u8,
    hat: u8,
    repeat_at: [Option<Instant>; 4],
}

impl HeldDirections {
    fn update(&mut self, index: usize) -> bool {
        if (self.buttons | self.hat) & (1 << index) == 0 {
            self.repeat_at[index] = None;
        } else if self.repeat_at[index].is_none() {
            self.repeat_at[index] = Some(Instant::now() + REPEAT_DELAY);
            return true;
        }
        false
    }
}

async fn read_device(device: Device, mut send: impl FnMut(&'static str) -> bool) {
    let Ok(mut reader) = device.into_event_stream() else {
        return;
    };
    let mut held = HeldDirections::default();
    loop {
        let deadline = held.repeat_at.iter().flatten().copied().min();
        let event = tokio::select! {
            event = reader.next_event() => match event {
                Ok(event) => event,
                Err(_) => return,
            },
            () = wait_repeat(deadline) => {
                let now = Instant::now();
                for (key, at) in DIRECTIONS.into_iter().zip(&mut held.repeat_at) {
                    if at.is_some_and(|at| at <= now) {
                        if !send(key) { return }
                        *at = Some(now + REPEAT_INTERVAL);
                    }
                }
                continue;
            }
        };
        match event.destructure() {
            EventSummary::Key(_, code, value @ (0 | 1)) => {
                let Some(key) = key_name(code) else { continue };
                if let Some(index) = DIRECTIONS.iter().position(|&direction| direction == key) {
                    let bit = 1 << index;
                    held.buttons = if value == 1 {
                        held.buttons | bit
                    } else {
                        held.buttons & !bit
                    };
                } else if value == 1 && !send(key) {
                    return;
                }
            }
            EventSummary::AbsoluteAxis(_, axis @ (Axis::ABS_HAT0X | Axis::ABS_HAT0Y), value) => {
                let negative = if axis == Axis::ABS_HAT0Y { 1 } else { 4 };
                let positive = negative << 1;
                held.hat &= !(negative | positive);
                held.hat |= if value < 0 {
                    negative
                } else if value > 0 {
                    positive
                } else {
                    0
                };
            }
            _ => continue,
        }
        for (index, key) in DIRECTIONS.into_iter().enumerate() {
            if held.update(index) && !send(key) {
                return;
            }
        }
    }
}

async fn wait_repeat(deadline: Option<Instant>) {
    if let Some(at) = deadline {
        tokio::time::sleep_until(at).await;
    } else {
        std::future::pending().await
    }
}

fn key_name(code: Key) -> Option<&'static str> {
    Some(match code {
        Key::KEY_OK | Key::KEY_SELECT | Key::KEY_ENTER | Key::KEY_KPENTER | Key::BTN_SOUTH => {
            "ENTER"
        }
        Key::KEY_ESC | Key::KEY_BACK | Key::KEY_EXIT | Key::BTN_EAST | Key::BTN_SELECT => "ESC",
        Key::KEY_SPACE => "SPACE",
        Key::KEY_BACKSPACE => "BS",
        Key::KEY_UP | Key::BTN_DPAD_UP => "UP",
        Key::KEY_DOWN | Key::BTN_DPAD_DOWN => "DOWN",
        Key::KEY_LEFT | Key::BTN_DPAD_LEFT => "LEFT",
        Key::KEY_RIGHT | Key::BTN_DPAD_RIGHT => "RIGHT",
        Key::KEY_PLAYPAUSE => "PLAYPAUSE",
        Key::KEY_PLAY => "PLAY",
        Key::KEY_PAUSE => "PAUSE",
        Key::KEY_STOP | Key::KEY_STOPCD => "STOP",
        Key::KEY_NEXT | Key::KEY_NEXTSONG | Key::BTN_TR => "NEXT",
        Key::KEY_PREVIOUS | Key::KEY_PREVIOUSSONG | Key::BTN_TL => "PREV",
        Key::KEY_A | Key::KEY_AUDIO | Key::BTN_WEST => "a",
        Key::KEY_S | Key::KEY_SUBTITLE | Key::BTN_NORTH => "s",
        Key::KEY_LEFTBRACE => "[",
        Key::KEY_RIGHTBRACE => "]",
        Key::KEY_C => "c",
        Key::KEY_I => "i",
        Key::KEY_MENU | Key::BTN_START => "MENU",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use evdev::AttributeSet;

    use super::*;

    #[test]
    fn keyboard_cec_and_gamepad_share_select_and_back() {
        for (ok, back) in [
            (Key::KEY_ENTER, Key::KEY_ESC),
            (Key::KEY_OK, Key::KEY_BACK),
            (Key::BTN_SOUTH, Key::BTN_EAST),
        ] {
            assert_eq!(key_name(ok), Some("ENTER"));
            assert_eq!(key_name(back), Some("ESC"));
        }
    }

    #[test]
    fn leaving_takes_the_whole_combination() {
        let held = |keys: &[Key]| leaves(&keys.iter().copied().collect::<AttributeSet<Key>>());
        assert!(held(&[Key::BTN_SELECT, Key::BTN_START]));
        assert!(!held(&[Key::BTN_START, Key::BTN_SOUTH]));
        let combo = [Key::KEY_RIGHTCTRL, Key::KEY_LEFTALT, Key::KEY_LEFTSHIFT];
        assert!(!held(&combo));
        assert!(held(&[&combo[..], &[Key::KEY_Q]].concat()));
    }

    #[test]
    fn a_hat_and_button_reporting_the_same_direction_start_one_repeat() {
        let mut held = HeldDirections {
            buttons: 1,
            ..Default::default()
        };
        assert!(held.update(0));
        let first_at = held.repeat_at[0];
        assert!(first_at.is_some());
        held.hat = 1;
        assert!(!held.update(0));
        held.buttons = 0;
        assert!(!held.update(0));
        assert_eq!(held.repeat_at[0], first_at);
        held.hat = 0;
        assert!(!held.update(0));
        assert_eq!(held.repeat_at[0], None);
        held.buttons = 1;
        assert!(held.update(0));
    }
}

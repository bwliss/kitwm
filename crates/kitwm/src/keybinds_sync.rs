// SPDX-License-Identifier: MPL-2.0
//! Zero-IPC user keybind loading and background media/brightness dispatch.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use smithay::input::keyboard::Keysym;

use crate::settings::BindingConfig;
use crate::state::Kitwm;

/// Default path for user-managed keybinds written by Configure System.
pub fn user_keybinds_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/bwliss/keybinds.json"))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserKeybindsFile {
    pub version: u32,
    pub binds: Vec<UserKeybindEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserKeybindEntry {
    pub id: String,
    pub label: String,
    pub category: String,
    pub mods: Vec<String>,
    pub key: String,
    pub action: String,
    pub args: Vec<String>,
    pub enabled: bool,
    pub release: bool,
    pub mode: Option<String>,
}

/// Reads `~/.config/bwliss/keybinds.json` and layers its bindings onto `base`.
/// Returns `(press_bindings, release_overrides)`.
pub fn merge_user_keybinds(
    base: &[BindingConfig],
    base_bindrs: &[BindingConfig],
    path: Option<&Path>,
) -> (Vec<BindingConfig>, Vec<BindingConfig>) {
    let mut press = base.to_vec();
    let mut release = base_bindrs.to_vec();
    let Some(path) = path else {
        return (press, release);
    };
    let Ok(bytes) = std::fs::read(path) else {
        return (press, release);
    };
    let Ok(file) = serde_json::from_slice::<UserKeybindsFile>(&bytes) else {
        tracing::warn!(file = %path.display(), "ignoring invalid bwliss keybinds.json");
        return (press, release);
    };
    for entry in file.binds {
        if entry.key.trim().is_empty() {
            continue;
        }
        let cfg = BindingConfig {
            mods: entry.mods,
            key: entry.key,
            action: if entry.enabled {
                entry.action
            } else {
                "__bwliss_disabled".to_owned()
            },
            args: entry
                .args
                .into_iter()
                .map(serde_json::Value::String)
                .collect(),
            mode: entry.mode,
        };
        if entry.release {
            release.push(cfg);
        } else {
            press.push(cfg);
        }
    }
    (press, release)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaAction {
    VolumeDelta(i8),
    VolumeMuteToggle,
    MicMuteToggle,
    BrightnessDelta(i8),
}

fn parse_percent_step(token: &str) -> Option<i8> {
    let t = token.trim();
    if let Some(num) = t.strip_suffix("%+") {
        let v = num.parse::<i32>().ok()?;
        Some(v.clamp(1, 50) as i8)
    } else if let Some(num) = t.strip_suffix("%-") {
        let v = num.parse::<i32>().ok()?;
        Some(-(v.clamp(1, 50) as i8))
    } else {
        None
    }
}

fn classify_media_action(action: &str, args: &[String]) -> Option<MediaAction> {
    match action {
        "volume_up" => {
            let step = args
                .first()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(5)
                .clamp(1, 50) as i8;
            return Some(MediaAction::VolumeDelta(step));
        }
        "volume_down" => {
            let step = args
                .first()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(5)
                .clamp(1, 50) as i8;
            return Some(MediaAction::VolumeDelta(-step));
        }
        "volume_mute" => return Some(MediaAction::VolumeMuteToggle),
        "mic_mute" => return Some(MediaAction::MicMuteToggle),
        "brightness_up" => {
            let step = args
                .first()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(5)
                .clamp(1, 50) as i8;
            return Some(MediaAction::BrightnessDelta(step));
        }
        "brightness_down" => {
            let step = args
                .first()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(5)
                .clamp(1, 50) as i8;
            return Some(MediaAction::BrightnessDelta(-step));
        }
        "spawn" | "spawn_shell" => {}
        _ => return None,
    }
    let joined = args.join(" ");
    let parts: Vec<&str> = joined.split_whitespace().collect();
    if parts.first().copied() == Some("wpctl") {
        if parts.contains(&"set-volume") && parts.contains(&"@DEFAULT_AUDIO_SINK@") {
            for part in &parts {
                if let Some(delta) = parse_percent_step(part) {
                    return Some(MediaAction::VolumeDelta(delta));
                }
            }
        }
        if parts.contains(&"set-mute") && parts.contains(&"toggle") {
            if parts.contains(&"@DEFAULT_AUDIO_SINK@") {
                return Some(MediaAction::VolumeMuteToggle);
            }
            if parts.contains(&"@DEFAULT_AUDIO_SOURCE@") {
                return Some(MediaAction::MicMuteToggle);
            }
        }
    }
    if parts.first().copied() == Some("brightnessctl") && parts.contains(&"set") {
        for part in &parts {
            if let Some(delta) = parse_percent_step(part) {
                return Some(MediaAction::BrightnessDelta(delta));
            }
        }
    }
    None
}

/// Returns true for bindings that should repeat cleanly when held down.
pub fn is_repeatable_binding(action: &str, args: &[String], sym: Keysym) -> bool {
    if matches!(
        classify_media_action(action, args),
        Some(MediaAction::VolumeDelta(_) | MediaAction::BrightnessDelta(_))
    ) {
        return true;
    }
    matches!(
        sym.raw(),
        0x1008_ff02 // XF86MonBrightnessUp
            | 0x1008_ff03 // XF86MonBrightnessDown
            | 0x1008_ff13 // XF86AudioRaiseVolume
            | 0x1008_ff11 // XF86AudioLowerVolume
    )
}

#[derive(Default)]
struct MediaQueue {
    vol_delta: AtomicI32,
    bright_delta: AtomicI32,
    vol_seq: std::sync::atomic::AtomicU64,
    bright_seq: std::sync::atomic::AtomicU64,
    sink_mute_toggles: AtomicU32,
    mic_mute_toggles: AtomicU32,
    vol_running: AtomicBool,
    bright_running: AtomicBool,
}

static MEDIA_QUEUE: MediaQueue = MediaQueue {
    vol_delta: AtomicI32::new(0),
    bright_delta: AtomicI32::new(0),
    vol_seq: std::sync::atomic::AtomicU64::new(0),
    bright_seq: std::sync::atomic::AtomicU64::new(0),
    sink_mute_toggles: AtomicU32::new(0),
    mic_mute_toggles: AtomicU32::new(0),
    vol_running: AtomicBool::new(false),
    bright_running: AtomicBool::new(false),
};

struct HeldMediaRepeat {
    raw_sym: u32,
    action: String,
    args: Vec<String>,
    started_at: std::time::Instant,
    last_fire_at: std::time::Instant,
}

static HELD_MEDIA_REPEAT: Mutex<Option<HeldMediaRepeat>> = Mutex::new(None);

/// Starts (or refreshes) compositor-side auto-repeat for held media keys.
/// Some laptop ECs emit only a single Pressed event for volume keys (`fn+f2`/`fn+f3`).
pub fn note_media_key_pressed(raw_sym: u32, action: &str, args: &[String], is_repeat: bool) {
    if !matches!(
        classify_media_action(action, args),
        Some(MediaAction::VolumeDelta(_) | MediaAction::BrightnessDelta(_))
    ) {
        return;
    }
    let now = std::time::Instant::now();
    if let Ok(mut guard) = HELD_MEDIA_REPEAT.lock() {
        if is_repeat {
            if let Some(held) = guard.as_mut() {
                if held.raw_sym == raw_sym {
                    held.last_fire_at = now;
                }
            }
            return;
        }
        *guard = Some(HeldMediaRepeat {
            raw_sym,
            action: action.to_owned(),
            args: args.to_vec(),
            started_at: now,
            last_fire_at: now,
        });
    }
}

pub fn note_media_key_released(raw_sym: u32) {
    if let Ok(mut guard) = HELD_MEDIA_REPEAT.lock() {
        if guard.as_ref().is_some_and(|held| held.raw_sym == raw_sym) {
            *guard = None;
        }
    }
}

pub fn media_repeat_active() -> bool {
    HELD_MEDIA_REPEAT
        .lock()
        .is_ok_and(|guard| guard.is_some())
}

/// Fires held volume/brightness key repeats after a 350ms initial delay.
pub fn poll_media_repeat(state: &mut Kitwm) {
    const INITIAL_DELAY: std::time::Duration = std::time::Duration::from_millis(350);
    const REPEAT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(65);
    let fire = {
        let now = std::time::Instant::now();
        let Ok(mut guard) = HELD_MEDIA_REPEAT.lock() else {
            return;
        };
        let Some(held) = guard.as_mut() else {
            return;
        };
        if now.saturating_duration_since(held.started_at) < INITIAL_DELAY
            || now.saturating_duration_since(held.last_fire_at) < REPEAT_INTERVAL
        {
            return;
        }
        held.last_fire_at = now;
        (held.action.clone(), held.args.clone())
    };
    let _ = try_dispatch_media_key(state, &fire.0, &fire.1);
}

/// Handles brightness/volume/mute binds asynchronously without `sh -c` or
/// `LD_PRELOAD`, publishing instant optimistic OSD events via `libatomical`.
pub fn try_dispatch_media_key(state: &mut Kitwm, action: &str, args: &[String]) -> bool {
    let Some(media) = classify_media_action(action, args) else {
        return false;
    };
    if let Some(atomical) = state.atomical.as_ref() {
        if let Ok(mut writer) = atomical.lock() {
            match media {
                MediaAction::VolumeDelta(delta) => {
                    writer.push_osd_event(atomical::osd_event_kind::VOLUME_DELTA, delta, 0, 0);
                }
                MediaAction::VolumeMuteToggle => {
                    writer.push_osd_event(atomical::osd_event_kind::VOLUME_MUTE_TOGGLE, 0, 0, 0);
                }
                MediaAction::MicMuteToggle => {
                    writer.push_osd_event(atomical::osd_event_kind::MIC_MUTE_TOGGLE, 0, 0, 0);
                }
                MediaAction::BrightnessDelta(delta) => {
                    writer.push_osd_event(atomical::osd_event_kind::BRIGHTNESS_DELTA, delta, 0, 0);
                }
            }
        }
    }
    let atomical_arc = state.atomical.clone();
    match media {
        MediaAction::VolumeDelta(delta) => {
            MEDIA_QUEUE.vol_seq.fetch_add(1, Ordering::AcqRel);
            MEDIA_QUEUE
                .vol_delta
                .fetch_add(i32::from(delta), Ordering::AcqRel);
            spawn_audio_worker(state, atomical_arc);
        }
        MediaAction::VolumeMuteToggle => {
            MEDIA_QUEUE
                .sink_mute_toggles
                .fetch_add(1, Ordering::AcqRel);
            spawn_audio_worker(state, atomical_arc);
        }
        MediaAction::MicMuteToggle => {
            MEDIA_QUEUE.mic_mute_toggles.fetch_add(1, Ordering::AcqRel);
            spawn_audio_worker(state, atomical_arc);
        }
        MediaAction::BrightnessDelta(delta) => {
            MEDIA_QUEUE.bright_seq.fetch_add(1, Ordering::AcqRel);
            MEDIA_QUEUE
                .bright_delta
                .fetch_add(i32::from(delta), Ordering::AcqRel);
            spawn_brightness_worker(state, atomical_arc);
        }
    }
    true
}

fn spawn_audio_worker(
    state: &Kitwm,
    atomical: Option<Arc<Mutex<atomical::SharedStateWriter>>>,
) {
    if MEDIA_QUEUE
        .vol_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    state.workers.submit_urgent(move || {
        loop {
            let seq = MEDIA_QUEUE.vol_seq.load(Ordering::Acquire);
            let delta = MEDIA_QUEUE.vol_delta.swap(0, Ordering::AcqRel);
            let sink_toggles = MEDIA_QUEUE.sink_mute_toggles.swap(0, Ordering::AcqRel);
            let mic_toggles = MEDIA_QUEUE.mic_mute_toggles.swap(0, Ordering::AcqRel);
            if delta == 0 && sink_toggles == 0 && mic_toggles == 0 {
                MEDIA_QUEUE.vol_running.store(false, Ordering::Release);
                let recheck = MEDIA_QUEUE.vol_delta.load(Ordering::Acquire) != 0
                    || MEDIA_QUEUE.sink_mute_toggles.load(Ordering::Acquire) != 0
                    || MEDIA_QUEUE.mic_mute_toggles.load(Ordering::Acquire) != 0;
                if recheck
                    && MEDIA_QUEUE
                        .vol_running
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    continue;
                }
                break;
            }
            if delta != 0 {
                if delta > 0 {
                    let _ = Command::new("wpctl")
                        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "0"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                let step = if delta > 0 {
                    format!("{}%+", delta.min(100))
                } else {
                    format!("{}%-", (-delta).min(100))
                };
                let _ = Command::new("wpctl")
                    .args(["set-volume", "-l", "1", "@DEFAULT_AUDIO_SINK@", &step])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            if sink_toggles % 2 == 1 {
                let _ = Command::new("wpctl")
                    .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            if mic_toggles % 2 == 1 {
                let _ = Command::new("wpctl")
                    .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                if let Some((_pct, muted)) = query_wpctl("@DEFAULT_AUDIO_SOURCE@") {
                    if let Some(writer_arc) = atomical.as_ref() {
                        if let Ok(mut writer) = writer_arc.lock() {
                            writer.push_osd_event(
                                atomical::osd_event_kind::MIC_SET_MUTE,
                                0,
                                0,
                                u8::from(muted),
                            );
                        }
                    }
                }
            }
            if delta != 0 || sink_toggles % 2 == 1 {
                if let Some((pct, muted)) = query_wpctl("@DEFAULT_AUDIO_SINK@") {
                    let pct_arg = format!("{pct}%");
                    let _ = Command::new("pactl")
                        .args(["set-sink-volume", "easyeffects_sink", &pct_arg])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                    let _ = Command::new("pactl")
                        .args([
                            "set-sink-mute",
                            "easyeffects_sink",
                            if muted { "1" } else { "0" },
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                    // Only push settled volume echo when no newer delta arrived
                    // mid-flight, preventing OSD oscillation during key-hold.
                    if MEDIA_QUEUE.vol_seq.load(Ordering::Acquire) == seq
                        && MEDIA_QUEUE.vol_delta.load(Ordering::Acquire) == 0
                    {
                        if let Some(writer_arc) = atomical.as_ref() {
                            if let Ok(mut writer) = writer_arc.lock() {
                                writer.push_osd_event(
                                    atomical::osd_event_kind::VOLUME_PERCENT,
                                    0,
                                    pct,
                                    u8::from(muted),
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}

fn spawn_brightness_worker(
    state: &Kitwm,
    atomical: Option<Arc<Mutex<atomical::SharedStateWriter>>>,
) {
    if MEDIA_QUEUE
        .bright_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    state.workers.submit_urgent(move || {
        loop {
            let seq = MEDIA_QUEUE.bright_seq.load(Ordering::Acquire);
            let delta = MEDIA_QUEUE.bright_delta.swap(0, Ordering::AcqRel);
            if delta == 0 {
                MEDIA_QUEUE.bright_running.store(false, Ordering::Release);
                if MEDIA_QUEUE.bright_delta.load(Ordering::Acquire) != 0
                    && MEDIA_QUEUE
                        .bright_running
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    continue;
                }
                break;
            }
            let step = if delta > 0 {
                format!("{}%+", delta.min(100))
            } else {
                format!("{}%-", (-delta).min(100))
            };
            let output = Command::new("brightnessctl")
                .args(["-m", "-n2", "set", &step])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            if let Ok(out) = output {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(pct) = parse_brightnessctl_percent(&text) {
                    // Only push settled brightness echo when no newer delta
                    // arrived mid-flight, preventing OSD oscillation on hold.
                    if MEDIA_QUEUE.bright_seq.load(Ordering::Acquire) == seq
                        && MEDIA_QUEUE.bright_delta.load(Ordering::Acquire) == 0
                    {
                        if let Some(writer_arc) = atomical.as_ref() {
                            if let Ok(mut writer) = writer_arc.lock() {
                                writer.push_osd_event(
                                    atomical::osd_event_kind::BRIGHTNESS_PERCENT,
                                    0,
                                    pct,
                                    0,
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}

fn query_wpctl(target: &str) -> Option<(u8, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", target])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let muted = text.contains("[MUTED]");
    let num = text
        .split_whitespace()
        .nth(1)?
        .parse::<f32>()
        .ok()?;
    Some(((num * 100.0).round().clamp(0.0, 100.0) as u8, muted))
}

fn parse_brightnessctl_percent(text: &str) -> Option<u8> {
    for field in text.trim().split(',') {
        if let Some(pct) = field.trim().strip_suffix('%') {
            if let Ok(val) = pct.parse::<f32>() {
                return Some(val.round().clamp(0.0, 100.0) as u8);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::input::keyboard::xkb;

    #[test]
    fn classifies_media_actions_and_legacy_commands() {
        assert_eq!(
            classify_media_action("volume_up", &["5".into()]),
            Some(MediaAction::VolumeDelta(5))
        );
        assert_eq!(
            classify_media_action("brightness_down", &["5".into()]),
            Some(MediaAction::BrightnessDelta(-5))
        );
        assert_eq!(
            classify_media_action(
                "spawn",
                &["wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ 5%+".into()]
            ),
            Some(MediaAction::VolumeDelta(5))
        );
        assert_eq!(
            classify_media_action(
                "spawn",
                &["brightnessctl -e4 -n2 set 5%-".into()]
            ),
            Some(MediaAction::BrightnessDelta(-5))
        );
        assert_eq!(
            classify_media_action("spawn", &["wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle".into()]),
            Some(MediaAction::VolumeMuteToggle)
        );
        assert_eq!(
            parse_brightnessctl_percent("intel_backlight,backlight,39600,120000,33%\n"),
            Some(33)
        );
        assert!(is_repeatable_binding(
            "",
            &[],
            xkb::keysym_from_name("XF86MonBrightnessUp", xkb::KEYSYM_CASE_INSENSITIVE)
        ));
        assert!(is_repeatable_binding(
            "",
            &[],
            xkb::keysym_from_name("XF86AudioLowerVolume", xkb::KEYSYM_CASE_INSENSITIVE)
        ));
    }
}

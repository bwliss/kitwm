use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent,
        GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend,
        InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, KeysymHandle, keysyms as xkb},
        pointer::{
            AxisFrame, ButtonEvent, CursorImageStatus, GrabStartData, MotionEvent,
            RelativeMotionEvent,
        },
    },
    wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint},
    backend::session::Session as _,
    utils::{Logical, Point, SERIAL_COUNTER},
};

use std::time::{Duration, Instant};

use crate::native_window::NativeMouseButton as MouseButton;

use crate::native_window::{
    ButtonEvent as InjectedButtonEvent, KeyEvent as InjectedKeyEvent,
    MotionEvent as InjectedMotionEvent, NativeInput, WheelEvent as InjectedWheelEvent,
};
use crate::state::Kitwm;

/// A compositor shortcut activated by a key press.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shortcut {
    Binding(String, Vec<String>),
    KbGrab,
    Quit,
    CloseWindow,
    SpawnTerminal,
    ToggleFloating,
    CycleLayout,
    Tag(u32),
    DismissError,
}

/// Pixel-relevant compositor state captured around a pointer-motion
/// event, to decide whether the motion must dirty the frame.
struct MotionSnapshot {
    pos: Point<f64, Logical>,
    focused: Option<smithay::desktop::Window>,
    hovered: Option<smithay::desktop::Window>,
    cursor: smithay::input::pointer::CursorImageStatus,
    fs_bar_near: bool,
}

/// VT number (1..12) for an F1..F12 press, checking both the
/// modified keysym and the raw level-0 keysyms.
fn vt_number(handle: &KeysymHandle<'_>) -> Option<i32> {
    let modified = handle.modified_sym().raw();
    if (xkb::KEY_F1..=xkb::KEY_F12).contains(&modified) {
        return Some((modified - xkb::KEY_F1 + 1) as i32);
    }
    handle
        .raw_syms()
        .into_iter()
        .find_map(|sym| {
            let raw = sym.raw();
            (xkb::KEY_F1..=xkb::KEY_F12)
                .contains(&raw)
                .then_some((raw - xkb::KEY_F1 + 1) as i32)
        })
}

/// logind Session.SwitchTo via busctl (libseat's logind backend
/// returns Ok without switching on some setups; this is direct).
fn logind_switch_vt(vt: i32) {
    let Ok(session_id) = std::env::var("XDG_SESSION_ID") else {
        atomical::log_warn_i!("kitwm: no XDG_SESSION_ID for logind VT switch");
        return;
    };
    let object = format!(
        "/org/freedesktop/login1/session/{}",
        session_id.replace('_', "_5f")
    );
    match std::process::Command::new("busctl")
        .args([
            "call",
            "org.freedesktop.login1",
            &object,
            "org.freedesktop.login1.Session",
            "SwitchTo",
            "u",
            &vt.to_string(),
        ])
        .status()
    {
        Ok(status) => atomical::log_prod!("kitwm: logind SwitchTo({vt}) busctl status={status}"),
        Err(err) => atomical::log_warn_ii!("kitwm: logind SwitchTo({vt}) busctl spawn failed: {err}"),
    }
}

/// Attempts every VT-switch avenue and logs each result.
fn vt_switch(state: &mut crate::state::Kitwm, vt: i32) {
    atomical::log_prod!("kitwm: Ctrl+Alt+F VT switch requested vt={vt}");
    match state.drm_session.as_mut() {
        Some(session) => match session.change_vt(vt) {
            Ok(()) => atomical::log_prod!("kitwm: libseat change_vt({vt}) ok"),
            Err(err) => atomical::log_warn_ii!("kitwm: libseat change_vt({vt}) failed: {err:?}"),
        },
        None => atomical::log_warn_i!("kitwm: no drm_session for VT switch"),
    }
    logind_switch_vt(vt);
    vt_activate_ioctl(vt);
}

/// Fallback VT switch via VT_ACTIVATE ioctl on /dev/tty0 (used
/// when libseat/logind refuses the switch).
fn vt_activate_ioctl(vt: i32) {
    use std::os::fd::{AsFd as _, AsRawFd as _};
    const VT_ACTIVATE: libc::c_ulong = 0x560A;
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty0")
    {
        Ok(file) => {
            let rc = unsafe { libc::ioctl(file.as_fd().as_raw_fd(), VT_ACTIVATE, vt) };
            if rc != 0 {
                atomical::log_warn_ii!(
                    "kitwm: VT_ACTIVATE({vt}) failed: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
        Err(err) => atomical::log_warn_ii!("kitwm: opening /dev/tty0 failed: {err}"),
    }
}

const KEY_LEFTSHIFT: u32 = 42;

fn parse_mouse_button(name: &str) -> Option<MouseButton> {
    match name.to_ascii_lowercase().as_str() {
        "left" | "0" | "1" => Some(MouseButton::Left),
        "right" | "2" => Some(MouseButton::Right),
        "middle" | "3" => Some(MouseButton::Middle),
        "forward" | "back_fwd" | "4" => Some(MouseButton::Forward),
        "back" | "backward" | "5" => Some(MouseButton::Back),
        _ => None,
    }
}

/// Maps an ASCII character to `(evdev keycode, shift_needed)` on the
/// US layout. Used by `talkit input type`.
fn char_to_keycode(ch: char) -> Option<(u32, bool)> {
    let lower = ch.to_ascii_lowercase();
    let shift = ch.is_ascii_uppercase();
    let code = match lower {
        'a' => 30,
        'b' => 48,
        'c' => 46,
        'd' => 32,
        'e' => 18,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'i' => 23,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'm' => 50,
        'n' => 49,
        'o' => 24,
        'p' => 25,
        'q' => 16,
        'r' => 19,
        's' => 31,
        't' => 20,
        'u' => 22,
        'v' => 47,
        'w' => 17,
        'x' => 45,
        'y' => 21,
        'z' => 44,
        '1' => 2,
        '2' => 3,
        '3' => 4,
        '4' => 5,
        '5' => 6,
        '6' => 7,
        '7' => 8,
        '8' => 9,
        '9' => 10,
        '0' => 11,
        '-' => 12,
        '=' => 13,
        '[' => 26,
        ']' => 27,
        ';' => 39,
        '\'' => 40,
        '`' => 41,
        '\\' => 43,
        ',' => 51,
        '.' => 52,
        '/' => 53,
        ' ' => 57,
        '\n' | '\r' => return Some((28, false)),
        '\t' => return Some((15, false)),
        // Shifted US symbols.
        '!' => return Some((2, true)),
        '@' => return Some((3, true)),
        '#' => return Some((4, true)),
        '$' => return Some((5, true)),
        '%' => return Some((6, true)),
        '^' => return Some((7, true)),
        '&' => return Some((8, true)),
        '*' => return Some((9, true)),
        '(' => return Some((10, true)),
        ')' => return Some((11, true)),
        '_' => return Some((12, true)),
        '+' => return Some((13, true)),
        '{' => return Some((26, true)),
        '}' => return Some((27, true)),
        ':' => return Some((39, true)),
        '"' => return Some((40, true)),
        '~' => return Some((41, true)),
        '|' => return Some((43, true)),
        '<' => return Some((51, true)),
        '>' => return Some((52, true)),
        '?' => return Some((53, true)),
        _ => return None,
    };
    Some((code, shift))
}

/// Resolves a key name or single character to a Linux evdev keycode.
fn keycode_for_name(name: &str) -> Option<u32> {
    let key = name.trim().to_ascii_lowercase();
    let code = match key.as_str() {
        "escape" | "esc" => 1,
        "backspace" | "back_space" => 14,
        "tab" => 15,
        "enter" | "return" => 28,
        "space" | "spacebar" => 57,
        "minus" | "hyphen" => 12,
        "equal" | "equals" => 13,
        "leftbrace" | "bracketleft" | "left_bracket" => 26,
        "rightbrace" | "bracketright" | "right_bracket" => 27,
        "semicolon" => 39,
        "apostrophe" | "quote" => 40,
        "grave" | "backtick" => 41,
        "backslash" => 43,
        "comma" => 51,
        "dot" | "period" => 52,
        "slash" => 53,
        "shift" | "shift_l" | "leftshift" | "left_shift" => 42,
        "rightshift" | "shift_r" | "right_shift" => 54,
        "ctrl" | "control" | "ctrl_l" | "leftctrl" | "left_ctrl" | "control_l" => 29,
        "rightctrl" | "ctrl_r" | "right_ctrl" | "control_r" => 97,
        "alt" | "alt_l" | "leftalt" | "left_alt" | "option" => 56,
        "rightalt" | "alt_r" | "right_alt" | "altgr" | "option_r" => 100,
        "super" | "super_l" | "meta" | "meta_l" | "win" | "logo" | "leftmeta" => 125,
        "super_r" | "meta_r" | "rightmeta" | "right_meta" => 126,
        "capslock" | "caps_lock" | "caps" => 58,
        "numlock" | "num_lock" => 69,
        "scrolllock" | "scroll_lock" => 70,
        "insert" | "ins" => 110,
        "delete" | "del" => 111,
        "home" => 102,
        "end" => 107,
        "pageup" | "pgup" | "prior" => 104,
        "pagedown" | "pgdn" | "next" => 109,
        "left" | "arrowleft" | "arrow_left" => 105,
        "right" | "arrowright" | "arrow_right" => 106,
        "up" | "arrowup" | "arrow_up" => 103,
        "down" | "arrowdown" | "arrow_down" => 108,
        "print" | "printscreen" | "sysrq" => 99,
        "menu" | "compose" | "contextmenu" | "context_menu" => 127,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        _ => {
            let mut chars = key.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            return char_to_keycode(ch).map(|(code, _)| code);
        }
    };
    Some(code)
}

fn keycode_for_token(token: &str) -> Option<u32> {
    keycode_for_name(token)
}

/// Parses `mod+mod+key` into held modifier keycodes and the main key.
fn parse_key_chord(chord: &str) -> Result<(Vec<u32>, u32), String> {
    let parts: Vec<&str> = chord.split('+').collect();
    if parts.iter().any(|part| part.trim().is_empty()) {
        return Err(format!("invalid key chord: {chord}"));
    }
    let Some(key_part) = parts.last() else {
        return Err(format!("invalid key chord: {chord}"));
    };
    let Some(key) = keycode_for_token(key_part) else {
        return Err(format!("unknown key name: {key_part}"));
    };
    let mut modifiers = Vec::with_capacity(parts.len().saturating_sub(1));
    for part in &parts[..parts.len() - 1] {
        let Some(code) = keycode_for_token(part) else {
            return Err(format!("unknown key name: {part}"));
        };
        modifiers.push(code);
    }
    Ok((modifiers, key))
}

impl Kitwm {
    /// Returns the location compositor-side chrome hover should use. While a
    /// locked pointer keeps the real location pinned, accumulated relative
    /// motion updates a virtual probe clamped to the output instead.
    #[must_use]
    pub fn chrome_pointer_location(&self) -> Point<f64, Logical> {
        if self.pointer_locked {
            self.locked_pointer_probe
                .unwrap_or(self.pointer_location)
        } else {
            self.pointer_location
        }
    }

    /// Starts the locked-pointer state for `surface` and initializes the
    /// virtual hover probe at the current pointer.
    pub fn begin_pointer_lock(
        &mut self,
        surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        let newly_locked = !self.pointer_locked;
        if newly_locked {
            self.locked_pointer_probe = Some(self.pointer_location);
            self.cursor_before_lock = Some(self.cursor_status.clone());
        }
        self.pointer_locked = true;
        self.locked_pointer_surface = Some(surface);
        if newly_locked {
            self.mark_dirty();
        }
    }

    /// Ends the locked-pointer state and hides the virtual probe.
    pub fn end_pointer_lock(&mut self) {
        let was_locked =
            self.pointer_locked || self.locked_pointer_surface.is_some() || self.locked_pointer_probe.is_some();
        let surface = self.locked_pointer_surface.take();
        self.pointer_locked = false;
        self.locked_pointer_probe = None;
        // a client that hid its cursor for the lock often never re-publishes
        // one at unlock, so restore the pre-lock image instead of staying hidden
        if matches!(self.cursor_status, CursorImageStatus::Hidden)
            && let Some(before) = self.cursor_before_lock.take()
            && !matches!(before, CursorImageStatus::Hidden)
        {
            self.cursor_status = before.clone();
            if let Some(locked) = surface
                && let Some((cached, image)) = self.client_cursor.as_mut()
                && *cached == locked
                && matches!(image, CursorImageStatus::Hidden)
            {
                *image = before;
            }
        } else {
            self.cursor_before_lock = None;
        }
        if was_locked {
            self.mark_dirty();
        }
    }

    /// Moves the virtual lock probe by a relative delta, clamped to output.
    pub fn move_locked_pointer_probe(&mut self, delta: Point<f64, Logical>) -> bool {
        let Some(output) = self.space.outputs().next() else {
            return false;
        };
        let Some(geo) = self.space.output_geometry(output) else {
            return false;
        };
        let bounds = geo.to_f64();
        let mut probe = self.locked_pointer_probe.unwrap_or(self.pointer_location) + delta;
        probe.x = probe
            .x
            .clamp(bounds.loc.x, (bounds.loc.x + bounds.size.w - 1.0).max(bounds.loc.x));
        probe.y = probe
            .y
            .clamp(bounds.loc.y, (bounds.loc.y + bounds.size.h - 1.0).max(bounds.loc.y));
        let changed = self.locked_pointer_probe != Some(probe);
        self.locked_pointer_probe = Some(probe);
        changed
    }

    /// Finds an active locked-pointer constraint, using the surface under the
    /// pinned pointer position first and the recorded locked surface second.
    fn active_locked_surface(
        &self,
    ) -> Option<(
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        Point<f64, Logical>,
    )> {
        if let Some(under) = self.locked_pointer_under(self.pointer_location) {
            return Some(under);
        }
        let surface = self.locked_pointer_surface.clone()?;
        use smithay::reexports::wayland_server::Resource as _;
        if !surface.is_alive() {
            return None;
        }
        let pointer = self.seat.get_pointer()?;
        let active = with_pointer_constraint(&surface, &pointer, |constraint| {
            constraint.is_some_and(|constraint| {
                constraint.is_active()
                    && matches!(&*constraint, PointerConstraint::Locked(_))
            })
        });
        active.then_some((surface, Point::from((0.0, 0.0))))
    }

    /// Releases a stale pointer lock if its surface is gone, hidden, no longer
    /// focused, or its constraint was deactivated client-side.
    fn sync_pointer_lock_state(&mut self) {
        if !self.pointer_locked {
            return;
        }
        let Some(surface) = self.locked_pointer_surface.clone() else {
            self.end_pointer_lock();
            return;
        };
        use smithay::reexports::wayland_server::Resource as _;
        let Some(pointer) = self.seat.get_pointer() else {
            self.end_pointer_lock();
            return;
        };
        let active = surface.is_alive()
            && with_pointer_constraint(&surface, &pointer, |constraint| {
                constraint.is_some_and(|constraint| {
                    constraint.is_active()
                        && matches!(&*constraint, PointerConstraint::Locked(_))
                })
            });
        let visible = self.window_for_surface(&surface).is_some_and(|window| {
            self.focused.as_ref() == Some(&window)
                && self.views.iter().any(|view| {
                    view.clients.iter().any(|client| {
                        client.window == window
                            && !client.minimized
                            && client.closing_since.is_none()
                            && view.client_visible_on(client, view.active_tags)
                    })
                })
        });
        if !active || !visible {
            if active {
                with_pointer_constraint(&surface, &pointer, |constraint| {
                    if let Some(constraint) = constraint {
                        constraint.deactivate();
                    }
                });
            }
            self.end_pointer_lock();
        }
    }

    /// If the pointer is over a surface with an active locked-pointer
    /// constraint, return that surface and its origin. Locked pointers keep a
    /// fixed absolute position and report relative motion only, which XWayland
    /// needs for captured mouse look in X11 games.
    fn locked_pointer_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, Point<f64, Logical>)> {
        let pointer = self.seat.get_pointer()?;
        let under = self.surface_under(pos)?;
        let locked = with_pointer_constraint(&under.0, &pointer, |constraint| {
            constraint.is_some_and(|constraint| {
                constraint.is_active()
                    && matches!(&*constraint, PointerConstraint::Locked(_))
            })
        });
        locked.then_some(under)
    }

    /// Activates a pointer constraint under the pointer once it enters the
    /// constraint's region (or the whole surface when no region was given).
    fn activate_constraint_at(
        &mut self,
        pos: Point<f64, Logical>,
        hit: Option<&(
            smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
            Point<f64, Logical>,
        )>,
    ) {
        let Some((surface, surface_loc)) = hit else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let local = (pos - *surface_loc).to_i32_round();
        let mut locked = false;
        with_pointer_constraint(surface, &pointer, |constraint| {
            let Some(constraint) = constraint else {
                return;
            };
            if !constraint.is_active()
                && constraint.region().is_none_or(|region| region.contains(local))
            {
                if matches!(&*constraint, PointerConstraint::Locked(_)) {
                    locked = true;
                }
                constraint.activate();
            }
        });
        if locked {
            self.begin_pointer_lock(surface.clone());
        }
    }

    fn motion_snapshot(&self) -> MotionSnapshot {
        MotionSnapshot {
            pos: self.pointer_location,
            focused: self.focused.clone(),
            hovered: self.hovered_window.clone(),
            cursor: self.cursor_status.clone(),
            fs_bar_near: self
                .pointer_touches_fullscreen_bar(self.chrome_pointer_location()),
        }
    }

    /// Whether the pointer is on a fullscreen client's narrow top-edge
    /// titlebar trigger strip or its currently revealed titlebar.
    fn pointer_touches_fullscreen_bar(&self, pos: Point<f64, Logical>) -> bool {
        let bar_h = f64::from(self.titlebar_style.height.max(1));
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .any(|client| {
                if !client.fullscreen || !client.titlebar_visible {
                    return false;
                }
                let Some(frame) = &client.frame else {
                    return false;
                };
                let content = frame.content;
                let x_inside = pos.x >= f64::from(content.loc.x)
                    && pos.x < f64::from(content.loc.x + content.size.w);
                if !x_inside || pos.y < f64::from(content.loc.y) {
                    return false;
                }
                let y = pos.y - f64::from(content.loc.y);
                y < 4.0 || (client.fs_bar.is_some() && y < bar_h + 6.0)
            })
    }

    /// Dirties the frame iff motion changed pixels beyond a
    /// duplicate-position event: cursor/hover/focus/titlebar-hover
    /// changes all redraw (the nested backend serves pure cursor
    /// motion from its cached scene; see winit_vk). Motion that
    /// changes nothing — duplicate positions from the host, hovers
    /// already current — must not force a full render.
    fn mark_dirty_for_motion(&mut self, before: &MotionSnapshot, titlebar_changed: bool) {
        let pos_changed = self.pointer_location != before.pos;
        let fs_bar_changed = before.fs_bar_near
            != self.pointer_touches_fullscreen_bar(self.chrome_pointer_location());
        let other_changed = self.focused != before.focused
            || self.hovered_window != before.hovered
            || self.cursor_status != before.cursor
            || titlebar_changed
            || fs_bar_changed;
        if other_changed {
            self.mark_dirty();
        } else if pos_changed {
            // Pure cursor motion: dirty only for a cursor-only present.
            self.motion_pure_cursor |= !self.needs_redraw;
            self.needs_redraw = true;
            if let Some(ping) = &self.redraw_ping {
                ping.ping();
            }
        }
    }

    /// Moves a dragged window; returns true when a drag is active.
    fn drag_titlebar_to(&mut self, position: Point<f64, Logical>) -> bool {
        let Some(drag) = self.titlebar_drag.clone() else {
            return false;
        };
        let content = Point::<i32, Logical>::from((
            drag.start_content.x + (position.x - drag.start_pointer.x).round() as i32,
            drag.start_content.y + (position.y - drag.start_pointer.y).round() as i32,
        ));
        self.move_window_frame(&drag.window, content);
        true
    }

    /// Sets keyboard (and cursor) focus for the window under the pointer.
    #[allow(dead_code)] // Retained convenience path for window-only pointer updates.
    fn update_pointer_focus(&mut self, pos: Point<f64, Logical>, serial: smithay::utils::Serial) {
        let hit = self.surface_under(pos);
        self.update_pointer_focus_with(pos, serial, hit.as_ref());
    }

    fn update_pointer_focus_with(
        &mut self,
        _pos: Point<f64, Logical>,
        serial: smithay::utils::Serial,
        hit: Option<&(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, Point<f64, Logical>)>,
    ) {
        // Follow the topmost hit (`surface_under`, band-correct), not the
        // topmost window. The old windows-only `element_under` test stole
        // keyboard focus to the window beneath a shell surface on every
        // hover over the shell, so pointer focus (layer surface) and
        // keyboard focus (window underneath) fought: shell surfaces with
        // keyboard interactivity strobed enter/leave as the pointer
        // crossed window boundaries under them, and clicks on the shell
        // landed while keyboard focus sat elsewhere. When the topmost
        // hit is a layer surface, leave keyboard focus alone (clicks and
        // layer requests move it, as in wlroots).
        let Some((surface, _)) = hit.cloned() else {
            return;
        };
        if self.is_layer_owned_surface(&surface) {
            // Hyprland: hovering an interactive layer surface focuses
            // it (unless an exclusive one already holds focus).
            use smithay::wayland::shell::wlr_layer::KeyboardInteractivity;
            let interactive = self
                .layer_keyboard_interactivity(&surface)
                .is_some_and(|i| i != KeyboardInteractivity::None);
            if interactive {
                let exclusive_holds = self
                    .seat
                    .get_keyboard()
                    .and_then(|kb| kb.current_focus())
                    .and_then(|cur| self.layer_keyboard_interactivity(&cur))
                    .is_some_and(|i| i == KeyboardInteractivity::Exclusive);
                if !exclusive_holds
                    && let Some(keyboard) = self.seat.get_keyboard()
                {
                    keyboard.set_focus(self, Some(surface), serial);
                }
            }
            return;
        }
        if self.settings.input.focus_mode != "hover" {
            // Restore focus from a stale layer surface (closed
            // overlay that dropped interactivity) to the window.
            use smithay::wayland::seat::WaylandFocus as _;
            use smithay::wayland::shell::wlr_layer::KeyboardInteractivity;
            if let Some(keyboard) = self.seat.get_keyboard()
                && let Some(cur) = keyboard.current_focus()
                && self.is_layer_owned_surface(&cur)
                && self.layer_keyboard_interactivity(&cur)
                    == Some(KeyboardInteractivity::None)
            {
                let target = self
                    .focused
                    .as_ref()
                    .and_then(|w| w.wl_surface().map(|surf| surf.into_owned()));
                keyboard.set_focus(self, target, serial);
            }
            // Click-to-focus (default, traditional): hover never moves
            // keyboard focus; presses focus+raise in PointerButton.
            return;
        }
        if let Some(window) = self.window_for_surface(&surface)
            && self.focused.as_ref() != Some(&window)
        {
            // Hover focus must not raise the window to the front.
            self.focus_window_inner(Some(window), false);
        }
    }

    /// Logical size of the primary output for synthetic pointer moves.
    fn injected_pointer_bounds(&self) -> (f64, f64) {
        self.space
            .outputs()
            .next()
            .and_then(|output| self.space.output_geometry(output))
            .map_or((1280.0, 800.0), |geometry| {
                (
                    f64::from(geometry.size.w.max(1)),
                    f64::from(geometry.size.h.max(1)),
                )
            })
    }

    /// Moves the pointer to an absolute logical output coordinate.
    pub(crate) fn inject_pointer_move(&mut self, x: f64, y: f64) {
        let (width, height) = self.injected_pointer_bounds();
        let x = x.clamp(0.0, (width - 1.0).max(0.0));
        let y = y.clamp(0.0, (height - 1.0).max(0.0));
        let event = InjectedMotionEvent::synthetic(x, y, width, height);
        self.process_input_event(InputEvent::<NativeInput>::PointerMotionAbsolute { event });
    }

    /// Moves the pointer relative to its current logical position.
    pub(crate) fn inject_pointer_move_relative(&mut self, dx: f64, dy: f64) {
        self.inject_pointer_move(
            self.pointer_location.x + dx,
            self.pointer_location.y + dy,
        );
    }

    /// Presses or releases a pointer button.
    pub(crate) fn inject_pointer_button(&mut self, button: MouseButton, pressed: bool) {
        let event = InjectedButtonEvent::synthetic(button, pressed);
        self.process_input_event(InputEvent::<NativeInput>::PointerButton { event });
    }

    /// Sends one wheel tick. Positive y scrolls up, positive x scrolls
    /// right (translated to Wayland axis signs below).
    pub(crate) fn inject_pointer_scroll(&mut self, x: f64, y: f64) {
        let event = InjectedWheelEvent::synthetic_lines(x, y);
        self.process_input_event(InputEvent::<NativeInput>::PointerAxis { event });
    }

    /// Presses or releases one evdev key through the normal keyboard
    /// input path (focus, bindings, grabs and client delivery).
    pub(crate) fn inject_key(&mut self, code: u32, pressed: bool) {
        let event = InjectedKeyEvent::synthetic(code, pressed);
        self.process_input_event(InputEvent::<NativeInput>::Keyboard { event });
    }

    /// Types ASCII text using the US layout mapping.
    pub(crate) fn inject_text(&mut self, text: &str) -> Result<(), String> {
        for ch in text.chars() {
            let Some((code, shift)) = char_to_keycode(ch) else {
                return Err(format!(
                    "unsupported character {ch:?}; input injection types ASCII on the US layout"
                ));
            };
            if shift {
                self.inject_key(KEY_LEFTSHIFT, true);
            }
            self.inject_key(code, true);
            self.inject_key(code, false);
            if shift {
                self.inject_key(KEY_LEFTSHIFT, false);
            }
        }
        Ok(())
    }

    /// Handles `talkit input ...`: synthetic pointer and keyboard
    /// events injected through the same path hardware events use.
    /// The IPC socket lives in the user's private runtime directory
    /// (`0600`), so only the session owner can invoke this.
    pub(crate) fn handle_input_request(&mut self, raw: &str) -> serde_json::Value {
        let usage = || {
            serde_json::json!({
                "error": "usage: input move <x> <y> | moveby <dx> <dy> | click [left|right|middle|forward|back] | down [button] | up [button] | key <chord> | keydown <key> | keyup <key> | type <text> | scroll <up|down|left|right> [steps]"
            })
        };
        let raw = raw.trim();
        let mut parts = raw.split_whitespace();
        let Some(command) = parts.next() else {
            return usage();
        };
        let args: Vec<&str> = parts.collect();
        let success = serde_json::json!({ "success": true });
        match command {
            "move" => {
                if args.len() != 2 {
                    return usage();
                }
                let (Ok(x), Ok(y)) = (args[0].parse::<f64>(), args[1].parse::<f64>()) else {
                    return serde_json::json!({ "error": "input move expects numeric x y" });
                };
                if !x.is_finite() || !y.is_finite() {
                    return serde_json::json!({ "error": "input move expects finite x y" });
                }
                self.inject_pointer_move(x, y);
                success
            }
            "moveby" => {
                if args.len() != 2 {
                    return usage();
                }
                let (Ok(dx), Ok(dy)) = (args[0].parse::<f64>(), args[1].parse::<f64>()) else {
                    return serde_json::json!({ "error": "input moveby expects numeric dx dy" });
                };
                if !dx.is_finite() || !dy.is_finite() {
                    return serde_json::json!({ "error": "input moveby expects finite dx dy" });
                }
                self.inject_pointer_move_relative(dx, dy);
                success
            }
            "click" => {
                if args.len() > 1 {
                    return usage();
                }
                let Some(button) = parse_mouse_button(args.first().copied().unwrap_or("left"))
                else {
                    return serde_json::json!({ "error": "unknown mouse button (use left, right, middle, forward, back)" });
                };
                self.inject_pointer_button(button, true);
                self.inject_pointer_button(button, false);
                success
            }
            "down" | "up" => {
                if args.len() > 1 {
                    return usage();
                }
                let Some(button) = parse_mouse_button(args.first().copied().unwrap_or("left"))
                else {
                    return serde_json::json!({ "error": "unknown mouse button (use left, right, middle, forward, back)" });
                };
                self.inject_pointer_button(button, command == "down");
                success
            }
            "key" => {
                if args.len() != 1 {
                    return usage();
                }
                let (modifiers, key) = match parse_key_chord(args[0]) {
                    Ok(chord) => chord,
                    Err(message) => return serde_json::json!({ "error": message }),
                };
                for code in &modifiers {
                    self.inject_key(*code, true);
                }
                self.inject_key(key, true);
                self.inject_key(key, false);
                for code in modifiers.iter().rev() {
                    self.inject_key(*code, false);
                }
                success
            }
            "keydown" | "keyup" => {
                if args.len() != 1 {
                    return usage();
                }
                let Some(code) = keycode_for_token(args[0]) else {
                    return serde_json::json!({
                        "error": format!("unknown key name: {}", args[0])
                    });
                };
                self.inject_key(code, command == "keydown");
                success
            }
            "type" => {
                let text = raw
                    .strip_prefix("type")
                    .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
                    .unwrap_or("");
                if text.is_empty() {
                    return usage();
                }
                match self.inject_text(text) {
                    Ok(()) => success,
                    Err(message) => serde_json::json!({ "error": message }),
                }
            }
            "scroll" => {
                let Some(direction) = args.first().copied() else {
                    return usage();
                };
                let steps = match args.get(1).copied() {
                    Some(value) => match value.parse::<f64>() {
                        Ok(parsed) if parsed.is_finite() && parsed > 0.0 => parsed,
                        _ => {
                            return serde_json::json!({
                                "error": "input scroll expects a positive step count"
                            });
                        }
                    },
                    None => 1.0,
                };
                if args.len() > 2 {
                    return usage();
                }
                match direction {
                    "up" => self.inject_pointer_scroll(0.0, steps),
                    "down" => self.inject_pointer_scroll(0.0, -steps),
                    "left" => self.inject_pointer_scroll(steps, 0.0),
                    "right" => self.inject_pointer_scroll(-steps, 0.0),
                    _ => {
                        return serde_json::json!({
                            "error": "input scroll direction must be up, down, left or right"
                        });
                    }
                }
                success
            }
            _ => usage(),
        }
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        self.sync_pointer_lock_state();
        // Pointer motion dirties the frame only when it changes
        // pixels (see `mark_dirty_for_motion` in the motion arms):
        // the unconditional dirty here forced a full-scene render
        // for every duplicate/hoverless motion event. All other
        // events keep the unconditional dirty.
        let motion = matches!(
            event,
            InputEvent::PointerMotion { .. } | InputEvent::PointerMotionAbsolute { .. }
        );
        if !motion {
            self.mark_dirty();
        }
        match event {
            InputEvent::Keyboard { event, .. } => {
                self.notify_idle_activity();
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time(&event);
                let key_state = event.state();

                if self.fallback_lock.is_some() {
                    let keyboard = self.seat.get_keyboard().unwrap();
                    keyboard.input::<(), _>(
                        self,
                        event.key_code(),
                        key_state,
                        serial,
                        time,
                        |state, modifiers, handle| {
                            if key_state == KeyState::Pressed && modifiers.ctrl && modifiers.alt {
                                if let Some(vt) = vt_number(&handle) {
                                    vt_switch(state, vt);
                                    return FilterResult::Intercept(());
                                }
                                atomical::log_diag!(
                                    "kitwm: ctrl+alt key modified={:#x} raw={:?}",
                                    handle.modified_sym().raw(),
                                    handle
                                        .raw_syms()
                                        .iter()
                                        .map(|sym| sym.raw())
                                        .collect::<Vec<_>>()
                                );
                            }
                            if key_state == KeyState::Pressed {
                                let symbol = handle.modified_sym().raw();
                                if symbol == xkb::KEY_Return || symbol == xkb::KEY_KP_Enter {
                                    state.submit_lock_password();
                                } else if symbol == xkb::KEY_BackSpace {
                                    if let Some(fallback) = state.fallback_lock.as_mut() {
                                        fallback.backspace();
                                    }
                                } else if symbol == xkb::KEY_Escape {
                                    if let Some(fallback) = state.fallback_lock.as_mut() {
                                        fallback.clear();
                                    }
                                } else if let Some(character) = char::from_u32(symbol) {
                                    if !character.is_control() {
                                        if let Some(fallback) = state.fallback_lock.as_mut() {
                                            fallback.push(character);
                                        }
                                    }
                                }
                            }
                            FilterResult::Intercept(())
                        },
                    );
                    return;
                }

                let shortcut = self.seat.get_keyboard().unwrap().input::<Shortcut, _>(
                    self,
                    event.key_code(),
                    key_state,
                    serial,
                    time,
                    |state, modifiers, handle| {
                        state.kb_modifiers = (
                            modifiers.logo,
                            modifiers.ctrl,
                            modifiers.alt,
                            modifiers.shift,
                        );
                        // Track physical key state: smithay delivers
                        // auto-repeat as further Pressed events, which
                        // must not re-fire toggles/VT-switch/bindr.
                        let down_raw = handle.modified_sym().raw();
                        let key_repeat = key_state == KeyState::Pressed
                            && !state.keys_down.insert(down_raw);
                        if key_state == KeyState::Released {
                            state.keys_down.remove(&down_raw);
                            crate::keybinds_sync::note_media_key_released(down_raw);
                        }
                        // VT switching: in KD_GRAPHICS mode the kernel
                        // does not switch on Ctrl+Alt+Fn, so the
                        // compositor must ask libseat/logind itself.
                        if key_state == KeyState::Pressed && !key_repeat && modifiers.ctrl && modifiers.alt {
                            if let Some(vt) = vt_number(&handle) {
                                vt_switch(state, vt);
                                return FilterResult::Intercept(Shortcut::KbGrab);
                            }
                            atomical::log_diag!(
                                "kitwm: ctrl+alt key modified={:#x} raw={:?}",
                                handle.modified_sym().raw(),
                                handle
                                    .raw_syms()
                                    .iter()
                                    .map(|sym| sym.raw())
                                    .collect::<Vec<_>>()
                            );
                        }
                        // bindr (tap-Super launcher pattern): track a
                        // lone Super press; fire on its release only if
                        // no other key was pressed meanwhile, so it can
                        // never conflict with SUPER+key bindings.
                        {
                            let raw = handle.modified_sym().raw();
                            let is_super = raw == xkb::KEY_Super_L || raw == xkb::KEY_Super_R;
                            if key_state == KeyState::Pressed && is_super {
                                if modifiers.logo
                                    && !modifiers.ctrl
                                    && !modifiers.alt
                                    && !modifiers.shift
                                    && state.super_tap.is_none()
                                {
                                    state.super_tap = Some((std::time::Instant::now(), false));
                                }
                            } else if key_state == KeyState::Pressed {
                                if let Some((_, other)) = state.super_tap.as_mut() {
                                    *other = true;
                                }
                            } else if key_state == KeyState::Released && is_super {
                                if let Some((pressed_at, other)) = state.super_tap.take()
                                    && !state.session_locked
                                    && !state.shortcuts_inhibited()
                                    && state.kb_grab.is_none()
                                    && !other
                                    && pressed_at.elapsed()
                                        < std::time::Duration::from_millis(700)
                                {
                                    let release_bindings =
                                        state.effective_bindrs.clone();
                                    // Last definition wins, matching press
                                    // binding lookup (`Keymap::lookup`):
                                    // later config files (the trailing
                                    // Bwliss overrides block) can override
                                    // an earlier tap-Super binding.
                                    for binding in release_bindings.iter().rev() {
                                        let want_super = binding
                                            .mods
                                            .iter()
                                            .any(|m| m.eq_ignore_ascii_case("SUPER"));
                                        let want_key = binding.key == "Super_L"
                                            && raw == xkb::KEY_Super_L
                                            || binding.key == "Super_R"
                                                && raw == xkb::KEY_Super_R
                                            || binding.key == "super"
                                                && is_super;
                                        if want_super && want_key {
                                            state.dispatch_binding(
                                                &binding.action,
                                                &binding.args
                                                    .iter()
                                                    .map(|a| match a {
                                                        serde_json::Value::String(s) => {
                                                            s.clone()
                                                        }
                                                        other => other.to_string(),
                                                    })
                                                    .collect::<Vec<_>>(),
                                            );
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if state.session_locked {
                            return FilterResult::Forward;
                        }
                        let layout = modifiers.serialized.layout_effective as usize;
                        let caps = modifiers.caps_lock;
                        if state.kb_layout_index != layout || state.caps_lock != caps {
                            state.kb_layout_index = layout;
                            state.caps_lock = caps;
                            state.publish_ipc();
                        }
                        if state.shortcuts_inhibited() {
                            return FilterResult::Forward;
                        }
                        if let Some(grab) = state.kb_grab {
                            let step = if modifiers.shift { 1 } else { 10 };
                            let sym = handle.modified_sym();
                            let delta = match sym.raw() {
                                xkb::KEY_Left => Some((-step, 0)),
                                xkb::KEY_Right => Some((step, 0)),
                                xkb::KEY_Up => Some((0, -step)),
                                xkb::KEY_Down => Some((0, step)),
                                _ => None,
                            };
                            if sym.raw() == xkb::KEY_Escape
                                || sym.raw() == xkb::KEY_Return
                                || sym.raw() == xkb::KEY_KP_Enter
                            {
                                state.kb_grab = None;
                                return FilterResult::Intercept(Shortcut::KbGrab);
                            }
                            if let (Some((dx, dy)), Some(window)) = (delta, state.focused.clone()) {
                                match grab {
                                    crate::state::KbGrab::Move => {
                                        state.move_floating(&window, dx, dy)
                                    }
                                    crate::state::KbGrab::Resize => {
                                        state.resize_floating(&window, dx, dy)
                                    }
                                }
                                return FilterResult::Intercept(Shortcut::KbGrab);
                            }
                            return FilterResult::Forward;
                        }
                        if key_state != KeyState::Pressed {
                            return FilterResult::Forward;
                        }
                        let sym = handle.modified_sym();
                        if !key_repeat && state.config_error.is_some() && sym.raw() == xkb::KEY_Escape {
                            return FilterResult::Intercept(Shortcut::DismissError);
                        }
                        if !key_repeat
                            && sym.raw() == xkb::KEY_Escape
                            && (state.overview.is_some() || state.switcher.is_some())
                        {
                            state.overview = None;
                            state.switcher = None;
                            state.mark_dirty();
                            return FilterResult::Intercept(Shortcut::KbGrab);
                        }
                        // Fall back to the unmodified (level-0) keysym:
                        // SUPER+SHIFT+1 produces `!` as modified sym,
                        // but bindings are compiled with `1`.
                        let binding = state
                            .keymap
                            .lookup(modifiers, sym, &state.key_mode)
                            .or_else(|| {
                                handle.raw_syms().into_iter().next().and_then(|raw| {
                                    state.keymap.lookup(modifiers, raw, &state.key_mode)
                                })
                            });
                        if let Some(binding) = binding {
                            if key_repeat
                                && !crate::keybinds_sync::is_repeatable_binding(
                                    &binding.action,
                                    &binding.args,
                                    binding.key,
                                )
                            {
                                return FilterResult::Forward;
                            }
                            crate::keybinds_sync::note_media_key_pressed(
                                down_raw,
                                &binding.action,
                                &binding.args,
                                key_repeat,
                            );
                            return FilterResult::Intercept(Shortcut::Binding(
                                binding.action.clone(),
                                binding.args.clone(),
                            ));
                        }
                        if key_repeat {
                            return FilterResult::Forward;
                        }
                        // Development fallback when no config was supplied.
                        if !state.keymap.is_empty() || !modifiers.logo {
                            return FilterResult::Forward;
                        }
                        if modifiers.shift && (sym == Keysym::Q || sym == Keysym::q) {
                            FilterResult::Intercept(Shortcut::Quit)
                        } else if sym == Keysym::q {
                            FilterResult::Intercept(Shortcut::CloseWindow)
                        } else if sym == Keysym::Return || sym == Keysym::KP_Enter {
                            FilterResult::Intercept(Shortcut::SpawnTerminal)
                        } else if sym == Keysym::f {
                            FilterResult::Intercept(Shortcut::ToggleFloating)
                        } else if sym == Keysym::space {
                            FilterResult::Intercept(Shortcut::CycleLayout)
                        } else if (xkb::KEY_1..=xkb::KEY_9).contains(&sym.raw()) {
                            FilterResult::Intercept(Shortcut::Tag(sym.raw() - xkb::KEY_1))
                        } else {
                            FilterResult::Forward
                        }
                    },
                );

                match shortcut {
                    Some(Shortcut::KbGrab) => {}
                    Some(Shortcut::Binding(action, args)) => self.dispatch_binding(&action, &args),
                    Some(Shortcut::Quit) => {
                        self.quit_requested = true;
                        self.loop_signal.stop();
                    }
                    Some(Shortcut::CloseWindow) => self.close_focused(),
                    Some(Shortcut::SpawnTerminal) => {
                        let terminal =
                            std::env::var("TERMINAL").unwrap_or_else(|_| "gtk3-demo".to_string());
                        let mut cmd = std::process::Command::new("sh");
                        cmd.arg("-c").arg(&terminal);
                        crate::state::reset_child_signal_mask(&mut cmd);
                        if let Err(err) = cmd.spawn() {
                            tracing::error!(%terminal, ?err, "failed to spawn terminal");
                        }
                    }
                    Some(Shortcut::ToggleFloating) => self.toggle_floating(),
                    Some(Shortcut::CycleLayout) => self.cycle_layout(),
                    Some(Shortcut::Tag(tag)) => self.switch_tag(tag),
                    Some(Shortcut::DismissError) => {
                        self.dismiss_config_error();
                    }
                    None => {}
                }
            }
            InputEvent::PointerMotion { event, .. } => {
                self.notify_idle_activity();
                let before = self.motion_snapshot();
                let output = self.space.outputs().next().unwrap();
                let output_geo = self.space.output_geometry(output).unwrap();
                let raw_delta = event.delta();
                let raw_delta_unaccel = event.delta_unaccel();
                if self.session_locked {
                    let delta = raw_delta;
                    let mut pos = self.pointer_location + delta;
                    let bounds = output_geo.to_f64();
                    pos.x = pos
                        .x
                        .clamp(bounds.loc.x, bounds.loc.x + bounds.size.w - 1.0);
                    pos.y = pos
                        .y
                        .clamp(bounds.loc.y, bounds.loc.y + bounds.size.h - 1.0);
                    self.pointer_location = pos;
                    let serial = SERIAL_COUNTER.next_serial();
                    let pointer = self.seat.get_pointer().unwrap();
                    let under = self
                        .lock_pointer_focus()
                        .or_else(|| self.surface_under(pos));
                    self.pointer_focus_surface =
                        under.as_ref().map(|(surface, _)| surface.clone());
                    pointer.relative_motion(
                        self,
                        under.clone(),
                        &RelativeMotionEvent {
                            delta: raw_delta,
                            delta_unaccel: raw_delta_unaccel,
                            time: event.time(),
                        },
                    );
                    pointer.motion(
                        self,
                        under,
                        &MotionEvent {
                            location: pos,
                            serial,
                            time: event.time(),
                        },
                    );
                    pointer.frame(self);
                    // The lock-screen cursor must follow the pointer.
                    self.mark_dirty();
                    return;
                }
                if let Some(under) = self.active_locked_surface() {
                    if !self.pointer_locked {
                        self.begin_pointer_lock(under.0.clone());
                    }
                    let pointer = self.seat.get_pointer().unwrap();
                    self.pointer_focus_surface = Some(under.0.clone());
                    pointer.relative_motion(
                        self,
                        Some(under),
                        &RelativeMotionEvent {
                            delta: raw_delta,
                            delta_unaccel: raw_delta_unaccel,
                            time: event.time(),
                        },
                    );
                    pointer.frame(self);
                    self.move_locked_pointer_probe(raw_delta);
                    let now_near = self
                        .pointer_touches_fullscreen_bar(self.chrome_pointer_location());
                    let hover_changed = if before.fs_bar_near || now_near {
                        self.update_titlebar_hover(self.chrome_pointer_location())
                    } else {
                        false
                    };
                    if before.fs_bar_near != now_near || hover_changed {
                        self.mark_dirty();
                    }
                    return;
                }
                if self.pointer_locked {
                    self.end_pointer_lock();
                }
                let mut pos = self.pointer_location + raw_delta;
                let bounds = output_geo.to_f64();
                pos.x = pos
                    .x
                    .clamp(bounds.loc.x, bounds.loc.x + bounds.size.w - 1.0);
                pos.y = pos
                    .y
                    .clamp(bounds.loc.y, bounds.loc.y + bounds.size.h - 1.0);
                self.pointer_location = pos;
                if self.drag_titlebar_to(pos) {
                    self.mark_dirty();
                    return;
                }
                // One hit-test per motion event, shared by hover,
                // cursor and focus consumers below.
                let hit = self.surface_under(pos);
                let on_layer = hit
                    .as_ref()
                    .is_some_and(|(surface, _)| self.is_layer_owned_surface(surface));
                let titlebar_hit = if on_layer {
                    None
                } else {
                    self.titlebar_at(pos)
                };
                let titlebar_changed =
                    self.update_titlebar_hover_with(titlebar_hit.as_ref(), on_layer);
                self.update_hover_with(hit.as_ref(), on_layer);
                crate::cursor::update_for_pointer_with(
                    self,
                    hit.as_ref().map(|(surface, _)| surface),
                    on_layer,
                );

                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.seat.get_pointer().unwrap();

                let under = if titlebar_hit.is_some() {
                    // Over the kit-drawn bar: client gets a leave
                    // (wlroots-style); chrome owns hover/cursor here.
                    None
                } else {
                    hit.clone()
                };
                self.pointer_focus_surface =
                    under.as_ref().map(|(surface, _)| surface.clone());

                let relative_under = under.clone();
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time(),
                    },
                );
                pointer.relative_motion(
                    self,
                    relative_under,
                    &RelativeMotionEvent {
                        delta: raw_delta,
                        delta_unaccel: raw_delta_unaccel,
                        time: event.time(),
                    },
                );
                pointer.frame(self);
                self.activate_constraint_at(pos, hit.as_ref());
                self.update_pointer_focus_with(pos, serial, hit.as_ref());
                self.mark_dirty_for_motion(&before, titlebar_changed);
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                self.notify_idle_activity();
                let before = self.motion_snapshot();
                let output = self.space.outputs().next().unwrap();

                let output_geo = self.space.output_geometry(output).unwrap();

                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
                if self.session_locked {
                    self.pointer_location = pos;
                    let serial = SERIAL_COUNTER.next_serial();
                    let pointer = self.seat.get_pointer().unwrap();
                    let under = self
                        .lock_pointer_focus()
                        .or_else(|| self.surface_under(pos));
                    self.pointer_focus_surface =
                        under.as_ref().map(|(surface, _)| surface.clone());
                    pointer.motion(
                        self,
                        under,
                        &MotionEvent {
                            location: pos,
                            serial,
                            time: event.time(),
                        },
                    );
                    pointer.frame(self);
                    // The lock-screen cursor must follow the pointer.
                    self.mark_dirty();
                    return;
                }
                if let Some(under) = self.active_locked_surface() {
                    if !self.pointer_locked {
                        self.begin_pointer_lock(under.0.clone());
                    }
                    let old_probe = self.chrome_pointer_location();
                    let delta = pos - old_probe;
                    let pointer = self.seat.get_pointer().unwrap();
                    self.pointer_focus_surface = Some(under.0.clone());
                    if delta.x != 0.0 || delta.y != 0.0 {
                        pointer.relative_motion(
                            self,
                            Some(under),
                            &RelativeMotionEvent {
                                delta,
                                delta_unaccel: delta,
                                time: event.time(),
                            },
                        );
                    }
                    pointer.frame(self);
                    self.locked_pointer_probe = Some(pos);
                    let now_near = self
                        .pointer_touches_fullscreen_bar(self.chrome_pointer_location());
                    if before.fs_bar_near != now_near {
                        self.mark_dirty();
                    }
                    return;
                }
                if self.pointer_locked {
                    self.end_pointer_lock();
                }
                let delta = pos - self.pointer_location;
                self.pointer_location = pos;
                if self.drag_titlebar_to(pos) {
                    self.mark_dirty();
                    return;
                }
                // One hit-test per motion event, shared by hover,
                // cursor and focus consumers below.
                let hit = self.surface_under(pos);
                let on_layer = hit
                    .as_ref()
                    .is_some_and(|(surface, _)| self.is_layer_owned_surface(surface));
                let titlebar_hit = if on_layer {
                    None
                } else {
                    self.titlebar_at(pos)
                };
                let titlebar_changed =
                    self.update_titlebar_hover_with(titlebar_hit.as_ref(), on_layer);
                self.update_hover_with(hit.as_ref(), on_layer);
                crate::cursor::update_for_pointer_with(
                    self,
                    hit.as_ref().map(|(surface, _)| surface),
                    on_layer,
                );

                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.seat.get_pointer().unwrap();

                let under = if titlebar_hit.is_some() {
                    // Over the kit-drawn bar: client gets a leave
                    // (wlroots-style); chrome owns hover/cursor here.
                    None
                } else {
                    hit.clone()
                };
                self.pointer_focus_surface =
                    under.as_ref().map(|(surface, _)| surface.clone());

                let relative_under = under.clone();
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time(),
                    },
                );
                pointer.relative_motion(
                    self,
                    relative_under,
                    &RelativeMotionEvent {
                        delta,
                        delta_unaccel: delta,
                        time: event.time(),
                    },
                );
                pointer.frame(self);
                self.activate_constraint_at(pos, hit.as_ref());
                self.update_pointer_focus_with(pos, serial, hit.as_ref());
                self.mark_dirty_for_motion(&before, titlebar_changed);
            }
            InputEvent::PointerButton { event, .. } => {
                self.notify_idle_activity();
                if self.overview.is_some() {
                    let scale = self
                        .space
                        .outputs()
                        .next()
                        .map_or(1.0, |output| output.current_scale().fractional_scale());
                    let point: Point<i32, smithay::utils::Physical> = (
                        (self.pointer_location.x * scale).round() as i32,
                        (self.pointer_location.y * scale).round() as i32,
                    )
                        .into();
                    let picked = self.overview.as_ref().and_then(|overview| {
                        overview
                            .cell_rects
                            .iter()
                            .position(|rect| rect.contains(point))
                            .and_then(|i| overview.windows.get(i).cloned())
                    });
                    self.overview = None;
                    if let Some(window) = picked {
                        self.reveal_and_focus(window);
                    }
                    return;
                }
                if self.focus_grab_press(self.pointer_location) {
                    return;
                }
                let pointer = self.seat.get_pointer().unwrap();
                let _keyboard = self.seat.get_keyboard().unwrap();

                let mut serial = SERIAL_COUNTER.next_serial();

                let button = event.button_code();

                let button_state = event.state();

                if self.session_locked {
                    pointer.button(
                        self,
                        &ButtonEvent {
                            button,
                            state: button_state,
                            serial,
                            time: event.time(),
                        },
                    );
                    pointer.frame(self);
                    return;
                }
                if self.pointer_locked {
                    // Locked pointer buttons belong to the capturing client,
                    // never to titlebar/resize hit tests.
                    pointer.button(
                        self,
                        &ButtonEvent {
                            button,
                            state: button_state,
                            serial,
                            time: event.time(),
                        },
                    );
                    pointer.frame(self);
                    return;
                }

                if ButtonState::Pressed == button_state {
                    // A click while Super is held means Super is being
                    // used as a modifier (Super+click moves/resizes),
                    // never a lone tap: cancel the pending launcher so
                    // the drag does not also open it.
                    if let Some((_, other)) = self.super_tap.as_mut() {
                        *other = true;
                    }
                }
                let mut press_hit = None;
                if ButtonState::Pressed == button_state && !pointer.is_grabbed() {
                    let position = self.pointer_location;
                    if self.config_error.as_ref().is_some_and(|overlay| {
                        let rect = overlay.rect();
                        f64::from(rect.loc.x) <= position.x
                            && position.x < f64::from(rect.loc.x + rect.size.w)
                            && f64::from(rect.loc.y) <= position.y
                            && position.y < f64::from(rect.loc.y + rect.size.h)
                    }) {
                        self.dismiss_config_error();
                        return;
                    }
                    // A layer surface above a window (Top/Overlay band, or
                    // a popup of one) owns presses in its area: titlebar
                    // drags and edge resizes of the window beneath must
                    // not intercept clicks meant for the shell.
                    let hit = self.surface_under(position);
                    press_hit = Some(hit.clone());
                    let on_layer = hit
                        .as_ref()
                        .is_some_and(|(surface, _)| self.is_layer_owned_surface(surface));
                    if Self::zdebug() {
                        let who = hit.as_ref().map_or_else(
                            || "NONE".to_string(),
                            |(surface, _)| {
                                self.layer_namespace_of(surface)
                                    .unwrap_or_else(|| "window".to_string())
                            },
                        );
                        tracing::debug!(%who, on_layer, x = position.x, y = position.y, button, "PointerButton hit");
                    }
                    // Super+drag moves/resizes the window under the
                    // pointer (Hyprland-style), focusing it first; the
                    // old code always dragged the focused window even
                    // when the click landed on a different one.
                    if !on_layer && self.kb_modifiers.0 {
                        const BTN_LEFT: u32 = 0x110;
                        const BTN_RIGHT: u32 = 0x111;
                        let under = hit
                            .as_ref()
                            .and_then(|(surface, _)| self.window_for_surface(surface))
                            .or_else(|| {
                                self.space
                                    .element_under(position)
                                    .map(|(w, _)| w.clone())
                                    .filter(|w| self.window_is_managed(w))
                            })
                            .or_else(|| self.focused.clone())
                            .filter(|window| {
                                !self
                                    .views
                                    .iter()
                                    .flat_map(|view| view.clients.iter())
                                    .any(|client| &client.window == window && client.minimized)
                            });
                        if let Some(window) = under.clone() {
                            self.focus_window(Some(window));
                        }
                        if button == BTN_LEFT
                            && let Some(window) = under.clone()
                        {
                            self.float_window(&window);
                            let start_content = self
                                .window_frame(&window)
                                .map_or(position.to_i32_floor(), |frame| frame.content.loc);
                            self.titlebar_drag = Some(crate::titlebar::Drag {
                                window,
                                start_pointer: position,
                                start_content,
                            });
                            return;
                        }
                        if button == BTN_RIGHT
                            && let Some(window) = under
                        {
                            self.float_window(&window);
                            let start_data = GrabStartData {
                                focus: None,
                                button,
                                location: position,
                            };
                            self.start_edge_resize(
                                &window,
                                crate::grabs::ResizeSpec {
                                    right: true,
                                    bottom: true,
                                    ..Default::default()
                                },
                                start_data,
                            );
                            return;
                        }
                    }
                    if on_layer
                        && let Some((hit_surface, _)) = hit.clone()
                        && self
                            .layer_keyboard_interactivity(&hit_surface)
                            .is_some_and(|i| {
                                i != smithay::wayland::shell::wlr_layer::KeyboardInteractivity::None
                            })
                        && let Some(keyboard) = self.seat.get_keyboard()
                    {
                        keyboard.set_focus(self, Some(hit_surface), serial);
                    }
                    if !on_layer && let Some((window, edges)) = self.resize_zone_at(position) {
                        self.focus_window(Some(window.clone()));
                        let start_data = GrabStartData {
                            focus: None,
                            button,
                            location: position,
                        };
                        self.start_edge_resize(&window, edges, start_data);
                        return;
                    }
                    if !on_layer && let Some((window, _bar, button)) = self.titlebar_at(position) {
                        self.focus_window(Some(window.clone()));
                        if let Some(button) = button {
                            self.titlebar_action(&window, button);
                            return;
                        }
                        // A press on the revealed fullscreen bar away
                        // from the buttons is consumed here: no drag
                        // and no double-click maximize on a fullscreen
                        // window (either would fight the reveal slide).
                        let is_fullscreen = self
                            .views
                            .iter()
                            .flat_map(|view| view.clients.iter())
                            .any(|client| client.window == window && client.fullscreen);
                        if is_fullscreen {
                            return;
                        }
                        let now = Instant::now();
                        let double = self.titlebar_style.double_click_maximize
                            && self
                                .titlebar_last_click
                                .as_ref()
                                .is_some_and(|(when, last)| {
                                    *last == window
                                        && now.duration_since(*when) < Duration::from_millis(350)
                                });
                        self.titlebar_last_click = Some((now, window.clone()));
                        if double {
                            self.toggle_maximize();
                            return;
                        }
                        let mut floating = false;
                        for view in &mut self.views {
                            if let Some(client) = view
                                .clients
                                .iter_mut()
                                .find(|client| client.window == window)
                                && !client.floating
                            {
                                client.floating = true;
                                floating = true;
                            }
                        }
                        if floating {
                            self.arrange_views();
                        }
                        let start_content = self
                            .window_frame(&window)
                            .map_or(position.to_i32_floor(), |frame| frame.content.loc);
                        self.titlebar_drag = Some(crate::titlebar::Drag {
                            window,
                            start_pointer: position,
                            start_content,
                        });
                        return;
                    }
                    if !on_layer {
                        // Focus the owner of the topmost hit first: a
                        // click on a window popup outside the window's
                        // bbox must focus its parent, not whatever window
                        // happens to lie beneath the popup. The bbox test
                        // remains as the fallback for frame/shadow clicks
                        // that hit no client surface.
                        let owner = hit
                            .as_ref()
                            .and_then(|(surface, _)| self.window_for_surface(surface));
                        if let Some(window) = owner {
                            self.focus_window(Some(window));
                        } else if let Some((window, _loc)) = self
                            .space
                            .element_under(position)
                            .map(|(w, l)| (w.clone(), l))
                            .filter(|(w, _)| self.window_is_managed(w))
                        {
                            self.focus_window(Some(window));
                        } else if hit.is_none() {
                            self.focus_window_inner(None, false);
                        }
                    }
                };

                if ButtonState::Released == button_state && self.titlebar_drag.is_some() {
                    self.titlebar_drag = None;
                    return;
                }

                // A layer can map, unmap, or change its input region under a
                // stationary pointer (menus, notifications, bar/dock reveal).
                // Press hit-testing already uses a fresh surface_under, but
                // pointer.button targets the last focused surface; refresh
                // pointer focus first so the press cannot leak through to the
                // window and start a client-side edge resize.
                if let Some(hit) = press_hit {
                    let position = self.pointer_location;
                    let target = hit.as_ref().map(|(surface, _)| surface.clone());
                    if self.pointer_focus_surface.as_ref() != target.as_ref() {
                        let motion_serial = SERIAL_COUNTER.next_serial();
                        self.pointer_focus_surface = target;
                        pointer.motion(
                            self,
                            hit,
                            &MotionEvent {
                                location: position,
                                serial: motion_serial,
                                time: event.time(),
                            },
                        );
                        // Keep serials ordered on the wire: the fresh
                        // focus/motion precedes this press.
                        serial = SERIAL_COUNTER.next_serial();
                    }
                }

                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: button_state,
                        serial,
                        time: event.time(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::GestureSwipeBegin { event, .. } => {
                self.notify_idle_activity();
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_swipe_begin(
                        self,
                        &smithay::input::pointer::GestureSwipeBeginEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time(),
                            fingers: event.fingers(),
                        },
                    );
                }
                self.gesture_swipe_begin(event.fingers());
            }
            InputEvent::GestureSwipeUpdate { event, .. } => {
                self.notify_idle_activity();
                let (dx, dy) = (event.delta_x(), event.delta_y());
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_swipe_update(
                        self,
                        &smithay::input::pointer::GestureSwipeUpdateEvent {
                            time: event.time(),
                            delta: event.delta(),
                        },
                    );
                }
                self.gesture_swipe_update(dx, dy);
            }
            InputEvent::GestureSwipeEnd { event, .. } => {
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_swipe_end(
                        self,
                        &smithay::input::pointer::GestureSwipeEndEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time(),
                            cancelled: event.cancelled(),
                        },
                    );
                }
                self.gesture_swipe_end(event.cancelled());
            }
            InputEvent::GesturePinchBegin { event, .. } => {
                self.notify_idle_activity();
                self.pinch_scale = 1.0;
                self.pinch_fingers = event.fingers();
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_pinch_begin(
                        self,
                        &smithay::input::pointer::GesturePinchBeginEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time(),
                            fingers: event.fingers(),
                        },
                    );
                }
            }
            InputEvent::GesturePinchUpdate { event, .. } => {
                self.notify_idle_activity();
                self.pinch_scale = event.scale();
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_pinch_update(
                        self,
                        &smithay::input::pointer::GesturePinchUpdateEvent {
                            time: event.time(),
                            delta: event.delta(),
                            scale: event.scale(),
                            rotation: event.rotation(),
                        },
                    );
                }
            }
            InputEvent::GesturePinchEnd { event, .. } => {
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_pinch_end(
                        self,
                        &smithay::input::pointer::GesturePinchEndEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time(),
                            cancelled: event.cancelled(),
                        },
                    );
                }
                let (scale, fingers) = (self.pinch_scale, self.pinch_fingers);
                self.gesture_pinch_end(fingers, scale, event.cancelled());
            }
            InputEvent::GestureHoldBegin { event, .. } => {
                self.notify_idle_activity();
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_hold_begin(
                        self,
                        &smithay::input::pointer::GestureHoldBeginEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time(),
                            fingers: event.fingers(),
                        },
                    );
                }
                self.gesture_hold_begin(event.fingers());
            }
            InputEvent::GestureHoldEnd { event, .. } => {
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_hold_end(
                        self,
                        &smithay::input::pointer::GestureHoldEndEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time(),
                            cancelled: event.cancelled(),
                        },
                    );
                }
            }
            InputEvent::PointerAxis { event, .. } => {
                let source = event.source();

                let scroll_speed = if source == AxisSource::Finger {
                    self.settings.input.touchpad_scroll_speed
                } else {
                    self.settings.input.scroll_speed
                };
                let horizontal_amount = event.amount(Axis::Horizontal).unwrap_or_else(|| {
                    event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.
                }) * scroll_speed;
                let vertical_amount = event.amount(Axis::Vertical).unwrap_or_else(|| {
                    event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.
                }) * scroll_speed;
                let horizontal_amount_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_amount_discrete = event.amount_v120(Axis::Vertical);

                let mut frame = AxisFrame::new(event.time()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                    if let Some(discrete) = horizontal_amount_discrete {
                        frame = frame.v120(Axis::Horizontal, discrete as i32);
                    }
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                    if let Some(discrete) = vertical_amount_discrete {
                        frame = frame.v120(Axis::Vertical, discrete as i32);
                    }
                }

                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_modifiers_and_key() {
        assert_eq!(parse_key_chord("super+return").unwrap(), (vec![125], 28));
        assert_eq!(
            parse_key_chord("ctrl+shift+t").unwrap(),
            (vec![29, 42], 20)
        );
        assert_eq!(parse_key_chord("alt+z").unwrap(), (vec![56], 44));
        assert!(parse_key_chord("super+nope").is_err());
        assert!(parse_key_chord("+a").is_err());
    }

    #[test]
    fn ascii_typing_uses_us_keycodes_and_shift() {
        assert_eq!(char_to_keycode('a'), Some((30, false)));
        assert_eq!(char_to_keycode('A'), Some((30, true)));
        assert_eq!(char_to_keycode(' '), Some((57, false)));
        assert_eq!(char_to_keycode('!'), Some((2, true)));
        assert_eq!(char_to_keycode('\n'), Some((28, false)));
        assert_eq!(char_to_keycode('é'), None);
    }

    #[test]
    fn key_names_cover_modifiers_and_punctuation() {
        assert_eq!(keycode_for_token("alt"), Some(56));
        assert_eq!(keycode_for_token("super"), Some(125));
        assert_eq!(keycode_for_token("comma"), Some(51));
        assert_eq!(keycode_for_token(","), Some(51));
        assert_eq!(keycode_for_token("F12"), Some(88));
        assert_eq!(keycode_for_token("nope"), None);
    }

    #[test]
    fn mouse_button_names_parse() {
        assert!(matches!(parse_mouse_button("left"), Some(MouseButton::Left)));
        assert!(matches!(
            parse_mouse_button("right"),
            Some(MouseButton::Right)
        ));
        assert!(matches!(
            parse_mouse_button("middle"),
            Some(MouseButton::Middle)
        ));
        assert!(parse_mouse_button("sideways").is_none());
    }
}

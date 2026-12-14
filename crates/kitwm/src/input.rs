use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent,
        GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend,
        InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, KeysymHandle, keysyms as xkb},
        pointer::{AxisFrame, ButtonEvent, GrabStartData, MotionEvent},
    },
    backend::session::Session as _,
    utils::{Logical, Point, SERIAL_COUNTER},
};

use std::time::{Duration, Instant};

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
        eprintln!("kitwm: no XDG_SESSION_ID for logind VT switch");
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
        Ok(status) => eprintln!("kitwm: logind SwitchTo({vt}) busctl status={status}"),
        Err(err) => eprintln!("kitwm: logind SwitchTo({vt}) busctl spawn failed: {err}"),
    }
}

/// Attempts every VT-switch avenue and logs each result.
fn vt_switch(state: &mut crate::state::Kitwm, vt: i32) {
    eprintln!("kitwm: Ctrl+Alt+F VT switch requested vt={vt}");
    match state.drm_session.as_mut() {
        Some(session) => match session.change_vt(vt) {
            Ok(()) => eprintln!("kitwm: libseat change_vt({vt}) ok"),
            Err(err) => eprintln!("kitwm: libseat change_vt({vt}) failed: {err:?}"),
        },
        None => eprintln!("kitwm: no drm_session for VT switch"),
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
                eprintln!(
                    "kitwm: VT_ACTIVATE({vt}) failed: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
        Err(err) => eprintln!("kitwm: opening /dev/tty0 failed: {err}"),
    }
}

impl Kitwm {
    fn motion_snapshot(&self) -> MotionSnapshot {
        MotionSnapshot {
            pos: self.pointer_location,
            focused: self.focused.clone(),
            hovered: self.hovered_window.clone(),
            cursor: self.cursor_status.clone(),
        }
    }

    /// Dirties the frame iff motion changed pixels beyond a
    /// duplicate-position event: cursor/hover/focus/titlebar-hover
    /// changes all redraw (the nested backend serves pure cursor
    /// motion from its cached scene; see winit_vk). Motion that
    /// changes nothing — duplicate positions from the host, hovers
    /// already current — must not force a full render.
    fn mark_dirty_for_motion(&mut self, before: &MotionSnapshot, titlebar_changed: bool) {
        let pos_changed = self.pointer_location != before.pos;
        let other_changed = self.focused != before.focused
            || self.hovered_window != before.hovered
            || self.cursor_status != before.cursor
            || titlebar_changed;
        if other_changed {
            self.mark_dirty();
        } else if pos_changed {
            // Pure cursor motion: dirty only for a cursor-only present.
            self.motion_pure_cursor = true;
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
    fn update_pointer_focus(&mut self, pos: Point<f64, Logical>, serial: smithay::utils::Serial) {
        let hit = self.surface_under(pos);
        self.update_pointer_focus_with(pos, serial, hit.as_ref());
    }

    fn update_pointer_focus_with(
        &mut self,
        pos: Point<f64, Logical>,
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
                use smithay::wayland::seat::WaylandFocus as _;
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

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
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
                                eprintln!(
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
                        }
                        // VT switching: in KD_GRAPHICS mode the kernel
                        // does not switch on Ctrl+Alt+Fn, so the
                        // compositor must ask libseat/logind itself.
                        if key_state == KeyState::Pressed && !key_repeat && modifiers.ctrl && modifiers.alt {
                            if let Some(vt) = vt_number(&handle) {
                                vt_switch(state, vt);
                                return FilterResult::Intercept(Shortcut::KbGrab);
                            }
                            eprintln!(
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
                                        state.settings.bindrs.clone();
                                    for binding in &release_bindings {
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
                        state.caps_lock = modifiers.caps_lock;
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
                        if key_repeat {
                            return FilterResult::Forward;
                        }
                        let sym = handle.modified_sym();
                        if state.config_error.is_some() && sym.raw() == xkb::KEY_Escape {
                            return FilterResult::Intercept(Shortcut::DismissError);
                        }
                        if sym.raw() == xkb::KEY_Escape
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
                            return FilterResult::Intercept(Shortcut::Binding(
                                binding.action.clone(),
                                binding.args.clone(),
                            ));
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
                        if let Err(err) = std::process::Command::new("sh")
                            .arg("-c")
                            .arg(&terminal)
                            .spawn()
                        {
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
                let delta = event.delta();
                let mut pos = self.pointer_location + delta;
                let bounds = output_geo.to_f64();
                pos.x = pos
                    .x
                    .clamp(bounds.loc.x, bounds.loc.x + bounds.size.w - 1.0);
                pos.y = pos
                    .y
                    .clamp(bounds.loc.y, bounds.loc.y + bounds.size.h - 1.0);
                self.pointer_location = pos;
                if self.session_locked {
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
                self.update_pointer_focus_with(pos, serial, hit.as_ref());
                self.mark_dirty_for_motion(&before, titlebar_changed);
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                self.notify_idle_activity();
                let before = self.motion_snapshot();
                let output = self.space.outputs().next().unwrap();

                let output_geo = self.space.output_geometry(output).unwrap();

                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
                self.pointer_location = pos;
                if self.session_locked {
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
                let keyboard = self.seat.get_keyboard().unwrap();

                let serial = SERIAL_COUNTER.next_serial();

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

                if ButtonState::Pressed == button_state {
                    // A click while Super is held means Super is being
                    // used as a modifier (Super+click moves/resizes),
                    // never a lone tap: cancel the pending launcher so
                    // the drag does not also open it.
                    if let Some((_, other)) = self.super_tap.as_mut() {
                        *other = true;
                    }
                }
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
                                self.space.element_under(position).map(|(w, _)| w.clone())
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
                        {
                            self.focus_window(Some(window));
                        } else {
                            self.focus_window_inner(None, false);
                        }
                    }
                };

                if ButtonState::Released == button_state && self.titlebar_drag.is_some() {
                    self.titlebar_drag = None;
                    return;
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

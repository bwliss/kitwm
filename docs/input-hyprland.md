# input: hyprland semantics, kit audit, integration

pure logic lives in `crates/kitwm/src/input_ext.rs` (22 tests). this doc is
the source map + bug audit + wiring instructions. nothing in shared files
was edited by phase 4 except one `mod input_ext;` line in main.rs.

## follow_mouse (input/follow_mouse)

hyprland config (`references/hyprland/src/config/values/ConfigValues.cpp:391`):
0=disabled, 1=follow, 2=detached, 3=separate. behavior from
`InputManager.cpp` `mouseMoveUnified`:

| mode | hover kb-focus | click kb-focus | click raise | pointer motion |
|---|---|---|---|---|
| 0 off | never (except float-switch, :656-660) | yes (refocus) | yes (:941) | focused window only (:668-669, FocusState.cpp:232) |
| 1 follow | yes (:679-691, gated by mouse_refocus/threshold/no_follow_mouse rule) | yes | yes | hovered |
| 2 detached | never (except float-switch) | yes | yes | hovered |
| 3 separate | never, float-switch too (:659) | **no** (:914) | **no** (break skips raise) | hovered |

correction to the phase brief: mode 2 is *detached* (click-only kb focus),
not "focus on hover". exclusive-fullscreen hit-forcing
(InputManager.cpp:465-498) is mode-independent and happens before the
focus decision — caller resolves `hovered` through it, then calls
`FocusFollowsMousePolicy::decide`.

kit mapping (`FollowMouse::from_kit_focus_mode`): `"hover"` -> Follow,
`"click"` -> Detached (not Off: kit sends motion to the hovered surface).
kit hover must not raise (input.rs:245-246); hyprland hover focus *does*
bring to top (FocusState.cpp:124-125) — divergence kept behind
`FocusContext::raise_on_hover` (default false).

## bind flags

verified names (LuaBindingsToplevel.cpp:130-208, LuaKeybind.cpp:144-176):
`repeating, locked, release, non_consuming, auto_consuming, transparent,
ignore_mods, long_press, dont_inhibit, submap_universal, mouse, click,
drag, device_inclusive, allow_input_capture, catchall`. the KeybindManager
consumer cpp is **not in the sparse tree**, so non_consuming/transparent
semantics ("fire, event passes through") are name-inferred and marked as
such in input_ext.rs.

not flags in this tree (excluded deliberately): `pass` (pass_event is a
dispatcher result, LuaBindingsInternal.cpp:373), `priority`, `switch`,
`event` (no such flags), `description` (metadata string, :154-158 — kept
as `BindSpec::description`).

exclusivity (LuaBindingsToplevel.cpp:173-180): release/long_press vs
repeat; mouse vs repeat/release/locked; click vs drag. click/drag imply
release. enforced by `BindFlags::validate` / `normalized`.

## submaps

- define: `hl.define_submap(name, reset?, fn)` — binds created in fn get
  `submap=name, submapReset=reset` (:234-263).
- dispatch: `submap(reset)`/`submap("")` clears; unknown name errors
  (ConfigActions.cpp:1770-1786) -> `SubmapStack::set/push`.
- inside a submap only its binds + `submap_universal` base binds fire;
  there is no base fallthrough by default. `SubmapStack::base_fallthrough`
  exists for the simpler "submap first, then base" model — off by default
  to match hyprland. this is a deliberate deviation from the brief's
  wording, flagged here.
- catchall binds allowed only in submaps (:82-83).
- kit today: single `key_mode: String` (state.rs:418, dispatcher at
  state.rs:6134). `SubmapStack` supersedes it; `key_mode` becomes the
  compat shim (see integration).

## gestures

hyprland chain: TrackpadGestures.cpp waits for |total delta| >= 5px before
matching a gesture (:129), pinch |scale-1| >= 0.1 (:202);
UnifiedWorkspaceSwipeGesture.cpp commits when
`|delta| >= distance * cancel_ratio` **or** `avgSpeed >= min_speed_to_force`,
reverts when `|delta| < 2` (:406), direction-locks past threshold (:266-271).
defaults (ConfigValues.cpp:496-506): distance 300, cancel_ratio 0.5,
min_speed 30, lock_threshold 10, lock on, create_new on, invert **true**
(touchpad). kit has no invert today (state.rs:8129-8130 left/up = next);
`GestureConfig::invert` defaults false = current kit behavior, and the
final labels ("next"/"prev") match what a user sees in both.

kit mapping notes:

- `GestureMachine` is the semantic core for the existing gesturebind path
  (state.rs:8090-8332, settings.rs:853-880 `GestureBindConfig`). swipe
  commit -> `WorkspaceSwitch`; the python `gesturebind` action
  (`workspace`/`move`/`resize`/dispatcher) still decides what a committed
  swipe *does* — machine only decides commit/cancel/progress.
- pinch -> `OverviewToggle` is a kit choice (state.rs:8303-8326 pinch_end
  currently maps pinch to `workspace` by default). hyprland has no pinch
  overview; wire `OverviewToggle` to overview toggle only if the config
  asks for it.
- hold: hyprland tree has no hold gesture consumer. machine maps
  3-finger hold begin -> `OverviewToggle`; state.rs:8328-8332 fires the
  bound dispatcher on hold begin today, keep that, just gate on intent.
- swipe_begin/update are also forwarded to clients (input.rs:934-957);
  hyprland does the same (InputManager.cpp:2316-2344). parity, not a bug.

## per-device speeds

kit heuristic (drm.rs:828-839): touchpad = pointer+gesture caps, or
pointer + name contains touchpad/trackpad/synaptics. mirrored by
`classify_device`. accel profile/speed applied per frame diff at
drm.rs:1003-1024 (flat unless enabled, KIT_FLAT_ACCEL forces flat).

bug-shaped wart: settings.rs:402-404 touchpad fields are plain f64
(defaults 0.0/1.0), so touchpad accel *always* overrides the mouse value
even when the user never touched the touchpad setting. fix:
`InputSpeedSettings` Option fields + settings change (see integration 5).

## bug audit (input.rs / bindings.rs / cursor.rs)

### input.rs

1. **bindr fires while locked / inhibited / in kb_grab.**
   super-tap tracking + dispatch at input.rs:355-407 runs *before* the
   session_locked return (:408), shortcuts_inhibited (:412) and kb_grab
   (:415). fix: move the bindr block after those gates (keep key tracking
   if desired, gate only the dispatch), or gate dispatch with
   `!state.session_locked && !state.shortcuts_inhibited() && state.kb_grab.is_none()`.
2. **super auto-repeat resets the tap state.** holding Super delivers
   repeat Pressed events; input.rs:358-365 re-sets
   `super_tap = Some((now, false))` on each one, clearing the `other`
   flag set at :367-369. press Super, press Q, wait for Super repeat,
   release Super within 700ms -> bindr fires despite Q. fix: track
   down-keycodes, only treat a *fresh* press edge as tap start
   (`if state.super_tap.is_none()`), and ignore repeats of Super itself.
3. **no repeat distinction.** backend repeats arrive as Pressed and the
   closure cannot tell them apart (input.rs:320-497). consequences:
   toggle binds retrigger while held (fullscreen flicker), VT switch
   spams all three avenues per repeat (:336-340), tap-Super resets
   (bug 2). fix: keep a down-set of keycodes in state; second Pressed
   without release = `KeyTrigger::Repeat`; fire only if bind has REPEAT
   (use `input_ext::bind_fires`). kb_grab arrows *want* repeats — gate
   them explicitly instead of accidentally.
4. **locked path returns before caps_lock update, and locked binds are
   impossible.** input.rs:408-411. fix with bug 3's flag plumbing:
   `bind_fires(flags, trigger, locked=true, inhibited)`; keep
   caps_lock updated before the return.
5. **desktop click clears focus by direct assignment.** input.rs:909-910
   sets seat focus None and `self.focused = None`, bypassing
   `focus_window_inner(None, ..)` (state.rs:4409+): focus-grab pruning
   skipped, no unfocus/focus events, `previous_focused` stale, other
   windows keep xdg-activated state (state.rs:4440-4442 loop skipped).
   fix: `self.focus_window_inner(None, false)`.
6. **hover focus can steal to the window beneath the titlebar / resize
   edge.** motion arms compute `titlebar_hit` for pointer routing
   (input.rs:591-597) but still call `update_pointer_focus_with(pos, hit)`
   (:611, :692) with the raw surface hit, which over the bar/edge is a
   window *underneath*. in hover mode that window gets kb focus.
   fix: skip `update_pointer_focus_with` when `titlebar_hit.is_some()`
   (and ideally when `resize_zone_at` hits another window).
7. **Super+drag floats on press, acts on focused window, any Super combo.**
   input.rs:779-822: `float_window` on press before movement (a plain
   Super+click on a tiled window floats it; hyprland has
   `binds:drag_threshold`, ConfigValues.cpp:659), drags the *focused*
   window even when pressing on another, and only checks logo (.0).
   fix: resolve window at pointer, start float/drag only after
   drag_threshold movement, require exact Super-only mods.
8. **scroll v120 discrete forwarded unscaled.** input.rs:1056-1070
   scales smooth amount by scroll_speed but forwards raw v120; clients
   preferring v120 ignore the setting. hyprland scales the discrete
   interval by the factor (InputManager.cpp:1079-1099). fix: scale
   discrete by scroll_speed (round, keep sign, min 1 detent when the
   event had one) or drop v120 when speed != 1.
9. **unmodified-sym fallback makes symbol binds unreachable.**
   input.rs:463-470 looks up by first raw sym with *current* modifiers:
   SUPER+SHIFT+1 -> `!`, but a config bind on `!` never matches, and
   SUPER+1 with Shift held still misses (exact mod match). fix: also try
   lookup with the raw sym, and document that shift+symbol binds need
   IGNORE_MODS/release semantics from input_ext.
10. `outputs().next().unwrap()` (input.rs:530, :617) panics with no
    output. single-output invariant today; guard anyway. low.

### bindings.rs

11. **unknown modifiers silently dropped.** bindings.rs:49-61 ignores
    unrecognized names, so `SUPER+HYPER+Q` compiles to SUPER+Q. fix:
    skip the binding (count in `skipped`) when a mod name is unknown.
12. **exact-match modifiers + last-wins** (bindings.rs:42-47, :106-117)
    is fine, but mode-specific binds can be shadowed by a later `common`
    bind. document in config help; submap/universal lookup supersedes
    the mode string (integration 3).
13. bindr matching (input.rs:376-404) requires the SUPER mod explicitly;
    a `bindr` with `mods=[]` never fires and there is no config-time
    warning. also first-match `break` contradicts last-wins elsewhere.
    fix: drop the want_super requirement or warn at compile.

### cursor.rs

14. resize cursor wins over layer surfaces: `update_for_pointer_with`
    (cursor.rs:121-160) checks `resize_zone_at` unconditionally; input.rs
    calls it even when the hit is a layer surface, so a shell surface
    over a window edge shows a resize cursor. fix: pass `on_layer` and
    skip the resize check then.
15. theme fallback caches under the requested name: cursor.rs:176-186
    returns the fallback "default" image with the *requested* icon name,
    so the texture cache key (cursor.rs:221) is wrong. cosmetic; fix by
    returning the name actually loaded.
16. verified non-bug: stale client cursor. `client_cursor` is never
    cleared (handlers/mod.rs:49-52), but smithay resets
    `CursorImageStatus::default_named()` on leave/replace and cursor.rs
    only reuses the client image when `under == surface`
    (cursor.rs:131-137), so no ghost cursor. no action.

## integration patches (for main agent)

1. **main.rs** — done: `mod input_ext;` after `mod input;` (line 16).
2. **settings.rs Input** (:385-405): add
   `pub touchpad_accel_speed: Option<f64>` etc. — or keep plain fields
   and construct `InputSpeedSettings::legacy_from_plain(...)` at the
   drm.rs:1003-1007 callsite (zero behavior change). Option fields are
   the real fix for the wart above; sanitize at settings.rs:1069-1084
   unchanged (resolve_speeds re-clamps defensively).
3. **state.rs**: add `pub submaps: input_ext::SubmapStack` and
   `pub down_keys: std::collections::HashSet<u32>` (repeat tracking,
   bug 3) + `pub gesture_machine: input_ext::GestureMachine`.
   `key_mode` dispatcher (state.rs:6134) -> `submaps.set(arg)`.
   `Binding` (bindings.rs:13-24) gains `flags: BindFlags`,
   `description: Option<String>`; compile from BindingConfig new fields
   (add `flags: Vec<String>`, `description: Option<String>` to
   settings.rs BindingConfig:561-574, parse via `BindFlags::from_lua_name`,
   skip+count on unknown name — also fixes audit 11).
4. **input.rs keyboard closure** (:320-497): compute
   `let trigger = if repeat { KeyTrigger::Repeat } else if released { Release } else { Press }`
   from the down-set; replace the locked/inhibited early returns with
   `input_ext::bind_fires(...)`; on hit, if `flags.passes_event_through()`
   return Forward *after* dispatching (dispatch happens post-closure via
   Shortcut — return a new `Shortcut::BindingForward(String, Vec<String>)`
   or dispatch inline). move bindr dispatch below the locked/inhibited/
   grab gates (audit 1); gate tap-start on `super_tap.is_none()` (audit 2).
5. **input.rs follow-mouse**: replace the `focus_mode != "hover"` branch
   (input.rs:221-247) with `decide(FollowMouse::from_kit_focus_mode(&settings.input.focus_mode), kind, ...)`
   in PointerMotion (Hover) and PointerButton (Press), honoring audit 6
   (skip when titlebar_hit). map `Focus{raise}` -> `focus_window`,
   `FocusNoRaise` -> `focus_window_inner(.., false)`, `Clear` ->
   `focus_window_inner(None, false)` (audit 5).
6. **input.rs scroll** (:1042-1085): pick speed via
   `resolve_speeds(classify..)` — note input.rs has no device info, use
   AxisSource::Finger as the touchpad signal it already uses (:1045);
   scale v120 per audit 8.
7. **input.rs gestures** (:931-1041): feed `GestureEvent`s into
   `state.gesture_machine`, act on intents in state.rs gesture handlers
   (Progress -> workspace transition progress, WorkspaceSwitch ->
   existing commit path state.rs:8246, OverviewToggle ->
   overview). keep client forwarding as-is.
8. **drm.rs** (:1003-1024): build accel tuple from
   `resolve_speeds(kind, &settings)` per device kind instead of the
   raw (enabled, speed, touchpad_speed) triple; profile via
   `use_flat_profile`.

# Workspaces object layer (phase 2)

`crates/kitwm/src/workspaces.rs` is a compiling, tested Hyprland-style
workspace-object layer that wraps the existing mango tag bitmasks. It
does not replace them yet. This file is the integration plan for the
main agent: exact call sites, in order, plus the audit of bugs found
in the current workspace code while reading it.

## What exists now

- `WorkspaceId`: `Numbered(u32)` (1..=63), `Special(slot)`,
  `Named(String)`. Raw encoding matches classic Hyprland: positive
  numbered, negative special slot, 0 for name-addressed.
- `Workspace`: id, `name: Option<String>`, `monitor: Option<String>`
  (output name), `persistent`, `windows: BTreeSet<u64>`,
  `last_focused_window: Option<u64>`, `created_at`, `last_active_at`.
  `is_special()` is derived from the id (single source of truth).
  Window keys are `u64` client ids: `kit_layout::ClientId` alias,
  stored as `ClientEntry.id` (`view.rs:82`), minted from
  `Kitwm::next_client_id` (`state.rs:3093`, starts at 1). Smithay
  `Window` handles stay in `state.rs`.
- `tag_bit()` maps numbered `n` to `1 << (n-1)`. The `u64` form is
  guarded by `MAX_NUMBERED_WORKSPACE = 63` (bit 63 reserved, so
  workspace 64 is rejected, never wrapped). `tag_bit_u32()` is the
  compat form for today's `u32` masks and stops at 31.
- `WorkspaceManager` (one per output, like `View` today): ordered
  `BTreeMap<WorkspaceId, Workspace>`, active regular + previous,
  visible special + the regular it overlays, monitor bindings,
  per-workspace last-focused-window memory, `prune_ephemeral()`,
  `switch_to() -> SwitchOutcome` with Hyprland toggle semantics for
  specials, and a pure swipe state machine
  (`begin_swipe`/`update_swipe`/`end_swipe`/`cancel_swipe` plus the
  pure `swipe_offsets()` helper). One swipe runs at a time; begin
  requires origin == active regular and no special showing,
  mirroring Hyprland's `CUnifiedWorkspaceSwipeGesture` (preview
  only — the origin stays active until end commits past threshold).
- Temporary shim: `from_tags`/`to_tags` (u64), `from_tags_u32`/
  `to_tags_u32`, `active_tags_u64/u32()`, and the idempotent
  reconciler `sync_from_tags(active_tags: &[u64], window_tags:
  &[(u64, u64)])`. Multi-tag windows resolve to their lowest set
  bit (the object model is single-membership); mask-0 (special)
  windows are skipped by sync and handled via
  `ensure_special` + `add_window`. Delete the shim once `state.rs`
  reads workspaces from the manager directly.

Already landed (the one shared edit this phase owns):
`crates/kitwm/src/main.rs:27` — `mod workspaces;`.

## Integration patches for the main agent

Line numbers are against `master` at the time of writing; re-grep
by symbol if they drift.

1. **Own the manager on `Kitwm`.**
   - `crates/kitwm/src/state.rs:363` (next to `workspace_transition`):
     add `pub workspaces: crate::workspaces::WorkspaceManager,`
   - `crates/kitwm/src/state.rs:728` (next to `workspace_transition:
     None` in `Kitwm::new`): add
     `workspaces: crate::workspaces::WorkspaceManager::with_numbered_count(settings.appearance.workspace_count, None),`
     (`workspace_count` is a `Copy` read before the `settings` field
     is moved at `state.rs:744`; the constructor clamps to 63.)

2. **Seed and resync in `apply_config`.**
   `crates/kitwm/src/state.rs:3038-3081` already clamps
   `workspace_count` to 31 and masks `active_tags`. After the
   per-view loop:
   ```rust
   for n in 1..=tag_count {
       self.workspaces.ensure_numbered(n);
   }
   for name in &self.settings.workspaces.special_names {
       self.workspaces.ensure_special(name);
   }
   let window_tags: Vec<(u64, u64)> = view.clients.iter()
       .map(|c| (c.id, c.tags as u64)).collect();
   self.workspaces.sync_from_tags(&[view.active_tags as u64], &window_tags);
   ```
   Special clients (`tags == 0`, `special.is_some()`) need
   `ensure_special(name)` + `add_window` per client, since sync
   skips mask 0. Per-output managers: repeat per `View` when a
   second output appears; today there is one view.

3. **Window birth/death.**
   - `add_window` (`state.rs:3092-3234`): after the `ClientEntry`
     push, register membership with the workspace the window was
     actually assigned to (rule workspace at `state.rs:3119-3122`,
     else the active regular, else the showing special) via
     `add_window(id, client_id)`. This also fixes the focus leak
     in bug 6 below: only `record_focus(client_id)` when the
     window is the visible target.
   - Removal sites `state.rs:3388`, `state.rs:3535`
     (`clients.retain`) and `state.rs:5640` (`clients.remove`):
     call `self.workspaces.remove_window(client_id)` with the
     removed entry's `id` before/around the retain.

4. **Focus memory.**
   `focus_window_inner` (`state.rs:4409`): after `self.focused =
   window` (`state.rs:4471`), look up `client.id` for that window
   and call `self.workspaces.record_focus(client_id)`. One lookup,
   makes every `focus_restore` outcome above live.

5. **Switching.** Keep the transition machinery; consult the
   manager for state and focus target.
   - `switch_tag` (`state.rs:4492`): after `begin_workspace_switch`
     commits `new_tags` (`state.rs:4667`), call
     `self.workspaces.switch_to(&WorkspaceId::from_tag_index(index).unwrap())`
     (guard `index <= 62` first; `switch_tag` already bounds by
     `tag_count`). Use the outcome's `focus_restore` instead of
     `visible().last()` at `state.rs:4683-4687` — fall back to
     `.last()` when the outcome has no remembered window.
   - The same-tag early return (`state.rs:4551-4553`): route
     through `switch_to` so naming the underlying regular while a
     special shows hides the special *and refocuses* (bug 3).
   - `toggle_special` (`state.rs:5050-5073`): replace with
     `toggle_special_by_name(name)`; mirror `visible_special()`
     into `view.active_special` (`Some(name)` on `SpecialShown`,
     `None` otherwise), then focus `outcome.focus_restore()`
     (needs a small outcome->window-id mapping) instead of
     first/last guesses. `register_special` (`state.rs:5041`) and
     its 7-name cap (bug 8) go away; `ensure_special` is unbounded.
   - `set_client_tags` (`state.rs:5076-5086`): after mutating
     `client.tags/special`, call `move_window_to(client_id,
     &target, false)` with the special id when `special` is
     `Some`, else the lowest set bit's numbered id (mask 0 with no
     special reproduces bug 5 — decide scratchpad there).
   - `move_to_workspace` (`state.rs:4782-4804`): also clear
     `client.special` when moving to a numbered tag (bug 4), and
     mirror with `move_window_to(..., follow)`.
   - `ext_workspace_activate` (`state.rs:7912-7917`): `Tag(i)` ->
     `switch_to(WorkspaceId::numbered(i))` (guard `i >= 1`; the
     current `saturating_sub(1)` maps 0 to workspace 1 silently);
     `Special(name)` -> `toggle_special_by_name`. In
     `ext_workspace_deactivate` (`state.rs:7920-7927`), refocus
     the outcome's `focus_restore` (bug 9).

6. **Swipe.** `gesture_begin_workspace` (`state.rs:8334-8371`):
   also `begin_swipe(from_id, to_id)`; the scrub in
   `gesture_swipe_update` (`state.rs:8178-8201`) calls
   `update_swipe(progress)` and may keep rewriting
   `transition.started` from `swipe_offsets()` for rendering;
   `gesture_swipe_end` (`state.rs:8246`) replaces the hard-coded
   `progress >= 0.35 || toward >= 150.0` with
   `end_swipe(SWIPe_COMMIT_THRESHOLD)` (0.35, same feel) and only
   calls `gesture_cancel_workspace` on `Cancelled`. Note the
   manager's swipe does not switch on begin (Hyprland preview),
   whereas `begin_workspace_switch` switches `active_tags`
   immediately (`state.rs:4667`) — until that changes, treat the
   manager swipe as the bookkeeping mirror, not the driver.

7. **IPC/JSON later.** `tag_values` (`state.rs:6628-6646`) and
   `monitor_json` (`state.rs:6648-6687`) keep reading masks until
   the manager owns state; then they can read
   `manager.active_tags_u32()` and per-workspace counts directly.

Suggested order: 1-2 (mirror only), 3-4 (membership + focus
memory), 5 (switch/toggle through outcomes), 6 (swipe), 7 (drop
shim). Each step is independently revertible while the tag model
still drives rendering.

## Bug audit of the current workspace code

Not fixed here (shared files are off-limits for this phase);
line numbers at audit time.

1. **Tag width ceiling is 31, silently.** `tags` is `u32`
   (`view.rs:86`, `view.rs:229`); `workspace_count` is clamped to
   31 in `settings.rs:998` and again at `state.rs:3038`. A user
   asking for 32+ workspaces gets 31 with no warning, and
   workspace 32+ has no representation at all. Fix: widen masks
   to `u64` with the `<= 63` guard, or at minimum clamp loudly.
2. **Count-31 valid mask leaks workspace 32.**
   `state.rs:3047-3051`: at `tag_count == 31`, `valid = u32::MAX`
   instead of `(1 << 31) - 1`. Bit 31 (a nonexistent workspace
   32) survives the `active_tags &= valid` prune. The dead
   `tag_count >= 32` arm at `state.rs:5262-5264` shows this was
   meant for a 32-wide model. Fix: use `(1_u32 << tag_count) - 1`
   unconditionally (tag_count is clamped to 31 first).
3. **Same-tag switch hides the special but never refocuses.**
   `switch_tag` clears `active_special` at `state.rs:4545-4547`,
   then the `old_tags == new_tags` early return at
   `state.rs:4551-4553` exits without `arrange_views` focus work:
   keyboard focus stays on the now-hidden special window
   (`focus_window_inner` at `state.rs:4409` never checks
   visibility). Same shape in the pending-cancel path
   (`state.rs:4514-4522`, clears special, only `mark_dirty`) and
   the heading-there return (`state.rs:4534-4536`). Fix: after
   hiding a special, focus the underlying workspace's window
   (the manager's `SpecialHidden.focus_restore`).
4. **`move_to_workspace` strands special windows.**
   `state.rs:4796` sets `client.tags` but never clears
   `client.special`; `View::client_visible_on` (`view.rs:296`)
   requires `special.is_none()` for tag visibility, so a
   scratchpad window "moved" to a tag becomes invisible
   everywhere while keeping focus claims. Fix: clear `special`
   when assigning a numbered tag (as `set_client_tags` does).
5. **`toggletag` can strand a window at `tags == 0` with no
   special.** `state.rs:5300-5303`: XOR-ing off the last tag
   leaves `tags == 0, special == None` — invisible on every
   workspace, and `window_data` reports it as workspace 0
   (`state.rs:2574-2578`), colliding with scratchpad semantics.
   Fix: when the XOR empties the mask, park the window in the
   scratchpad special (or refuse the toggle).
6. **New windows steal focus onto hidden workspaces.**
   `add_window` assigns rule-workspace tags
   (`state.rs:3119-3122`) or the active mask even while a special
   shows (`state.rs:3092`), then unconditionally
   `focus_window(Some(window))` at `state.rs:3234`. A window
   landing on another tag (or under a showing special) takes
   keyboard focus while invisible. Fix: focus only when the
   window is visible on the effective workspace (manager:
   `visible()` membership + `record_focus`).
7. **Dispatcher masks ignore `tag_count`.** `parse_mask`
   (`state.rs:5199-5208`) accepts workspaces 1..=31 regardless of
   the configured count (default 10, `settings.rs:318`).
   `switch_tag` guards (`state.rs:4496`), but the multi-bit
   `view` path (`state.rs:5249-5252`), `toggleview`
   (`state.rs:5312-5321`), `moveworkspace`/`tag`
   (`state.rs:5271-5294`) write bits beyond the count: active
   views gain phantom bits (hidden from `tags_array`,
   `state.rs:6568-6572`, which iterates `1..=tag_count`), and
   moved windows land on unreachable tags. Fix: mask every
   parsed mask with the view's valid mask before use.
8. **Special registry cap of 7, then silent divergence.**
   `register_special` (`state.rs:5041-5047`) refuses names past
   7 entries, but `toggle_special` still sets
   `active_special = Some(name)` (`state.rs:5060`): the special
   shows while `special_names` (IPC at `state.rs:6680`,
   ext-workspace keys at `state.rs:7975-7977`) never learns it
   exists. Fix: drop the cap (the manager's `ensure_special` is
   unbounded) or refuse the toggle too.
9. **`ext_workspace_deactivate` hides the special without
   refocusing** (`state.rs:7920-7927`): same focus leak as bug 3
   via the panel-protocol path. Fix: focus the underlying
   workspace's last window after clearing.
10. **`reveal_and_focus` can focus a hidden window**
    (`state.rs:5017-5039`): the visibility check at
    `state.rs:5032-5036` only compares `active_tags`, ignoring a
    showing special — a client on the active tag while a special
    overlays is "visible" per the check, so no switch happens,
    and `focus_window` then focuses a window the special hides.
    Fix: use `View::client_visible_on` for the check.
11. **Direction math assumes a single-bit origin.** Multi-bit
    active masks are reachable via `toggleview`/`comboview`
    (`state.rs:5309-5330`), but `switch_tag` derives the origin
    as `trailing_zeros() + 1` (`state.rs:4554`) and
    `switch_adjacent_tag` likewise (`state.rs:6266`), so slide
    direction and adjacency are computed from the lowest set bit,
    not the workspace the user perceives as current. Fix: track
    one authoritative current workspace (the manager's
    `active_regular`) instead of deriving it from a mask.
12. **No last-focused-window memory; restore is `first`/`last`
    roulette.** Switch completion focuses `visible().last()`
    (`state.rs:4683-4687`), `toggle_special` focuses `.first()`
    when showing and `.last()` when hiding
    (`state.rs:5065-5072`), gesture cancel `.last()`
    (`state.rs:8381-8385`) — arrival order, not focus history.
    Hyprland restores each workspace's last focused window. The
    manager now records it (`record_focus`); integration step 4
    wires it.
13. **Shrinking `workspace_count` strands clients.**
    `apply_config` masks only `view.active_tags`
    (`state.rs:3052-3055`); clients whose tags fall outside the
    new count keep their bits and become unreachable (no
    migration to a surviving workspace). Fix: remap out-of-range
    client tags to workspace 1 (or nearest survivor) in
    `apply_config`. Related: `View::new` defaults `tag_count` to
    9 (`view.rs:253`) vs the settings default of 10
    (`settings.rs:318`) — masked today only because
    `add_output` calls `apply_config` immediately
    (`state.rs:2246-2247`).
14. **Swipe commit thresholds are hard-coded and extent-blind.**
    `state.rs:8246` commits at `progress >= 0.35 || toward >=
    150.0` px regardless of output size, and the scrub rewrites
    `transition.started` assuming a 1000 ms linear curve
    (`state.rs:8196-8200`, `state.rs:8361-8362`). Hyprland
    commits on `workspace_swipe_cancel_ratio` of the configured
    swipe distance with a minimum-speed force
    (`UnifiedWorkspaceSwipeGesture.cpp:406`). The manager's
    `end_swipe(threshold)` is the seam; a speed term can join it
    later.
15. **Named specials report as workspace 0 in window events.**
    `window_data` maps any `tags == 0` client to workspace 0
    (`state.rs:2574-2578`), and IPC `client_tags` is `[]` for
    named specials vs `[0]` for scratchpad (`state.rs:1099-1105`)
    — three spellings of "special" across surfaces. The manager
    gives specials a real id; surface code can switch to
    `addressable_name()` once integrated.

## Verification

- `cargo test -p kitwm workspaces` — 18 unit tests in-module
  (tag round-trip 1..=10 incl. 10, `<= 63` guard, special
  non-collision, toggle show/hide/focus-restore, same-switch
  noop, prune rules, monitor binding, move-window bookkeeping,
  swipe commit/cancel/offsets, sync idempotency, named lookup).
- `cargo build -p kitwm` succeeds with only the `mod` line added.

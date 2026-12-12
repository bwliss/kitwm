# Rules engine and layout semantics (`crates/kitwm/src/rules.rs`)

Phase-3 port of Hyprland window-rule effects and dwindle/master layout
decisions as pure logic. The module is not wired into live paths yet; this
document is the integration contract for the main agent. Hyprland reference
paths below are relative to `references/hyprland/src/`.

## API

| Item | Purpose |
| --- | --- |
| `parse_effect(&str) -> Result<RuleEffect, ParseError>` | Parses one Hyprland effect string (`float`, `size 800 600`, `workspace 3`, `tag web`, `idleinhibit focus`, `opacity 0.8`, `rounding! 12`, ...). |
| `RuleEffect::supported()` | Whether Kit has a field to honour the effect today. |
| `RuleMatcher::new(class, title)` / `matches(class, title)` | Full-match glob with `negative:` support; both fields must match. |
| `WindowRule { name, enabled, matcher, effects }` | One rule. |
| `apply_rules(rules, class, title) -> Vec<RuleEffect>` | All matching rules, in order (Hyprland accumulation). |
| `resolve(effects) -> ResolvedEffects` | Last-wins per kind; `tags` accumulate. |
| `ResolvedEffects::window_style()` | Field-for-field mirror into `settings::WindowStyle`. |
| `layout_semantics::*` | `IRect`, `LayoutGaps`, `dwindle_axis`, `smart_split`, `dwindle_rects[_with_axes]`, `master_order`, `master_rects`. |

### Matching is glob, not regex

kitwm has no `regex` dependency (`crates/kitwm/Cargo.toml` — checked; adding
one was out of bounds for this phase). Hyprland uses RE2 `FullMatch` plus a
`negative:` prefix (`desktop/rule/matchEngine/RegexMatchEngine.cpp:6-17`).
The port keeps full-string match + `negative:` and replaces the pattern
language with a glob: `*`/`.*` = any sequence, `?`/`.` = any single char,
`\x` = literal `x`, leading `^`/trailing `$` accepted as no-ops. RE2-only
constructs (`[...]`, `(a|b)`, `+`, `{m,n}`) are parse errors. Matching is
case-sensitive like RE2 — this differs from Kit's current case-insensitive
exact match (bug list #2).

### Dimensions

Hyprland stores `size`/`move`/`min_size`/`max_size` as muParser expression
pairs evaluated against `monitor_w`, `window_w`, `cursor_x`, ... at apply
time (`helpers/math/Expression.cpp:31-47`, `layout/target/WindowTarget.cpp:441-468`).
Kit has no evaluator, so each component is `Dim::Px(i32)`,
`Dim::Percent(f32)` (of the work-area length on that axis), or
`Dim::Expr(String)` (verbatim, `Dim::resolve` returns `None`). Exactly two
whitespace-separated components are required (stricter than Hyprland, whose
right side absorbs trailing junk and fails only when evaluated).

## Effect → Kit field mapping

`ResolvedEffects::window_style()` covers the `WindowStyle` column;
everything else is applied by the integrator to `ClientEntry`
(`crates/kitwm/src/view.rs:80-205`).

| Effect | Resolved field | Kit target | Supported |
| --- | --- | --- | --- |
| `float` / `tile` | `floating` | `WindowStyle.floating` (`settings.rs:633`) / `ClientEntry.floating` | yes |
| `fullscreen` | `fullscreen` | `ClientEntry.fullscreen` (`view.rs:90`) | yes |
| `maximize` | `maximize` | `ClientEntry.maximized` (`view.rs:92`) | yes |
| `fullscreen_state` | `fullscreen_state` | — (no internal/client mode pair) | no |
| `pin` | `pin` | — (closest: `ClientEntry.global`, `view.rs:165`; different contract) | no |
| `noanim` | `no_anim` | `ClientEntry.noanimation` (`view.rs:173`) | yes |
| `dimaround` | `dim_around` | — (no dim render path) | no |
| `idleinhibit` | `idle_inhibit` | — (protocol-driven only, `handlers/mod.rs:120`) | no |
| `size` | `size` | `ClientEntry.float_size` (`view.rs:175`), floating only; tiled pseudo-size dropped | yes |
| `min_size` / `max_size` | `min_size` / `max_size` | — (no per-client size-limit fields) | no |
| `move` / `pos` | `position` | — (closest: remembered free position `view.rs:148`) | no |
| `center` | `center` | — | no |
| `workspace` | `workspace` | `ClientEntry.tags` bit for `Id(n)` (1-based, in range); `Name`/`Special` partial | yes |
| `monitor` | `monitor` | — (single output) | no |
| `tag` | `tags` (accumulates) | — (tags are workspace bitmask, not labels) | no |
| `opacity` | `opacity` | `WindowStyle.opacity` (`settings.rs:671`), active alpha only | yes |
| `bordercolor` / `border_color` | `border_color` | `WindowStyle.border_color` (`settings.rs:644`), `border_gradient`/`border_gradient_unfocused`, `border_angle` (`settings.rs:654`) | yes |
| `rounding` | `rounding` | `WindowStyle.border_radius` (`settings.rs:641`), top-left corner | yes |
| `border_size` | `border_size` | `WindowStyle.border_width` (`settings.rs:639`) | yes |
| `noshadow` | `shadow_enabled = !v` | `WindowStyle.shadow_enabled` (`settings.rs:658`) | yes |

Lossy notes: `WindowStyle` has no solid unfocused border color, so an
inactive color lands in `border_gradient_unfocused`; `rounding` with
non-uniform corners keeps only the top-left radius; `opacity` keeps the
active alpha (inactive/fullscreen alphas are parsed and resolved but have
no per-rule field today).

## Integration patches (for the main agent)

### 1. Settings: compile Python rules into `WindowRule`s

Today `Settings::rule_for` (`settings.rs:1189-1199`) is first-match-wins
exact matching over `RuleConfig` (`settings.rs:591-608`). Add beside it
(not instead of it, for back-compat):

```rust
// settings.rs, near RuleConfig
/// Compiled Hyprland-style rules from `kit.window_rule(class_=..., title=...,
/// effects=[...])` (Python side passes strings through).
pub fn window_rules(&self) -> Vec<crate::rules::WindowRule> { /* parse_effect per effect; collect errors into config_error */ }
```

Python sketch (`python/kitwm/__init__.py:599-605`, new function):

```python
def window_rule(class_=None, title=None, effects=(), name=None):
    _CONFIG.setdefault("window_rules", []).append(
        {"class": class_, "title": title, "effects": list(effects), "name": name})
```

### 2. Map time (`state.rs:3157-3207`, `add_window`)

Replace the `rule_for` field picking at `state.rs:3159-3186` with:

```rust
let effects = crate::rules::apply_rules(&self.window_rules_cached, &app_id, &title);
let resolved = crate::rules::resolve(&effects);
for effect in &resolved.unsupported {
    tracing::debug!(kind = effect.kind(), app_id, "window rule effect not yet supported");
}
let floating = resolved.floating.unwrap_or_else(|| self.settings.appearance.layout == "floating");
let fullscreen = resolved.fullscreen.unwrap_or(false);
let maximized = resolved.maximize.unwrap_or(false);
if let Some(crate::rules::WorkspaceRef::Id(id)) = resolved.workspace {
    if id >= 1 && (id as u32) <= view.tag_count { tags = 1 << (id - 1); }
}
// in the ClientEntry literal at state.rs:3194+:
noanimation: resolved.no_anim.unwrap_or(false),
float_size: resolved.size.as_ref().and_then(|s| resolve_size(s, work_area)), // floating only
style: resolved.window_style(),
```

(`resolve_size` needs the output work area; with `Dim::Expr` it returns
`None` and the size is dropped with a debug log.)

### 3. Config reload (`state.rs:2999-3028`)

Recompute from defaults instead of patching fields, so removing a rule
clears its effects (today stale values persist — bug #3):

```rust
client.floating = resolved.floating.unwrap_or(false); // + arrange below
client.fullscreen = resolved.fullscreen.unwrap_or(false);
client.maximized = resolved.maximize.unwrap_or(false);
client.noanimation = resolved.no_anim.unwrap_or(false);
client.style = resolved.window_style();
client.game_mode = <existing RuleConfig.game_mode path, applied here too>
```

### 4. Title changes

Call the same apply step from `note_window_title` (`state.rs:2712-2734`)
when `changed`, next to `emit_window_event("title", window)` at
`state.rs:2723`, so title matchers re-evaluate (bug #2). Keep Hyprland's
`initial_class`/`initial_title` available as alternate matcher inputs if
the Python layer grows them; the pure matcher only needs two strings.

### 5. kit-layout wiring (dwindle/master)

Exact mapping to the current kit-layout API (`crates/kit-layout/src/lib.rs`):

| Semantics | kit-layout today | Port |
| --- | --- | --- |
| Dwindle ratio | `LayoutOptions::dwindle_split_ratio` (`lib.rs:373`), clamped `0.05..=0.95` (`lib.rs:449-451`) | `split_ratio / 2` — Hyprland's `0.1..=1.9` maps exactly onto the existing clamp. |
| Force split | `dwindle_force_horizontal: Option<bool>` (`lib.rs:376`) | `SplitAxis::SideBySide → Some(true)`, `TopBottom → Some(false)`. |
| Aspect rule | `w >= h` (`dwindle.rs:43`) | `h * split_width_multiplier > w` (`dwindle_axis`); needs a new `LayoutOptions` field for the multiplier (default 1.0 matches today). |
| preserve/smart split | absent; tree rebuilt from order each call (`lib.rs:39-45`, `dwindle.rs:21-38`) | Needs persistent per-split state. Minimum viable: store `Vec<SplitAxis>` + newest-region index on the `View`, pass as `previous`/`cursors` to `dwindle_rects_with_axes`, write back the returned axes. `IRect` → `kit_layout::Rect` is a field copy (`lib.rs:95-104`, f64). |
| Master `mfact` | clamped `0.1..=0.9` (`lib.rs:445-447`), also `state.rs:3058` | Port clamps `0.05..=0.95` (Hyprland resize clamp). Widening changes behaviour for `mfact > 0.9` configs — decide deliberately. |
| Master order | `new_is_master` reverses the whole arrival list (`lib.rs:502-514`) | `master_order`: newest first, rest in arrival order (old master demoted in place). |
| Gaps | `Gaps` (`lib.rs:148-157`), outer once + inner between tiles | `LayoutGaps::apply_outer` mirrors `util::tiled_area`; inner gap subtracted before the ratio, same as `util::split_pair` (`util.rs:118-129`). |

`arrange()`/`arrange_placements()` (`lib.rs:489-499`, `lib.rs:464-481`)
take `&[ClientSpec]` (`lib.rs:260-272`) in arrival order and return rects
in tiling order; `master_rects` here returns *arrival* order, so the
integrator either scatters by `master_order` or re-derives it. The
stack-fill inner-gap behaviour matches `stack.rs:75-105` minus the
secondary-side option.

### Out of scope: scrolling

Hyprland's scrolling layout (`layout/algorithm/tiled/scrolling/`) has
column widths (`scrolling:column_width`, default 0.5), explicit widths,
focus-fitted offsets and wrap-around focus movement
(`config/values/ConfigValues.cpp:830-847`). kit-layout's scroller is the
documented equal-columns simplification (`lib.rs:47-51`). Focus-neighbour
scrolling semantics are deliberately not ported here; they need column
state in the `View`, not a pure rect function.

## Bug audit (current Kit code, as read)

Rules — `settings.rs` / `state.rs` / python layer:

1. **First-match-wins instead of accumulate + last-wins.**
   `Settings::rule_for` returns the first matching rule
   (`settings.rs:1189-1199`, documented "First match wins" at
   `python/kitwm/__init__.py:600`). Hyprland applies *every* matching rule
   in order, later effects overwriting earlier ones per field
   (`WindowRuleApplicator.cpp:567-584` read loop, field writes at
   `464-551`). Any rule after a matching one is dead. Fix: `rules_for`
   returning all matches + `resolve()` (patch 2/3 above); update the
   python docstring.
2. **Exact, case-insensitive matching; never re-evaluated on title change.**
   `rule_for` compares with `eq_ignore_ascii_case` (`settings.rs:1191-1197`),
   so there are no patterns (RE2 full-match in Hyprland,
   `RegexMatchEngine.cpp:15-17`), no `negative:`, and title rules only see
   the title at map time: rules run at `add_window` (`state.rs:3159`),
   config reload (`state.rs:3005`) and decoration-mode changes
   (`handlers/decoration.rs:115`, titlebar field only). A title that
   arrives/changes after map (`note_window_title`, `state.rs:2712-2734`)
   never re-matches. Fix: patches 2+4; note the case-sensitivity change is
   a visible behaviour change for existing configs using mixed-case
   app_ids — glob patterns can pin case explicitly.
3. **Reload patch-up never clears, and skips `game_mode`.**
   The live-reload loop (`state.rs:2999-3028`) only writes fields that are
   `Some`, so deleting a rule (or a title change that un-matches it)
   leaves stale floating/fullscreen/workspace state; `game_mode`
   (`settings.rs:607`) is applied at map (`state.rs:3246-3250`) but not in
   the reload loop at all. Fix: recompute from defaults (patch 3).
4. **Workspace rules silently drop out-of-range ids and ignore the active
   set.** `workspace > tag_count` (or 0) is silently ignored at both call
   sites re-checked at both call sites in `state.rs`, and the reload loop has a
   dead `let _ = active;` in the reload loop. Named/special workspaces are
   inexpressible (`Option<u32>`, `settings.rs:601`). Hyprland takes a
   workspace string and creates/selects by id or name. Fix: warn on drop;
   carry `WorkspaceRef` through (patch 2).
5. **Rule path cannot reach most `WindowStyle` fields.** `RuleConfig`
   (`settings.rs:591-608`) has no size/move/min/max/opacity/border/
   rounding/tag/pin/noanim/idle fields, and `add_window` leaves
   `style: WindowStyle::default()` (`state.rs:3207`) — the rich
   `WindowStyle` (border radius/color, shadow, opacity,
   `settings.rs:631-674`) is only reachable via event handlers
   (`state.rs:2599-2656`). `noanimation` exists on the client
   (`view.rs:173`) but no rule can set it. Fix: patches 1+2.
6. **Swapped doc comments in `expression::WindowData`.**
   `initial_title` is documented "App id/class at map time" and
   `initial_class` "Title at map time" (`expression.rs:56-59`); the values
   are wired correctly (`state.rs:2567-2568`) — docs only, but exactly the
   kind that misleads rule authors.
7. **`matches()` in the expression language is a glob named like regex.**
   `expression.rs:476-482` routes `matches(x, pat)` to a `*`/`?` glob
   (`expression.rs:508-534`). RE2-shaped patterns (`^(a|b)$`) silently match
   literally. Fix: document as glob, or route through `rules::Pattern`
   (which at least errors on unsupported constructs) once wired.
8. **Silent truncation.** `self.rules.truncate(4096)` (`settings.rs:1182`)
   drops rules past 4096 with no log. Low impact; log the drop.
9. **Doc drift in the Python layer.** `kit.rule` documents supported keys
   as app_id/title/floating/titlebar/workspace/fullscreen
   (`python/kitwm/__init__.py:602-603`) but `RuleConfig` also honours
   `maximized` and `game_mode` (`settings.rs:605-607`).

kit-layout (`crates/kit-layout/`):

10. **Dwindle has no per-node state.** `dwindle::arrange` rebuilds the
    spiral from list order every call (`dwindle.rs:21-38`; rationale at
    `lib.rs:39-45`), so `preserve_split`, `smart_split`,
    `split_width_multiplier` and per-node ratios (all in Hyprland's
    `DwindleAlgorithm.cpp:28-61,76-77`) cannot exist, and manual
    split/resize adjustments are lost on every re-arrange. `LayoutOptions`
    only has the global ratio + force flag (`lib.rs:372-376`). Fix:
    persistent split tree/state on the View (patch 5).
11. **`new_is_master` reverses the whole stack.** `tiled_order` reverses
    the arrival list (`lib.rs:502-514`), inverting stack order too.
    Hyprland flags the new window as master and demotes the old master in
    place (`MasterAlgorithm.cpp:236-246`). Affects every layout except
    scrollers, dwindle included (where Hyprland inserts relative to the
    focused window, not global newest-first). Fix: `master_order` for
    master; focus-relative insertion for dwindle needs state (bug 10).
12. **`mfact` clamp narrower than Hyprland's.** `0.1..=0.9`
    (`lib.rs:445-447`, plus `state.rs:3058`) vs Hyprland's `0.05..=0.95`
    resize clamp (`MasterAlgorithm.cpp:370,805`). `mfact 0.95` configs
    silently become 0.9.
13. **Half-gap divergence (documented).** Inner gap is subtracted before
    the ratio (`lib.rs:33-37`, `dwindle.rs:13-16`, `util.rs:118-129`), so
    at ratios ≠ 0.5 the split boundary moves by up to half a gap vs
    mango/Hyprland-space handling. Already documented in-tree; listed for
    completeness since the port above keeps kit-layout's model.
14. **Scroller is equal-columns only** (`lib.rs:47-51`): no
    `column_width` fraction, explicit widths, or focus-fit offset
    (Hyprland `scrolling:` group, `ConfigValues.cpp:830-847`). Acknowledged
    simplification; porting it needs View-level column state.


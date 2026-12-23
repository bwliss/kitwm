//! Hyprland-style workspace objects wrapping the existing tag bitmasks.
//!
//! Phase 2 of the workspace rewrite. This layer does not replace the
//! mango tag model in `view.rs`/`state.rs` yet: `tags: u32` masks and
//! `active_special: Option<String>` remain authoritative for rendering
//! and layout. The manager mirrors them as objects so callers can ask
//! Hyprland-shaped questions (switch, toggle a special, remember the
//! last focused window per workspace, prune empty workspaces, bind a
//! workspace to a monitor) without re-deriving answers from masks.
//! `sync_from_tags` is the temporary reconciler that keeps the two
//! models in step while the transition runs; see `docs/workspaces.md`.
//!
//! Semantics follow the Hyprland reference (`references/hyprland`):
//! numbered regular workspaces are created on demand, a special
//! workspace overlays the active regular one instead of replacing it,
//! toggling the visible special hides it again, persistent regular
//! workspaces survive being empty, and a workspace change restores
//! the window that was focused last time that workspace was active.
//!
//! Window keys are `u64` client ids: `kit_layout::ClientId` (alias of
//! `u64`), stored as `ClientEntry.id` in `view.rs` and minted from
//! `Kitwm::next_client_id` in `state.rs`. Smithay `Window` handles
//! stay in `state.rs`; this module never sees them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// Highest valid numbered workspace id.
///
/// The tag-bit mapping reserves the top bit of a `u64` mask, so the
/// guard is `workspace_count <= 63`: ids `1..=63` have a tag bit,
/// id 64 and above are rejected instead of wrapping the shift.
pub const MAX_NUMBERED_WORKSPACE: u32 = 63;

/// Tag bit for numbered workspace `n` in the future `u64` mask model.
///
/// Returns `None` for `n == 0` and for `n > MAX_NUMBERED_WORKSPACE`.
#[must_use]
pub fn numbered_tag_bit_u64(n: u32) -> Option<u64> {
    if n == 0 || n > MAX_NUMBERED_WORKSPACE {
        return None;
    }
    Some(1_u64 << (n - 1))
}

/// Tag bit for numbered workspace `n` in today's `u32` mask model.
///
/// Equivalent to `1_u32 << (n - 1)` for `n <= 31`; `None` above that,
/// which is exactly the current ceiling imposed by the `u32` masks in
/// `view.rs` (`settings.rs` clamps `workspace_count` to 31 today).
#[must_use]
pub fn numbered_tag_bit_u32(n: u32) -> Option<u32> {
    if n == 0 || n > 31 {
        return None;
    }
    Some(1_u32 << (n - 1))
}

/// Identity of a workspace, Hyprland-style.
///
/// Numbered workspaces carry a positive id (`1..=63`), specials a
/// slot allocated by the manager (encoded negative in `raw()`), and
/// name-based regular workspaces are addressed by name. Special and
/// named workspaces deliberately have no tag bit: specials overlay a
/// regular workspace and named workspaces are not mask-addressed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceId {
    /// Numbered regular workspace, `1..=MAX_NUMBERED_WORKSPACE`.
    Numbered(u32),
    /// Special workspace slot, allocated from 1 upwards, never reused.
    Special(u32),
    /// Name-based regular workspace (`name:foo` in Hyprland terms).
    Named(String),
}

impl WorkspaceId {
    /// Numbered id for workspace `n`, validating the `<= 63` guard.
    #[must_use]
    pub fn numbered(n: u32) -> Option<Self> {
        numbered_tag_bit_u64(n).map(|_| Self::Numbered(n))
    }

    /// Special id for manager-allocated slot `slot` (must be >= 1).
    #[must_use]
    pub const fn special(slot: u32) -> Option<Self> {
        if slot == 0 {
            None
        } else {
            Some(Self::Special(slot))
        }
    }

    /// Name-based regular id for `name` (stored verbatim). The
    /// manager's `ensure_named` rejects empty names; this constructor
    /// stays total for lookup-by-id call sites.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self::Named(name.into())
    }

    /// Whether this id addresses a special workspace.
    #[must_use]
    pub const fn is_special(&self) -> bool {
        matches!(self, Self::Special(_))
    }

    /// Whether this id addresses a regular (numbered or named) workspace.
    #[must_use]
    pub const fn is_regular(&self) -> bool {
        !self.is_special()
    }

    /// Whether this is an in-range numbered id.
    #[must_use]
    pub fn is_valid_numbered(&self) -> bool {
        matches!(self, Self::Numbered(n) if numbered_tag_bit_u64(*n).is_some())
    }

    /// Numbered value, for regular numbered ids only.
    #[must_use]
    pub const fn numbered_value(&self) -> Option<u32> {
        match self {
            Self::Numbered(n) => Some(*n),
            _ => None,
        }
    }

    /// Tag bit in the `u64` model; `None` for specials and named ids.
    #[must_use]
    pub fn tag_bit_u64(&self) -> Option<u64> {
        match self {
            Self::Numbered(n) => numbered_tag_bit_u64(*n),
            Self::Special(_) | Self::Named(_) => None,
        }
    }

    /// Tag bit in today's `u32` model; `None` beyond workspace 31 and
    /// for specials/named ids.
    #[must_use]
    pub fn tag_bit_u32(&self) -> Option<u32> {
        match self {
            Self::Numbered(n) => numbered_tag_bit_u32(*n),
            Self::Special(_) | Self::Named(_) => None,
        }
    }

    /// Zero-based tag index for the existing `switch_tag(index)` call
    /// sites (workspace 1 is index 0 there).
    #[must_use]
    pub fn tag_index(&self) -> Option<u32> {
        self.numbered_value().and_then(|n| {
            if n >= 1 && n <= MAX_NUMBERED_WORKSPACE {
                Some(n - 1)
            } else {
                None
            }
        })
    }

    /// Workspace id for a zero-based tag index used by `switch_tag`.
    #[must_use]
    pub fn from_tag_index(index: u32) -> Option<Self> {
        Self::numbered(index.checked_add(1)?)
    }

    /// Classic Hyprland raw encoding: positive numbered, negative
    /// special slot, zero for name-addressed regular workspaces.
    #[must_use]
    pub const fn raw(&self) -> i32 {
        match self {
            Self::Numbered(n) => *n as i32,
            Self::Special(slot) => -(*slot as i32),
            Self::Named(_) => 0,
        }
    }

    /// Inverse of `raw()` for numbered and special ids. Named ids
    /// cannot be recovered from a raw value and are not produced here.
    #[must_use]
    pub fn from_raw(raw: i32) -> Option<Self> {
        if raw > 0 {
            Self::numbered(raw as u32)
        } else if raw < 0 {
            Self::special(raw.unsigned_abs())
        } else {
            None
        }
    }
}

/// One workspace object: a regular numbered/named workspace or a special.
#[derive(Clone, Debug)]
pub struct Workspace {
    /// Identity of this workspace.
    pub id: WorkspaceId,
    /// Display/addressable bare name: the name of a named regular
    /// workspace, the bare name of a special (`"scratchpad"`, not
    /// `"special:scratchpad"`), or an optional rename of a numbered
    /// workspace. `None` for a plain numbered workspace.
    pub name: Option<String>,
    /// Output name this workspace belongs to (e.g. `"eDP-1"`), when known.
    pub monitor: Option<String>,
    /// Persistent workspaces are never pruned while empty. Specials
    /// are never persistent.
    pub persistent: bool,
    /// Client ids (`kit_layout::ClientId`) living on this workspace.
    pub windows: BTreeSet<u64>,
    /// Last window focused while this workspace was active, for
    /// focus restore on switch-back. Validated against `windows`
    /// before use, so a stale id simply yields no restore target.
    pub last_focused_window: Option<u64>,
    /// When the workspace object was created.
    pub created_at: Instant,
    /// When the workspace was last switched to or focused in.
    pub last_active_at: Instant,
}

impl Workspace {
    /// A plain numbered workspace. `None` outside `1..=63`.
    #[must_use]
    pub fn numbered(n: u32) -> Option<Self> {
        let now = Instant::now();
        Some(Self {
            id: WorkspaceId::numbered(n)?,
            name: None,
            monitor: None,
            persistent: false,
            windows: BTreeSet::new(),
            last_focused_window: None,
            created_at: now,
            last_active_at: now,
        })
    }

    /// A special workspace for `slot` with bare `name`
    /// (`"scratchpad"` for the unnamed special, mirroring Hyprland's
    /// `special:` empty-name convention where an empty bare name is
    /// stored as `"special"`).
    #[must_use]
    pub fn special(slot: u32, name: impl Into<String>) -> Option<Self> {
        let now = Instant::now();
        let name = name.into();
        let name = if name.is_empty() {
            "special".to_string()
        } else {
            name
        };
        Some(Self {
            id: WorkspaceId::special(slot)?,
            name: Some(name),
            monitor: None,
            persistent: false,
            windows: BTreeSet::new(),
            last_focused_window: None,
            created_at: now,
            last_active_at: now,
        })
    }

    /// A name-based regular workspace.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        let now = Instant::now();
        Self {
            id: WorkspaceId::Named(name.clone()),
            name: Some(name),
            monitor: None,
            persistent: false,
            windows: BTreeSet::new(),
            last_focused_window: None,
            created_at: now,
            last_active_at: now,
        }
    }

    /// Whether this is a special workspace (derived from the id, the
    /// single source of truth; there is no separate mutable flag).
    #[must_use]
    pub const fn is_special(&self) -> bool {
        self.id.is_special()
    }

    /// Whether this is a name-based regular workspace.
    #[must_use]
    pub const fn is_named(&self) -> bool {
        matches!(self.id, WorkspaceId::Named(_))
    }

    /// Tag bit in the `u64` model, compatible with the future mask.
    #[must_use]
    pub fn tag_bit(&self) -> Option<u64> {
        self.id.tag_bit_u64()
    }

    /// Tag bit in today's `u32` model.
    #[must_use]
    pub fn tag_bit_u32(&self) -> Option<u32> {
        self.id.tag_bit_u32()
    }

    /// Window to refocus when switching back to this workspace: the
    /// remembered last-focused window, if it still lives here.
    #[must_use]
    pub fn focus_restore(&self) -> Option<u64> {
        self.last_focused_window
            .filter(|window| self.windows.contains(window))
    }

    /// Hyprland addressable name: `"3"`, `"name:foo"` is not used —
    /// named regular workspaces address by their bare name, specials
    /// by `"special:<bare>"`, numbered by their number unless renamed.
    #[must_use]
    pub fn addressable_name(&self) -> String {
        match &self.id {
            WorkspaceId::Numbered(n) => match &self.name {
                Some(name) => name.clone(),
                None => n.to_string(),
            },
            WorkspaceId::Special(_) => {
                format!("special:{}", self.name.as_deref().unwrap_or("special"))
            }
            WorkspaceId::Named(name) => name.clone(),
        }
    }
}

/// Result of a workspace switch request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// Already on the requested workspace; nothing changed.
    Noop {
        /// Effective visible workspace after the call.
        current: Option<WorkspaceId>,
    },
    /// Switched to a regular workspace (a visible special, if any,
    /// was hidden as part of the switch).
    Switched {
        /// Regular workspace active before the switch.
        from: Option<WorkspaceId>,
        /// Regular workspace active after the switch.
        to: WorkspaceId,
        /// Special hidden by this switch, if one was showing.
        hidden_special: Option<WorkspaceId>,
        /// Window to focus on the target, if one is remembered.
        focus_restore: Option<u64>,
    },
    /// A special workspace became visible over the current regular one.
    SpecialShown {
        /// The special now showing.
        special: WorkspaceId,
        /// Regular workspace it overlays.
        overlay: Option<WorkspaceId>,
        /// Window to focus inside the special, if remembered.
        focus_restore: Option<u64>,
    },
    /// The visible special was hidden; focus returns underneath.
    SpecialHidden {
        /// The special that was showing.
        special: WorkspaceId,
        /// Regular workspace underneath, now visible again.
        restored: Option<WorkspaceId>,
        /// Window to refocus underneath, if remembered.
        focus_restore: Option<u64>,
    },
}

/// Result of moving a window between workspaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveOutcome {
    /// Workspace the window was taken from, if it was tracked.
    pub from: Option<WorkspaceId>,
    /// Workspace the window now lives on.
    pub to: WorkspaceId,
}

/// Report from the temporary `sync_from_tags` reconciler.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Workspaces created by this sync.
    pub created: Vec<WorkspaceId>,
    /// Windows whose workspace membership changed.
    pub windows_moved: usize,
    /// Whether the current regular workspace changed.
    pub current_changed: bool,
}

/// In-flight workspace swipe, preview only.
///
/// Mirrors Hyprland's unified swipe gesture: `begin` records the
/// origin without switching (the origin stays active while the
/// neighbour previews), `update_swipe` clamps progress to `0..=1`,
/// and `end_swipe` either commits past the threshold or cancels back
/// to the origin. Rendering consumes `progress` plus
/// `swipe_offsets`; this state machine never switches on update.
#[derive(Clone, Debug, PartialEq)]
pub struct SwipeState {
    /// Workspace the swipe started from (still active).
    pub from: WorkspaceId,
    /// Workspace the swipe is heading to.
    pub to: WorkspaceId,
    /// Current progress toward `to`, clamped to `0.0..=1.0`.
    pub progress: f64,
}

/// Outcome of ending a swipe: the workspace that ends up active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwipeOutcome {
    /// Progress reached the threshold; now switched to the target.
    Committed(WorkspaceId),
    /// Cancelled; still on the origin workspace.
    Cancelled(WorkspaceId),
}

/// Pure swipe offsets for one frame, along the slide axis.
///
/// Returns `(from_offset, to_offset)` in the same sign convention as
/// `workspace::Transition` with `direction` folded in: at progress 0
/// the origin rests at 0 and the target waits a full `extent` away;
/// at progress 1 the target rests at 0 and the origin has travelled
/// the full extent. `direction` is aggregate slide direction
/// (`-1.0` toward lower coordinates, `+1.0` toward higher).
#[must_use]
#[allow(dead_code)] // Geometry helper retained for workspace swipe animations.
pub fn swipe_offsets(progress: f64, extent: f64, direction: f64) -> (f64, f64) {
    let progress = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let extent = if extent.is_finite() { extent } else { 0.0 };
    let direction = if direction.is_finite() && direction != 0.0 {
        direction.signum()
    } else {
        1.0
    };
    (
        extent * progress * direction,
        -extent * (1.0 - progress) * direction,
    )
}

/// Default swipe commit threshold as a progress fraction.
///
/// Matches the threshold the touchpad gesture already uses in
/// `state.rs` (commit at 35% of the travel) so integrating the state
/// machine here does not change gesture feel. Hyprland expresses the
/// same idea as `workspace_swipe_cancel_ratio`; callers that want
/// that knob can pass their own threshold to `end_swipe`.
pub const SWIPE_COMMIT_THRESHOLD: f64 = 0.35;

/// Ordered workspace registry for one output (one `View` today).
///
/// Invariants maintained by every mutating method:
/// - ids are unique; specials get monotonically allocated slots that
///   are never reused, so a stale special id can never alias a new one;
/// - at most one special is visible, overlaid on `current`;
/// - `current`, when set, is a regular workspace present in the map;
/// - a window id lives in at most one workspace's `windows` set.
#[derive(Clone, Debug)]
pub struct WorkspaceManager {
    workspaces: BTreeMap<WorkspaceId, Workspace>,
    /// Active regular workspace (underneath any visible special).
    current: Option<WorkspaceId>,
    /// Regular workspace active before the last regular switch.
    previous: Option<WorkspaceId>,
    /// Special currently overlaying `current`, if any.
    visible_special: Option<WorkspaceId>,
    /// Next special slot to allocate.
    next_special_slot: u32,
    /// Explicit workspace -> monitor-name bindings (Hyprland
    /// `workspace = <selector>, monitor:<name>` rules). Bindings win
    /// over a workspace's own `monitor` field for lookups.
    monitor_bindings: BTreeMap<WorkspaceId, String>,
    /// In-flight swipe preview, if any.
    swipe: Option<SwipeState>,
}

impl Default for WorkspaceManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceManager {
    /// An empty manager with no current workspace.
    #[must_use]
    pub fn new() -> Self {
        Self {
            workspaces: BTreeMap::new(),
            current: None,
            previous: None,
            visible_special: None,
            next_special_slot: 1,
            monitor_bindings: BTreeMap::new(),
            swipe: None,
        }
    }

    /// A manager with numbered workspaces `1..=count` created and
    /// workspace 1 current. `count` is clamped to the `<= 63` guard
    /// (and 0 yields an empty manager), mirroring how the settings
    /// clamp on `workspace_count` should behave at integration time.
    #[must_use]
    pub fn with_numbered_count(count: u32, monitor: Option<&str>) -> Self {
        let mut manager = Self::new();
        let count = count.min(MAX_NUMBERED_WORKSPACE);
        for n in 1..=count {
            manager.ensure_numbered(n);
            if let Some(monitor) = monitor {
                manager.set_workspace_monitor(&WorkspaceId::Numbered(n), monitor);
            }
        }
        if count >= 1 {
            manager.current = Some(WorkspaceId::Numbered(1));
        }
        manager
    }

    /// All workspace ids in registry order (numbered, then specials,
    /// then named — the `WorkspaceId` ordering).
    #[must_use]
    pub fn ids(&self) -> Vec<WorkspaceId> {
        self.workspaces.keys().cloned().collect()
    }

    /// Number of registered workspaces.
    #[must_use]
    pub fn len(&self) -> usize {
        self.workspaces.len()
    }

    /// Whether no workspaces are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.workspaces.is_empty()
    }

    /// Look up a workspace by id.
    #[must_use]
    pub fn get(&self, id: &WorkspaceId) -> Option<&Workspace> {
        self.workspaces.get(id)
    }

    /// Look up a workspace mutably by id.
    #[must_use]
    pub fn get_mut(&mut self, id: &WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.get_mut(id)
    }

    /// Iterate all workspaces in id order.
    pub fn iter(&self) -> impl Iterator<Item = &Workspace> {
        self.workspaces.values()
    }

    /// Active regular workspace (underneath a visible special).
    #[must_use]
    pub const fn active_regular(&self) -> Option<&WorkspaceId> {
        self.current.as_ref()
    }

    /// Regular workspace active before the last regular switch.
    #[must_use]
    pub const fn previous(&self) -> Option<&WorkspaceId> {
        self.previous.as_ref()
    }

    /// Special currently showing, if any.
    #[must_use]
    pub const fn visible_special(&self) -> Option<&WorkspaceId> {
        self.visible_special.as_ref()
    }

    /// Regular workspace the visible special overlays.
    #[must_use]
    pub const fn special_overlay(&self) -> Option<&WorkspaceId> {
        self.current.as_ref()
    }

    /// Effective visible workspace: the special if one shows, else
    /// the active regular workspace.
    #[must_use]
    pub fn visible(&self) -> Option<WorkspaceId> {
        self.visible_special
            .clone()
            .or_else(|| self.current.clone())
    }

    /// Whether a special workspace is currently visible.
    #[must_use]
    pub const fn is_special_visible(&self) -> bool {
        self.visible_special.is_some()
    }

    /// Create numbered workspace `n` if missing; `None` outside the
    /// `1..=63` guard. Returns the (possibly pre-existing) id.
    pub fn ensure_numbered(&mut self, n: u32) -> Option<WorkspaceId> {
        let id = WorkspaceId::numbered(n)?;
        self.workspaces
            .entry(id.clone())
            .or_insert_with(|| Workspace::numbered(n).expect("numbered() validated above"));
        Some(id)
    }

    /// Create the named regular workspace `name` if missing.
    /// Returns `None` for an empty name.
    pub fn ensure_named(&mut self, name: &str) -> Option<WorkspaceId> {
        if name.is_empty() {
            return None;
        }
        let id = WorkspaceId::Named(name.to_string());
        self.workspaces
            .entry(id.clone())
            .or_insert_with(|| Workspace::named(name.to_string()));
        Some(id)
    }

    /// Create the special workspace with bare `name` if missing and
    /// return its id. Lookup is by bare name (`"special:x"` is also
    /// accepted and stripped). An empty name means Hyprland's
    /// unnamed special, stored as `"special"`.
    pub fn ensure_special(&mut self, name: &str) -> WorkspaceId {
        let bare = bare_special_name(name);
        if let Some(id) = self.special_id_by_name(&bare) {
            return id;
        }
        let slot = self.next_special_slot;
        self.next_special_slot = self.next_special_slot.saturating_add(1).max(1);
        let workspace = Workspace::special(slot, bare.clone()).expect("fresh slot is non-zero");
        let id = workspace.id.clone();
        self.workspaces.insert(id.clone(), workspace);
        id
    }

    /// Id of the special with bare `name`, if one exists.
    #[must_use]
    pub fn special_id_by_name(&self, name: &str) -> Option<WorkspaceId> {
        let bare = bare_special_name(name);
        self.workspaces
            .values()
            .find(|ws| ws.is_special() && ws.name.as_deref() == Some(bare.as_str()))
            .map(|ws| ws.id.clone())
    }

    /// Look up a workspace by name, accepting: a named regular
    /// workspace's name, a numbered workspace's rename or its number
    /// as a string (`"3"`), and a special's bare name or full
    /// `"special:<bare>"` address. Exact name matches win over the
    /// numeric reading in registry order.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&Workspace> {
        if let Some(ws) = self
            .workspaces
            .values()
            .find(|ws| ws.name.as_deref() == Some(name))
        {
            return Some(ws);
        }
        if let Some(ws) = self.special_id_by_name(name).and_then(|id| self.get(&id)) {
            return Some(ws);
        }
        if let Ok(n) = name.parse::<u32>() {
            if let Some(id) = WorkspaceId::numbered(n) {
                return self.get(&id);
            }
        }
        None
    }

    /// Ensure the workspace for `id` exists (regular numbered and
    /// special ids are created on demand, Hyprland-style; named ids
    /// are created from their embedded name). Returns `false` for an
    /// out-of-guard numbered id.
    pub fn ensure(&mut self, id: &WorkspaceId) -> bool {
        match id {
            WorkspaceId::Numbered(n) => self.ensure_numbered(*n).is_some(),
            WorkspaceId::Special(slot) => {
                if !self.workspaces.contains_key(id) {
                    let Some(workspace) = Workspace::special(*slot, "special") else {
                        return false;
                    };
                    self.workspaces.insert(id.clone(), workspace);
                    self.next_special_slot = self.next_special_slot.max(slot.saturating_add(1));
                }
                true
            }
            WorkspaceId::Named(name) => self.ensure_named(name).is_some(),
        }
    }

    /// Switch to a workspace, Hyprland semantics:
    ///
    /// - switching to the already-active regular workspace is a
    ///   no-op (unless a special is showing, in which case naming the
    ///   underlying regular workspace hides the special);
    /// - switching to a special toggles it: showing it overlays it on
    ///   the current regular workspace, naming the visible special
    ///   hides it and restores focus underneath;
    /// - switching to a different regular workspace hides any
    ///   visible special, records the old regular as `previous`, and
    ///   reports the target's remembered focus window.
    ///
    /// Missing workspaces are created on demand (numbered/special),
    /// as Hyprland does. Out-of-guard numbered ids are a no-op.
    pub fn switch_to(&mut self, id: &WorkspaceId) -> SwitchOutcome {
        if let WorkspaceId::Numbered(n) = id {
            if numbered_tag_bit_u64(*n).is_none() {
                return SwitchOutcome::Noop {
                    current: self.visible(),
                };
            }
        }
        if id.is_special() {
            return self.toggle_special_id(id);
        }
        if !self.ensure(id) {
            return SwitchOutcome::Noop {
                current: self.visible(),
            };
        }
        let hidden_special = self.visible_special.take();
        let from = self.current.clone();
        if from.as_ref() == Some(id) && hidden_special.is_none() {
            return SwitchOutcome::Noop {
                current: self.visible(),
            };
        }
        if from.as_ref() != Some(id) {
            self.previous = from.clone();
        }
        self.current = Some(id.clone());
        let focus_restore = match self.get_mut(id) {
            Some(ws) => {
                ws.last_active_at = Instant::now();
                ws.focus_restore()
            }
            None => None,
        };
        match hidden_special {
            Some(special) if from.as_ref() == Some(id) => SwitchOutcome::SpecialHidden {
                special,
                restored: self.current.clone(),
                focus_restore,
            },
            hidden => SwitchOutcome::Switched {
                from,
                to: id.clone(),
                hidden_special: hidden,
                focus_restore,
            },
        }
    }

    /// Toggle the special with bare `name` (or `"special:<name>"`):
    /// show it if hidden, hide it if it is the visible one. Showing a
    /// different special replaces the visible one, as in Hyprland.
    pub fn toggle_special_by_name(&mut self, name: &str) -> SwitchOutcome {
        let id = self.ensure_special(name);
        self.toggle_special_id(&id)
    }

    /// Toggle a special by id (created on demand if missing).
    pub fn toggle_special_id(&mut self, id: &WorkspaceId) -> SwitchOutcome {
        if !id.is_special() {
            return SwitchOutcome::Noop {
                current: self.visible(),
            };
        }
        self.ensure(id);
        if self.visible_special.as_ref() == Some(id) {
            return self.hide_special();
        }
        self.visible_special = Some(id.clone());
        let focus_restore = self.get(id).and_then(Workspace::focus_restore);
        if let Some(ws) = self.get_mut(id) {
            ws.last_active_at = Instant::now();
        }
        SwitchOutcome::SpecialShown {
            special: id.clone(),
            overlay: self.current.clone(),
            focus_restore,
        }
    }

    /// Hide the visible special, restoring focus underneath.
    /// A no-op outcome when nothing is showing.
    pub fn hide_special(&mut self) -> SwitchOutcome {
        let Some(special) = self.visible_special.take() else {
            return SwitchOutcome::Noop {
                current: self.visible(),
            };
        };
        let restored = self.current.clone();
        let focus_restore = restored
            .as_ref()
            .and_then(|id| self.get(id))
            .and_then(Workspace::focus_restore);
        SwitchOutcome::SpecialHidden {
            special,
            restored,
            focus_restore,
        }
    }

    /// Mark `persistent` on a regular workspace. Specials refuse
    /// (Hyprland persistent rules apply to regular workspaces only);
    /// returns whether the flag was set to the requested value.
    pub fn set_persistent(&mut self, id: &WorkspaceId, persistent: bool) -> bool {
        if id.is_special() {
            return false;
        }
        match self.get_mut(id) {
            Some(ws) => {
                ws.persistent = persistent;
                true
            }
            None => false,
        }
    }

    /// Remove empty ephemeral regular workspaces, Hyprland-style:
    /// non-persistent, unnamed, empty numbered workspaces that are
    /// neither current nor previous are destroyed. Persistent
    /// workspaces, named workspaces, specials (empty or not), and
    /// the current/previous regular workspaces always survive.
    /// Returns the removed ids in registry order.
    pub fn prune_ephemeral(&mut self) -> Vec<WorkspaceId> {
        let keep_regular: BTreeSet<WorkspaceId> = [self.current.clone(), self.previous.clone()]
            .into_iter()
            .flatten()
            .collect();
        let removed: Vec<WorkspaceId> = self
            .workspaces
            .values()
            .filter(|ws| {
                !ws.is_special()
                    && !ws.persistent
                    && !ws.is_named()
                    && ws.name.is_none()
                    && ws.windows.is_empty()
                    && !keep_regular.contains(&ws.id)
            })
            .map(|ws| ws.id.clone())
            .collect();
        for id in &removed {
            self.workspaces.remove(id);
            self.monitor_bindings.remove(id);
        }
        removed
    }

    /// Bind a workspace to a monitor name (Hyprland workspace rules).
    /// Also records the monitor on the workspace when it exists.
    pub fn bind_to_monitor(&mut self, id: &WorkspaceId, monitor: impl Into<String>) {
        let monitor = monitor.into();
        self.monitor_bindings.insert(id.clone(), monitor.clone());
        if let Some(ws) = self.get_mut(id) {
            ws.monitor = Some(monitor);
        }
    }

    /// Monitor name explicitly bound to a workspace, if any.
    #[must_use]
    pub fn bound_monitor(&self, id: &WorkspaceId) -> Option<&str> {
        self.monitor_bindings.get(id).map(String::as_str)
    }

    /// Effective monitor for a workspace: explicit binding first,
    /// then the monitor recorded on the workspace itself.
    #[must_use]
    pub fn monitor_of(&self, id: &WorkspaceId) -> Option<&str> {
        self.bound_monitor(id)
            .or_else(|| self.get(id).and_then(|ws| ws.monitor.as_deref()))
    }

    /// First workspace (registry order) bound to `monitor`.
    #[must_use]
    pub fn workspace_bound_to_monitor(&self, monitor: &str) -> Option<WorkspaceId> {
        self.monitor_bindings
            .iter()
            .find(|(_, bound)| bound.as_str() == monitor)
            .map(|(id, _)| id.clone())
            .or_else(|| {
                self.workspaces
                    .values()
                    .find(|ws| ws.monitor.as_deref() == Some(monitor))
                    .map(|ws| ws.id.clone())
            })
    }

    /// Record the monitor a workspace lives on without a rule
    /// binding (output assignment bookkeeping).
    pub fn set_workspace_monitor(&mut self, id: &WorkspaceId, monitor: &str) {
        if let Some(ws) = self.get_mut(id) {
            ws.monitor = Some(monitor.to_string());
        }
    }

    /// Workspace currently containing `window`, if tracked.
    #[must_use]
    pub fn workspace_of(&self, window: u64) -> Option<WorkspaceId> {
        self.workspaces
            .values()
            .find(|ws| ws.windows.contains(&window))
            .map(|ws| ws.id.clone())
    }

    /// Add `window` to workspace `id`, creating the workspace on
    /// demand. A window tracked elsewhere is moved (single
    /// membership invariant). Returns `false` for an invalid id.
    /// Adding does not record focus; call `record_focus` for that.
    pub fn add_window(&mut self, id: &WorkspaceId, window: u64) -> bool {
        if !self.ensure(id) {
            return false;
        }
        if let Some(existing) = self.workspace_of(window) {
            if existing != *id {
                self.move_window_to(window, id, false);
                return true;
            }
            return true;
        }
        if let Some(ws) = self.get_mut(id) {
            ws.windows.insert(window);
        }
        true
    }

    /// Remove `window` from whichever workspace holds it. Clears the
    /// source workspace's remembered focus if it pointed here.
    /// Returns the source workspace id.
    pub fn remove_window(&mut self, window: u64) -> Option<WorkspaceId> {
        let source = self.workspace_of(window)?;
        if let Some(ws) = self.get_mut(&source) {
            ws.windows.remove(&window);
            if ws.last_focused_window == Some(window) {
                ws.last_focused_window = None;
            }
        }
        Some(source)
    }

    /// Move `window` to workspace `to`, updating both window sets.
    /// The source's remembered focus is cleared when it pointed at
    /// the moved window. With `follow`, the window is also recorded
    /// as the target's last-focused window (move-and-follow binds).
    /// Returns `None` when the target id is invalid.
    pub fn move_window_to(
        &mut self,
        window: u64,
        to: &WorkspaceId,
        follow: bool,
    ) -> Option<MoveOutcome> {
        if !self.ensure(to) {
            return None;
        }
        let from = self.workspace_of(window);
        if let Some(source) = &from {
            if source != to {
                if let Some(ws) = self.get_mut(source) {
                    ws.windows.remove(&window);
                    if ws.last_focused_window == Some(window) {
                        ws.last_focused_window = None;
                    }
                }
            }
        }
        if let Some(ws) = self.get_mut(to) {
            ws.windows.insert(window);
            if follow {
                ws.last_focused_window = Some(window);
                ws.last_active_at = Instant::now();
            }
        }
        Some(MoveOutcome {
            from,
            to: to.clone(),
        })
    }

    /// Record `window` as the last-focused window of the workspace
    /// containing it. Returns that workspace, or `None` if untracked.
    pub fn record_focus(&mut self, window: u64) -> Option<WorkspaceId> {
        let id = self.workspace_of(window)?;
        if let Some(ws) = self.get_mut(&id) {
            ws.last_focused_window = Some(window);
            ws.last_active_at = Instant::now();
        }
        Some(id)
    }

    /// Window to refocus when returning to `id`, if remembered and
    /// still on that workspace.
    #[must_use]
    pub fn focus_restore_for(&self, id: &WorkspaceId) -> Option<u64> {
        self.get(id).and_then(Workspace::focus_restore)
    }

    /// Begin a swipe preview from `from` to `to`.
    ///
    /// Mirrors Hyprland's gesture begin: the origin must be the
    /// active regular workspace, no special may be showing (special
    /// swipes are a separate gesture), the target must be a regular
    /// workspace other than the origin, and only one swipe may run
    /// at a time. Beginning does not switch; `from` stays active
    /// until `end_swipe` commits. Returns the state on success.
    pub fn begin_swipe(&mut self, from: &WorkspaceId, to: &WorkspaceId) -> Option<&SwipeState> {
        if self.swipe.is_some() || self.visible_special.is_some() {
            return None;
        }
        if from.is_special() || to.is_special() || from == to {
            return None;
        }
        if self.current.as_ref() != Some(from) {
            return None;
        }
        if !self.ensure(to) {
            return None;
        }
        self.swipe = Some(SwipeState {
            from: from.clone(),
            to: to.clone(),
            progress: 0.0,
        });
        self.swipe.as_ref()
    }

    /// Current swipe state, if a swipe is in flight.
    #[must_use]
    pub const fn swipe_state(&self) -> Option<&SwipeState> {
        self.swipe.as_ref()
    }

    /// Update swipe progress toward the target. Non-finite input is
    /// treated as 0 (a hostile gesture value cancels the preview
    /// rather than poisoning offsets); finite input clamps to
    /// `0.0..=1.0`. Returns the stored progress.
    pub fn update_swipe(&mut self, progress: f64) -> Option<f64> {
        let state = self.swipe.as_mut()?;
        state.progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(state.progress)
    }

    /// Whether the in-flight swipe would commit at `threshold`
    /// (progress at or past it). Hyprland compares against
    /// `1 - workspace_swipe_cancel_ratio` of the swipe distance plus
    /// a minimum-speed force; the speed term is the renderer's, so
    /// here only the distance term lives.
    #[must_use]
    pub fn swipe_should_commit(&self, threshold: f64) -> bool {
        match &self.swipe {
            Some(state) => state.progress >= threshold,
            None => false,
        }
    }

    /// End the swipe. At or past `threshold` progress this commits:
    /// the target becomes current (through `switch_to`, so
    /// `previous` and special-hiding semantics apply) and the result
    /// is `Committed(to)`. Below it, the swipe cancels back to the
    /// origin untouched. Returns `None` when no swipe is running.
    pub fn end_swipe(&mut self, threshold: f64) -> Option<SwipeOutcome> {
        let state = self.swipe.take()?;
        if state.progress >= threshold {
            self.switch_to(&state.to);
            Some(SwipeOutcome::Committed(state.to))
        } else {
            Some(SwipeOutcome::Cancelled(state.from))
        }
    }

    /// Cancel the swipe unconditionally, staying on the origin.
    /// Returns the workspace that remains active.
    pub fn cancel_swipe(&mut self) -> Option<SwipeOutcome> {
        self.swipe
            .take()
            .map(|state| SwipeOutcome::Cancelled(state.from))
    }

    /// Numbered workspace ids set in a `u64` tag mask, lowest first.
    /// Bits above the `<= 63` guard (bit 63, workspace 64) are skipped.
    #[must_use]
    pub fn from_tags(tags: u64) -> Vec<WorkspaceId> {
        (1..=MAX_NUMBERED_WORKSPACE)
            .filter(|n| tags & (1_u64 << (n - 1)) != 0)
            .filter_map(WorkspaceId::numbered)
            .collect()
    }

    /// Fold workspace ids into a `u64` tag mask. Special and named
    /// ids contribute no bit (they have no mask equivalent).
    #[must_use]
    pub fn to_tags<'a>(ids: impl IntoIterator<Item = &'a WorkspaceId>) -> u64 {
        ids.into_iter()
            .fold(0_u64, |mask, id| match id.tag_bit_u64() {
                Some(bit) => mask | bit,
                None => mask,
            })
    }

    /// `from_tags` for today's `u32` masks (workspaces 1..=31).
    #[must_use]
    pub fn from_tags_u32(tags: u32) -> Vec<WorkspaceId> {
        (1..=31)
            .filter(|n| tags & (1_u32 << (n - 1)) != 0)
            .filter_map(WorkspaceId::numbered)
            .collect()
    }

    /// Fold workspace ids into today's `u32` mask; ids above 31 and
    /// specials/named contribute no bit.
    #[must_use]
    pub fn to_tags_u32<'a>(ids: impl IntoIterator<Item = &'a WorkspaceId>) -> u32 {
        ids.into_iter()
            .fold(0_u32, |mask, id| match id.tag_bit_u32() {
                Some(bit) => mask | bit,
                None => mask,
            })
    }

    /// Tag mask of the active regular workspace in the `u64` model.
    /// Zero when nothing is active or the active workspace is named.
    #[must_use]
    pub fn active_tags_u64(&self) -> u64 {
        self.current
            .as_ref()
            .and_then(|id| id.tag_bit_u64())
            .unwrap_or(0)
    }

    /// Tag mask of the active regular workspace in today's `u32`
    /// model. Zero for named actives and for workspaces above 31.
    #[must_use]
    pub fn active_tags_u32(&self) -> u32 {
        self.current
            .as_ref()
            .and_then(|id| id.tag_bit_u32())
            .unwrap_or(0)
    }

    /// Temporary reconciler: rebuild membership/current from the tag
    /// model's masks while both models coexist.
    ///
    /// - `active_tags` holds one `u64` mask per view (today's `u32`
    ///   `active_tags` widened by the caller); the union's set bits
    ///   ensure numbered workspaces, and the lowest set bit becomes
    ///   current when the union is non-empty;
    /// - `window_tags` holds `(client_id, tags_mask)` pairs; a
    ///   window with a non-zero mask is placed on the lowest set
    ///   bit's workspace (the tag model allows multi-tag windows,
    ///   the object model is single-membership — lowest bit wins
    ///   until the tag model goes away), a zero mask is ignored here
    ///   (special membership is the caller's `ensure_special` +
    ///   `add_window` path, since specials have no mask);
    /// - windows tracked here but absent from `window_tags` are left
    ///   alone; removals stay the caller's `remove_window` calls.
    ///
    /// Idempotent: a second identical sync reports no creations, no
    /// moves, and no current change.
    pub fn sync_from_tags(
        &mut self,
        active_tags: &[u64],
        window_tags: &[(u64, u64)],
    ) -> SyncReport {
        let mut report = SyncReport::default();
        let mut active_mask = 0_u64;
        for mask in active_tags {
            active_mask |= *mask;
        }
        for id in Self::from_tags(active_mask) {
            if !self.workspaces.contains_key(&id) {
                self.ensure(&id);
                report.created.push(id);
            }
        }
        let desired_current = Self::from_tags(active_mask).into_iter().next();
        if let Some(target) = desired_current {
            // Named/special current cannot be derived from a mask;
            // only a regular numbered current is reconciled here.
            if self.current.as_ref() != Some(&target) {
                self.current = Some(target);
                report.current_changed = true;
            }
        }
        for (window, mask) in window_tags {
            let Some(target) = Self::from_tags(*mask).into_iter().next() else {
                continue;
            };
            if !self.workspaces.contains_key(&target) {
                self.ensure(&target);
                if !report.created.contains(&target) {
                    report.created.push(target.clone());
                }
            }
            if self.workspace_of(*window).as_ref() != Some(&target) {
                if self.move_window_to(*window, &target, false).is_some() {
                    // move_window_to on an untracked window also lands
                    // it here; only count genuine membership changes
                    // for windows the tag model actually lists, which
                    // is every entry in this loop by construction.
                    report.windows_moved += 1;
                }
            }
        }
        report
    }
}

fn bare_special_name(name: &str) -> String {
    let bare = name.strip_prefix("special:").unwrap_or(name);
    if bare.is_empty() {
        "special".to_string()
    } else {
        bare.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(n: u32) -> WorkspaceId {
        WorkspaceId::numbered(n).unwrap()
    }

    fn special(name: &str) -> (WorkspaceManager, WorkspaceId) {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        let id = manager.ensure_special(name);
        (manager, id)
    }

    #[test]
    fn tag_bit_round_trip_covers_1_to_10_including_10() {
        for n in 1..=10_u32 {
            let id = numbered(n);
            assert_eq!(id.tag_bit_u64(), Some(1_u64 << (n - 1)), "ws {n} u64");
            assert_eq!(id.tag_bit_u32(), Some(1_u32 << (n - 1)), "ws {n} u32");
            assert_eq!(id.tag_index(), Some(n - 1));
            assert_eq!(WorkspaceId::from_tag_index(n - 1), Some(id.clone()));
            assert_eq!(
                WorkspaceManager::from_tags(id.tag_bit_u64().unwrap()),
                vec![id.clone()]
            );
            assert_eq!(WorkspaceManager::to_tags([&id]), id.tag_bit_u64().unwrap());
        }
        // workspace 10 is bit 9, the SUPER+SHIFT+0 case in user binds.
        assert_eq!(numbered_tag_bit_u64(10), Some(1 << 9));
        assert_eq!(numbered_tag_bit_u32(10), Some(1 << 9));
        assert_eq!(WorkspaceId::from_tag_index(9), Some(numbered(10)));
    }

    #[test]
    fn numbered_guard_rejects_above_63_and_u32_ceiling_is_31() {
        assert_eq!(
            WorkspaceId::numbered(63).map(|id| id.tag_bit_u64()),
            Some(Some(1_u64 << 62))
        );
        assert!(WorkspaceId::numbered(64).is_none());
        assert!(numbered_tag_bit_u64(0).is_none());
        assert!(numbered_tag_bit_u64(64).is_none());
        // today's u32 masks stop at 31; 32 must not wrap the shift.
        assert_eq!(numbered(31).tag_bit_u32(), Some(1_u32 << 30));
        assert_eq!(numbered(32).tag_bit_u32(), None);
        assert_eq!(numbered(40).tag_bit_u64(), Some(1_u64 << 39));
        // manager constructor clamps instead of wrapping/panicking.
        let manager = WorkspaceManager::with_numbered_count(999, None);
        assert_eq!(manager.len(), 63);
        assert!(manager.get(&numbered(63)).is_some());
        assert!(manager.get(&WorkspaceId::Numbered(64)).is_none());
        // a hostile all-ones mask never invents workspace 64.
        let mut fresh = WorkspaceManager::new();
        let report = fresh.sync_from_tags(&[u64::MAX], &[]);
        assert!(!report.created.contains(&WorkspaceId::Numbered(64)));
        assert!(fresh.get(&numbered(63)).is_some());
    }

    #[test]
    fn special_ids_do_not_collide_with_numbered_bits() {
        assert_eq!(WorkspaceId::special(0), None);
        let slot = WorkspaceId::special(1).unwrap();
        assert!(slot.is_special());
        assert_eq!(slot.tag_bit_u64(), None);
        assert_eq!(slot.tag_bit_u32(), None);
        assert_eq!(slot.tag_index(), None);
        assert_eq!(slot.raw(), -1);
        assert_eq!(WorkspaceId::from_raw(-1), Some(slot.clone()));
        assert_ne!(slot, numbered(1));
        // to_tags ignores specials entirely: no numbered bit leaks in.
        assert_eq!(WorkspaceManager::to_tags([&slot]), 0);
        assert_eq!(WorkspaceManager::to_tags([&slot, &numbered(2)]), 0b10);
        let (manager, id) = special("scratchpad");
        assert_eq!(
            manager.get(&id).unwrap().addressable_name(),
            "special:scratchpad"
        );
        assert_eq!(
            manager.by_name("special:scratchpad").map(|ws| &ws.id),
            Some(&id)
        );
        assert_eq!(manager.by_name("scratchpad").map(|ws| &ws.id), Some(&id));
    }

    #[test]
    fn raw_encoding_round_trips_numbered_and_special() {
        for n in [1_u32, 9, 10, 63] {
            assert_eq!(WorkspaceId::from_raw(n as i32), WorkspaceId::numbered(n));
        }
        assert_eq!(WorkspaceId::from_raw(0), None);
        assert_eq!(WorkspaceId::from_raw(64), None);
        assert_eq!(WorkspaceId::from_raw(-7), WorkspaceId::special(7));
    }

    #[test]
    fn switch_to_same_workspace_is_noop() {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        assert_eq!(manager.active_regular(), Some(&numbered(1)));
        let outcome = manager.switch_to(&numbered(1));
        assert_eq!(
            outcome,
            SwitchOutcome::Noop {
                current: Some(numbered(1))
            }
        );
        assert_eq!(manager.previous(), None);
        // a real switch records previous exactly once.
        let outcome = manager.switch_to(&numbered(2));
        assert!(matches!(outcome, SwitchOutcome::Switched { .. }));
        assert_eq!(manager.previous(), Some(&numbered(1)));
        assert_eq!(manager.active_regular(), Some(&numbered(2)));
        // and switching to the new current is again a noop that
        // leaves previous untouched.
        assert!(matches!(
            manager.switch_to(&numbered(2)),
            SwitchOutcome::Noop { .. }
        ));
        assert_eq!(manager.previous(), Some(&numbered(1)));
    }

    #[test]
    fn special_toggle_show_hide_restores_underlying_focus() {
        let (mut manager, scratchpad) = special("scratchpad");
        manager.switch_to(&numbered(3));
        assert!(manager.add_window(&numbered(3), 42));
        assert!(manager.add_window(&scratchpad, 7));
        assert_eq!(manager.record_focus(42), Some(numbered(3)));
        assert_eq!(manager.record_focus(7), Some(scratchpad.clone()));

        // show: overlays ws3, focus restore points inside the special.
        let shown = manager.toggle_special_by_name("scratchpad");
        assert_eq!(
            shown,
            SwitchOutcome::SpecialShown {
                special: scratchpad.clone(),
                overlay: Some(numbered(3)),
                focus_restore: Some(7),
            }
        );
        assert_eq!(manager.visible(), Some(scratchpad.clone()));
        assert_eq!(manager.active_regular(), Some(&numbered(3)));
        assert_eq!(manager.special_overlay(), Some(&numbered(3)));

        // toggle again: hides, focus returns to ws3's last window.
        let hidden = manager.toggle_special_by_name("scratchpad");
        assert_eq!(
            hidden,
            SwitchOutcome::SpecialHidden {
                special: scratchpad.clone(),
                restored: Some(numbered(3)),
                focus_restore: Some(42),
            }
        );
        assert_eq!(manager.visible(), Some(numbered(3)));
        assert_eq!(manager.previous(), Some(&numbered(1)));

        // switch_to on the visible special toggles the same way.
        let _ = manager.switch_to(&scratchpad);
        assert!(manager.is_special_visible());
        let hidden = manager.switch_to(&scratchpad);
        assert!(matches!(hidden, SwitchOutcome::SpecialHidden { .. }));
        assert_eq!(manager.focus_restore_for(&numbered(3)), Some(42));

        // switching to the underlying regular while shown hides it.
        let _ = manager.toggle_special_by_name("scratchpad");
        let outcome = manager.switch_to(&numbered(3));
        assert_eq!(
            outcome,
            SwitchOutcome::SpecialHidden {
                special: scratchpad,
                restored: Some(numbered(3)),
                focus_restore: Some(42),
            }
        );
    }

    #[test]
    fn switching_regular_while_special_shows_hides_it() {
        let (mut manager, scratch) = special("scratchpad");
        let _ = manager.toggle_special_by_name("scratchpad");
        assert!(manager.is_special_visible());
        let outcome = manager.switch_to(&numbered(4));
        assert_eq!(
            outcome,
            SwitchOutcome::Switched {
                from: Some(numbered(1)),
                to: numbered(4),
                hidden_special: Some(scratch),
                focus_restore: None,
            }
        );
        assert!(!manager.is_special_visible());
        assert_eq!(manager.active_regular(), Some(&numbered(4)));
    }

    #[test]
    fn prune_ephemeral_keeps_persistent_named_and_specials() {
        let mut manager = WorkspaceManager::new();
        manager.ensure_numbered(1);
        manager.switch_to(&numbered(1));
        manager.ensure_numbered(2);
        manager.ensure_numbered(3);
        manager.ensure_numbered(4);
        // ws2: empty ephemeral -> pruned. ws3: has a window -> kept.
        // ws4: persistent -> kept. named + special: always kept.
        assert!(manager.add_window(&numbered(3), 30));
        assert!(manager.set_persistent(&numbered(4), true));
        let named = manager.ensure_named("music").unwrap();
        let scratch = manager.ensure_special("scratchpad");
        // a special cannot be made persistent.
        assert!(!manager.set_persistent(&scratch, true));

        let removed = manager.prune_ephemeral();
        assert_eq!(removed, vec![numbered(2)]);
        assert!(manager.get(&numbered(1)).is_some(), "current survives");
        assert!(manager.get(&numbered(3)).is_some());
        assert!(manager.get(&numbered(4)).is_some());
        assert!(manager.get(&named).is_some());
        assert!(manager.get(&scratch).is_some());

        // once emptied and no longer current/previous, even a
        // formerly-populated ephemeral goes away.
        assert_eq!(manager.remove_window(30), Some(numbered(3)));
        manager.switch_to(&numbered(5));
        let removed = manager.prune_ephemeral();
        assert!(removed.contains(&numbered(3)), "removed={removed:?}");
        assert!(manager.get(&numbered(4)).is_some(), "persistent stays");
        assert!(manager.get(&scratch).is_some(), "special never pruned");
    }

    #[test]
    fn monitor_binding_lookup_and_workspace_monitor() {
        let mut manager = WorkspaceManager::with_numbered_count(10, Some("eDP-1"));
        manager.bind_to_monitor(&numbered(2), "HDMI-A-1");
        assert_eq!(manager.bound_monitor(&numbered(2)), Some("HDMI-A-1"));
        assert_eq!(manager.monitor_of(&numbered(2)), Some("HDMI-A-1"));
        assert_eq!(
            manager.workspace_bound_to_monitor("HDMI-A-1"),
            Some(numbered(2))
        );
        // unbound workspaces fall back to their recorded monitor.
        assert_eq!(manager.monitor_of(&numbered(1)), Some("eDP-1"));
        assert_eq!(
            manager.workspace_bound_to_monitor("eDP-1"),
            Some(numbered(1))
        );
        assert_eq!(manager.workspace_bound_to_monitor("DP-9"), None);
        // rebinding wins over the recorded monitor.
        manager.set_workspace_monitor(&numbered(3), "DP-1");
        assert_eq!(manager.monitor_of(&numbered(3)), Some("DP-1"));
        assert_eq!(
            manager.workspace_bound_to_monitor("DP-1"),
            Some(numbered(3))
        );
    }

    #[test]
    fn move_window_updates_both_sets_and_last_focused() {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        assert!(manager.add_window(&numbered(1), 11));
        assert!(manager.add_window(&numbered(1), 12));
        assert_eq!(manager.record_focus(11), Some(numbered(1)));

        // silent move: source set shrinks, target gains, no focus claim.
        let outcome = manager.move_window_to(11, &numbered(2), false).unwrap();
        assert_eq!(
            outcome,
            MoveOutcome {
                from: Some(numbered(1)),
                to: numbered(2),
            }
        );
        assert!(!manager.get(&numbered(1)).unwrap().windows.contains(&11));
        assert!(manager.get(&numbered(2)).unwrap().windows.contains(&11));
        assert_eq!(
            manager.get(&numbered(1)).unwrap().last_focused_window,
            None,
            "stale focus memory must not survive the move"
        );
        assert_eq!(manager.workspace_of(11), Some(numbered(2)));

        // follow move: target remembers the moved window for restore.
        let outcome = manager.move_window_to(12, &numbered(2), true).unwrap();
        assert_eq!(outcome.from, Some(numbered(1)));
        assert_eq!(manager.focus_restore_for(&numbered(2)), Some(12));

        // removing the remembered window clears restore, not the ws.
        assert_eq!(manager.remove_window(12), Some(numbered(2)));
        assert_eq!(manager.focus_restore_for(&numbered(2)), None);
        assert!(manager.get(&numbered(2)).is_some());
    }

    #[test]
    fn focus_memory_is_per_workspace() {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        assert!(manager.add_window(&numbered(1), 1));
        assert!(manager.add_window(&numbered(2), 2));
        manager.record_focus(1);
        manager.switch_to(&numbered(2));
        manager.record_focus(2);
        let back = manager.switch_to(&numbered(1));
        assert_eq!(
            back,
            SwitchOutcome::Switched {
                from: Some(numbered(2)),
                to: numbered(1),
                hidden_special: None,
                focus_restore: Some(1),
            }
        );
        assert_eq!(manager.record_focus(999), None);
    }

    #[test]
    fn swipe_commit_and_cancel_outcomes() {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        // begin does not switch yet (Hyprland preview semantics).
        assert!(manager.begin_swipe(&numbered(1), &numbered(2)).is_some());
        assert_eq!(manager.active_regular(), Some(&numbered(1)));
        assert_eq!(manager.update_swipe(0.8), Some(0.8));
        assert!(manager.swipe_should_commit(SWIPE_COMMIT_THRESHOLD));
        let outcome = manager.end_swipe(SWIPE_COMMIT_THRESHOLD).unwrap();
        assert_eq!(outcome, SwipeOutcome::Committed(numbered(2)));
        assert_eq!(manager.active_regular(), Some(&numbered(2)));
        assert_eq!(manager.previous(), Some(&numbered(1)));
        assert!(manager.swipe_state().is_none());

        // below threshold: cancel back to the origin.
        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_some());
        assert_eq!(manager.update_swipe(0.1), Some(0.1));
        assert!(!manager.swipe_should_commit(SWIPE_COMMIT_THRESHOLD));
        let outcome = manager.end_swipe(SWIPE_COMMIT_THRESHOLD).unwrap();
        assert_eq!(outcome, SwipeOutcome::Cancelled(numbered(2)));
        assert_eq!(manager.active_regular(), Some(&numbered(2)));

        // explicit cancel ignores progress entirely.
        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_some());
        manager.update_swipe(0.99);
        assert_eq!(
            manager.cancel_swipe(),
            Some(SwipeOutcome::Cancelled(numbered(2)))
        );
        assert_eq!(manager.active_regular(), Some(&numbered(2)));

        // progress is clamped; hostile values land at 0, not NaN.
        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_some());
        assert_eq!(manager.update_swipe(7.5), Some(1.0));
        assert_eq!(manager.update_swipe(f64::NAN), Some(0.0));
        assert_eq!(manager.update_swipe(-3.0), Some(0.0));
        let _ = manager.cancel_swipe();
    }

    #[test]
    fn swipe_begin_guards_origin_special_and_double_begin() {
        let (mut manager, scratch) = special("scratchpad");
        // origin must be the active regular workspace.
        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_none());
        // target must be regular and different.
        assert!(manager.begin_swipe(&numbered(1), &numbered(1)).is_none());
        assert!(manager.begin_swipe(&numbered(1), &scratch).is_none());
        // a visible special blocks regular swipes (separate gesture).
        let _ = manager.toggle_special_by_name("scratchpad");
        assert!(manager.begin_swipe(&numbered(1), &numbered(2)).is_none());
        let _ = manager.hide_special();
        // a second begin while one runs is refused.
        assert!(manager.begin_swipe(&numbered(1), &numbered(2)).is_some());
        assert!(manager.begin_swipe(&numbered(1), &numbered(3)).is_none());
        let _ = manager.cancel_swipe();
    }

    #[test]
    fn swipe_offsets_span_from_rest_to_target_rest() {
        // forward (toward lower coordinates, direction -1): origin
        // slides left out, target slides in from the right edge.
        assert_eq!(swipe_offsets(0.0, 1000.0, -1.0), (0.0, 1000.0));
        assert_eq!(swipe_offsets(1.0, 1000.0, -1.0), (-1000.0, 0.0));
        assert_eq!(swipe_offsets(0.5, 1000.0, -1.0), (-500.0, 500.0));
        // backward mirrors; progress clamps; NaN extent/direction are safe.
        assert_eq!(swipe_offsets(0.25, 800.0, 1.0), (200.0, -600.0));
        assert_eq!(swipe_offsets(2.0, 100.0, -1.0), (-100.0, 0.0));
        assert_eq!(swipe_offsets(f64::NAN, f64::INFINITY, f64::NAN), (0.0, 0.0));
    }

    #[test]
    fn sync_from_tags_is_idempotent_and_places_windows() {
        let mut manager = WorkspaceManager::new();
        // active ws2 (bit 1); window 5 on ws2; window 6 multi-tag
        // resolves to its lowest bit (ws1); window 7 mask 0 ignored.
        let report = manager.sync_from_tags(&[0b10], &[(5, 0b10), (6, 0b11), (7, 0)]);
        assert!(report.created.contains(&numbered(1)));
        assert!(report.created.contains(&numbered(2)));
        assert!(report.current_changed);
        assert_eq!(manager.active_regular(), Some(&numbered(2)));
        assert_eq!(manager.workspace_of(5), Some(numbered(2)));
        assert_eq!(manager.workspace_of(6), Some(numbered(1)));
        assert_eq!(manager.workspace_of(7), None);

        // identical second sync: nothing created, moved, or switched.
        let again = manager.sync_from_tags(&[0b10], &[(5, 0b10), (6, 0b11), (7, 0)]);
        assert_eq!(again, SyncReport::default());

        // a mask change moves the window and is itself idempotent.
        let moved = manager.sync_from_tags(&[0b10], &[(5, 0b01)]);
        assert_eq!(moved.windows_moved, 1);
        assert_eq!(manager.workspace_of(5), Some(numbered(1)));
        let again = manager.sync_from_tags(&[0b10], &[(5, 0b01)]);
        assert_eq!(again.windows_moved, 0);

        // empty active set leaves current alone instead of inventing one.
        let mut other = WorkspaceManager::with_numbered_count(3, None);
        let report = other.sync_from_tags(&[0], &[]);
        assert!(!report.current_changed);
        assert_eq!(other.active_regular(), Some(&numbered(1)));
    }

    #[test]
    fn tags_helpers_for_current_u32_model() {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        assert_eq!(manager.active_tags_u32(), 1);
        assert_eq!(manager.active_tags_u64(), 1);
        manager.switch_to(&numbered(10));
        assert_eq!(manager.active_tags_u32(), 1 << 9);
        assert_eq!(manager.active_tags_u64(), 1 << 9);
        assert_eq!(
            WorkspaceManager::from_tags_u32(0b101),
            vec![numbered(1), numbered(3)]
        );
        assert_eq!(
            WorkspaceManager::to_tags_u32([&numbered(1), &numbered(3)]),
            0b101
        );
        assert_eq!(
            WorkspaceManager::to_tags_u32([&numbered(40)]),
            0,
            "above the u32 ceiling"
        );
        assert_eq!(
            WorkspaceManager::from_tags(0b101),
            vec![numbered(1), numbered(3)]
        );
        assert!(WorkspaceManager::from_tags_u32(0).is_empty());
    }

    #[test]
    fn named_workspaces_switch_and_lookup_by_name() {
        let mut manager = WorkspaceManager::with_numbered_count(10, None);
        let music = manager.ensure_named("music").unwrap();
        assert_eq!(manager.by_name("music").map(|ws| &ws.id), Some(&music));
        // plain numbered workspaces also answer their number string.
        assert_eq!(manager.by_name("4").map(|ws| &ws.id), Some(&numbered(4)));
        assert!(manager.add_window(&music, 50));
        manager.record_focus(50);
        let outcome = manager.switch_to(&music);
        assert!(matches!(outcome, SwitchOutcome::Switched { .. }));
        assert_eq!(manager.active_regular(), Some(&music));
        // named actives have no tag equivalent — documented shim edge.
        assert_eq!(manager.active_tags_u64(), 0);
        assert_eq!(music.tag_bit_u64(), None);
        assert_eq!(WorkspaceId::Named("music".into()).raw(), 0);
        // back to numbered; previous is the named workspace.
        manager.switch_to(&numbered(1));
        assert_eq!(manager.previous(), Some(&music));
        assert_eq!(manager.ensure_named(""), None);
    }

    #[test]
    fn special_slots_are_never_reused_and_names_normalise() {
        let mut manager = WorkspaceManager::new();
        let a = manager.ensure_special("alpha");
        let b = manager.ensure_special("special:beta");
        let again = manager.ensure_special("alpha");
        assert_eq!(a, again);
        assert_ne!(a, b);
        assert_eq!(a.raw(), -1);
        assert_eq!(b.raw(), -2);
        // unnamed special follows Hyprland: bare name "special".
        let unnamed = manager.ensure_special("");
        assert_eq!(
            manager.get(&unnamed).unwrap().addressable_name(),
            "special:special"
        );
        assert_eq!(manager.by_name("special").map(|ws| &ws.id), Some(&unnamed));
    }
}

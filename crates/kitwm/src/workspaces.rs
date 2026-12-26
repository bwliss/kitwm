//! Hyprland-style workspace objects wrapping the existing tag.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

pub const MAX_NUMBERED_WORKSPACE: u32 = 63;

#[must_use]
pub fn numbered_tag_bit_u64(n: u32) -> Option<u64> {
    if n == 0 || n > MAX_NUMBERED_WORKSPACE {
        return None;
    }
    Some(1_u64 << (n - 1))
}

#[must_use]
pub fn numbered_tag_bit_u32(n: u32) -> Option<u32> {
    if n == 0 || n > 31 {
        return None;
    }
    Some(1_u32 << (n - 1))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceId {

    Numbered(u32),

    Special(u32),

    Named(String),
}

impl WorkspaceId {

    #[must_use]
    pub fn numbered(n: u32) -> Option<Self> {
        numbered_tag_bit_u64(n).map(|_| Self::Numbered(n))
    }

    #[must_use]
    pub const fn special(slot: u32) -> Option<Self> {
        if slot == 0 {
            None
        } else {
            Some(Self::Special(slot))
        }
    }

    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self::Named(name.into())
    }

    #[must_use]
    pub const fn is_special(&self) -> bool {
        matches!(self, Self::Special(_))
    }

    #[must_use]
    pub const fn is_regular(&self) -> bool {
        !self.is_special()
    }

    #[must_use]
    pub fn is_valid_numbered(&self) -> bool {
        matches!(self, Self::Numbered(n) if numbered_tag_bit_u64(*n).is_some())
    }

    #[must_use]
    pub const fn numbered_value(&self) -> Option<u32> {
        match self {
            Self::Numbered(n) => Some(*n),
            _ => None,
        }
    }

    #[must_use]
    pub fn tag_bit_u64(&self) -> Option<u64> {
        match self {
            Self::Numbered(n) => numbered_tag_bit_u64(*n),
            Self::Special(_) | Self::Named(_) => None,
        }
    }

    #[must_use]
    pub fn tag_bit_u32(&self) -> Option<u32> {
        match self {
            Self::Numbered(n) => numbered_tag_bit_u32(*n),
            Self::Special(_) | Self::Named(_) => None,
        }
    }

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

    #[must_use]
    pub fn from_tag_index(index: u32) -> Option<Self> {
        Self::numbered(index.checked_add(1)?)
    }

    #[must_use]
    pub const fn raw(&self) -> i32 {
        match self {
            Self::Numbered(n) => *n as i32,
            Self::Special(slot) => -(*slot as i32),
            Self::Named(_) => 0,
        }
    }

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

#[derive(Clone, Debug)]
pub struct Workspace {

    pub id: WorkspaceId,

    pub name: Option<String>,

    pub monitor: Option<String>,

    pub persistent: bool,

    pub windows: BTreeSet<u64>,

    pub last_focused_window: Option<u64>,

    pub created_at: Instant,

    pub last_active_at: Instant,
}

impl Workspace {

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

    #[must_use]
    pub const fn is_special(&self) -> bool {
        self.id.is_special()
    }

    #[must_use]
    pub const fn is_named(&self) -> bool {
        matches!(self.id, WorkspaceId::Named(_))
    }

    #[must_use]
    pub fn tag_bit(&self) -> Option<u64> {
        self.id.tag_bit_u64()
    }

    #[must_use]
    pub fn tag_bit_u32(&self) -> Option<u32> {
        self.id.tag_bit_u32()
    }

    #[must_use]
    pub fn focus_restore(&self) -> Option<u64> {
        self.last_focused_window
            .filter(|window| self.windows.contains(window))
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchOutcome {

    Noop {

        current: Option<WorkspaceId>,
    },

    Switched {

        from: Option<WorkspaceId>,

        to: WorkspaceId,

        hidden_special: Option<WorkspaceId>,

        focus_restore: Option<u64>,
    },

    SpecialShown {

        special: WorkspaceId,

        overlay: Option<WorkspaceId>,

        focus_restore: Option<u64>,
    },

    SpecialHidden {

        special: WorkspaceId,

        restored: Option<WorkspaceId>,

        focus_restore: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveOutcome {

    pub from: Option<WorkspaceId>,

    pub to: WorkspaceId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {

    pub created: Vec<WorkspaceId>,

    pub windows_moved: usize,

    pub current_changed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SwipeState {

    pub from: WorkspaceId,

    pub to: WorkspaceId,

    pub progress: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwipeOutcome {

    Committed(WorkspaceId),

    Cancelled(WorkspaceId),
}

#[must_use]
#[allow(dead_code)]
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

pub const SWIPE_COMMIT_THRESHOLD: f64 = 0.35;

#[derive(Clone, Debug)]
pub struct WorkspaceManager {
    workspaces: BTreeMap<WorkspaceId, Workspace>,

    current: Option<WorkspaceId>,

    previous: Option<WorkspaceId>,

    visible_special: Option<WorkspaceId>,

    next_special_slot: u32,

    monitor_bindings: BTreeMap<WorkspaceId, String>,

    swipe: Option<SwipeState>,
}

impl Default for WorkspaceManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceManager {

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

    #[must_use]
    pub fn ids(&self) -> Vec<WorkspaceId> {
        self.workspaces.keys().cloned().collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.workspaces.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.workspaces.is_empty()
    }

    #[must_use]
    pub fn get(&self, id: &WorkspaceId) -> Option<&Workspace> {
        self.workspaces.get(id)
    }

    #[must_use]
    pub fn get_mut(&mut self, id: &WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.get_mut(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Workspace> {
        self.workspaces.values()
    }

    #[must_use]
    pub const fn active_regular(&self) -> Option<&WorkspaceId> {
        self.current.as_ref()
    }

    #[must_use]
    pub const fn previous(&self) -> Option<&WorkspaceId> {
        self.previous.as_ref()
    }

    #[must_use]
    pub const fn visible_special(&self) -> Option<&WorkspaceId> {
        self.visible_special.as_ref()
    }

    #[must_use]
    pub const fn special_overlay(&self) -> Option<&WorkspaceId> {
        self.current.as_ref()
    }

    #[must_use]
    pub fn visible(&self) -> Option<WorkspaceId> {
        self.visible_special
            .clone()
            .or_else(|| self.current.clone())
    }

    #[must_use]
    pub const fn is_special_visible(&self) -> bool {
        self.visible_special.is_some()
    }

    pub fn ensure_numbered(&mut self, n: u32) -> Option<WorkspaceId> {
        let id = WorkspaceId::numbered(n)?;
        self.workspaces
            .entry(id.clone())
            .or_insert_with(|| Workspace::numbered(n).expect("numbered() validated above"));
        Some(id)
    }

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

    #[must_use]
    pub fn special_id_by_name(&self, name: &str) -> Option<WorkspaceId> {
        let bare = bare_special_name(name);
        self.workspaces
            .values()
            .find(|ws| ws.is_special() && ws.name.as_deref() == Some(bare.as_str()))
            .map(|ws| ws.id.clone())
    }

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

    pub fn toggle_special_by_name(&mut self, name: &str) -> SwitchOutcome {
        let id = self.ensure_special(name);
        self.toggle_special_id(&id)
    }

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

    pub fn bind_to_monitor(&mut self, id: &WorkspaceId, monitor: impl Into<String>) {
        let monitor = monitor.into();
        self.monitor_bindings.insert(id.clone(), monitor.clone());
        if let Some(ws) = self.get_mut(id) {
            ws.monitor = Some(monitor);
        }
    }

    #[must_use]
    pub fn bound_monitor(&self, id: &WorkspaceId) -> Option<&str> {
        self.monitor_bindings.get(id).map(String::as_str)
    }

    #[must_use]
    pub fn monitor_of(&self, id: &WorkspaceId) -> Option<&str> {
        self.bound_monitor(id)
            .or_else(|| self.get(id).and_then(|ws| ws.monitor.as_deref()))
    }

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

    pub fn set_workspace_monitor(&mut self, id: &WorkspaceId, monitor: &str) {
        if let Some(ws) = self.get_mut(id) {
            ws.monitor = Some(monitor.to_string());
        }
    }

    #[must_use]
    pub fn workspace_of(&self, window: u64) -> Option<WorkspaceId> {
        self.workspaces
            .values()
            .find(|ws| ws.windows.contains(&window))
            .map(|ws| ws.id.clone())
    }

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

    pub fn record_focus(&mut self, window: u64) -> Option<WorkspaceId> {
        let id = self.workspace_of(window)?;
        if let Some(ws) = self.get_mut(&id) {
            ws.last_focused_window = Some(window);
            ws.last_active_at = Instant::now();
        }
        Some(id)
    }

    #[must_use]
    pub fn focus_restore_for(&self, id: &WorkspaceId) -> Option<u64> {
        self.get(id).and_then(Workspace::focus_restore)
    }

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

    #[must_use]
    pub const fn swipe_state(&self) -> Option<&SwipeState> {
        self.swipe.as_ref()
    }

    pub fn update_swipe(&mut self, progress: f64) -> Option<f64> {
        let state = self.swipe.as_mut()?;
        state.progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(state.progress)
    }

    #[must_use]
    pub fn swipe_should_commit(&self, threshold: f64) -> bool {
        match &self.swipe {
            Some(state) => state.progress >= threshold,
            None => false,
        }
    }

    pub fn end_swipe(&mut self, threshold: f64) -> Option<SwipeOutcome> {
        let state = self.swipe.take()?;
        if state.progress >= threshold {
            self.switch_to(&state.to);
            Some(SwipeOutcome::Committed(state.to))
        } else {
            Some(SwipeOutcome::Cancelled(state.from))
        }
    }

    pub fn cancel_swipe(&mut self) -> Option<SwipeOutcome> {
        self.swipe
            .take()
            .map(|state| SwipeOutcome::Cancelled(state.from))
    }

    #[must_use]
    pub fn from_tags(tags: u64) -> Vec<WorkspaceId> {
        (1..=MAX_NUMBERED_WORKSPACE)
            .filter(|n| tags & (1_u64 << (n - 1)) != 0)
            .filter_map(WorkspaceId::numbered)
            .collect()
    }

    #[must_use]
    pub fn to_tags<'a>(ids: impl IntoIterator<Item = &'a WorkspaceId>) -> u64 {
        ids.into_iter()
            .fold(0_u64, |mask, id| match id.tag_bit_u64() {
                Some(bit) => mask | bit,
                None => mask,
            })
    }

    #[must_use]
    pub fn from_tags_u32(tags: u32) -> Vec<WorkspaceId> {
        (1..=31)
            .filter(|n| tags & (1_u32 << (n - 1)) != 0)
            .filter_map(WorkspaceId::numbered)
            .collect()
    }

    #[must_use]
    pub fn to_tags_u32<'a>(ids: impl IntoIterator<Item = &'a WorkspaceId>) -> u32 {
        ids.into_iter()
            .fold(0_u32, |mask, id| match id.tag_bit_u32() {
                Some(bit) => mask | bit,
                None => mask,
            })
    }

    #[must_use]
    pub fn active_tags_u64(&self) -> u64 {
        self.current
            .as_ref()
            .and_then(|id| id.tag_bit_u64())
            .unwrap_or(0)
    }

    #[must_use]
    pub fn active_tags_u32(&self) -> u32 {
        self.current
            .as_ref()
            .and_then(|id| id.tag_bit_u32())
            .unwrap_or(0)
    }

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

        assert_eq!(numbered(31).tag_bit_u32(), Some(1_u32 << 30));
        assert_eq!(numbered(32).tag_bit_u32(), None);
        assert_eq!(numbered(40).tag_bit_u64(), Some(1_u64 << 39));

        let manager = WorkspaceManager::with_numbered_count(999, None);
        assert_eq!(manager.len(), 63);
        assert!(manager.get(&numbered(63)).is_some());
        assert!(manager.get(&WorkspaceId::Numbered(64)).is_none());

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

        let outcome = manager.switch_to(&numbered(2));
        assert!(matches!(outcome, SwitchOutcome::Switched { .. }));
        assert_eq!(manager.previous(), Some(&numbered(1)));
        assert_eq!(manager.active_regular(), Some(&numbered(2)));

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

        let _ = manager.switch_to(&scratchpad);
        assert!(manager.is_special_visible());
        let hidden = manager.switch_to(&scratchpad);
        assert!(matches!(hidden, SwitchOutcome::SpecialHidden { .. }));
        assert_eq!(manager.focus_restore_for(&numbered(3)), Some(42));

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

        assert!(manager.add_window(&numbered(3), 30));
        assert!(manager.set_persistent(&numbered(4), true));
        let named = manager.ensure_named("music").unwrap();
        let scratch = manager.ensure_special("scratchpad");

        assert!(!manager.set_persistent(&scratch, true));

        let removed = manager.prune_ephemeral();
        assert_eq!(removed, vec![numbered(2)]);
        assert!(manager.get(&numbered(1)).is_some(), "current survives");
        assert!(manager.get(&numbered(3)).is_some());
        assert!(manager.get(&numbered(4)).is_some());
        assert!(manager.get(&named).is_some());
        assert!(manager.get(&scratch).is_some());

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

        assert_eq!(manager.monitor_of(&numbered(1)), Some("eDP-1"));
        assert_eq!(
            manager.workspace_bound_to_monitor("eDP-1"),
            Some(numbered(1))
        );
        assert_eq!(manager.workspace_bound_to_monitor("DP-9"), None);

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

        let outcome = manager.move_window_to(12, &numbered(2), true).unwrap();
        assert_eq!(outcome.from, Some(numbered(1)));
        assert_eq!(manager.focus_restore_for(&numbered(2)), Some(12));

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

        assert!(manager.begin_swipe(&numbered(1), &numbered(2)).is_some());
        assert_eq!(manager.active_regular(), Some(&numbered(1)));
        assert_eq!(manager.update_swipe(0.8), Some(0.8));
        assert!(manager.swipe_should_commit(SWIPE_COMMIT_THRESHOLD));
        let outcome = manager.end_swipe(SWIPE_COMMIT_THRESHOLD).unwrap();
        assert_eq!(outcome, SwipeOutcome::Committed(numbered(2)));
        assert_eq!(manager.active_regular(), Some(&numbered(2)));
        assert_eq!(manager.previous(), Some(&numbered(1)));
        assert!(manager.swipe_state().is_none());

        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_some());
        assert_eq!(manager.update_swipe(0.1), Some(0.1));
        assert!(!manager.swipe_should_commit(SWIPE_COMMIT_THRESHOLD));
        let outcome = manager.end_swipe(SWIPE_COMMIT_THRESHOLD).unwrap();
        assert_eq!(outcome, SwipeOutcome::Cancelled(numbered(2)));
        assert_eq!(manager.active_regular(), Some(&numbered(2)));

        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_some());
        manager.update_swipe(0.99);
        assert_eq!(
            manager.cancel_swipe(),
            Some(SwipeOutcome::Cancelled(numbered(2)))
        );
        assert_eq!(manager.active_regular(), Some(&numbered(2)));

        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_some());
        assert_eq!(manager.update_swipe(7.5), Some(1.0));
        assert_eq!(manager.update_swipe(f64::NAN), Some(0.0));
        assert_eq!(manager.update_swipe(-3.0), Some(0.0));
        let _ = manager.cancel_swipe();
    }

    #[test]
    fn swipe_begin_guards_origin_special_and_double_begin() {
        let (mut manager, scratch) = special("scratchpad");

        assert!(manager.begin_swipe(&numbered(2), &numbered(3)).is_none());

        assert!(manager.begin_swipe(&numbered(1), &numbered(1)).is_none());
        assert!(manager.begin_swipe(&numbered(1), &scratch).is_none());

        let _ = manager.toggle_special_by_name("scratchpad");
        assert!(manager.begin_swipe(&numbered(1), &numbered(2)).is_none());
        let _ = manager.hide_special();

        assert!(manager.begin_swipe(&numbered(1), &numbered(2)).is_some());
        assert!(manager.begin_swipe(&numbered(1), &numbered(3)).is_none());
        let _ = manager.cancel_swipe();
    }

    #[test]
    fn swipe_offsets_span_from_rest_to_target_rest() {

        assert_eq!(swipe_offsets(0.0, 1000.0, -1.0), (0.0, 1000.0));
        assert_eq!(swipe_offsets(1.0, 1000.0, -1.0), (-1000.0, 0.0));
        assert_eq!(swipe_offsets(0.5, 1000.0, -1.0), (-500.0, 500.0));

        assert_eq!(swipe_offsets(0.25, 800.0, 1.0), (200.0, -600.0));
        assert_eq!(swipe_offsets(2.0, 100.0, -1.0), (-100.0, 0.0));
        assert_eq!(swipe_offsets(f64::NAN, f64::INFINITY, f64::NAN), (0.0, 0.0));
    }

    #[test]
    fn sync_from_tags_is_idempotent_and_places_windows() {
        let mut manager = WorkspaceManager::new();

        let report = manager.sync_from_tags(&[0b10], &[(5, 0b10), (6, 0b11), (7, 0)]);
        assert!(report.created.contains(&numbered(1)));
        assert!(report.created.contains(&numbered(2)));
        assert!(report.current_changed);
        assert_eq!(manager.active_regular(), Some(&numbered(2)));
        assert_eq!(manager.workspace_of(5), Some(numbered(2)));
        assert_eq!(manager.workspace_of(6), Some(numbered(1)));
        assert_eq!(manager.workspace_of(7), None);

        let again = manager.sync_from_tags(&[0b10], &[(5, 0b10), (6, 0b11), (7, 0)]);
        assert_eq!(again, SyncReport::default());

        let moved = manager.sync_from_tags(&[0b10], &[(5, 0b01)]);
        assert_eq!(moved.windows_moved, 1);
        assert_eq!(manager.workspace_of(5), Some(numbered(1)));
        let again = manager.sync_from_tags(&[0b10], &[(5, 0b01)]);
        assert_eq!(again.windows_moved, 0);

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

        assert_eq!(manager.by_name("4").map(|ws| &ws.id), Some(&numbered(4)));
        assert!(manager.add_window(&music, 50));
        manager.record_focus(50);
        let outcome = manager.switch_to(&music);
        assert!(matches!(outcome, SwitchOutcome::Switched { .. }));
        assert_eq!(manager.active_regular(), Some(&music));

        assert_eq!(manager.active_tags_u64(), 0);
        assert_eq!(music.tag_bit_u64(), None);
        assert_eq!(WorkspaceId::Named("music".into()).raw(), 0);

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

        let unnamed = manager.ensure_special("");
        assert_eq!(
            manager.get(&unnamed).unwrap().addressable_name(),
            "special:special"
        );
        assert_eq!(manager.by_name("special").map(|ws| &ws.id), Some(&unnamed));
    }
}

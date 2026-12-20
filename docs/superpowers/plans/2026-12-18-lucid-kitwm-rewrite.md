# Bwliss for KitWM Implementation Plan

> **For agentic workers:** Use DeepSeek V4.1 Flash 1214 for guided implementation and Muse Ember 1.1 Free for independent verification. The parent owns integration, final testing, and acceptance. Steps use checkboxes for tracking.

**Goal:** Build Bwliss for KitWM in Rust with wgpu's Vulkan backend, including the native shell, Configure System, Files and screenshot/recording tools. Aim for visual and behavioral parity with the installed Lucid fork wherever the reference can be exercised.

**Architecture:** Keep the QML shell as the executable reference. Use wgpu for GPU work and a native Wayland client layer for surfaces, input and output lifecycle. Lucid and Configure System share the renderer, theme, widgets and settings model. Prove that stack with a small vertical slice before parallelizing feature ports.

**Tech stack:** Rust, wgpu (Vulkan backend), WGSL, Wayland (evaluate Smithay Client Toolkit in the pilot), KitWM and `talkit`. Quickshell 0.3.2, Qt Quick/QML and the existing assets and shaders define the reference.

**Spec:** The user's request in this session and the installed `~/.config/quickshell/shell.qml`, its reachable modules, and the Kit-specific launch and helper behavior. The snapshot, baseline cases, and interface inventory produced in task 0 pin the reference for the rest of the work.

**Checkout:** `~/Documents/dev/mine/bwliss/Bwliss-Shell`. The product name is **Bwliss**. The public repo name will be Bwliss if the user later authorizes publishing.

**Shared effects:** [Shared libcopland implementation plan](2026-12-18-shared-libcopland.md). Bwliss stays on wgpu/Vulkan while sharing effect preparation through Kit's existing `libcopland.so`.

## Global constraints

- Treat the running fork as the reference. Preserve its fonts, assets, palette, spacing, motion, layer placement, focus and input behavior, settings, and shortcuts. Use existing shaders as effect references when porting to WGSL. Capture intentional implementation changes and observed differences separately.
- Keep the installed tree, `~/.config/lucid`, `~/.config/kit`, and the live session untouched during development. Preserve the reference's NVIDIA OpenGL startup path. The candidate uses Vulkan through wgpu and must pass hardware presentation tests on the Intel-scanout/NVIDIA-render setup.
- Preserve reachable features and existing backend fallbacks. Check whether sibling configurations such as `nandoroid/` are dependencies before assigning rewrite work; unrelated configurations are outside scope. Retain the original attribution and asset provenance.
- Keep persisted formats and externally callable interfaces compatible. Do not hand-edit `lucid_overrides.py` or `lucid_binds.py`; exercise generation only in isolated test state.
- Preserve ways callers reach the existing shell IPC. Inventory bindings, scripts and external callers that use `qs ipc`; choose and exercise a scoped compatibility path in the pilot. Do not replace the system `qs` command or silently require users to rewrite bindings.
- Configure System, Files and capture ship as first-class parts of Bwliss. Each feature that exposes settings delivers its controls, entry points, and working connection to the shell or Kit in the same slice. A page whose controls only update their own visual state does not pass parity.
- Use the supplied Bwliss v8 app icon and standalone mark. Preserve the app icon's artwork. The standalone mark defaults to the active scheme's accent; Configure System can select Secondary, Tertiary, On surface, or Original. Public copy describes the native shell as inspired by Lucid; reserve source comparison details for implementation and verification.
- Use the supplied compact glyph (`~/Downloads/bwliss-white.svg`) where the full mark needs too much space, especially the left bar button that launches the launcher or Spotlight. Bundle the glyph with Bwliss when wiring those surfaces.
- Each handoff names the state exercised, the evidence, and any missing coverage. A retained original implementation is compatible but does not count as rewritten.

## Review focus

- Separate Wayland and Kit IPC sockets: when both daily Kit and nested Kit are present, the candidate dispatches only to nested Kit (tasks 0–1).
- `HOME`-relative writes: a candidate Settings/keybind save leaves the daily profile unchanged and survives restart in the fixture (tasks 0 and 3).
- Configure System deep links and live apply: a shortcut and an in-shell link reach the same app; a page change reaches the owning surface or Kit, and reopening shows the effective value (tasks 3 and 6).
- Hidden or closing overlays: clicks still reach the underlying application and keyboard focus returns after dismissal (tasks 2 and 4).
- Missing or stale service data: absent media, disconnected devices, and service restart leave controls usable and repopulate state when data returns (tasks 2 and 4).
- Lock, authorization, and GPU startup: verify real integrations in an isolated session; nested or mocked results alone do not establish daily-driver parity (tasks 5–6).

## Orchestration

Use `opencode-go/deepseek-v4.1-flash` (**DeepSeek V4.1 Flash 1214**) for implementation and `opencode/muse-ember-1.1-free` (**Muse Ember 1.1 Free**) for verification. The parent owns the frozen reference, integration checkout, shared interfaces, assignment of write paths, and release decision. DeepSeek provides the test harness; the parent runs it, adds cases needed to pin regressions, and judges the results. If either model cannot run, surface the failure before substituting a different model.

For each slice, give a fresh subagent the frozen reference path, an exact writable scope, its pinned interfaces, parity cases, and check commands. Require changed paths, checks and outcomes, and mismatches. Send the diff and baseline evidence to a fresh Muse Ember verifier; the parent resolves interface conflicts and reruns integration checks. Start with task 0, the renderer pilot, then task 1. Run non-overlapping parts of 2–5 in parallel once contracts are pinned. The file lists below are QML reference scopes; the parent assigns native write paths after the pilot. Split large directories into independently testable surfaces and queue any work that needs the same files. The parent owns the candidate's shared runtime wiring unless it hands that scope off exclusively. No agent installs the shell, stages changes, or commits.

## Task 0: Freeze the reference and prove isolation

**Inputs:** `~/.config/quickshell/`, the external helpers reached from it, `~/.config/lucid/launch-shell-intel-gl.sh`, the `launch-shell.sh` it invokes, and Kit's runtime interfaces. The installed tree has no Git metadata; `qs list` reports it running from `~/.config/quickshell/shell.qml`. `talkit get all-monitors` reported one 1920×1080 output at scale 1.

- [ ] Make a read-only reference snapshot and a writable candidate in a separate checkout. Preserve symlinks and asset paths. Keep private state and captured evidence out of version control and out of worker inputs unless an approved, sanitized fixture needs it.
- [ ] Record the reachable QML imports, assets/shaders/fonts, helpers, D-Bus endpoints, and persistent paths. Record `qs ipc -p "$HOME/.config/quickshell" show` with the live display selected; save target, method, argument types and return type. Pair the live list with source inspection so lazy or disabled features also get coverage. Freeze `talkit` query and event examples with identifying data removed.
- [ ] Set up nested Kit with a unique `--socket`, explicit test `--config`, and private `HOME`, XDG paths and session bus. `-p` only selects the QML entry: `Prefs.qml` explicitly opens `$HOME/.config/quickshell/lucidprefs/prefs.json`, so point that path inside the fixture too. Pin `WAYLAND_DISPLAY` and `KIT_INSTANCE_SIGNATURE` to the nested fixture for the shell. Audit absolute paths, fallback socket discovery, and helpers with host-wide effects (including delayed SDDM sync in `launch-shell.sh`); stub those paths for routine runs.
- [ ] Boot the frozen reference under the fixture before booting the candidate. Check `qs list`, instance-specific `qs log -i <id>` and `qs ipc -i <id> show`, and query nested `talkit get all-monitors` with the explicit test signature. Launch a disposable client and check it appears only on the nested instance. Write disposable settings and check that only fixture paths changed. Save baseline captures at the daily-driver geometry where possible, plus a smaller nested geometry; record any baseline warnings or failures.

## Renderer pilot: One bar and one Configure System page

- [ ] Draw a transparent Wayland layer-shell bar and a Configure System window with the same wgpu renderer. Exercise font fallback and icons, rounded clipping, transparency, and one motion/effect sample drawn from the reference. Exercise pointer input regions, keyboard focus, text editing, and scale/resize. Pick the layout/text/widget libraries from this slice rather than committing to them upfront.
- [ ] Reuse one persisted preference across both surfaces: open Configure System through the existing `settings toggle` entry point, change a bar option, verify the bar updates, and restart against the fixture to verify the setting persists. Pin the candidate IPC compatibility, state and UI contracts before assigning feature ports.
- [ ] Restrict wgpu to `Backends::VULKAN`. Test Wayland presentation first in nested Kit, then in an isolated real Kit session on the daily-driver hardware. Record the hardware adapter, verify it reports `Backend::Vulkan`, and check transparency, frame pacing during animation, and repeated opens and resizes. A hang, software adapter or non-Vulkan backend fails the pilot and blocks wider implementation until diagnosed.

## Task 1: Kit backend and shell wiring

**Reference:** `lucidmango/Mango.qml`, `shell.qml` and backend fixtures. Parent owns the candidate runtime entry point and shared wiring.

- [ ] Derive the native backend contract from the facade currently imported as `Hyprland`, including backend identity, socket identity, window/workspace models and command dispatch. Inventory direct `talkit` users in `Idle.qml`, `Power.qml`, `Lockscreen.qml`, `lucidbar/System.qml`, `luciddocks/Dock.qml` and `lucidshot/ShotEngine.qml`; their owning workers verify those paths.
- [ ] Port Kit discovery, events, queries and dispatch behind that contract. Keep observed alternative-backend behavior and preserve command argument and return shapes. Run a small test with the daily socket visible and the nested signature set, then a separate no-socket and disconnect/reconnect test.
- [ ] Exercise workspace switching, focused-window updates, open/close, special tags and keyboard layout with disposable clients. Compare the visible models and dispatched commands against the reference. Confirm an explicit nested target never falls through to the daily session when it disappears.

## Task 2: Desktop surfaces and shared visuals

**Owns:** `Theme.qml`, `Glass.qml`, `PaletteFade.qml` and `lucidui/` as the shared visual contract; separate assignments for `lucidbar/`, `luciddocks/` plus `LaunchBounce*.qml`, and `luciddesktop/`, `DesktopIcons.qml` and `lucidwidgets/`. Inventory local copies such as `lucidbar/Theme.qml` before changing either copy.

- [ ] Freeze theme inputs and render references before parallel assignments. Preserve module-specific layer, screen, geometry and input settings. Use the inline bar sections in `shell.qml` to map the native bar's composition; shared services must keep one owner across output instances.
- [ ] Match bar groups, tray, clock/media and workspaces; dock pinning, grouping, autohide and launch bounce; desktop wallpaper/icons and widget editing. Compare geometry and motion at matching scale and state. Use stable fixtures for clocks/media and check a long title, no player, an empty workspace and a missing icon.
- [ ] Check reserved space with a maximized disposable client. Exercise hidden dock/bar surfaces for click-through; verify bar/dock display selection where Kit permits it. Mark multi-output behavior as unverified if unavailable on the target.

## Task 3: Configure System and its live integration

**Owns:** Assign the app frame (`lucidprefs/SettingsHost.qml`, `Settings.qml`, `SettingsIndex.qml`, `SettingsSearch.qml` and `SearchPage.qml`) and shared `Prefs.qml` contracts first. Then assign page groups under `lucidprefs/` alongside their consumers. This task also covers `KitConfig.qml`, `HyprConfig.qml`, `Keybinds.qml`, `TitlebarConfig.qml`, `ContextMenuConfig.qml`, `Monitors.qml`, `MonitorIpc.qml`, `lucidkeys/` and `lucidedit/`. The parent assigns shared write paths; feature workers keep ownership of their feature-local state.

- [ ] Inventory every registered page and searchable row, including hidden pages and backend or hardware gates. For each control record its state source, when it applies, who consumes the result, and what cancel or reset does. Capture the app's navigation and controls alongside the corresponding shell states. Pin preference paths, defaults, unknown-key handling, generated output, and Settings/keybind IPC signatures. Build sanitized fixtures from existing schemas, including older and partial data.
- [ ] Rewrite the app frame with the shared wgpu UI. Test the existing `qs ipc call settings toggle` binding, `settings show bar`, and the native equivalent of a `Prefs.settingsRequested(page)` link from edit mode, the dock, bar or desktop. Verify that IPC responds before the window loads, search jumps to the matching row and back returns to the prior page, and reopening after unload restores the last page. Compare navigation, keyboard focus and motion with the reference.
- [ ] Rewrite each page group with its live consumers: bar layout, dock and launcher, theme/palette/glass, widgets, notifications and service settings; Kit layout/workspaces, windows, titlebar, input, displays and keybinds; context menus, startup, environment and the remaining registered pages. For each group, use the app to change a value and verify the actual shell behavior, on-disk output or Kit effect. Reopen the page and restart the fixture to check that its state still matches. Check preview/apply/cancel where the reference exposes those actions, including display keep/revert on a supported backend. Record unsupported Kit controls as baseline limitations.
- [ ] In nested Kit, set a window gap through Configure System and check the geometry of disposable tiled clients; apply a titlebar change and check the real frame; save a keybind and verify its action and last-binding-wins behavior. Confirm `lucid_overrides.py` and `lucid_binds.py` are generated through the normal path, unrelated settings survive, and a write failure and retry leave a readable profile.
- [ ] Exercise Configure System search, page resets and the global reset dialog. Verify the global reset preserves theme, wallpaper, pinned apps and placed widgets as the reference promises. The task passes when each reachable page has reference evidence and a verified connection to its consumer, or a documented baseline limitation.

## Task 4: Overlays, tools and services

**Owns:** Assign launcher/switcher/clipboard and emoji (`lucidlens/`, `lucidswitch/`, `Clip.qml`, `lucidmoji/`) separately from control centre/notifications/OSD (`lucidcc/`, `lucidnotif/`, `lucidosd/`, `Notifs.qml`, and their root services), and clocks and smaller utilities (`lucidclock/`, `lucidnews/`, `lucidupdate/`). Files and capture have their own slices below. Task 0 assigns any additional reachable entry points, services and helper files.

- [ ] Compare IPC target and method signatures against the frozen inventory; cover lazy open/close paths. Exercise launcher search/launch, clipboard, switching, notification actions/DND, control toggles and OSD, and timers. Save before/after screenshots and a short input/focus trace for each rewritten surface.
- [ ] Check close/reopen, keyboard focus return, click-through, long text, empty and disconnected services, and recovery when a service returns. Use fixture accounts/devices and disposable files.

### Task 4a: Files

**Reference:** `lumen.qml`, `lucidlumen/`, and the shell's entries for opening folders, revealing files and invoking file pickers.

- [ ] Port Lumen as a native Files app with the shared Bwliss UI. Cover tabs and windows, navigation and path entry, bookmarks, grid/list views, previews, mount and Trash views, drag and drop, and background file operations. Compare representative navigation and operations using a disposable directory tree; exercise name collisions, cancelled transfers and safe recovery.
- [ ] Preserve the Files shortcut, desktop and launcher folder actions, and the Open/Save chooser integration. In an isolated D-Bus session, exercise file filters, cancel and overwrite confirmation, and reveal a captured file directly from the capture UI. Keep daily MIME and portal settings untouched during these checks.

### Task 4b: Screenshot and recording

**Reference:** `lucidshot/`, `Capture.qml`, `lucidprefs/CapturePage.qml`, and the `screenshot`, `snap` and `recorder` IPC targets.

- [ ] Port the capture overlay and editing tools with the Bwliss renderer. Match screen, window and region capture; preserve the exposed text/color actions, annotation, pinning, clipboard and save/reveal flows. Verify the overlay never appears in its own capture and releases keyboard/pointer focus on cancel.
- [ ] Port capture preferences and recording controls together. Compare the recording HUD, start/pause/stop and saved output against the reference on supported routes. Test permission or capture failure without leaving input grabbed or the recorder running; record nested/DRM protocol and hardware gaps explicitly.

## Task 5: Session-critical and privileged surfaces

**Owns:** `lucidlock/`, `Lockscreen.qml`, `Idle.qml`, `Power.qml`, `lucidsession/`, `lucidpolkit/`, `Polkit.qml`, `Startup.qml` and the launch path for verification.

- [ ] Pin lock readiness, PAM failure/retry, session ownership, idle/DPMS and authorization behaviors. Verify failed auth keeps the session locked and successful auth restores input in an isolated session. Exercise idle inhibit and wake, and compare session/power and authorization requests with test doubles before real session checks.
- [ ] Verify the reference launcher with `XDG_CURRENT_DESKTOP=Kit ~/.config/lucid/launch-shell-intel-gl.sh --explain`; it should report forced OpenGL. Rerun the pilot's real-hardware GPU checks with the full native shell, including login/startup and unlock, before calling the candidate launch path verified.

## Task 6: Integration and readiness

- [ ] Run candidate and reference against equivalent fresh fixtures. Compare IPC inventories by signature, persisted file behavior on restart, clean logs relative to baseline, and annotated screenshots/motion traces at the same states and scale. Exercise the bar/dock → launcher or settings → Kit → updated shell state path with real disposable clients.
- [ ] Add a Configure System release check: open through the existing binding and an in-shell deep link, apply changes that visibly affect both the shell and Kit, and reopen after restart to confirm the values. Apply the same release gate to Configure System regressions as to the rest of Lucid.
- [ ] Exercise the end-to-end Files and capture paths: open a folder through the shell, use a portal picker from a disposable app, capture and save an image, and reveal it in Files. Check recording on the real Kit path before claiming parity.
- [ ] Run a fresh whole-shell review. List items as rewritten and verified, compatible through retained implementation, or missing/unverified; include baseline limitations and meaningful regressions. Block cutover on daily-driver regressions in startup, input/focus, state writes, or lock/session behavior.
- [ ] Prepare an opt-in switch and rollback using the original tree and launcher. Once all required wiring and nested checks pass, the parent may stop the specific active Quickshell instance for a real-session Bwliss test, as authorized by the user. Verify rollback can restart that instance first. Publishing remains a separate user-authorized action.

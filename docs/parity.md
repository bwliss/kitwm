# Kit ↔ mango parity matrix

Source of truth (read-only inventory): `mangofx-hyprlandish-fork` (C mango
0.18.6, `meson.build:1-3`) and `scenefx` for the effects/renderer layer. Target:
the `kit/` workspace (`kitwm`, `kit-config`, `kit-layout`, `copland`; planned
`kit-ipc`, `mmsg`, `mangonag`). Nothing in this document was verified by running
either compositor; all statuses reflect source inspection only.

Status legend:

| Status | Meaning |
| :--- | :--- |
| `unported` | No target code exists. |
| `scaffold` | Types/stubs/handlers exist but behaviour is incomplete or example-grade. |
| `ported` | Implemented in Kit, not yet differential-tested. |
| `verified` | Differential-tested against the C fork. |
| `TODO verify` | Source inspection was inconclusive; do not treat as settled. |

Priority: **P0** daily-driver blocker, **P1** important, **P2** later.

## Summary counts

| Item | Count | Basis |
| :--- | ---: | :--- |
| Distinct config keys (`strcmp(key, ...)`) | **396** | 335 in `src/config/option_defs.c`, 61 in `src/config/titlebar.c`, no overlap (`src/config/*.c`) |
| Prefix key families | **~21** | `bind*` — regex `^bind[s\|l\|r\|p\|c]*$` at `src/config/option_defs.c:1966` (the `\|` is inside a character class, so it is also accepted literally); `mousebind*`, `axisbind*`, `gesturebind*`, `switchbind*`; `env*`, `exec`, `exec_once`, `source`, `source_optional`, `var`; `window_rule[_once]`, `tag_rule`, `layer_rule`, `monitor_rule`, `device_rule`, `global_key_binding`; `tb_close_*`/`tb_min_*`/`tb_max_*`, `animation_curve_*` (TOML), `title_message_bar_decorate_*` |
| Protocol globals / manager creations | **~55** | `src/main.c:512-921`, `src/ext-protocol/{ext-workspace,xdg-activation,focus-grab,toplevel-export,xdg-output}.c`; `protocols/meson.build:13-29` lists 15 generated protocol XMLs. Exact live count `TODO verify` (`wl_display_get_global_list`) |
| IPC command strings | **31** | 16 `get` + 2 `genie` + `dispatch` + 12 `watch` (`src/ipc/ipc.c:744-1100,1102-1270`) |
| `get` subcommands | **16** | `version`, `cursorpos`, `keymode`, `keyboardlayout`, `last_open_surface`, `monitor`, `focusing-client`, `client`, `tag`, `all-clients`, `all-monitors`, `all-devices`, `all-layers`, `all-tags`, `layouts`, `tags` |
| `watch` subcommands / watch bits | **12 / 12** | `src/ipc/ipc.c:1108-1141`; `include/mango/ipc/ipc.h:10-24` |
| `dispatch` function names | **105** | `src/config/binding_parse.c:496-895` (`parse_func_name`) |
| Layouts | **14 + 1** | 14 in `layouts[]` (`src/layout/arrange.c:1376-1397`), plus `overviewlayout` at `:1374`; `include/mango/layout/layout.h:23-40` |
| Watch-type bitmask combo | 1 | `IPC_WATCH_ARRANGGE` (`include/mango/ipc/ipc.h:26-29`) |
| Client boolean/state fields in JSON | **18** | `src/ipc/ipc.c:612-630` |
| Target crates present | **4** | `kitwm`, `kit-config`, `kit-layout`, `copland`; no `kit-ipc`, `mmsg`, `mangonag` directories |

### Source LoC by area (`.c` files, plus headers/binaries)

| Area | Lines | Files |
| :--- | ---: | :--- |
| config | 8,244 | `src/config/*.c` (16 files) |
| manage | 9,232 | `src/manage/*.c` (8 files; `client.c` 5,252) |
| input | 4,952 | `src/input/*.c` (7 files; `pointer.c` 1,946) |
| layout | 5,576 | `src/layout/*.c` (7 files; `arrange.c` 1,474) |
| dispatch | 3,013 | `src/dispatch/bind.c` |
| ipc | 1,531 | `src/ipc/ipc.c` |
| animation | 4,070 | `src/animation/*.c` (5 files) |
| draw | 3,142 | `src/draw/*.c` (4 files; `titlebar.c` 1,672) |
| ext-protocol | 2,777 | `src/ext-protocol/*.c` (9 files) |
| common | 648 | `src/common/*.c` (4 files) |
| overview / switcher | 920 | `src/overview/overview.c`, `src/switcher/switcher.c` |
| main | 1,012 | `src/main.c` |
| headers | 4,328 | `include/mango/**/*.h` |
| mmsg / mangonag | 1,697 | `mmsg/mmsg.c` (170), `mangonag/mangonag.c` (1,527) |
| **total** | **51,142** | matches `wc -l` over the tree |

## Migration matrix

### Backend / session

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Backend autocreate + headless secondary | `src/main.c:481-531` `wlr_backend_autocreate`, `wlr_headless_backend_create`, `wlr_multi_backend_add` | `kitwm` (Smithay backend) | `scaffold` | P0 | DRM/Wayland/X11 backends auto-selected; headless backend added for virtual outputs. `XDG_RUNTIME_DIR` is mandatory (`src/main.c:991-995`). |
| Wayland display + event loop | `src/main.c:500-509` `wl_display_create`, `wl_display_set_global_filter(mango_global_filter)`, `wl_display_set_default_max_buffer_size(1 MiB)` | `kitwm/src/state.rs`, `main.rs` | `scaffold` | P0 | Kit currently uses Smithay's `Display::new()` and a winit nested window; no global filter equivalent. |
| Renderer / scene / allocator | `src/main.c:533-617` `wlr_scene_create`, `fx_renderer_create`, `wlr_renderer_init_wl_shm`, `wlr_linux_dmabuf_v1_create_with_renderer`, `wlr_allocator_autocreate` | `copland` + `kitwm` | `scaffold` | P0 | Scenefx's `fx_renderer` (not vanilla wlroots) is required for blur/shadow/rounding. `copland` has shader sources and CPU masks only — no render elements yet. |
| Colour management / representation | `src/main.c:549-590` `wlr_color_manager_v1_create`, `wlr_color_representation_manager_v1_create_with_renderer` | `kitwm` + `copland` | `unported` | P2 | Only created when renderer reports `input_color_transform`; render intent `PERCEPTUAL`. |
| Scene layer trees | `src/main.c:533-543` `server.layers_wrap[]`, `server.layers[]`, `server.drag_icon` (below `LyrBlock`) | `kitwm` (`Space<Window>`) | `scaffold` | P0 | `NUM_LAYERS` trees; lock background rect lives in `LyrBlock` (`src/main.c:733-736`). |
| Startup command / exec / env | `src/main.c:285-392,394-467` `set_activation_env`, `unset_activation_env`, `run()`, `spawn`/`spawn_shell`, `env_vars[]` | `kitwm` | `unported` | P1 | `env_vars[]` includes `MANGO_INSTANCE_SIGNATURE` (`:293`) — IPC discovery for spawned apps. Fire-and-forget systemd/dbus update on exit (`:357-387`) avoids shutdown deadlock. |
| Signals, lifecycle, cleanup | `src/main.c:137-178,190-281,469-496` `increase_nofile_limit`, `handle_signal`, `cleanup`, `pthread_atfork` | `kitwm` | `scaffold` | P1 | SIGPIPE ignored deliberately so IPC `send()` failures do not kill compositor (`:491-494`). |
| CLI options | `src/main.c:955-1012` getopt `s:c:r:hdvp` | `kitwm/src/main.rs` | `scaffold` | P1 | Missing `-p` config-check, `-r` readiness fd, `-c` custom config path. |

### Protocols

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Core wlroots globals | `src/main.c:594-646` compositor, subcompositor, shm/dmabuf, `wlr_export_dmabuf_manager_v1`, screencopy, `wlr_viewporter`, `wlr_fractional_scale_manager_v1`, `wlr_single_pixel_buffer_manager_v1`, `wlr_presentation`, `wlr_alpha_modifier_v1`, `wlr_ext_data_control_manager_v1`, `wlr_fixes`, `wlr_data_control_manager_v1`, `wlr_data_device_manager`, primary selection, `wlr_drm`, syncobj | `kitwm` (Smithay states) | `scaffold` | P0 | ~18 managers; syncobj is conditional on renderer+backend `features.timeline` and `config.syncobj_enable` (`:609-612`). |
| XDG shell / layer shell / decorations | `src/main.c:718-745` `wlr_layer_shell_v1_create(4)`, `wlr_xdg_shell_create(6)`, server-decoration manager (forced `SERVER` mode), `wlr_xdg_decoration_manager_v1_create` | `kitwm/src/handlers/{compositor,xdg_shell}.rs` | `scaffold` | P0 | Kit has XDG shell + compositor handlers but no layer shell or decoration negotiation. |
| Seat, cursor, pointer/KB protocols | `src/main.c:747-862` `wlr_cursor_create`, `wlr_seat_create("seat0")`, virtual keyboard/pointer, relative pointer, pointer gestures, cursor-shape, shortcuts-inhibit | `kitwm/src/{input.rs,state.rs}`, `grabs/` | `scaffold` | P0 | Kit seat is named `"winit"` (`state.rs:69`); keyboard added with fixed 200/25 repeat (`state.rs:73`). |
| Outputs / xdg-output / power / gamma | `src/main.c:661-696,885-889` `wlr_output_manager_v1`, `wlr_output_power_manager_v1`, gamma control, custom `xdg_output_init()` (`src/ext-protocol/xdg-output.c:394`) | `kitwm/src/winit.rs`, `state.rs` | `scaffold` | P1 | Custom xdg-output exists specifically to handle XWayland scaling (`src/ext-protocol/xdg-output.c:20-30,83-124`). |
| Idle + session lock | `src/main.c:709-736,728-731` `wlr_idle_notifier_v1`, `wlr_idle_inhibit_v1`, `wlr_session_lock_manager_v1` + `server.locked_bg` | `kitwm` | `unported` | P1 | Locked background is a scene rect in `LyrBlock`. |
| Selection / drag / DRM lease / foreign | `src/main.c:865-921` set-selection and start-drag listeners, `wlr_drm_lease_v1_manager_create`, `wlr_foreign_toplevel_manager_v1_create`, `wlr_xdg_foreign_v1/v2_create` | `kitwm` | `scaffold` | P1 | DRM lease failure is non-fatal ("VR will not be available", `:909-913`). |
| ext-workspace | `src/ext-protocol/ext-workspace.c:104-112,171-247` `workspaces_init`, `wlr_ext_workspace_manager_v1_create(1)`, `mango_ext_workspace_printstatus` | `kitwm` | `unported` | P1 | Per-tag workspace handles with active/urgent/hidden bits; driven from `handle_print_status` (`src/ipc/ipc.c:545`). |
| xdg-activation | `src/ext-protocol/xdg-activation.c:85-125` `wlr_xdg_activation_v1_create`, token export `xdg_activation_v1_export_token` | `kitwm` | `unported` | P1 | Token-based focus bypass; `printstatus(IPC_WATCH_ARRANGGE)` on activation (`:75`). |
| hyprland_focus_grab_v1 | `src/ext-protocol/focus-grab.c:444-448`, version 1, `hyprland_focus_grab_v1_send_cleared` | `kitwm` | `unported` | P2 | mangofx extension: click-outside focus limiter. |
| hyprland_toplevel_export_v1 | `src/ext-protocol/toplevel-export.c:512-516`, version 2 | `kitwm` + `copland` | `unported` | P2 | mangofx extension: per-window content export for the shell; uses scene copy/failed/damage/flags events (`:369-397`). |
| Tearing control | `src/ext-protocol/tearing.c:36`, `src/main.c:676-680` `wlr_tearing_control_manager_v1_create(1)` | `kitwm` | `unported` | P2 | `config.allow_tearing` + per-window `force_tearing`. |
| text-input / input-method relay | `src/main.c:896-902`, `src/ext-protocol/text-input.c` (515 lines) | `kitwm` | `unported` | P1 | `mango_im_relay_create`; `MangoInputMethodRelay` tracks focused surface and cursor rect. |
| ext foreign toplevel list + capture | `src/main.c:665-674` list v1 + image-capture-source manager | `kitwm` | `unported` | P1 | Feeds `Client.ext_foreign_toplevel.identifier` used by IPC `foreign_toplevel_id`. |

### Layouts

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Layout registry | `src/layout/arrange.c:1374-1397` `Layout layouts[]`; `include/mango/layout/layout.h:14-40` `Layout{symbol, arrange, name, id}` | `kit-layout` | `scaffold` | P0 | 14 layouts: `T,S,G,M,K,CT,RT,VS,VT,VG,VK,DW,F,VF`; overview uses symbol `󰃇`. Kit's `LayoutKind` has only 6 variants (`kit-layout/src/lib.rs:58-74`). |
| tile / grid / monocle / deck / center / right | `src/layout/horizontal.c` (1,033), `src/layout/vertical.c` (570) | `kit-layout` | `scaffold` | P0 | `master_count`, `master_factor`, monocle/deck flags come from per-tag `ConfigTagRule`. |
| scroller / vertical scroller | `src/layout/scroller.c` (1,160) | `kit-layout` | `scaffold` | P1 | Proportions are per-client (`scroller_proportion`), with presets and single-client override. |
| dwindle / fair / vertical fair | `src/layout/dwindle.c` (737), `src/layout/arrange.c` `fair`/`vertical_fair` | `kit-layout` | `scaffold` | P1 | `dwindle_*` config family (`preserve_split`, `smart_split`, `smart_resize`, `split_ratio`, etc.). |
| `arrange()` orchestration | `src/layout/arrange.c:1418-1474` `pre_calculate_before_arrange`, `tab_sync_monitor`, special-overview gap swap, `tag_gather_apply`, final `printstatus(IPC_WATCH_ARRANGGE)` | `kit-layout` + `kitwm` | `scaffold` | P0 | Every arrange emits the `IPC_WATCH_ARRANGGE` bitmask. |
| Interactive resize | `src/layout/arrange.c:8-37` `resize_tile_*`, `set_size_per`, `check_size_per_valid` | `kit-layout` + `kitwm/src/grabs/resize_grab.rs` | `scaffold` | P0 | Kit has `resize_grab.rs` (365 lines) but no geometry parity tests. |
| Overview layout + UI | `src/layout/overview.c` (602), `src/overview/overview.c` (383) | `kitwm` | `unported` | P1 | Distinct from `layouts[]`; entered via `toggleoverview`/`enteroverview`. |
| Thumbnail switcher | `src/switcher/switcher.c` (537) | `kitwm` | `unported` | P2 | `switcher` dispatch with `next/prev`, all-tag and all-monitor variants. |

### Tags

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Tag bitsets + tagsets | `src/manage/monitor.c:46-74` `is_special_active`, `get_monitor_active_tagset`; `include/mango/manage/client.h:57-64` `VISIBLEON`, `TAGMATCH` | `kit-layout` + `kitwm` | `scaffold` | P0 | Tags 1..`config.tag_num`; `TAG0_MASK` = "show all". `tags_mask_to_array` (`src/ipc/ipc.c:566-577`) emits `0` for tag0, `1..N`, and named specials as `-1..-7`. |
| Special / named special tags | `src/dispatch/bind.c:144-151` `toggle_special_tag`, `toggle_named_special`, `tag_named_special`, `special_bit_for_name`; `include/mango/config/parse.h:452-455` `special_tag_names[7]` | `kit-layout` + `kit-config` | `scaffold` | P0 | Named specials use bits 30 down to 24; `active_special`/`special_names` exposed in monitor JSON. |
| Per-tag layouts (`pertag`) | `include/mango/manage/monitor.h`, `src/layout/arrange.c:1450-1454`, `config.tag_gather` | `kit-layout` | `scaffold` | P1 | Each tag slot keeps its own `ltidxs[]`, gaps, mfact/nmaster. |
| Tag rules / gather | `include/mango/config/parse.h:199-215` `ConfigTagRule`; `src/layout/arrange.c:1330-1372` `tag_gather_apply` | `kit-config` + `kit-layout` | `unported` | P1 | Rules match monitor name/make/model/serial and can override layout, gaps, mfact, nmaster. |

### Window states

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Client lifecycle / rules | `src/manage/client.c` (5,252) `client_get_appid:173`, `client_get_title:285`, `client_focus_top:1285`, `client_size_hints:2915`, group helpers `:4766-4770`; `ConfigWinRule` at `include/mango/config/parse.h:108-167` | `kitwm` | `scaffold` | P0 | Kit's `handlers/xdg_shell.rs` (214 lines) handles basic map/unmap only. |
| Floating / fullscreen / fake-fullscreen / maximize / minimize | `include/mango/manage/client.h:46-67` (`ISTILED`, `VISIBLEON`, `ISFULLSCREEN`), `src/manage/client.c:3770` `unminimize` | `kitwm` | `scaffold` | P0 | `is_maximizescreen` maps to JSON `is_maximized`; fake fullscreen is a distinct bit. |
| Global / unglobal / overlay / urgent / scratchpad | `src/dispatch/bind.c:93,106,120,123` and `ConfigWinRule` flags (`parse.h:121-139`) | `kitwm` | `scaffold` | P1 | `isunglobal` clients are excluded from `ISTILED`. |
| Client groups | `src/dispatch/bind.c:37-41` `group_join`, `group_leave`, `client_group_join/leave`; `src/ipc/ipc.c:83-95` `client_by_id_all` | `kitwm` | `unported` | P1 | Group members are reachable by IPC id but are not all in `server.clients`. |
| Persisted per-app geometry | `src/manage/window-state.c` (168) `window_state_init:83`, `window_state_apply/remember/save_all`; `include/mango/manage/window-state.h` | `kitwm` | `unported` | P2 | Remembers last floating size/position across sessions, clamped to a monitor. |
| Tab / group bars | `src/manage/tab.c` (447), `src/draw/title_message_bar.c` (162), `config.group_bar_*`/`tab_bar_*` keys | `kitwm` + `copland` | `unported` | P1 | Separate scene trees and decorate-data structs (`parse.h:690-694`). |

### Config

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| File discovery + formats | `src/config/load.c:130-151,393-418` `detect_config_format` (`.toml`/`.conf` or leading `[`), `parse_config_file:186-226`; `src/config/toml_parse.c` (748) | `kit-config` | `scaffold` | P0 | Search order: `-c`, `$HOME/.config/mango/config.conf`, `.toml`, `$SYSCONFDIR/mango/config.conf`, `.toml`. |
| 396 scalar options | `src/config/option_defs.c` (3,057) `parse_option:55-`; `src/config/titlebar.c` (345) | `kit-config` | `scaffold` | P0 | `tb_*` and `genie_*` are routed to `titlebar_parse_option` (`option_defs.c:56-57`). Height/scale/width keys are numbers. |
| Rules (window/monitor/tag/layer/device) | `include/mango/config/parse.h:108-263`; `Config` arrays at `:623-657` | `kit-config` | `scaffold` | P0 | Device rules match name or `vendor:product:name` and type; keyboard settings fall back to global defaults when unset (`-1`/empty). |
| Includes, vars, env, exec | `src/config/load.c:153-226` (`./` relative to config dir, `~` expansion); `option_defs.c:2392-2394` `source`/`source_optional`; `var`, `env*`, `exec`, `exec_once` keys | `kit-config` | `scaffold` | P1 | All loaded files are recorded by `config_get_file_paths` (`load.c:440-445`) for the watcher. |
| Reload + file watcher | `src/config/watcher.c` (552) inotify/kqueue + debounce; `src/config/reapply.c` (554) `reapply_*` family; `reload_config` bind | `kit-config` + `kitwm` | `unported` | P1 | `auto_reload_config` gates it. Config reload emits full `IPC_WATCH_ARRANGGE`. |
| Error store + nag client hook | `src/config/error_store.c` (117), `src/config/error_nag.c` (388) | `kit-config` + `mangonag` | `unported` | P1 | Errors are accumulated during parse and surfaced via the `mangonag` layer-shell binary. |
| Binding conflict checks | `src/config/conflict_check.c` (253), `check_*_binding_conflicts` (`parse.h:770-778`) | `kit-config` | `unported` | P1 | `bindc` flag opts in to conflicts; `reload_config`/`load_config_file` always consume the event. |

### Binds

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Keybind syntax + flags | `src/config/binding_parse.c:59-93` `parse_bind_flags` (`s/l/r/p/c`), `:95-108` `set_binding_keymode`, `:110-` `parse_mod`; `KeyBinding` at `parse.h:85-106` | `kit-config` + `kitwm/src/input.rs` | `scaffold` | P0 | `bind[flags]=MOD,KEY,FUNC,ARG...`; flags: `s` keysym, `l` while locked, `r` on release, `p` pass to client, `c` allow conflict. |
| Key modes | `src/config/binding_parse.c:95-108`, `key_mode` key | `kit-config` + `kitwm` | `scaffold` | P0 | `default`, `common` (all modes), named modes; shared by all five binding kinds. |
| Mouse / axis / gesture / switch binds | `include/mango/config/parse.h:265-316`; `src/config/option_defs.c:2034-2365` | `kit-config` + `kitwm/src/input.rs` | `scaffold` | P1 | `mousebind`, `axisbind`, `gesturebind`, `switchbind`; `axis_bind_apply_timeout`, `gesture_live`, swipe thresholds. |
| Dispatcher name → function map | `src/config/binding_parse.c:496-895` `parse_func_name` (105 names); `src/dispatch/bind.c` (3,013) | `kitwm` | `scaffold` | P0 | Same table serves binds and IPC `dispatch`; see `docs/ipc.md` for the full argument map. |
| Default keybinds | `src/config/load.c:58-69,296-` `CHVT(1..12)`, `set_default_key_bindings` | `kit-config` | `scaffold` | P1 | Ctrl+Alt+F1..F12 are always installed. |

### Input

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Device hotplug + seat capabilities | `src/input/device.c:78-150` `update_seat_capabilities`, `handle_new_input_device` | `kitwm/src/input.rs`, `state.rs` | `scaffold` | P0 | Kit seat is static (`state.rs:71-77`). |
| Keyboard groups / layouts / caps | `src/input/keyboard.c` (1,018) `keyboard_group_create:462`, `keyboard_group_destroy:535`; `config.repeat_rate`/`repeat_delay`/`numlockon` | `kitwm/src/input.rs` | `scaffold` | P0 | `get keyboardlayout` and its `caps_lock` value derive from the last active keyboard or keyboard group (`src/ipc/ipc.c:97-110,770-782`). |
| Pointer + grabs + focus policy | `src/input/pointer.c` (1,946), `crates/kitwm/src/grabs/{move_grab,resize_grab}.rs` | `kitwm/src/grabs/`, `input.rs` | `scaffold` | P0 | Many `ipc_notify_device_event` hooks (`:411,476,793,1441`) feed `watch all-devices`. |
| Trackpad gestures | `src/input/trackpad.c` (959), `src/main.c:834-846` swipe/pinch/hold listeners | `kitwm` | `unported` | P1 | `gesture_live`, `gesture_swipe_distance`, cancel ratio, min speed. |
| Touch | `src/input/touch.c` (379), `src/main.c:848-860` | `kitwm` | `scaffold` | P1 | `touch_enable`, `touch_enable_mouse_emulation`; device events at `:156,237,276,315`. |
| Tablet / tablet pad | `src/input/tablet.c` (435), `src/main.c:793-800` | `kitwm` | `unported` | P1 | Tool proximity/axis/button/tip listeners. |
| Switch devices | `src/input/switch.c` (65) | `kitwm` | `unported` | P2 | `switchbind` config family; laptop lid events. |

### IPC

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Socket + command framing | `src/ipc/ipc.c:361-396,554-565,1481-1531`; `include/mango/ipc/ipc.h:31-55` | **new `kit-ipc` crate (planned)** | `unported` | P0 | Full wire details in `docs/ipc.md`. |
| Command handlers (get/genie/dispatch) | `src/ipc/ipc.c:744-1100` | `kit-ipc` + `kitwm` | `unported` | P0 | 16 `get`, 2 `genie`, `dispatch`, plus unknown-command error. |
| Watch subscriptions + notifications | `src/ipc/ipc.c:241-291,398-547,1102-1270,1272-1477` | `kit-ipc` + `kitwm` | `unported` | P0 | 12 watch types; initial state pushed immediately on subscribe. |
| JSON builders | `src/ipc/ipc.c:111-234,566-743` `build_client_json`, `build_monitor_json`, `build_tags_json`, `build_layers_response`, … | `kit-ipc` | `unported` | P0 | Field set is the compatibility contract; mangofx added monitor identity/timing and special-tag fields. |
| `mmsg` CLI | `mmsg/mmsg.c` (170), `meson.build:147-189` | **new `mmsg` binary (planned)** | `unported` | P0 | Joins argv with spaces, appends `\n`, prints all lines to stdout. |
| `printstatus` fan-out wiring | `src/layout/arrange.c:1473`, `src/manage/client.c` (10 call sites), `src/input/keyboard.c:870`, `src/input/pointer.c:1273`, `src/manage/layer.c:279`, `src/config/reapply.c:551`, `src/dispatch/bind.c` (8 sites), `src/main.c:435` | `kitwm` + `kit-ipc` | `unported` | P0 | Watchers only work if every state mutation emits the right bitmask. |

### Effects

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Blur | `include/mango/config/parse.h:565-581` `blur`, `blur_layer`, `blur_optimized`, `blur_params`; `src/main.c:891-894` `wlr_scene_set_blur_data`; `scenefx/render/fx_renderer/` | `copland` (`shaders/blur_{up,down}.frag`, `style.rs`) | `scaffold` | P1 | Params: passes, radius, noise, brightness, contrast, saturation. |
| Shadows / dim / rounding / borders | `parse.h:565-581` `shadows*`, `dim_*`, `border_radius`, `borderpx`, `bordercolor`; `src/draw/dim-node.c` (188), `src/common/scene_node.c` (206) | `copland` (`mask.rs`, `sdf.rs`, `shaders/{shadow,border,rounding_alpha}.frag`) | `scaffold` | P1 | CPU masks/SDF exist; scene element integration is outstanding. |
| Window animations | `src/animation/{client,layer,tag,common}.c` (3,599 lines); `parse.h:404-436` durations and cubic curves | `kitwm` + `copland` | `unported` | P1 | Five independent curves (move/open/tag/close/focus) + two opacity fades. |
| Genie fold/unfold animation | `src/animation/genie.c` (471), `src/config/titlebar.c` `genie_*`, `include/mango/animation/genie.h` | `copland` + `kitwm` | `scaffold` | P2 | `fold_ms`, `unfold_ms`, `strips`, `lead`, `trail`, `absorb`, `curve`, `tail_fade`; also an IPC watch type. |
| HDR / VRR / tearing presentation | `src/ext-protocol/hdr.c` (273), `config.hdr_*`, `config.vrr`, `m->is_hdr_enabling`/`is_vrr_enabling` | `kitwm` + `copland` | `unported` | P2 | `hdr_force` ignores EDID capability checks; `hdr_depth` selects bit depth. |

### Titlebar

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Titlebar schema (61 keys) | `include/mango/config/parse.h:318-402` `TitlebarConfig`, `TitlebarButtonConfig`, `TitlebarSlot`; `src/config/titlebar.c` (345) | `kit-config` + `copland` | `scaffold` | P0 | `tb_traffic_order` requires all three of close/min/max, no duplicates (`titlebar.c:25-68`). |
| Titlebar rendering | `src/draw/titlebar.c` (1,672) shadow/blur/buffer/traffic nodes at `:1241-1262`; `titlebar_global_init:1416` | `copland` + `kitwm` | `scaffold` | P0 | Uses `xdg_toplevel_icon_v1` for app icons; server-side glyphs via Pango/Cairo. |
| Title message bar | `src/draw/title_message_bar.c` (162), `title_message_bar_height`/`gap`, `title_message_bar_decorate_*` | `kitwm` + `copland` | `unported` | P2 | Separate decoration data in `Config` (`parse.h:690-694`). |
| Per-client titlebar override | `ConfigWinRule.titlebar` (`-1` = global), `Client.titlebar_override`, `set_titlebar`/`set_titlebar_global` dispatches | `kit-config` + `kitwm` | `scaffold` | P1 | Exposed in client JSON as numeric `titlebar`. |

### XWayland

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| XWayland server setup | `src/main.c:930-951` `wlr_xwayland_create(display, compositor, !xwayland_persistence)`, ready/new-surface listeners, `DISPLAY` env | `kitwm` | `unported` | P1 | Compile-time `XWAYLAND` gate (`meson.build:95-97`); failure is logged, compositor continues. |
| X11 surface management | `src/manage/client.c:5112` `handle_new_xwayland_surface`; `Client` X11 listeners at `include/mango/manage/client.h:108-126` | `kitwm` | `unported` | P1 | `xwayland_scale`, `xwl_clip`/`xwl_clip_active`, root buffer, ICCCM/EWMH atoms. |
| RandR primary output | `src/manage/xwayland_primary.c` (354) `xwayland_primary_init:324`, `xwayland_primary_update`; `ConfigMonitorRule.primary` | `kitwm` | `unported` | P2 | Selects which output XWayland reports as primary. |
| X11 activation / keymap sync | `src/ext-protocol/xdg-activation.c`, `src/main.c:949-950` `keyboard_sync_keymap` timer | `kitwm` | `unported` | P1 | Keymap is re-synced to XWayland after changes. |

### Utilities / binaries

| Feature / subsystem | C source, key functions / structs | Target Kit crate/module | Status | Pri | Notes & quirks |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `mmsg` client | `mmsg/mmsg.c` (170), `mmsg/mmsg.1.in` (139), `meson.build:147-189,259-270` | new `mmsg` binary | `unported` | P0 | Needs `MANGO_INSTANCE_SIGNATURE`; no built-in `genie` help. |
| `mangonag` layer-shell notifier | `mangonag/mangonag.c` (1,527), `mangonag/mangonag.1.in`, `meson.build:191-242,272-283` | new `mangonag` binary | `unported` | P1 | Uses layer-shell + xdg-shell client protocols, Pango/Cairo; also used for config-error nags. |
| Common utils / logging / scene helpers | `src/common/{util,log,scene_node,server}.c` (648) | `kitwm` + `copland` | `scaffold` | P1 | `fd_set_nonblock`, `join_strings`, `string_printf`, `LISTEN_STATIC`, etc. |

## Blockers / open items

1. **`kit-config` does not compile as checked out**: `crates/kit-config/src/lib.rs:10-12`
   declares `mod config; mod error; mod schema;`, but none of `config.rs`,
   `error.rs` or `schema.rs` exist in `crates/kit-config/src/`. `TODO verify`
   with `cargo check -p kit-config`; restore or inline those modules before
   assigning any config option status above `scaffold`.
2. **No IPC surface in Kit**: there is no `kit-ipc`, `mmsg` or `mangonag`
   directory; all 31 command strings and 12 watch streams are `unported`.
3. **Coverage gap in `kit-layout`**: 6 `LayoutKind` variants vs 14 C layouts +
   overview; scroller, dwindle, grid, deck, fair and overview geometry have no
   target code yet.
4. **`copland` is geometry/shaders only**: no scene/render element integration,
   so blur/shadow/rounding parity with scenefx is `TODO verify` at the frame
   level even where CPU masks exist.
5. No differential tests exist; nothing is `verified`. Per `docs/architecture.md:23-28`,
   do not install over the C binary until the matrix is green.
6. Exact number of live Wayland globals is `TODO verify` — the ~55 figure is
   counted from `*_create()` call sites, not from `wl_display_get_global_list()`.

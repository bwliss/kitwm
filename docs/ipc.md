# mango IPC / `mmsg` wire protocol

Read-only source of truth: `mangofx-hyprlandish-fork/src/ipc/ipc.c` (1,531
lines), `include/mango/ipc/ipc.h`, `mmsg/mmsg.c`, `mmsg/mmsg.1.in`,
`src/config/binding_parse.c:496-895` (dispatcher names), plus the emitters
listed under "Watch events" below. Everything here is source-derived; anything
inferred rather than explicit is marked `TODO verify`.

## Socket naming and lifecycle

| Item | Behaviour | Source |
| :--- | :--- | :--- |
| Path | `$XDG_RUNTIME_DIR/mango-<pid>.sock` (`snprintf("%s/mango-%d.sock", xdg_runtime, getpid())`) | `src/ipc/ipc.c:1484-1489` |
| Family / type | `AF_UNIX`, `SOCK_STREAM`, protocol `0` | `:1491` |
| Init point | `ipc_init(server.event_loop)` inside `setup()`, before backend creation | `src/main.c:507-523`; `src/ipc/ipc.c:1481` |
| No runtime dir | If `XDG_RUNTIME_DIR` is unset, `ipc_init` returns silently — no socket, no error | `:1484-1486` |
| Listener flags | `FD_CLOEXEC` then `O_NONBLOCK`; failures log, `close()` the fd and return — but `ipc_socket_fd` is never reset to `-1`, so `ipc_cleanup()` closes a stale fd (`TODO verify` impact) | `:1495-1509,554-559` |
| Bind | Stale path is `unlink`ed first; `bind()` failure logs nothing and just closes the fd (same stale-fd quirk); `listen(fd, 16)` | `:1520-1525` |
| Discovery | `setenv("MANGO_INSTANCE_SIGNATURE", ipc_socket_path, 1)`; also listed in `env_vars[]` passed to spawned startup apps | `:1527`; `src/main.c:293` |
| Event source | `wl_event_loop_add_fd(loop, ipc_socket_fd, WL_EVENT_READABLE, ipc_handle_connection, loop)` | `:1529-1530` |
| Accept | `accept()` then `O_NONBLOCK` + `FD_CLOEXEC`, `calloc` an `ipc_client_state`, register `WL_EVENT_READABLE|HANGUP|ERROR` | `:361-396` |
| Shutdown | `ipc_cleanup()`: remove event source, close listener, `unlink(path)`, `unsetenv(MANGO_INSTANCE_SIGNATURE)`, drop every watch client | `:554-565`; called from `cleanup()` at `src/main.c:251` |
| Client CLI | `mmsg` reads `MANGO_INSTANCE_SIGNATURE`, `connect()`s, sends `argv[1..]` joined by spaces plus `\n`, then `getline()`s stdout until EOF | `mmsg/mmsg.c:97-169` |
| Help | `--help`, `-h`, `help` handled **client-side** by `mmsg` only (`usage()`); no server help command | `mmsg/mmsg.c:12-79,82-87` |

## Wire framing and connection handling

- One request per connection. `ipc_handle_client_data` (`src/ipc/ipc.c:310-360`)
  accumulates bytes into a growing buffer (starts at 8,192, doubles as needed),
  finds the **first `\n`**, NUL-terminates there, and dispatches. Anything after
  the first newline is ignored for one-shot commands. The connection is closed
  immediately afterwards (`close(fd)` + event source removal).
- If no newline arrives and the buffer exceeds 1 MiB, the connection is
  dropped (`:336-340`). `mmsg` always appends the newline (`mmsg/mmsg.c:133-138`).
- Before matching, `handle_command` copies the request into a 1,024-byte `cmd`
  buffer and **replaces every `,` with a space** (`:747-753`). Only `dispatch`
  reads the original `cmd_raw` (`:1004`), so its comma-separated arguments
  survive. `genie` (`:974`, `:993`) and `watch` (`:1102-1141`) read the
  comma-flattened copy — harmless because genie uses space/`;` separators.
- Every response is unformatted cJSON followed by a single `\n`:
  `cJSON_PrintUnformatted` + `snprintf("%s\n")` + `send()` (`:1086-1099`).
  Static responses (errors, `{"success":true}`) are newline-terminated string
  literals (`:236-239`).
- A watch request transfers the fd from the one-shot event source to an
  `ipc_watch_client` and keeps it open (`:1160-1164`); subsequent lines from
  that fd are only drained to detect hangup (`:293-307`).
- `send()` is used **without** `MSG_NOSIGNAL` throughout; the compositor
  ignores `SIGPIPE` (`src/main.c:491-494`) and removes a watch client on send
  failure (`:253-260`, `:431-432`, etc.).

## Command grammar

```
<command>\n
  get <subcommand> [args]
  dispatch <func>[,arg...] [client,<id>]
  genie targets <appid> <x> <y> <w> <h>[;<appid> <x> <y> <w> <h>...]
  genie restore <id> <x> <y> <w> <h>
  watch <subcommand> [args]
```

Unknown top-level command → `{"error":"unknown command"}\n` (`:1081-1083`).

### `get` — one-shot queries (16)

| Command | Arguments | Response shape | Source |
| :--- | :--- | :--- | :--- |
| `get version` | none | `{"version":"0.18.6(<hash>)"}` — `VERSION` from `meson.build:1-3,60-70` (`:755-757`) | `:755` |
| `get cursorpos` | none | `{"x":<double>,"y":<double>,"monitor":"<name>"\|null}` (`:758-766`) | `:758` |
| `get keymode` | none | `{"keymode":"<string>"}` (`:767-769`) | `:767` |
| `get keyboardlayout` | none | `{"layout":"<xkb name>","caps_lock":<bool>}` — `caps_lock` is a mangofx addition (`:770-781`) | `:770` |
| `get last_open_surface [monitor]` | optional monitor name; default `server.selected_monitor` | `{"monitor":"<name>","last_open_surface":"<string>"}`; bad monitor → `{"error":"monitor not found"}` (`:782-797`) | `:782` |
| `get monitor <name>` | monitor name | full monitor object (`:798-804`) | `:798` |
| `get focusing-client` | none | full client object; none focused → `{"error":"no focused client"}` (`:805-811`) | `:805` |
| `get client <id>` | numeric client id (`atoi`) | full client object; not found → `{"error":"client not found"}` (`:812-818`) | `:812` |
| `get tag <monitor> <index>` | monitor name, 1-based tag index | `{"monitor","tag_index","is_active","is_urgent","client_count","focused_client"}`; parse error → `{"error":"usage: get tag <monitor> <index>"}`, invalid → `{"error":"invalid monitor or tag index"}` (`:819-857`) | `:819` |
| `get all-clients` | none | `{"clients":[<client>,...]}` (`:858-860`) | `:858` |
| `get all-monitors` | none | `{"monitors":[<monitor>,...]}` (`:861-867`) | `:861` |
| `get all-devices` | none | `{"devices":[<device>,...]}`, grouped by libinput device group (`:868-959`) | `:868` |
| `get all-layers` | none | `{"layers":[<layer>,...]}` (`:960-961`) | `:960` |
| `get all-tags` | none | `{"all_tags":[{"monitor":"<name>","tags":[<tag>,...]},...]}` (`:962-963`) | `:962` |
| `get layouts` | none | `{"layouts":[{"symbol":"T","name":"tile"},...]}` — all 14 `layouts[]` entries (`:971-972`) | `:971` |
| `get tags <monitor>` | monitor name | `{"monitor":"<name>","tags":[...],"active_tags":[...]}`; bad monitor → `{"error":"monitor not found"}` (`:964-970`) | `:964` |

Note: `get layouts` and `get all-layers` exist in code but are absent from the
hand-written `docs/ipc.md` in the C fork; they **are** in `mmsg --help` and the
man page.

### `dispatch`

Syntax: `dispatch <func>[,arg0[,arg1[,arg2[,arg3[,arg4]]]]] [client,<id>]`.
The optional `client,<id>` token may appear before or after the function; it is
stripped and sets `arg.tc` (`:1003-1064`). `focusid` additionally falls back to
`client_by_id_all()` so group members can be targeted (`:1059-1060`).
Tokens are trimmed, split on `,`, and capped at 6; `parse_func_name` maps the
name to a `FuncType` and fills `Arg` (`:1033-1055`).
Success → `{"success":true}`; bad client → `{"error":"no client found"}`;
unknown function → `{"error":"unknown function"}` (`:1066-1071`).

Argument tokens below follow `src/config/binding_parse.c:496-895`; helper
parsers: `parse_direction` accepts `up/down/left/right/alldir`, `parse_mod`,
`parse_num_type` reads a leading `+`/`-`, `parse_mouse_action` accepts
`curmove/curresize/curnormal/curpressed`, `parse_force` accepts `force`/`unforce`
(anything else = `unforce`), tag masks are `1..tag_num_MAX` joined by `|` with
`0` meaning "all tags" and `0` winning if mixed (`src/config/value_parse.c:338-374`),
and `parse_circle_direction` treats only `next` specially (everything else is
`prev`).

| Function name | Args | Function name | Args |
| :--- | :--- | :--- | :--- |
| `centerwin` | – | `chvt` | `<n>` |
| `comboview` | `<mask>` | `create_virtual_output` | `[<name>]` |
| `destroy_all_virtual_output` | – | `disable_monitor` | `<name>` |
| `dwindle_split_horizontal` | – | `dwindle_split_vertical` | – |
| `dwindle_toggle_current_split` | – | `dwindle_toggle_split_direction` | – |
| `enable_monitor` | `<name>` | `enteroverview` | – |
| `exchange_client` | `<dir>` | `exchange_stack_client` | `[next\|prev]` |
| `focusdir` | `<dir>` | `focusid` | – (use `client,<id>`) |
| `focuslast` | – | `focusmon` | `<dir\|next\|prev\|monitor_spec>` |
| `focusstack` | `[next\|prev]` | `focus_window_or_workspace` | `<dir>` |
| `groupfocus` | `[next\|prev]` | `groupjoin` | `<dir>` |
| `groupleave` | – | `incgaps` | `<int>` |
| `incnmaster` | `<int>` | `killclient` | `[force\|unforce]` |
| `leaveoverview` | – | `load_config_file` | `<path>` |
| `minimized` | – | `move_client` | `<dir>` |
| `moveresize` | `<mouse action>` | `movewin` | `[±]<n>[,[±]<n>]` |
| `noanimation` | `<int>` | `noborder` | `<int>` |
| `nofocus` | `<int>` | `noinput` | `<int>` |
| `noshadow` | `<int>` | `overcircle` | `[next\|prev\|current_next\|current_prev]` |
| `quit` | – | `reload_config` | – |
| `resizewin` | `[±]<n>[,[±]<n>]` | `restore_minimized` | – |
| `scroller_stack` | `<dir>` | `setkeymode` | `<mode>` |
| `setlayout` | `<name>` | `setmfact` | `<float>` |
| `setopacity` | `<float>` | `setoption` | `<key>[,<value>...]` (4 extra tokens rejoined) |
| `set_proportion` | `<float>` | `setradius` | `<int>` |
| `sleep_monitor` | `<name>` | `sleep_toggle_monitor` | `<name>` |
| `smartkillclient` | – | `smartmovewin` | `<dir>` |
| `smartresizewin` | `<dir>` | `spawn` | `<arg>[,<arg>...]` (up to 5) |
| `spawn_on_empty` | `<cmd>,<mask>` | `spawn_shell` | `<arg>[,<arg>...]` (up to 5) |
| `switcher` | `[next\|prev\|all_next\|all_prev\|all_tag_next\|all_tag_prev]` | `switch_keyboard_layout` | `<0..100>` (clamped) |
| `switch_layout` | – | `switch_proportion_preset` | `[next\|prev]` |
| `tag` | `<mask>[,<synctag>]` | `tagcrossmon` | `<mask>,<monitor_spec>` |
| `tagmon` | `<spec>[,<keeptag>]` | `tag_named_special` | `<name>` |
| `tagsilent` | `<mask>` | `tag_special_silent` | – |
| `tag_special_tag` | – | `tagtoleft` | `[synctag]` |
| `tagtoright` | `[synctag]` | `titlebar` | `<int>` |
| `titlebar_global` | `<int>` | `toggle_all_floating` | – |
| `togglefakefullscreen` | – | `togglefloating` | – |
| `togglefullscreen` | – | `togglegaps` | – |
| `toggleglobal` | – | `togglegroupbar` | – |
| `togglehdr` | `[on\|off\|toggle][,<monitor\|all>]` | `togglejump` | – |
| `togglemaximizescreen` | – | `toggle_monitor` | `<name>` |
| `toggle_named_scratchpad` | `<app_id>[,<title>[,<cmd>]]` | `toggle_named_special` | `<name>` |
| `toggleoverlay` | – | `toggleoverview` | `[1]` (only `1` enables) |
| `toggle_render_border` | – | `toggle_scratchpad` | – |
| `toggle_special_tag` | – | `toggletag` | `<mask>` |
| `toggle_trackpad_enable` | – | `toggleview` | `<mask>` |
| `view` | `<mask>[,<synctag>]` | `viewcrossmon` | `<mask>,<monitor_spec>` |
| `view_insert` | `<prev\|next>` | `viewnext_have_client` | `[synctag]` |
| `viewprev_have_client` | `[synctag]` | `viewtoleft` | `[synctag]` |
| `viewtoleft_have_client` | `[synctag]` | `viewtoright` | `[synctag]` |
| `viewtoright_have_client` | `[synctag]` | `wakeup_monitor` | `<name>` |
| `zoom` | – | | |

All 105 names from `src/config/binding_parse.c:496-895` are represented above;
names are case-sensitive.

### `genie` (2, undocumented in `mmsg --help`)

| Command | Syntax | Response | Source |
| :--- | :--- | :--- | :--- |
| `genie targets` | `genie targets <appid> <x> <y> <w> <h>[;<appid> <x> <y> <w> <h>...]` — `;`-separated entries, each parsed with `sscanf("%127s %lf %lf %lf %lf")`; calls `genie_set_target()` | `{"success":true}` | `:973-989` |
| `genie restore` | `genie restore <id> <x> <y> <w> <h>` — `sscanf("%d %lf %lf %lf %lf")`; calls `genie_restore()`, falls back to `unminimize()` | `{"success":true}`, or `{"error":"usage: genie restore <id> <x> <y> <w> <h>"}` | `:990-1002` |

Completion of a genie fold/unfold is pushed to `watch genie` clients via
`ipc_genie_done()` (`:398-412`).

### `watch` (12)

A watch request sends its **initial state immediately**, then a newline-delimited
JSON object on each change. The connection stays open; EOF/hangup removes the
client. Syntax matching is prefix-based, so extra trailing text after a
no-argument watch word is ignored (`:1102-1141`).

| Command | Target selector | Bit (`include/mango/ipc/ipc.h:10-24`) |
| :--- | :--- | :---: |
| `watch monitor <name>` | monitor name in `target.monitor.name[64]` | `IPC_WATCH_MONITOR` (`1<<0`) |
| `watch client <id>` | numeric id in `target.client.id` | `IPC_WATCH_CLIENT` (`1<<1`) |
| `watch tags <monitor>` | monitor name in `target.tags.mon_name[64]` | `IPC_WATCH_TAGS` (`1<<2`) |
| `watch all-monitors` | — | `IPC_WATCH_ALL_MONITORS` (`1<<3`) |
| `watch all-tags` | — | `IPC_WATCH_ALL_TAGS` (`1<<4`) |
| `watch all-clients` | — | `IPC_WATCH_ALL_CLIENTS` (`1<<5`) |
| `watch keymode` | — | `IPC_WATCH_KEYMODE` (`1<<6`) |
| `watch keyboardlayout` | — | `IPC_WATCH_KB_LAYOUT` (`1<<7`) |
| `watch last_open_surface [monitor]` | monitor name, or empty = follow `selected_monitor` dynamically | `IPC_WATCH_LAST_OPEN_SURFACE` (`1<<8`) |
| `watch focusing-client` | — | `IPC_WATCH_FOCUSING_CLIENT` (`1<<9`) |
| `watch all-devices` | — (last event device) | `IPC_WATCH_DEVICE` (`1<<10`) |
| `watch genie` | — (undocumented) | `IPC_WATCH_GENIE` (`1<<11`) |

## JSON object shapes

### Client object — `build_client_json()` (`src/ipc/ipc.c:600-646`)

| Field | Type | Source value |
| :--- | :--- | :--- |
| `id` | number | `c->id` |
| `pid` | number | `c->pid` |
| `foreign_toplevel_id` | string | `c->ext_foreign_toplevel->identifier` |
| `title` | string | `client_get_title(c)` |
| `appid` | string | `client_get_appid(c)` |
| `monitor` | string | `client_output_name(c)` — group-active monitor fallback (`:593-598`) |
| `tags` | int array | `tags_mask_to_array(c->tags)` |
| `special` | string | `special_name_for_bit(c->tags)` |
| `is_xwayland`, `is_swallowing`, `is_swallowedby` | bool | `type==X11`, `swallowing`, `swallowdby` |
| `is_group`, `is_group_focus` | bool | `client_is_group_member`, `c->is_group_focus` |
| `is_visible` | bool | `c->mon && VISIBLEON(c, c->mon)` |
| `is_focused`, `is_fullscreen`, `is_floating`, `is_maximized`, `is_global`, `is_unglobal`, `is_overlay`, `is_fakefullscreen`, `is_minimized`, `is_urgent`, `is_scratchpad`, `is_namedscratchpad` | bool | corresponding `Client` flags (`is_maximized` ← `ismaximizescreen`) |
| `x`, `y`, `width`, `height` | number | `c->geom` |
| `min_width`, `min_height`, `max_width`, `max_height` | number | `client_size_hints(c, ...)` |
| `border_width` | number | `c->bw` |
| `titlebar` | number | `c->titlebar_override` (`-1` = global) |
| `scroller_proportion` | number | `(double)c->scroller_proportion` |

### Monitor object — `build_monitor_json()` (`src/ipc/ipc.c:685-743`)

`name`, `make`, `model`, `serial` (strings); `refresh` (`wlr_output->refresh /
1000.0`), `physical_width`, `physical_height` (numbers); `modes` = array of
`{width, height, refresh, preferred}`; `active` (`m == selected_monitor`);
`is_hdr`, `is_vrr` (bools); `x`, `y`, `width`, `height`, `scale` (numbers);
`transform` (string: `normal`, `90`, `180`, `270`, `flipped`, `flipped-90`,
`flipped-180`, `flipped-270`, `unknown` — `:662-683`); `layout_index`
(pointer offset into `layouts[]`), `layout_symbol`, `last_open_surface`;
`tag_num`, `hide_clients` (numbers); `is_special`, `active_special` (mangofx
named-special state, `:723-729`); `special_names` = `["scratchpad", …config.special_tag_names]`;
`tags` = tag array; `active_tags` = int array; `active_client` =
`{id,title,appid}` or all three `null` (`:143-156`); `keymode`,
`keyboardlayout` (strings).

`make`/`model`/`serial` are emitted as raw const strings; if a headless output
reports NULL, cJSON serialises it as `null` — `TODO verify` for a given backend.

### Tag object — `build_tags_json()` (`src/ipc/ipc.c:111-141`)

`index` (1-based), `is_active`, `is_urgent` (bool), `layout` (layout symbol),
`client_count` (number). `tags_mask_to_array` (`:566-577`) maps `TAG0_MASK` →
`0`, tags `1..tag_num` → positive ints, and bits 30 down → `-1..-7` for named
specials. `monitor_active_tags` (`:579-591`) returns `[0]` when in overview.

### Device object — `get all-devices` (`src/ipc/ipc.c:868-959`)

`name` (string), `types` (string array, up to 8 distinct values from
`ipc_device_type_str`: `keyboard`, `trackpad`, `pointer`, `touch`, `switch`,
`tablet`, `pad`, `unknown` — `:36-62`), `vendor`, `product`, `identifier`
(`"<vendor>:<product>:<name>"`), `interfaces` (count), `matched` (bool),
`matched_rule` (only present when matched; rule name or type). Devices are
grouped by `libinput_device_group`, with non-libinput devices keyed by the
device pointer; max 64 groups.

### Layer object — `build_layers_response()` (`src/ipc/ipc.c:211-234`)

`monitor`, `layer` (`background|bottom|top|overlay|unknown` — `:196-209`),
`name` (layer namespace or `""`). Only mapped, non-unmapping surfaces included.

### Error / status objects

| Response | Meaning |
| :--- | :--- |
| `{"error":"monitor not found"}` | `get monitor`, `get tags`, `get last_open_surface` with unknown name |
| `{"error":"no focused client"}` | `get focusing-client` with no selected client |
| `{"error":"client not found"}` | `get client <id>` with unknown id |
| `{"error":"usage: get tag <monitor> <index>"}` | `get tag` with fewer than two parsed args |
| `{"error":"invalid monitor or tag index"}` | `get tag` with unknown monitor / out-of-range tag |
| `{"error":"no client found"}` | `dispatch … client,<id>` with unknown id |
| `{"error":"unknown function"}` | `dispatch` with unmapped func name |
| `{"error":"unknown command"}` | Unrecognised top-level command |
| `{"success":true}` | Successful `dispatch`, `genie targets`, `genie restore` |

## Watch events

The server does **not** send an `event` discriminator for most streams — the
JSON shape is the discriminator. Only `watch genie` has an `event` field.
Emitters call `printstatus(mask)` (`src/ipc/ipc.c:490-492`) or a dedicated
`ipc_notify_*()` function; `handle_print_status` (`:494-547`) fans a bitmask out
to the matching streams.

| Watch | Initial payload on subscribe (`:1168-1260`) | Update payload | Update emitters / notes |
| :--- | :--- | :--- | :--- |
| `watch monitor <name>` | `build_monitor_json(m)` | same monitor object | `ipc_notify_monitor` (`:1272-1296`), matched by exact output name |
| `watch client <id>` | `build_client_json(c)` via `client_by_id_all` (group members included) | same client object | `ipc_notify_client` (`:414-437`), matched by id; `handle_print_status` skips `iskilling` clients (`:519-526`) |
| `watch tags <monitor>` | `build_monitor_tags_response(m)` = `{monitor, tags, active_tags}` | same object | `ipc_notify_tags` (`:439-463`) |
| `watch all-monitors` | `{monitors:[monitor,...]}` | same object | `ipc_notify_all_monitors` (`:1370-1398`) |
| `watch all-tags` | `build_all_tags_response()` = `{all_tags:[{monitor,tags},...]}` | same object | `ipc_notify_all_tags` (`:465-488`) |
| `watch all-clients` | `{clients:[client,...]}` (top-level `server.clients` only) | `{clients:[...]}` built from `build_all_clients_array()` (also includes **parked group members**) | `ipc_notify_all_clients` (`:1400-1425`) vs `:648-660,1228-1236` — asymmetric: initial snapshot omits parked members, updates include them (bug/quirks `TODO verify`) |
| `watch focusing-client` | selected client object, or `{id:null,title:null,appid:null}` | same shape | `ipc_notify_focusing_client` (`:1338-1368`); initial fallback has only 3 null fields (`:1192-1201`) |
| `watch keymode` | `{keymode:"<mode>"}` | same | `ipc_notify_keymode` (`:1427-1451`); fired by `setkeymode` (`src/dispatch/bind.c:1113`) |
| `watch keyboardlayout` | `{layout:"<xkb layout>"}` | same | `ipc_notify_kb_layout` (`:1453-1477`); fired from `src/dispatch/bind.c:1573` and `src/input/keyboard.c:870` |
| `watch last_open_surface [monitor]` | `{monitor,last_open_surface}` | same | `ipc_notify_last_surface_ws_name` (`:1298-1336`); no-arg watcher follows the *current* `selected_monitor` each time; fired from `src/manage/layer.c:279` |
| `watch all-devices` | `{name:null,type:null}` | `{name:"<dev name>",type:"<type>"}` | `ipc_notify_device_event` (`:266-282`), called from `src/input/{keyboard,pointer,touch,switch,tablet}.c` (keyboard `:30`, pointer `:411,476,793,1441`, touch `:156,237,276,315`, switch `:19`); global `ipc_device_watch_count` gates the work (`:34,269`) |
| `watch genie` | `{event:"ready"}` | `{event:"done","id":<number>,"appid":"<string>","restore":<bool>}` | `ipc_genie_done` (`:398-412`), called from `src/animation/genie.c:321`; not in `mmsg --help` or the man page |

### Fan-out quirks worth reproducing

- `IPC_WATCH_ARRANGGE` (`include/mango/ipc/ipc.h:26-29`) is the OR of
  `MONITOR|CLIENT|TAGS|ALL_MONITORS|ALL_TAGS|ALL_CLIENTS|LAST_OPEN_SURFACE|FOCUSING_CLIENT`.
  It is emitted from `arrange()` (`src/layout/arrange.c:1473`), startup
  (`src/main.c:435`), config reapply (`src/config/reapply.c:551`), many client
  mutations (`src/manage/client.c`), and several dispatches
  (`src/dispatch/bind.c`).
- `handle_print_status` also emits `ipc_notify_all_monitors()` when **any** of
  `ALL_MONITORS|KEYMODE|KB_LAYOUT|FOCUSING_CLIENT|TAGS` is set (`:513-517`), and
  unconditionally calls `mango_ext_workspace_printstatus(m)` for every enabled
  monitor (`:528-546`).
- `watch client` and `watch monitor` filter on exact name/id; a client that
  changes id does not follow. `watch focusing-client` pushes to all subscribers
  with the same cached JSON string (one serialisation per batch).
- If a targeted subscription names an unknown monitor/client at subscribe
  time (`watch monitor`, `watch tags`, `watch client`, `watch last_open_surface
  <name>`), the watcher is still registered but **no initial JSON is sent**
  (`:1171-1213`). Only the no-argument `watch last_open_surface` form uses
  `server.selected_monitor` for its initial payload (`:1177-1191`).
- `watch genie` and `watch all-devices` have no subscribe-time target, so their
  initial payload is a sentinel (`ready` / nulls).

## Notes for a wire-compatible Rust implementation

1. **Transport**: `tokio::net::UnixListener` (or calloop) on
   `$XDG_RUNTIME_DIR/mango-<pid>.sock`, backlog 16, `unlink` stale path, export
   `MANGO_INSTANCE_SIGNATURE`. Set `CLOEXEC`/nonblocking on listener and accepted
   sockets. Ignore EPIPE (the C side relies on ignored SIGPIPE); Rust should
   simply drop the watcher on write failure.
2. **Framing**: read until `\n`, cap at 1 MiB, process only the first line.
   Write `serde_json::to_string(&value)` (compact) + `\n`. Field order in the C
   JSON follows the `cJSON_Add*` call order; keep the same order if any consumer
   does string comparison rather than parsing.
3. **Command matching is literal and order-sensitive**: use `starts_with` for
   the prefix forms exactly as in `handle_command`, before generic fallbacks
   (e.g. `get last_open_surface` must be tested before `get monitor`, and
   `watch last_open_surface` before other `watch` prefixes).
4. **Comma handling**: matching uses a comma-flattened copy of the request,
   but `dispatch` arguments are taken from the original raw line. Reproduce
   this split or comma-bearing spawn/setoption arguments will break; `genie`
   and `watch` use the flattened copy.
5. **Dispatch table**: all 105 names and their `Arg` filling live in
   `parse_func_name` (`src/config/binding_parse.c:496-895`). Binds and IPC share
   this table; implement it once and call from both config and IPC paths.
   `client,<id>` is stripped before tokenisation and injected as `arg.tc`.
6. **Response IDs are `u32` in C but parsed with `atoi`** (`get client`, `watch
   client`, `client,<id>`), so negative input wraps. Decide explicitly whether
   to mirror this or reject it.
7. **Watch registry**: one fd → one subscription type + optional target
   (`name[64]` / `id`). The C code uses a bitmask enum; a Rust `bitflags` type
   with the same values (`1<<0 .. 1<<11`) keeps `IPC_WATCH_ARRANGGE` semantics.
   Remember the duplicate `ipc_notify_json_to_fd` declaration in the header
   (`include/mango/ipc/ipc.h:61,76`) is harmless.
8. **Notification points**: mirror the emitters listed above; in particular
   `arrange()` must emit the whole `ARRANGGE` mask at the end of each arrange or
   shells watching tags/monitors will not update.
9. **Group members**: `client_by_id_all()` searches group head/member lists for
   `get client`, `watch client`, `genie restore`, and `focusid`; the plain
   `client_by_id()` used for `dispatch … client,<id>` does **not** (except the
   focusid fallback). Match this asymmetry for compatibility.
10. **Special tags**: serialise tag bit 30..24 as `-1..-7` and tag0 as `0`;
    `active_tags` is `[0]` while overview is active. Omitting these breaks the
    shell's workspace widget.
11. **No JSON schema/versioning exists** in the C protocol; add one only behind
    a separate command, not by changing the existing shapes.
12. `mmsg` itself is a thin client: read `MANGO_INSTANCE_SIGNATURE`, join argv
    with single spaces, append `\n`, print every received line verbatim. Watch
    mode needs no special client logic — it just keeps reading until EOF.

# Configuring Kit

Kit reads Python from `$XDG_CONFIG_HOME/kit/config.py` (usually
`~/.config/kit/config.py`). The file is executed by a Python interpreter that
talks to the running compositor over Kit's IPC socket, so a broken configuration
can never take the compositor down: invalid values are clamped, rejected
documents keep the previous settings, and Python tracebacks are printed to
Kit's log.

## Multi-file configuration

The directory containing `config.py` is added to `sys.path`. Split the file into
as many modules and nested packages as you like:

```
~/.config/kit/
  config.py
  colors.py
  rules/
    __init__.py
    browsers.py
```

```python
# config.py
import kitwm as kit
from colors import accent
from rules.browsers import browser_rules

kit.appearance(border_color=accent)
browser_rules()
kit.apply()
```

## API

- `kit.appearance(...)`: gaps, border radius/width/colours, wallpaper, layout,
  workspace count and tiling parameters. `maximized_padding` (default 8)
  insets maximized windows on every edge.
- `kit.titlebar(...)`: height, radii, colours, font, slots, shadows and
  traffic-light geometry.
- `kit.button("close" | "min" | "max", ...)`: per-button colour, background,
  outline and radius.
- `kit.genie(...)`: fold/unfold duration and curve parameters.
- `kit.effects(...)`: effect toggles and window open/close timings.
- `kit.workspaces(...)`: transition style, duration, bezier curve, gap,
  percentage and wraparound. Hyprland's suffix syntax works, e.g.
  `transition="slide 20%"` or `"slidefade 35%"`.
- `kit.input(...)`: `resize_edges` (any of `left`, `right`, `top`, `bottom`,
  `top-left`, `top-right`, `bottom-left`, `bottom-right`) and `resize_margin`.
  Edge snapping is intentionally not implemented.
- `kit.cursor(theme, size)`: XCursor theme and nominal size for compositor
  cursors. A client that publishes its own cursor surface (GTK, Qt, games)
  keeps it; resize zones temporarily show the matching resize cursor.
- The built-in cards use bundled Material 3 Expressive type: Google Sans
  Flex for brand/headline, Plus Jakarta Sans for the circular display accent,
  Roboto Flex for body and Google Sans Code for tracebacks. They are embedded
  in the binary and licensed under the SIL Open Font License; source files and
  licences live in `crates/kitwm/assets/fonts`.
- `kit.ui(**roles)`: overrides the Material 3 role colours used by the config
  card and emergency lock prompt: `surface`, `surface_container`,
  `surface_container_high`, `on_surface`, `on_surface_variant`, `outline`,
  `primary`, `primary_container`, `on_primary_container`, `error`,
  `error_container`, `on_error_container`. Colours are RGB.
- `kit.blur(enabled, passes, radius, xray=False, downsample=True, layers=False,
  layer_xray=False, noise=0.0, noise_mono=True)`: dual-Kawase backdrop
  blur. The default captures the composed scene per window, so translucent
  windows show other windows and the wallpaper blurred behind them.
  `xray=True` blurs only the shell-provided wallpaper and ignores windows.
  `layers=True` also blurs behind layer-shell surfaces (bars, docks,
  launchers), with its own `layer_xray` toggle. `downsample=False` keeps
  every Kawase pass at full resolution. `noise` (0..1) adds film grain
  over the frost; `noise_mono=False` makes the grain per-channel colour
  instead of grayscale. Pair with `appearance(active_opacity=...,
  inactive_opacity=...)` so window content lets the blurred backdrop
  through.
- `kit.layer_rule(namespace=..., layer=..., blur=..., opaque=...)`: per
  layer-shell-surface overrides (first match wins). `namespace` matches
  case-insensitively (exact or substring); `layer` is
  `background|bottom|top|overlay`. E.g. desktop icons drawn straight on
  the wallpaper stay crisp with
  `kit.layer_rule(namespace="quickshell", layer="background", blur=False)`.
- `kit.effects(open_ms=..., close_ms=..., open_curve=[...],
  close_curve=[...])`: window open/close animations. Curves are CSS
  cubic-bezier control points (x1, y1, x2, y2); close fades and slightly
  shrinks a captured ghost of the window.
- `kit.gesturebind(mods="", fingers=3, direction="horizontal",
  action="workspace")`: touchpad gestures, modelled on Hyprland's
  `gesturebind`. Directions: `left`/`right`/`up`/`down`/`horizontal`/
  `vertical`/`pinch_in`/`pinch_out`/`hold`. `action="workspace"` scrubs the
  workspace transition with your fingers (snap on release past threshold,
  revert otherwise), `"move"` drags floating windows, `"resize"` resizes
  them, anything else is a dispatcher fired on release. Defaults (no mods):
  3-finger horizontal = workspace, 3-finger vertical = move.
- `kit.titlebar(...)`: `bottom_outline` draws a separator along the bottom
  edge; `bottom_outline_width`, `bottom_outline_color` (RGB) and
  `bottom_outline_opacity` control it. `appearance(border_include_titlebar=True)`
  (the default) makes the gradient/solid border wrap the titlebar too; set it
  to `False` to keep the older content-only border.
- `kit.border_gradient(colors, inactive=None, angle=45)`: a multi-stop
  linear border gradient. `angle` uses Hyprland's convention (0° =
  left-to-right, 90° = bottom-to-top). The regular border opacity applies.
  `appearance(border_gradient=[...], border_angle=...)` and
  `maximized(border_gradient=[...], border_angle=...)` do the same through
  the section helpers.
- `kit.shadow(...)`: `enabled`, `blur`, `offset_x`, `offset_y`, `color`,
  `opacity`.
- `kit.maximized(...)`: flat overrides for maximized windows. Each group has
  an `*_enabled` switch: `shadow_enabled`, `border_enabled`,
  `radius_enabled`, and then all corresponding parameters.
- `kit.on(event, when, **style)`: a window event handler. `event` is one of
  `kit.WindowEvent.open()`, `close()`, `hover()`, `unhover()`, `focus()`,
  `unfocus()`, `move()`, `resize()`, `maximize()`, `unmaximize()`,
  `fullscreen()`, `unfullscreen()`, `workspace()` or `title()`. `when` is an
  optional expression over `id`, `title`, `class`, `initial_title`,
  `initial_class`, `xwayland`, `x`, `y`, `width`, `height`, `workspace`,
  `monitor`, `focused`, `floating`, `fullscreen`, `maximized`, `minimized`,
  `titlebar` and `event`. Operators are `== != < <= > >= and or not` with
  parentheses; functions are `contains`, `starts_with`, `ends_with`,
  `matches` (globs), `in`, `lower`, `upper` and `len`. Style overrides are
  the same names as the border/shadow settings plus `floating` and
  `titlebar`. Hover and focus handlers are transient; leaving the window or
  moving focus restores the persistent style.
- `kit.bind(combo, action, *args, mode=None)`: keyboard bindings. `mode`
  scopes the binding to a key mode set by `dispatch setkeymode,<name>`
  (Lucid submaps); `"common"` is active in every mode.
- `kit.rule(...)`: window rules matched by `app_id` and `title`. Rules and
  `on(...)` styles accept `game_mode=True` to strip shadow, blur, rounding,
  border and animations for matching windows only (games); toggle at runtime
  with `dispatch togglegamemode,on|off|toggle`.
- `kit.autostart(*commands)`: commands started once after configuration.
- `kit.apply()`: sends the accumulated document. The bootstrap calls it for
  you; only call it yourself when reloading pieces manually.

Colours accept `#RGB`, `#RRGGBB`, `#RRGGBBAA`, or four floats.

## Reloading

Edit any `.py` file under `~/.config/kit/`; Kit watches the tree and re-runs the
configuration. `kitwm` also accepts `dispatch reload_config` and
`talkit dispatch reload_config`.

A syntax error, rejected document, invalid event expression or interpreter
failure is shown as a dismissable card on the desktop. Files are polled four
times a second, so saving any file in the configuration tree applies it
without restarting the compositor. Click it, press Escape, or dispatch
`dismiss-error`.

"""KitWM configuration API.

A configuration is ordinary Python. Build a settings document with the helpers
below and call :func:`apply` (the bundled bootstrap calls it for you). Imports
of sibling files and nested packages work because the configuration directory is
placed on ``sys.path``.

Example ``~/.config/kit/config.py``::

    import kitwm as kit
    from widgets.colors import accent

    kit.appearance(border_radius=14, gap_outer_horizontal=12)
    kit.titlebar(height=36, radius=12, bg="#212220", fg="#f6f4f1")
    kit.bind("SUPER+Return", "spawn", "foot")
    kit.bind("SUPER+Q", "close")
    kit.rule(app_id="firefox", floating=True)
"""

from __future__ import annotations

import json
import os
import re
import socket
import sys
from typing import Any, Iterable

__all__ = [
    "Color",
    "WindowEvent",
    "appearance",
    "apply",
    "autostart",
    "bind",
    "blur",
    "border_gradient",
    "button",
    "color",
    "cursor",
    "dump",
    "effects",
    "genie",
    "maximized",
    "on",
    "preload_rule",
    "report_error",
    "reset",
    "rule",
    "set",
    "shadow",
    "ui",
    "titlebar",
    "wallpaper",
    "workspaces",
]

_MODS = {
    "SUPER": "SUPER",
    "LOGO": "SUPER",
    "WIN": "SUPER",
    "MOD4": "SUPER",
    "ALT": "ALT",
    "MOD1": "ALT",
    "CTRL": "CTRL",
    "CONTROL": "CTRL",
    "SHIFT": "SHIFT",
}

_BUTTON_DEFAULTS = [
    {
        "enabled": True,
        "color": [1.0, 0.373, 0.341, 1.0],
        "background": True,
        "background_color": [1.0, 0.373, 0.341, 1.0],
        "outline": False,
        "outline_color": [0.0, 0.0, 0.0, 0.25],
        "radius": 7,
    },
    {
        "enabled": True,
        "color": [0.996, 0.737, 0.18, 1.0],
        "background": True,
        "background_color": [0.996, 0.737, 0.18, 1.0],
        "outline": False,
        "outline_color": [0.0, 0.0, 0.0, 0.25],
        "radius": 7,
    },
    {
        "enabled": True,
        "color": [0.157, 0.784, 0.251, 1.0],
        "background": True,
        "background_color": [0.157, 0.784, 0.251, 1.0],
        "outline": False,
        "outline_color": [0.0, 0.0, 0.0, 0.25],
        "radius": 7,
    },
]


class WindowEvent:
    """Names for ``kit.on`` window events.

    Handlers receive the window's properties as an expression string, e.g.::

        kit.on(kit.WindowEvent.open(), "class == 'kitty'", floating=True)
        kit.on(kit.WindowEvent.hover(), "title contains 'Picture'", border_color="#ff8800")
    """

    @staticmethod
    def open() -> str:
        return "open"

    @staticmethod
    def close() -> str:
        return "close"

    @staticmethod
    def hover() -> str:
        return "hover"

    @staticmethod
    def unhover() -> str:
        return "unhover"

    @staticmethod
    def focus() -> str:
        return "focus"

    @staticmethod
    def unfocus() -> str:
        return "unfocus"

    @staticmethod
    def move() -> str:
        return "move"

    @staticmethod
    def resize() -> str:
        return "resize"

    @staticmethod
    def maximize() -> str:
        return "maximize"

    @staticmethod
    def unmaximize() -> str:
        return "unmaximize"

    @staticmethod
    def fullscreen() -> str:
        return "fullscreen"

    @staticmethod
    def unfullscreen() -> str:
        return "unfullscreen"

    @staticmethod
    def workspace() -> str:
        return "workspace"

    @staticmethod
    def title() -> str:
        return "title"


class Color(tuple):
    """An RGBA colour. Accepts ``#RGB``, ``#RRGGBB``, ``#RRGGBBAA`` or four floats."""

    def __new__(cls, value: Any = "#00000000") -> "Color":
        return tuple.__new__(cls, _parse_color(value))

    def __repr__(self) -> str:  # pragma: no cover - debugging aid
        return f"Color({list(self)!r})"


def _channel(text: str, scale: int) -> float:
    value = int(text, 16)
    if scale == 1:
        value *= 17
    return value / 255.0


def _parse_color(value: Any) -> list[float]:
    if isinstance(value, Color):
        return list(value)
    if isinstance(value, str):
        text = value.strip()
        if text.startswith("#"):
            text = text[1:]
        if len(text) == 3:
            return [
                _channel(text[0], 1),
                _channel(text[1], 1),
                _channel(text[2], 1),
                1.0,
            ]
        if len(text) == 6:
            return [
                _channel(text[0:2], 2),
                _channel(text[2:4], 2),
                _channel(text[4:6], 2),
                1.0,
            ]
        if len(text) == 8:
            return [
                _channel(text[0:2], 2),
                _channel(text[2:4], 2),
                _channel(text[4:6], 2),
                _channel(text[6:8], 2),
            ]
        raise ValueError(f"unsupported colour {value!r}")
    if isinstance(value, (list, tuple)) and len(value) == 4:
        return [float(channel) for channel in value]
    raise ValueError(f"unsupported colour {value!r}")


def _parse_rgb(value: Any) -> list[float]:
    """Parses an RGB colour. A trailing alpha channel is accepted and ignored."""
    if isinstance(value, str):
        text = value.strip()
        if text.startswith("#"):
            text = text[1:]
        if len(text) in (3, 8):
            if len(text) == 8:
                text = text[:6]
            else:
                text = "".join(ch * 2 for ch in text)
        if len(text) != 6:
            raise ValueError(f"unsupported RGB colour {value!r}")
        return [_channel(text[i : i + 2], 2) for i in (0, 2, 4)]
    if isinstance(value, (list, tuple)) and len(value) in (3, 4):
        return [float(channel) for channel in value[:3]]
    raise ValueError(f"unsupported RGB colour {value!r}")


def color(value: Any) -> Color:
    """Returns a colour from a hex string or an RGBA sequence."""
    return Color(value)


_CONFIG: dict[str, Any] = {
    "appearance": {},
    "cursor": {},
    "titlebar": {},
    "effects": {},
    "ui": {},
    "workspaces": {},
    "bindings": [],
    "rules": [],
    "preload_rules": [],
    "events": [],
    "autostart": [],
}


def reset() -> None:
    """Discards anything configured so far."""
    _CONFIG.update(
        appearance={},
        cursor={},
        titlebar={},
        effects={},
        ui={},
        workspaces={},
        bindings=[],
        rules=[],
        preload_rules=[],
        events=[],
        autostart=[],
    )


def _colour_keys(section: str) -> set[str]:
    return {
        "border_color",
        "border_color_unfocused",
        "bg",
        "bg_unfocused",
        "fg",
        "fg_unfocused",
        "outline",
        "shadow_color",
        "border_color",
        "border_color_unfocused",
    }


def _convert(section: str, key: str, value: Any) -> Any:
    if key in ("border_gradient", "border_gradient_unfocused"):
        if value is None:
            return []
        return [_parse_rgb(color) for color in value]
    rgb_sections = {
        "appearance": {"border_color", "border_color_unfocused"},
        "appearance.shadow": {"color"},
        "titlebar": {"bottom_outline_color"},
        "ui": {
            "surface",
            "surface_container",
            "surface_container_high",
            "on_surface",
            "on_surface_variant",
            "outline",
            "primary",
            "primary_container",
            "on_primary_container",
            "error",
            "error_container",
            "on_error_container",
        },
        "appearance.maximized": {
            "border_color",
            "border_color_unfocused",
            "shadow_color",
        },
    }
    if key in rgb_sections.get(section, frozenset()):
        return _parse_rgb(value)
    if key in _colour_keys(section):
        return list(color(value))
    if key == "wallpaper" and value is not None:
        return os.path.expanduser(str(value))
    return value


def _section(name: str, values: dict[str, Any]) -> None:
    target = _CONFIG.setdefault(name, {})
    for key, value in values.items():
        target[key] = _convert(name, key, value)


def appearance(**values: Any) -> None:
    """Sets appearance values: gaps, border radius/width/opacity/colours, wallpaper, layout."""
    _section("appearance", values)


def cursor(theme: str = "", size: int = 24) -> None:
    """Selects the XCursor theme and size used for compositor-drawn cursors.

    Client applications that publish their own cursor surface keep it; this
    only controls the compositor's fallback cursor and resize cursors.
    """
    _CONFIG["cursor"] = {"theme": str(theme), "size": int(size)}


def border_gradient(
    colors: Iterable[Any],
    inactive: Iterable[Any] | None = None,
    angle: float = 45.0,
) -> None:
    """Sets a multi-stop border gradient.

    ``angle`` follows Hyprland's convention: 0° runs left-to-right, 90° runs
    bottom-to-top. ``inactive`` overrides the gradient for unfocused windows;
    when omitted the focused gradient is used with the unfocused opacity.
    """
    target = _CONFIG.setdefault("appearance", {})
    target["border_gradient"] = [_parse_rgb(color) for color in colors]
    if inactive is not None:
        target["border_gradient_unfocused"] = [_parse_rgb(color) for color in inactive]
    target["border_angle"] = float(angle)


def blur(
    enabled: bool = True,
    passes: int = 3,
    radius: float = 4.0,
    xray: bool = False,
    downsample: bool = True,
    layers: bool = False,
    layer_xray: bool = False,
    popups: bool = False,
    noise: float = 0.0,
    noise_mono: bool = True,
) -> None:
    """Blurs the desktop backdrop behind windows.

    Uses the compositor's dual-Kawase chain. Raise ``passes`` for a softer
    image at a linear cost per pass; ``radius`` is the sample offset in pixels.
    Pair it with ``appearance(active_opacity=0.96)`` so window content lets the
    backdrop through. ``xray=True`` blurs only the shell wallpaper and ignores
    windows and layers; the default includes the scene behind each window.
    ``downsample`` keeps the Kawase chain at reduced resolution.
    ``layers=True`` also blurs behind layer-shell surfaces (bars, docks,
    launchers); ``layer_xray=True`` makes that backdrop wallpaper-only,
    independent of the window ``xray`` setting. ``noise`` (0..1) adds
    film grain over the frost; ``noise_mono=True`` keeps it grayscale,
    ``False`` gives per-channel color grain.
    """
    _CONFIG.setdefault("effects", {}).update(
        blur_enabled=bool(enabled),
        blur_passes=max(1, min(8, int(passes))),
        blur_radius=float(radius),
        blur_xray=bool(xray),
        blur_downsample=bool(downsample),
        blur_layers=bool(layers),
        blur_layer_xray=bool(layer_xray),
        blur_popups=bool(popups),
        blur_noise=max(0.0, min(1.0, float(noise))),
        blur_noise_mono=bool(noise_mono),
    )


def ui(**values: Any) -> None:
    """Overrides Material 3 role colours for Kit's own cards.

    Keys: ``surface``, ``surface_container``, ``surface_container_high``,
    ``on_surface``, ``on_surface_variant``, ``outline``, ``primary``,
    ``primary_container``, ``on_primary_container``, ``error``,
    ``error_container`` and ``on_error_container``. Colours are RGB; alpha is
    handled by the role's own layer.
    """
    target = _CONFIG.setdefault("ui", {})
    for key, value in values.items():
        target[key] = _convert("ui", key, value)


def shadow(
    enabled: bool = True,
    blur: float = 16.0,
    offset_x: float = 0.0,
    offset_y: float = 4.0,
    color: Any = "#000000",
    opacity: float = 0.35,
) -> None:
    """Configures the drop shadow drawn behind ordinary windows."""
    _CONFIG.setdefault("appearance", {})["shadow"] = {
        "enabled": bool(enabled),
        "blur": float(blur),
        "offset_x": float(offset_x),
        "offset_y": float(offset_y),
        "color": _parse_rgb(color),
        "opacity": float(opacity),
    }


def maximized(**values: Any) -> None:
    """Overrides decorations for maximized windows.

    Parameters are flat: ``shadow_enabled``, ``shadow_blur``,
    ``shadow_offset_x``, ``shadow_offset_y``, ``shadow_color``,
    ``shadow_opacity``; ``border_enabled``, ``border_width``,
    ``border_radius``, ``border_color``, ``border_opacity``,
    ``border_color_unfocused``, ``border_opacity_unfocused``,
    ``border_gradient``, ``border_gradient_unfocused``, ``border_angle``;
    ``radius_enabled`` and ``radius``.
    """
    target = _CONFIG.setdefault("appearance", {}).setdefault("maximized", {})
    for key, value in values.items():
        target[key] = _convert("appearance.maximized", key, value)


_EVENT_NAMES = {
    "open", "close", "hover", "unhover", "focus", "unfocus", "move",
    "resize", "maximize", "unmaximize", "fullscreen", "unfullscreen",
    "workspace", "title",
}


def on(event: str, when: str | None = None, **values: Any) -> None:
    """Registers a window event handler.

    ``event`` is one of :class:`WindowEvent`; ``when`` is an optional
    expression over window properties. The remaining keyword arguments are
    decoration/state overrides (``floating``, ``titlebar``, border and shadow
    parameters, ``opacity``). Every handler whose expression matches is
    applied to the window, in declaration order.

    Window properties available in expressions: ``id``, ``title``, ``class``,
    ``app_id``, ``initial_title``, ``initial_class``, ``xwayland``, ``x``,
    ``y``, ``width``, ``height``, ``workspace``, ``monitor``, ``focused``,
    ``floating``, ``fullscreen``, ``maximized``, ``minimized``,
    ``titlebar`` and ``event``. Operators: ``==``, ``!=``, ``<``, ``<=``,
    ``>``, ``>=``, ``and``, ``or``, ``not``, parentheses, and the functions
    ``contains(a, b)``, ``starts_with(a, b)``, ``ends_with(a, b)``,
    ``matches(a, glob)`` and ``in(a, b, ...)``.
    """
    name = str(event).strip().lower()
    if name not in _EVENT_NAMES:
        raise ValueError(f"unknown window event {event!r}")
    style: dict[str, Any] = {}
    for key, value in values.items():
        style[key] = _convert("event", key, value)
    _CONFIG.setdefault("events", []).append(
        {"event": name, "when": None if when is None else str(when), "style": style}
    )


def wallpaper(path: str) -> None:
    """Sets the desktop wallpaper path."""
    _CONFIG.setdefault("appearance", {})["wallpaper"] = os.path.expanduser(path)


def titlebar(**values: Any) -> None:
    """Sets titlebar values such as height, radius, position, bg, fg, font and slots.

    ``position`` accepts ``"top"`` (default) or ``"bottom"`` to place the
    titlebar along the bottom edge of windows.

    Letter fallback icons (used when an app has no resolvable icon) can
    pick their own font and weight: ``fallback_font="Roboto Flex"`` and
    ``fallback_font_weight=600``. Empty font and weight 0 inherit the
    titlebar font and weight.
    """
    _section("titlebar", values)


def button(which: str, **values: Any) -> None:
    """Configures one traffic light: ``close``, ``min`` or ``max``."""
    index = {"close": 0, "min": 1, "minimize": 1, "max": 2, "maximize": 2}.get(which)
    if index is None:
        raise ValueError(f"unknown button {which!r}")
    buttons = _CONFIG.setdefault("titlebar", {}).setdefault("buttons", list(_BUTTON_DEFAULTS))
    merged = dict(buttons[index])
    for key, value in values.items():
        merged[key] = _convert("titlebar", key, value)
    buttons[index] = merged


def input(**values: Any) -> None:
    """Sets edge-resize zones and hit width.

    ``kit.input(resize_edges=["left", "right", "top", "bottom", "top-left",
    "bottom-right"], resize_margin=8)``. Omit entries to disable those zones.
    """
    _section("input", values)


def genie(**values: Any) -> None:
    """Sets genie minimize/restore parameters such as ``fold_ms`` or ``lead``."""
    effects_config = _CONFIG.setdefault("effects", {})
    target = effects_config.setdefault("genie", {})
    target.update(values)


def curve(x1: float, y1: float, x2: float, y2: float) -> list[float]:
    """A CSS cubic-bezier easing for ``*_curve`` animation settings.

    Example: ``kit.effects(open_curve=kit.curve(0.05, 0.9, 0.1, 1.12))``.
    ``y`` values may leave ``[0, 1]`` for overshoot/anticipation.
    """
    return [x1, y1, x2, y2]


def spring(stiffness: float, damping: float, mass: float = 1.0) -> dict[str, float]:
    """A physical spring easing for ``*_curve`` animation settings.

    Example: ``kit.effects(close_curve=kit.spring(190, 21, 1))``.
    Springs ignore the leaf's millisecond duration — the physics
    (``mass * x'' + damping * x' + stiffness * (x - goal) = 0``)
    decides when the motion settles. Damping ratio
    ``zeta = damping / (2 * sqrt(stiffness * mass))`` below 1
    overshoots the goal.
    """
    return {"stiffness": stiffness, "damping": damping, "mass": mass}


def effects(**values: Any) -> None:
    """Sets effect toggles and timings.

    Every ``*_curve`` value accepts a bezier (``kit.curve(...)`` or a
    plain ``[x1, y1, x2, y2]`` list) or a spring dict
    (``kit.spring(...)``). Dimming unfocused windows is the black
    overlay ``dim_amount`` (0..=1) with separate ``dim_in_ms`` /
    ``dim_out_ms`` ramps and ``dim_in_curve`` / ``dim_out_curve``
    easings.
    """
    _section("effects", values)


def workspaces(**values: Any) -> None:
    """Sets workspace count and transition style/duration/curve."""
    _section("workspaces", values)


def idle(**values: Any) -> None:
    """Sets compositor-side idle, dimming, lock, screen-off and sleep policy."""
    _section("idle", values)


def _parse_combo(combo: str) -> tuple[list[str], str]:
    parts = [part.strip() for part in combo.split("+") if part.strip()]
    if not parts:
        raise ValueError("empty key combination")
    key = parts[-1]
    mods = []
    for part in parts[:-1]:
        normalized = _MODS.get(part.upper())
        if normalized is None:
            raise ValueError(f"unknown modifier {part!r}")
        if normalized not in mods:
            mods.append(normalized)
    return mods, key


def bind(combo: str, action: str, *args: Any, **kwargs: Any) -> None:
    """Binds a key combination to a dispatcher.

    ``bind("SUPER+Return", "spawn", "foot")`` or
    ``bind("SUPER+Q", "close")``. ``args=`` is accepted as an alternative to
    positional arguments.
    """
    mods, key = _parse_combo(combo)
    mode = kwargs.pop("mode", None)
    if "args" in kwargs:
        args = tuple(kwargs.pop("args"))
    if kwargs:
        raise TypeError(f"unexpected binding arguments: {', '.join(kwargs)}")
    entry = {"mods": mods, "key": key, "action": action, "args": list(args)}
    if mode is not None:
        entry["mode"] = str(mode)
    _CONFIG.setdefault("bindings", []).append(entry)


def gesturebind(
    mods: Any = "",
    fingers: int = 3,
    direction: str = "horizontal",
    action: str = "workspace",
    *args: Any,
) -> None:
    """Binds a touchpad gesture, modelled on Hyprland's ``gesturebind``.

    ``gesturebind(fingers=3, direction="horizontal", action="workspace")``
    scrubs workspace transitions with three fingers; ``action="move"``
    drags floating windows, ``"resize"`` resizes them, and any other action
    is a dispatcher name fired when the gesture passes its threshold.
    Directions: ``left``/``right``/``up``/``down``/``horizontal``/
    ``vertical``/``pinch_in``/``pinch_out``/``hold``/``all``. ``mods`` is a
    ``+``-joined string or list, e.g. ``"SUPER"``. Defaults when nothing is
    bound: 3-finger horizontal = workspace, 3-finger vertical = move.
    """
    if isinstance(mods, str):
        mod_list = [m.strip().upper() for m in mods.split("+") if m.strip()]
    else:
        mod_list = [str(m).upper() for m in mods]
    _CONFIG.setdefault("gestures", []).append(
        {
            "mods": mod_list,
            "fingers": int(fingers),
            "direction": str(direction),
            "action": str(action),
            "args": [str(a) for a in args],
        }
    )


def rule(**values: Any) -> None:
    """Adds a window rule. All matching rules accumulate in order;
    later rules override earlier ones field by field.

    Supported keys: ``app_id``, ``title``, ``floating``, ``titlebar``,
    ``workspace``, ``fullscreen``, ``maximized`` and ``game_mode``.
    Matchers combine: setting both ``app_id`` and ``title`` requires
    both to match (case-insensitive). For example,
    ``rule(title="Picture-in-Picture", titlebar=False)`` hides the
    titlebar for that window, live on reload and on title change.
    """
    _CONFIG.setdefault("rules", []).append(values)


def preload_rule(exec: str, preload: bool = True) -> None:
    """Adds a preload rule matched against a process's executable basename.

    ``exec`` is a regular expression matched against the basename of the
    process executable (for example ``r"^enteauth$"``). ``preload=False``
    disables the GTK no-CSD preload shim for matching processes; all other
    processes keep it. Later matching rules override earlier ones.
    """
    pattern = str(exec)
    re.compile(pattern)
    _CONFIG.setdefault("preload_rules", []).append(
        {"exec": pattern, "preload": bool(preload)}
    )


def bindr(mods: str, key: str, action: str, *args: Any) -> None:
    """Adds a release binding (mango ``bindr`` semantics).

    Fires on ``key`` release only if no other key was pressed while the
    modifiers were held — the tap-Super launcher pattern::

        kit.bindr("SUPER", "Super_L", "spawn", "qs ipc call launcher toggle")

    Never conflicts with press bindings like ``SUPER+n``.
    """
    _CONFIG.setdefault("bindrs", []).append(
        {
            "mods": [m for m in str(mods).split("+") if m],
            "key": str(key),
            "action": str(action),
            "args": [str(a) for a in args],
        }
    )


def layer_rule(**values: Any) -> None:
    """Adds a layer-shell rule. First match wins.

    Supported keys: ``namespace`` (case-insensitive exact/substring),
    ``layer`` (background/bottom/top/overlay), ``blur`` (backdrop blur
    behind matching surfaces) and ``opaque`` (treat as opaque: never
    frosted behind). Example: desktop icons drawn straight on the
    wallpaper should stay crisp::

        kit.layer_rule(namespace="quickshell", layer="background", blur=False)
    """
    _CONFIG.setdefault("layer_rules", []).append(values)


def autostart(*commands: str) -> None:
    """Runs commands once after the configuration is applied."""
    _CONFIG.setdefault("autostart", []).extend(str(command) for command in commands)


def set(path: str, value: Any) -> None:
    """Sets one value by dotted path, e.g. ``set("titlebar.height", 36)``."""
    parts = path.split(".")
    target = _CONFIG
    for part in parts[:-1]:
        target = target.setdefault(part, {})
    target[parts[-1]] = _convert(parts[-2] if len(parts) > 1 else "", parts[-1], value)


def dump(indent: int | None = 2) -> str:
    """Returns the accumulated settings document as JSON."""
    return json.dumps(_CONFIG, indent=indent)


def _request(line: str) -> str:
    path = os.environ.get("KIT_INSTANCE_SIGNATURE")
    if not path:
        sys.stderr.write(
            "kitwm: KIT_INSTANCE_SIGNATURE is not set; configuration was not applied\n"
        )
        return ""
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            # Generous: a cold start compiles Vulkan pipelines on the
            # compositor main thread before it can answer.
            connection.settimeout(60.0)
            connection.connect(path)
            connection.sendall(line.encode())
            response = b""
            while not response.endswith(b"\n"):
                chunk = connection.recv(65536)
                if not chunk:
                    break
                response += chunk
    except OSError as error:
        raise RuntimeError(f"could not talk to Kit: {error}") from error
    return response.decode(errors="replace").strip()


def apply() -> None:
    """Sends the accumulated settings to the running compositor."""
    payload = json.dumps(_CONFIG, separators=(",", ":"))
    text = _request(f"config {payload}\n")
    if text and '"error"' in text:
        raise RuntimeError(f"Kit rejected the configuration: {text}")


def report_error(message: str) -> None:
    """Shows a dismissable error card on the desktop.

    The bundled bootstrap calls this for syntax errors, import failures and
    rejected documents. It is also available to user code.
    """
    payload = json.dumps({"message": str(message)}, separators=(",", ":"))
    try:
        _request(f"config-error {payload}\n")
    except Exception as error:  # pragma: no cover - last-resort reporting
        sys.stderr.write(f"kitwm: could not report configuration error: {error}\n")


def _merge(into: dict[str, Any], values: Iterable[tuple[str, Any]]) -> None:
    for key, value in values:
        into[key] = value

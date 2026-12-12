# ~/.config/kit/config.py
#
# Kit is a floating window manager. This file is ordinary Python: split it
# into modules under ~/.config/kit/ and import them; nested packages work.

import kitwm as kit

# Workspaces and appearance -------------------------------------------------
kit.appearance(
    workspace_count=10,
    gap_inner_horizontal=10,
    gap_inner_vertical=10,
    gap_outer_horizontal=12,
    gap_outer_vertical=12,
    border_radius=14,
    border_width=1,
    border_enabled=True,
    border_color="#a6c8b8",       # RGB; opacity is a separate value
    border_opacity=1.0,
    border_color_unfocused="#333333",
    border_opacity_unfocused=0.55,
    layout="floating",        # or horizontal/vertical/dwindle/monoscroller
    wallpaper="~/Pictures/wallpaper.jpg",
    active_opacity=0.96,
    inactive_opacity=0.94,
)

# Material 3 Expressive surfaces: Kit bundles Google Sans Flex, Plus Jakarta
# Sans, Roboto Flex and Google Sans Code. These role colours drive the config
# card and the emergency lock prompt.
kit.ui(
    surface="#141218",
    surface_container="#211f26",
    surface_container_high="#2b2930",
    on_surface="#e6e0e9",
    on_surface_variant="#cac4d0",
    outline="#938f99",
    primary="#d0bcff",
    primary_container="#4f378b",
    on_primary_container="#eaddff",
    error="#ffb4ab",
    error_container="#93000a",
    on_error_container="#ffdad6",
)

# Multi-stop border gradients use the same geometry/opacity settings.
# Angle: 0° left-to-right, 90° bottom-to-top.
kit.border_gradient(
    ["#33ccff", "#aa66ff", "#ff66aa"],
    inactive=["#445566", "#223344"],
    angle=45,
)

# Drop shadow, modelled on Hyprland's shadow options.
kit.shadow(enabled=True, blur=18, offset_x=0, offset_y=5,
           color="#000000", opacity=0.4)

# Decorations while a window is maximized. Each block has its own switch.
kit.maximized(
    shadow_enabled=True, shadow_blur=28, shadow_offset_y=8,
    shadow_color="#000000", shadow_opacity=0.5,
    border_enabled=True, border_width=2, border_radius=0,
    border_color="#a6c8b8", border_opacity=1.0,
    border_color_unfocused="#333333", border_opacity_unfocused=0.45,
    border_gradient=["#33ff88", "#33ccff"], border_angle=90,
    radius_enabled=True, radius=0,
)

# Cursor theme and size. Client-published cursors are respected.
kit.cursor(theme="Adwaita", size=24)

# Titlebar ------------------------------------------------------------------
kit.titlebar(
    enabled=True,
    height=36,
    radius=12,
    bottom_radius=4,
    attached=True,
    dim_unfocused=True,
    bg="#212220ee",
    bg_unfocused="#212220dd",
    fg="#f6f4f1",
    fg_unfocused="#f6f4f1aa",
    outline="#ffffff22",
    outline_width=1,
    shadow=True,
    shadow_blur=16,
    shadow_color="#00000055",
    font="Google Sans Flex",
    font_size=13,
    font_weight=850,
    padding_x=12,
    slot_traffic="right",
    slot_title="center",
    slot_icon="left",
    traffic_order=[1, 2, 0],
    traffic_radius=7,
    traffic_gap=8,
    traffic_padding=14,
    double_click_max=True,
    # Separator line along the bottom of the bar.
    bottom_outline=True,
    bottom_outline_width=1,
    bottom_outline_color="#ffffff",
    bottom_outline_opacity=0.18,
)
kit.button("close", color="#bdcab9", background_color="#bdcab9", radius=7)
kit.button("min", color="#bdcab9", background_color="#bdcab9", radius=7)
kit.button("max", color="#bdcab9", background_color="#bdcab9", radius=7)

# Effects -------------------------------------------------------------------
kit.genie(fold_ms=320, unfold_ms=240, lead=0.58, trail=0.38, absorb=0.60, curvature=0.85)
kit.effects(
    genie_enabled=True,
    open_ms=220,
    close_ms=180,
    open_curve=[0.05, 0.9, 0.1, 1.0],
    close_curve=[0.05, 0.9, 0.1, 1.0],
)
# xray=False blurs the composed scene behind translucent windows;
# xray=True keeps only the wallpaper. downsample=False is sharper and slower.
# layers=True blurs behind layer-shell surfaces (bars/docks), with its own
# layer_xray toggle.
kit.blur(enabled=True, passes=3, radius=6, xray=False, downsample=True, layers=True)

# Touchpad gestures (Hyprland-style gesturebind) ----------------------------
kit.gesturebind(fingers=3, direction="horizontal", action="workspace")
kit.gesturebind(fingers=3, direction="vertical", action="move")
kit.gesturebind(mods="SUPER", fingers=4, direction="up", action="fullscreen")

# Workspace transitions, modelled on Hyprland -------------------------------
kit.workspaces(
    # Hyprland syntax: a style plus an optional travel percentage.
    transition="slide 100%",  # slide, slidevert, slidefade, fade; e.g. "slide 20%"
    duration=400,
    curve=[0.05, 0.9, 0.1, 1.0],
    gap=0,
    percent=100,
    wraparound=False,
)

# Interactive resizing. Every edge and corner is independently toggleable.
# There is no edge snapping.
kit.input(
    resize_edges=[
        "left", "right", "top", "bottom",
        "top-left", "top-right", "bottom-left", "bottom-right",
    ],
    resize_margin=8,
)

# Key bindings --------------------------------------------------------------
kit.bind("SUPER+Return", "spawn", "foot")
kit.bind("SUPER+Q", "close")
kit.bind("SUPER+Shift+Q", "quit")
kit.bind("SUPER+E", "spawn", "thunar")
kit.bind("SUPER+1", "workspace", 1)
kit.bind("SUPER+2", "workspace", 2)
kit.bind("SUPER+3", "workspace", 3)
kit.bind("SUPER+Shift+1", "moveworkspace", 1)
kit.bind("SUPER+Shift+2", "moveworkspace", 2)
kit.bind("SUPER+F", "togglefullscreen")
kit.bind("SUPER+M", "togglemaximize")
kit.bind("SUPER+Space", "togglefloating")
kit.bind("SUPER+Tab", "focusstack")
kit.bind("SUPER+J", "focusstack", "next")
kit.bind("SUPER+K", "focusstack", "prev")

# Window rules: first match wins --------------------------------------------
kit.rule(app_id="firefox", floating=True, titlebar=True)
kit.rule(app_id="mpv", floating=True, titlebar=False, fullscreen=False)
kit.rule(title="Picture-in-Picture", floating=True, titlebar=False)

# Window event handlers ------------------------------------------------------
# Expressions see: id, title, class/app_id, initial_title, initial_class,
# xwayland, x, y, width, height, workspace, monitor, focused, floating,
# fullscreen, maximized, minimized, titlebar and event.
kit.on(kit.WindowEvent.open(), "class == 'firefox'", floating=True)
kit.on(kit.WindowEvent.hover(), "class == 'com.mitchellh.ghostty'",
       border_color="#ff8a3d", border_opacity=0.9)
kit.on(kit.WindowEvent.unhover(), "class == 'com.mitchellh.ghostty'",
       border_color="#a6c8b8")

# Optional startup commands -------------------------------------------------
# kit.autostart("waybar", "swaybg -i ~/Pictures/wallpaper.jpg")

kit.apply()

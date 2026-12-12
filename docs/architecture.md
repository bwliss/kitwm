# Architecture

## Layers

```
kitwm  ──▶  copland (rlib)  ──▶  Smithay GLES + vendored Vulkan NativeRenderer
  │              │
  │              └── libcopland.so (C ABI, same effect model)
  ├──▶ kit-config  (mango key=value, includes, rules, binds)
  ├──▶ kit-layout  (pure geometry: tags, master-stack, dwindle, scroller)
  └──▶ kit-ipc     (socket + command grammar)  ◀── talkit
```

`kitwm` owns protocol state, the event loop and policy. `copland` owns effect
geometry, masks, shaders and (later) the render elements. `kit-layout` and
`kit-config` never depend on Wayland, so they are tested without a compositor.

## Foundation pin

Smithay is pinned to niri's revision. niri's render helpers are the reference
for effects and damage; copying them is deliberate and tracked in `NOTICE`.
Do not bump the revision without porting and re-testing the effect stack.

## Parity strategy

1. Keep the C fork buildable and runnable.
2. Port a subsystem, test it in isolation, then wire it into `kitwm`.
3. Differential-test geometry and IPC against C mango where possible.
4. Never install over the C binary until the parity matrix is green.

## Safety and testing

- `unsafe` is limited to FFI and Smithay interop; `unsafe_op_in_unsafe_fn` is
  denied workspace-wide.
- Unit tests cover config, layout and Copland masks.
- Integration tests run a nested compositor; the live session is never used.
- Visual tests use deterministic headless frames once the GPU path lands.

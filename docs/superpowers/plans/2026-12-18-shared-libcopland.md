# Shared libcopland Implementation Plan

> **For agentic workers:** Start the DeepSeek implementation after the current Bwliss renderer assignment finishes. Muse Ember verifies the ABI and parity; the parent owns integration and final testing.

**Goal:** Build one `libcopland.so` from Kit's existing Copland crate and use it for effects in both KitWM and Bwliss.

**Architecture:** Share effect preparation through the existing C ABI and keep that boundary independent of GPU devices, surfaces, allocations and synchronization. KitWM retains its native Vulkan compositor renderer; Bwliss retains its wgpu Vulkan client renderer. Both consume Copland's prepared parameters in their own render paths.

**Tech stack:** Rust, ELF `libcopland.so`, `#[repr(C)]` ABI, native Vulkan in KitWM, wgpu/Vulkan in Bwliss.

**Spec:** The user's request and the current Kit `crates/copland/` public interfaces. Bwliss source: `~/Documents/dev/mine/bwliss/Bwliss-Shell`.

## Global constraints

- Keep Copland in `kit/crates/copland/`. Do not create a fork or ship a second implementation beside Bwliss.
- Preserve existing symbols and codes. Add an ABI revision query distinct from `copland_version()`. Do not pass Rust objects, GPU handles, or allocator ownership across the ABI.
- Keep options such as `COPLAND_LIBRARY` process-scoped and explicit during development. An explicitly configured library that is missing or ABI-incompatible must fail with a useful diagnostic, not silently use a different implementation. Keep the existing Kit startup path usable without a new system install during rollout.
- Bwliss must not link Smithay's compositor renderer into its client renderer. Preserve Kit's render order, clipping, animation semantics, and exact backdrop handling.
- Keep the daily installation untouched. Preserve the user's local modifications in Kit; do not stage, commit, publish, or overwrite an installed `libcopland.so`.

## First slice: Rounded effect geometry through one shared object

**Producer:** `kit/crates/copland/src/ffi.rs`, existing `style.rs`, and a public C header. Add a reusable Rust loader to Copland behind a client feature, with the native renderer dependencies optional for Bwliss.

**Contract:** Add `uint32_t copland_abi_version(void)` with initial value `1`. Add `int32_t copland_fit_radii(float width, float height, CoplandRadii radii, CoplandRadii *out)` in existing top-left, top-right, bottom-right, bottom-left order. Use `CornerRadius::fitted` as the reference algorithm. Return `NULL` for a null output and `BAD_SIZE` for nonpositive or nonfinite dimensions and nonfinite radii; negative finite radii follow existing clamping. Error paths leave the output untouched.

- [ ] Expose and test the additive symbols and header. Pin asymmetric and oversized inputs, fractional sizes, invalid inputs, and unchanged existing exports. Give both clients a safe wrapper that checks the ABI once and keeps the loaded-library handle alive with its function pointers.
- [ ] In KitWM, route a real once-per-shape preparation path such as shadow radius fitting (`crates/copland/src/mask.rs`) through the loaded API in explicit-library runs. Prove it reaches the shared object; keep Copland's CPU per-pixel mask loop and existing native renderer paths free of dynamic calls. Prefer this boundary over modifying the user's current border and scene work.
- [ ] In Bwliss, consume the same shared object when preparing rounded GPU instances for the bar and Configure System. Preserve its wgpu shader and draw order, and use Copland's fitted radii instead of a second fit. Bind the two repositories in the nested harness through the same absolute `.so` path, without installing it system-wide.
- [ ] Run `cargo test --locked -p copland -p kitwm` in Kit and `cargo test --locked` in Bwliss. Check existing dynamic exports and new symbols with `readelf`, then start a nested run with an explicit library path for KitWM and Bwliss. Both must use the same built file, with real effect use verified by test or trace. Re-run against a wrong ABI and a missing file to verify startup diagnostics. Compare Kit shadow and Bwliss bar/Configure captures, including a tight rounded shape and fractional scale where the harness supports it.

## Extend from proven consumers

- [ ] Move shadow and edge parameters into the same shared preparation API where both products need them. Add a Bwliss GPU implementation and compare its coverage and falloff with Copland's reference masks before removing duplicated effect math.
- [ ] Share animation curve evaluation when the shell and compositor both have a real consumer, with tests for start, endpoint and mid-flight retargeting. Keep each application's scheduling and input behaviour local.
- [ ] Consider blur kernels only after a real shared use case demonstrates parity and render cost. Shell content blur must respect what the client can actually sample; compositor backdrop blur stays in KitWM.

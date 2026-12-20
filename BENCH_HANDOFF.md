# KitWM rendering performance handoff

The requested work is to trace remaining slow frames, improve startup and input responsiveness, and get KitWM's nested 60 Hz p99 below MangoWC, Hyprland, and niri while preserving both layer and window blur appearance. Every renderer change must be followed by the same nested benchmark, with blur-on and blur-off captures checked. The user has authorized high-risk optimizations if they do not change visual output. Comparisons are nested only.

## Repository state

The worktree already contained changes from the prior optimization pass in `crates/kitwm/src/winit_vk.rs`, `crates/kitwm/src/input.rs`, and `third_party/smithay-renderer-vulkan/src/native.rs`. They are not committed. They implement a guarded cursor-only path, reuse of recycled offscreen targets, and no exported completion sync fd for nested WSI. The previous pass built release binaries, cut p99 from about 37 ms to about 20 ms, reduced CPU use, and verified pixel equality on one fixed-phase scene with both blur types enabled. Details and caveats are in `~/kitwm-bench/results/1797441855519208443/before-after.md`.

`todo.txt` was already untracked and is unrelated; leave it alone. No source edits were made in the latest investigation turn. The installed `/usr/local/bin/kitwm` is still the original binary; benchmarks use the release binary in this checkout.

## Benchmark environment

Harness and installed comparison releases are in `~/kitwm-bench`. Run from there with `python3 run.py --seconds 6 --repeats 2 --mode both`; the four-compositor comparison is `kitwm`, `mango`, `hyprland`, and `niri`. Set `BENCH_PERSISTENT_INPUT=1` for the eight post-run virtual-pointer trials. This is an offscreen Sway GLES host at 1280x800/60Hz, rendering on NVIDIA renderD129. It measures presentation feedback and host buffer submissions, not physical photon latency. GPU power/utilization include the rest of the desktop, PCIe counters are not memory bandwidth, and input-to-feedback is only a small synthetic proxy.

Primary old comparison: `~/kitwm-bench/results/1797440749526472244/report.md`. Its median p99 with blur on was niri 18.14 ms, Hyprland 19.16 ms, MangoWC 19.24 ms, KitWM 37.29 ms. The first optimization brought KitWM to about 20.44 ms blur-on and 19.98 ms blur-off, so it still did not beat all three.

## Latest diagnostic run

The run at `~/kitwm-bench/results/1797442165194481403` was started with persistent input and the same two-repeat four-compositor command. It was interrupted when the user redirected the task to prepare this handoff; stop any leftover children before starting another benchmark. Its JSON contains partial results only, with one repeat incomplete. Do not treat partial results as a full comparison.

Partial KitWM repeat 0: blur-on p99 20.03 ms, first window feedback 398 ms, 8/8 click trials with 15.80 ms median click-to-feedback; blur-off p99 19.76 ms, first feedback 286 ms, 8/8 clicks with 20.37 ms median. Earlier candidate click tests were 8/8 at 17.57 ms and the prior reference 8/8 at 12.85 ms. These small, noisy samples do not prove a regression. Startup varies widely across runs and comparators, so compare matched repeats before changing startup code.

## Findings to verify

- The older debug trace is `~/kitwm-bench/results/1797441585173876232/0-kitwm-blur/compositor.log`. It contains one initial `Vulkan OutputFormat is pending` error followed by a successful present; subsequent logged scene times were generally 1–13 ms, with one 19 ms sample. Phase timings are integer milliseconds and debug logging perturbs results.
- The p99 gap remains small (roughly 1–2 ms) after the cursor-path fix. The saved log alone does not identify a repeatable renderer phase that causes every late frame.
- `third_party/smithay-renderer-vulkan/src/wsi.rs` has a deliberate single-flight policy in `present_from`: it returns `Pending` while earlier copy/present work is in flight. Comments say this avoids callback strobing from multiple queued presents. This is a candidate to profile, not a proven safe optimization; changing queue depth may affect pacing and callback-driven shell animation.
- Blur cache misses are expected while the backdrop changes each frame. Preserve the hard invariant that backdrop reuse is version-exact; never reuse aged or stretched blur samples during motion.

## Continue from here

1. Confirm no benchmark processes remain, then finish a clean two-repeat baseline run with persistent input. Retain every run directory and compare both blur conditions for all four compositors.
2. Add or use low-overhead timing that splits CPU scene construction, GPU completion, WSI copy/present waits, and host buffer submissions without per-frame debug logging. Confirm what makes p99 late before changing scheduling or queue depth.
3. Measure startup stages separately: process launch, Wayland socket readiness, first host buffer attach, and first window presentation feedback. Investigate the initial pending output-format path and shader/format warmup only if repeated runs show it is material.
4. Treat virtual click-to-feedback as a proxy. Keep eight samples and report counts; avoid claiming input-to-photon latency from this nested setup.
5. After each isolated change, rebuild, rerun the exact same nested bench with both blur settings, and compare screenshot pixels for the fixed-phase scene. A failed visual comparison or worse blur appearance rejects that change.

The Personalisation skill applies in conversation. Keep prose lowercase where practical, and do not add code comments unless they are genuinely load-bearing.

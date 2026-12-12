# Output model and DRM present path

Phase 5 spec. `crates/kitwm/src/output_ext.rs` is a pure model only:
no DRM, Vulkan or event-loop code moved. Everything that touches the
live flip path is a proposed diff below for the main agent to apply
and test on hardware. The user has no multi-monitor test device, so
the model supports N outputs in a slice while the render loop stays
single-output; do not build multi-output UI on it yet.

Hyprland references (sparse clone, upstream `src/output/`):
`Monitor.hpp`/`Monitor.cpp` for mode/scale/transform/VRR/DPMS/mirror
state and direct-scanout/tearing blockers, `MonitorScale.cpp` for
clean-scale rules (1/120 grid, integral logical sizes), and
`render/Renderer.cpp:2342` for tearing-first frame order and
`AQ_OUTPUT_PRESENTATION_IMMEDIATE` selection. Aquamarine carries
refresh as mHz; Hyprland divides by 1000 internally (`m_refreshRate`
in Hz, `Monitor.cpp:864`) and multiplies back for `wl_output`
(`protocols/core/Output.cpp:82`).

## Model (`output_ext.rs`)

- `OutputMode { width, height, refresh_mhz, preferred }` with
  `mode_from(size, refresh_mhz)`, `from_hz(...)` (rounds to nearest
  mHz), `refresh_hz()` (mHz / 1000).
- `OutputTransform` mirrors `wl_output_transform` 0..7;
  `swaps_axes()` matches Hyprland's `transform % 2 == 1`;
  `to_smithay`/`from_smithay` conversions included.
- `effective_size(mode, scale)` is `(pixel / scale).round()` per
  component with a minimum of 1, matching
  `m_size = (xfmd / m_scale).round()` (`Monitor.cpp:1015`).
  `logical_size_for` applies the transform swap first.
- `clean_scale`/`sanitize_scale` port `MonitorScale.cpp`: exact
  integral logical sizes win, then the 1/120-snap, then a neighbour
  search. Clamp range is Kit's existing settings clamp
  (`settings.rs:1003`, 0.5..=4.0), not Hyprland's 0.25 floor.
- `OutputInfo` stores name, modes, current mode index, scale,
  transform, position, `Vrr::{Off,On}`, `Dpms::{On,Off}`,
  `mirror_source: Option<String>` and `tearing_allowed`.
  `select_mode` ranks exact size, then refresh closeness, preferred
  on ties. `validate`/`validate_outputs` reject empty names, no
  modes, out-of-range mode index, out-of-clamp scale, duplicate
  names, self-mirrors, unknown mirror sources and mirror chains
  ("Cannot mirror a mirror!", `Monitor.cpp:1239`).

Integration when the main agent wires it in (not done here):

1. Build one `OutputInfo` in `make_output` (`drm.rs:300`) from the
   connector mode list instead of `modes()[0]`, marking the DRM
   preferred mode. True mHz needs the mode clock, not
   `vrefresh * 1000` (`drm.rs:772` truncates sub-Hz refreshes).
2. Store `Vec<OutputInfo>` on `Kitwm`; keep using entry 0 everywhere
   until a second output has hardware.
3. `refresh_output_scale` (`state.rs:1560`) should run the
   configured scale through `sanitize_scale` and keep
   `OutputInfo.scale` in sync with the smithay output scale.

## Present path today

GBM zero-copy (daily driver): scene renders into
`gbm.textures[next]`, then the flip tail at `drm.rs:1314` calls
`wait_target_idle` (`drm.rs:573`), which binds the target, renders
an empty frame and blocks on its fence. That empty frame's fence
covers every earlier submission on the queue (scene, blur, dmabuf
captures), so the compositor thread stalls until the GPU drains,
then waits for the previous kernel flip (`drm.rs:1317`), then queues
the next flip with `EVENT`. Submissions themselves are async
(vendored `native.rs:3885` `finish_async_retained`, completion
worker retains textures), so this drain is the one place that
forces pipeline depth 1 per presented frame.

Readback fallback differs: it renders/reads back/blits first, waits
for the previous flip, then flips (`drm.rs:1396`). The wait overlaps
the readback instead of serializing after it.

Presentation feedback is stamped at queue time with a zero refresh
duration and empty kind (`state.rs:1746`), unlike Hyprland which
tags the flip with VRR/tearing state (`Renderer.cpp:2812`).

## Diff A (apply first): bounded sync poll, env gate, non-permanent GBM failure

Default behaviour stays blocking-equivalent but bounded. Risk: low.
The poll replaces an unbounded fence wait; a timeout now falls back
to readback for that frame instead of freezing dispatch, and GBM is
disabled permanently only after repeated failures.

```diff
--- a/crates/kitwm/src/drm.rs
+++ b/crates/kitwm/src/drm.rs
@@
     let sync = frame.finish().context("finishing present sync frame")?;
-    sync.wait()
-        .map_err(|_| anyhow::anyhow!("present fence wait interrupted"))?;
+    // Bounded poll instead of an unbounded fence wait: a wedged queue
+    // used to freeze input dispatch until it drained. Timeout is an
+    // error so the caller falls back to the readback present.
+    // KIT_PRESENT_SYNC_WAIT_MS=0 restores the old blocking wait.
+    let budget_ms: u64 = std::env::var("KIT_PRESENT_SYNC_WAIT_MS")
+        .ok()
+        .and_then(|value| value.parse().ok())
+        .unwrap_or(100);
+    if budget_ms == 0 {
+        sync.wait()
+            .map_err(|_| anyhow::anyhow!("present fence wait interrupted"))?;
+        return Ok(());
+    }
+    let deadline = std::time::Instant::now() + Duration::from_millis(budget_ms);
+    while !sync.is_reached() {
+        if std::time::Instant::now() >= deadline {
+            return Err(anyhow::anyhow!(
+                "present fence not reached within {budget_ms}ms"
+            ));
+        }
+        std::thread::sleep(Duration::from_micros(100));
+    }
     Ok(())
```

```diff
--- a/crates/kitwm/src/drm.rs
+++ b/crates/kitwm/src/drm.rs
@@
     let mut flip_pending = false;
+    // Consecutive GBM present failures; zero-copy is disabled for the
+    // session only after repeated failures, not on the first one.
+    let mut gbm_failures = 0u32;
     loop {
@@
+        // KIT_GBM_WAIT_IDLE=0 is a probing escape hatch only: flip
+        // without draining the GPU queue. Risk: the kernel can scan
+        // out a half-written buffer. Never enable blind.
+        let wait_idle =
+            std::env::var_os("KIT_GBM_WAIT_IDLE").is_none_or(|value| value != "0");
         if let Some(gbm) = &gbm_present {
-            match wait_target_idle(&mut renderer, &mut target) {
+            match if wait_idle {
+                wait_target_idle(&mut renderer, &mut target)
+            } else {
+                Ok(())
+            } {
                 Ok(()) => {
@@
                         Err(err) => {
                             tracing::warn!(?err, "GBM page flip failed; falling back to readback present");
                             gbm_failed = true;
                         }
                     }
                 }
                 Err(err) => {
                     tracing::warn!(?err, "GBM present sync failed; falling back to readback present");
                     gbm_failed = true;
                 }
             }
         }
         if gbm_failed {
-            // Fall back permanently for this session. The scene for
-            // this frame lives in the GBM texture still bound to
-            // `target`, so the readback path below presents it
-            // correctly; later frames keep drawing into that texture
-            // and reading back from it.
-            tracing::warn!("GBM zero-copy disabled for this session");
-            gbm_present = None;
+            // Fall back for this frame. The scene for this frame
+            // lives in the GBM texture still bound to `target`, so
+            // the readback path below presents it correctly. Only a
+            // run of consecutive failures disables GBM for the
+            // session: one fence interrupt or EBUSY is transient.
+            gbm_failures += 1;
+            if gbm_failures >= 5 {
+                tracing::warn!("GBM zero-copy disabled for this session");
+                gbm_present = None;
+            }
         }
```

Also increment `gbm_failures` is implicit above (single increment at
the fallback point covers both failure branches). Reset it on a
successful GBM flip (`presented_via_gbm = true` at `drm.rs:1343`):
add `gbm_failures = 0;` there.

## Diff B (sketch, probe-gated): deferred async flip

Not copy-paste blind. The change is a small state machine in the
present tail, gated behind `KIT_ASYNC_FLIP=1`, default off:

- Split `wait_target_idle` into `present_sync_point(renderer,
  target) -> SyncPoint` (bind, empty render, finish, return sync).
- Keep `pending_present: Option<(SyncPoint, usize)>` (sync, framebuffer
  index). At the top of the loop, after dispatch and the
  session-active check: if a pending present exists, its sync
  `is_reached()`, and no kernel flip is pending, queue
  `page_flip(EVENT)`; only then send frame callbacks and clear
  `needs_redraw`. While pending, the loop keeps rendering into the
  next rotation buffer (the 3-buffer rotation gives two frames of
  grace before a buffer is reused).
- `EVENT` is already requested on every flip (`drm.rs:1325`,
  `drm.rs:1405`), so completion events exist; async here means
  deferring the ioctl until the GPU fence signals, not changing
  flags. The vendored renderer needs no change for this:
  `NativeFrame::finish` already returns the `SyncPoint`
  (`native.rs:3837`, `3905`). Tracking per-target syncs through
  every `scene.rs` draw helper would be the deeper version; the
  empty-frame sync at the tail is sufficient because queue order
  makes it cover all prior draws into the target.
- Pixel verification: the startup probe pattern at `drm.rs:475`
  (clear, fence wait, 1px readback) should be extended at probe time
  to actually flip once and read back, but be honest about limits:
  readback proves the GPU wrote the buffer, not that scanout timing
  was tear-free. Scanout correctness cannot be verified from inside
  the compositor; it needs eyes on the panel or an external capture
  of the scanout framebuffer. Runtime pixel checks per flip are too
  expensive; log a counter of flips issued while the sync was
  already reached vs deferred.

Risk: medium. Failure modes are stale-frame presentation (callback
sent before flip lands) and buffer reuse while scanout still reads
it. Keep behind env until the daily driver runs a session on it.

## Diff C (probe-gated, do not enable blind): tearing

Tearing hints are stored today (`ext_workspace.rs:272` ->
`state.rs:7929` `tearing_hints`) but never read by the flip path.
`OutputInfo.tearing_allowed` is the master switch storage.

Where it goes: the flip call sites in `drm.rs` only. The vendored
renderer needs no tearing change (it renders into the GBM target;
present is the `page_flip` ioctl in `drm.rs`). Legacy route —
`PageFlipFlags::ASYNC` exists in the drm crate
(`DRM_MODE_PAGE_FLIP_ASYNC`):

```diff
--- a/crates/kitwm/src/drm.rs
+++ b/crates/kitwm/src/drm.rs
@@
+/// Tearing gate: env probe switch, stored master switch, and a live
+/// async hint from any surface. Hyprland additionally requires a
+/// solitary fullscreen client that can be torn and no visible
+/// hardware cursor (`isTearingBlocked`); Kit has no solitary check
+/// yet, so this gate is necessary but not sufficient. Probe only.
+fn tear_this_flip(state: &Kitwm) -> bool {
+    std::env::var_os("KIT_TEARING").is_some()
+        && state
+            .ext_workspace_state
+            .tearing_hints
+            .values()
+            .any(|hint| *hint)
+}
+
 fn inner(...) {
@@
-                    let mut flip_result = card.page_flip(
-                        crtc_handle,
-                        gbm.framebuffers[next],
-                        PageFlipFlags::EVENT,
-                        None,
-                    );
+                    let flip_flags = if tear_this_flip(state) {
+                        PageFlipFlags::EVENT | PageFlipFlags::ASYNC
+                    } else {
+                        PageFlipFlags::EVENT
+                    };
+                    let mut flip_result = card.page_flip(
+                        crtc_handle,
+                        gbm.framebuffers[next],
+                        flip_flags,
+                        None,
+                    );
```

Apply the same flag selection at the EBUSY retry (`drm.rs:1332`)
and the readback flip (`drm.rs:1405`). Notes:

- Tearing does not skip `wait_target_idle`; GPU writes must still
  complete before scanout, otherwise garbage rather than tearing.
- Atomic route (preferred long term, bigger): Kit's raw `Card`
  (`drm.rs:88`) never sets client capabilities; smithay's
  `DrmDevice` sets `DRM_CLIENT_CAP_ATOMIC` but Kit bypasses it.
  Atomic tearing needs `set_client_capability(Atomic, true)`, an
  atomic commit with `AtomicCommitFlags::PAGE_FLIP_ASYNC` (drm
  crate `control/mod.rs:1525`) and the CRTC `allow_tearing`
  property, which the drm crate has no typed helper for yet (raw
  property lookup via ffi). That is a separate, hardware-tested
  project; do not enable either route blind.

Risk: high blind. Immediate flips mid-scanout are the point, but a
wrong gate tears the whole desktop, and buffer rotation assumes
vblank-paced reuse.

## OBS black preview: diagnosis

Stills work (grim via SHM and dmabuf), live preview is black, and
there are no fulfill failures in the logs.

Hypotheses, ranked:

1. **Ready is signalled before the GPU copy executes.** The dmabuf
   batch in `fulfill_captures` drops the submission sync
   (`state.rs:7120`, `Ok(_sync)`) and sends `success`/`ready`
   immediately (`state.rs:7136`, `state.rs:7174`). The comment at
   `state.rs:6891` claims queue ordering plus retention makes this
   safe; that only orders GPU work against itself. The portal
   imports the dmabuf on its own queue and reads it on `ready`,
   racing an async submission that can sit behind up to 48 queued
   frames (`native.rs:2395`). Fresh PipeWire pool buffers are
   zeroed, hence black rather than stale. SHM stills block on CPU
   readback (`state.rs:6877`) and one-shot dmabuf stills can win
   the race on an idle GPU, which fits the symptom split exactly.
   No failures are logged because `capture_into` succeeding at
   record time is all that is checked (`state.rs:7104`).
2. **Advertised dmabuf formats are sampling formats, not capture
   destinations.** Constraints group `dmabuf_formats()` =
   `sample_formats` (`state.rs:1659`, `native.rs:2973`), while
   `capture_into` requires `TRANSFER_DST | SAMPLED` usage
   (`frame.rs:594`) and matching alpha semantics (`native.rs:3217`).
   A tiled modifier that samples fine but cannot be a transfer
   destination would fail per job (`state.rs:7106` warn +
   `frame.fail`), so absence of those logs argues against it on
   this system; still worth logging the negotiated format/modifier.
3. **Render node cached once.** `ensure_dmabuf_global` returns
   after first creation (`state.rs:1610`) and falls back to the
   first sorted `renderD*` when `render_node_dev_id()` is `None`
   (`state.rs:1624`, `native.rs:1881`), which is the Intel node on
   this hybrid machine. A wrong node would make portal allocations
   unimportable here and fail loudly, so it is probably correct;
   log the chosen dev to confirm.
4. **wlr fallback flags/damage.** The wlr path sends empty flags
   (`state.rs:7170`) and damage only for `copy_with_damage`
   (`state.rs:7161`). A wrong flip/damage would show a garbled or
   upside-down preview, not clean black.
5. **Pacing timestamps.** Frame callbacks and presentation
   feedback are stamped at queue time with zero refresh
   (`drm.rs:1442`, `state.rs:1749`). That can make a portal drop
   or recycle buffers aggressively but does not zero pixels by
   itself.

Logging probe for the main agent to apply (logging only, no
behaviour change). Run OBS, then check how often
`reached_before_ready=false` correlates with black frames:

```diff
--- a/crates/kitwm/src/state.rs
+++ b/crates/kitwm/src/state.rs
@@
             match frame.finish() {
-                Ok(_sync) => {
+                Ok(sync) => {
+                    // OBS probe (logging only): `ready` is sent below
+                    // without waiting for this sync. If this is false,
+                    // the portal can read the dmabuf before the copy
+                    // executes (hypothesis 1).
+                    tracing::debug!(
+                        reached_before_ready = sync.is_reached(),
+                        ext = ext_dma.len(),
+                        wlr = wlr_dma.len(),
+                        "dmabuf capture batch submitted"
+                    );
                     Batch::Submitted(recorded)
                 }
                 Err(err) => {
                     tracing::warn!(?err, "dmabuf capture batch finish failed");
                     Batch::Failed
                 }
             }
```

Add alongside it, at the two `import_buffer` capture sites
(`state.rs:6938`, `state.rs:7028`), a debug log of the imported
texture format/size, and one info log in `ensure_dmabuf_global`
(`state.rs:1608`) printing the chosen render-node dev and grouped
capture formats. If hypothesis 1 confirms, the fix direction is to
wait for the batch sync before `success`/`ready` in the dmabuf
branch (accepting a capture-frame stall, like the SHM readback),
or defer `ready` to the renderer's completion wakeup
(`native.rs:789`); the former is the small, obviously-correct step.

## Bug audit (drm present/output path), ranked

High:

1. `drm.rs:1416` — second EBUSY on the readback flip propagates
   with `?` and exits the compositor session. Transient kernel
   state should skip/retry a frame, never kill the session.
2. `drm.rs:1351` + `drm.rs:1357` — any transient GBM sync/flip
   failure disables zero-copy for the whole session (Diff A fixes
   with a failure counter).
3. `drm.rs:573` + `drm.rs:1315` — unbounded blocking fence wait on
   the dispatch thread every GBM flip; a wedged queue freezes
   input, IPC and cursor (Diff A bounds it).

Medium:

4. `drm.rs:1317` — GBM path waits for the previous flip before
   queueing, after rendering, so none of the wait overlaps work;
   the readback path's deferred wait (`drm.rs:1401`) shows the
   intended overlap. See Diff B sketch.
5. `drm.rs:289` — `wait_flip` timeout returns `Ok`, so callers flip
   into a possibly still-pending flip and rely on the single EBUSY
   retry; the GBM retry ignores the wait error (`drm.rs:1331`).
6. `drm.rs:972` vs `drm.rs:1310` — render target index uses
   `gbm.textures.len()`, present index uses `framebuffers.len()`.
   Both are 3 today; divergence would flip the wrong buffer.
7. `state.rs:1746` — presentation feedback is stamped at queue
   time with `Refresh::Variable(Duration::ZERO)` and empty kind
   for every window, presented or not (`drm.rs:1452`). Pacing
   clients (games) get meaningless timestamps.
8. `drm.rs:711` — mode selection takes `modes()[0]`, not the DRM
   preferred mode; `drm.rs:772` truncates refresh to whole Hz
   (`vrefresh * 1000`) instead of true mHz.
9. `drm.rs:300` — output name hardcoded to `"drm"`, position fixed
   at (0,0), transform fixed to `Normal`, physical size (0,0).
   Breaks any future second output and client-side output naming.
10. `drm.rs:928` — the loop dispatches with an 8ms timeout, which
    quantizes frame pacing by up to 8ms; at 120Hz (8.3ms period)
    input-driven frames can slip a full frame.

Low:

11. `drm.rs:1311` vs `drm.rs:1400` — `flip_wait_start` is shadowed,
    so the slow-frame log (`drm.rs:1423`) never measures the GBM
    flip wait it claims to.
12. `drm.rs:117` — `wait_busy` sleeps the dispatch thread up to
    500ms; `drm.rs:215` and `drm.rs:1211` string-match error text
    ("pending"/"Busy") to retry renders, which breaks silently if
    error strings change.
13. `drm.rs:1443` — frame callbacks are sent to every window on
    every flip regardless of damage or visibility, stamped at
    queue time.
14. `drm.rs:88` — the raw `Card` never sets DRM client
    capabilities, so atomic commit, VRR and `allow_tearing` are
    unavailable until an atomic path exists (smithay's
    `DrmDevice` sets the atomic cap; Kit bypasses that device).
15. `drm.rs:475` — the GBM probe renders and readbacks pixels but
    never probes an actual page flip or scanout, and forces
    `Modifier::Linear` (`drm.rs:464`); a flip-time failure mode
    would only surface at runtime (permanent fallback, bug 2).

Direct scanout is out of scope for these diffs: Hyprland gates it
behind a long blocker list (`eDSBlockReason` in `Monitor.hpp`);
Kit's GBM flip is compositor-target present, not scanout of a
client buffer.

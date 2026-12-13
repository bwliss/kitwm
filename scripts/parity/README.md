# Parity harness (Phase 0)

Scripted nested checks of Hyprland-parity behaviour against a nested
kitwm. Run from inside a running desktop session (nested window must be
visible/focused in the host session or grim captures starve).

    scripts/parity/run.sh [--kit PATH] [--talkit PATH] [--socket NAME] [--keep] [--only STEP]

Binaries default to the installed `/usr/local/bin/kitwm` /
`/usr/local/bin/talkit` (a `target/debug` rebuild may be in flight in
another session); `--kit`/`--talkit` or `$KIT`/`$TALKIT` override. The
nested socket defaults to a per-run unique `kit-parity-<pid>`. Before
every grim capture the harness re-focuses the nested window on the host
compositor (by pid, via the host IPC socket inherited from
`$KIT_INSTANCE_SIGNATURE`) and retries a missing/black capture (up to
three attempts, 1s apart) —
if the nested window is occluded on the host, nested presents can
starve. Per-app logs (`vk3dtriangle.log`, `gtk4-demo.log`), `grim.log`
and a PASS/FAIL `summary.txt` are kept in the run dir.

Steps (each records PASS/FAIL + a grim crop under out/<timestamp>/):
  1. boot        nested kitwm starts, talkit `get version` answers
  2. launch      vk3dtriangle (SDL3/Vulkan) + gtk4-demo open at sane sizes
  3. open-close  dispatcher close removes window; IPC client list shrinks
  4. workspace   switch 2 and back; client list per workspace correct
  5. maximize    toggle maximizes (geometry fills output minus padding)
  6. slow-anim   with open_ms forced long via config override, grab
                 mid-animation crops of open / workspace-switch / genie
                 for eyeballing (no snapshot reuse allowed post-close)

Exit code non-zero if any step FAILs. Crops are evidence, not asserts:
animation smoothness is judged from the mid-flight crops + the nested
log's `slow frame` phase lines, which the harness saves per run.

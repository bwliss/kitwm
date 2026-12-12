# Parity harness (Phase 0)

Scripted nested checks of Hyprland-parity behaviour against a nested
kitwm. Run from inside a running desktop session (nested window must be
visible/focused in the host session or grim captures starve).

    scripts/parity/run.sh [--kit PATH] [--socket NAME] [--keep] [--only STEP]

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

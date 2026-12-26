# Nested parity checks

Run inside a KitWM session with `grim`, `vk3dtriangle`, and `gtk4-demo` available.

```bash
scripts/parity/run.sh --kit target/debug/kitwm --talkit target/debug/talkit
```

The harness launches a separate nested compositor and checks startup, window placement, closing, workspace switching, and maximising. It saves crops, app logs, and `summary.txt` under `out/`. Keep the nested window visible during capture. Use `--only` to rerun one step.

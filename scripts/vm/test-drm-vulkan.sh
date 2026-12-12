#!/bin/bash
# End-to-end DRM+Vulkan test inside the Kit VM.
#
# Requires a running VM (scripts/vm/run.sh) with the repo shared at /mnt/kit and
# the guest console reachable through serial.sock. Renders Vulkan frames on the
# guest's virtio-gpu, scans them out, and checks the QEMU framebuffer dumps for
# both alternating colors.
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
VM_DIR="${KIT_VM_DIR:-/home/miles/vms/kit}"
SECONDS_TO_RUN="${KIT_DRM_SECONDS:-8}"

"$DIR/con.py" --timeout 60 \
    "sudo env KIT_ALLOW_SOFTWARE_VULKAN=1 KIT_DRM_SECONDS=$SECONDS_TO_RUN RUST_LOG=kitwm=warn /mnt/kit/target/debug/kitwm --drm >/tmp/drm-test.log 2>&1 & sleep 2" \
    >/dev/null

for i in $(seq 1 10); do
    "$DIR/mon.py" "screendump $VM_DIR/test-$i.ppm" >/dev/null
    sleep 0.4
done

python3 - "$VM_DIR" <<'PY'
import sys
from collections import Counter
from pathlib import Path

vm = Path(sys.argv[1])
seen = set()
for i in range(1, 11):
    path = vm / f"test-{i}.ppm"
    if not path.exists():
        continue
    data = path.read_bytes().split(b"\n", 3)[3]
    colors = Counter(tuple(data[j:j + 3]) for j in range(0, len(data) - 2, 3 * 997))
    top = colors.most_common(1)[0][0] if colors else None
    if top is not None:
        seen.add(top)

red = any(r > 200 and g < 40 and b < 40 for r, g, b in seen)
blue = any(b > 200 and r < 40 and g < 40 for r, g, b in seen)
print("scanout colors seen:", sorted(seen))
if not (red and blue):
    raise SystemExit("FAIL: expected alternating red and blue Vulkan frames on scanout")
print("PASS: Vulkan-rendered frames reached DRM scanout and alternated")
PY

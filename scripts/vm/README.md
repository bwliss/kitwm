# Kit VM harness

A headless QEMU VM for testing the DRM/Vulkan output path without touching the
live session. The guest gets its own virtio-gpu DRM device, so Kit can be DRM
master inside it.

Artifacts live in `$KIT_VM_DIR` (default `/home/miles/vms/kit`), not in the repo:

- `arch-cloudimg.qcow2` - Arch cloud image, resized to 30G
- `seed.iso` - cloud-init seed (user `kit`, key `id_kit`, password `kit`)
- `run.sh` - starts QEMU (KVM, virtio-gpu, 9p share of the repo, serial socket)
- `mon.py` - sends HMP commands to the QEMU monitor (`mon.sock`)
- `con.py` - drives the serial console (`serial.sock`): logs in and runs commands

The repository is shared read-only into the guest at `/mnt/kit` (9p). Vulkan in
the guest is Mesa lavapipe (software), so Kit's hardware-device policy needs a
test-only override to accept it.

Typical use:

```sh
scripts/vm/run.sh
scripts/vm/con.py 'sudo mount -t 9p -o trans=virtio,version=9p2000.L kit /mnt/kit'
scripts/vm/con.py 'vulkaninfo --summary | head'
scripts/vm/mon.py quit
```

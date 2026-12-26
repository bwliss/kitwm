# KitWM DRM test VM

The QEMU guest uses its own virtio-gpu and mounts the Kit checkout read-only at `/mnt/kit`. Set `KIT_VM_DIR` to the VM directory containing the cloud image and cloud-init seed.

```bash
scripts/vm/run.sh
scripts/vm/con.py 'sudo mount -t 9p -o trans=virtio,version=9p2000.L kit /mnt/kit'
scripts/vm/con.py 'vulkaninfo --summary'
scripts/vm/mon.py quit
```

This guest uses Mesa’s software Vulkan driver, so the DRM test needs Kit’s software-device test override.

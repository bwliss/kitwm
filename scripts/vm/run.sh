#!/bin/bash
# Launch the Kit test VM (Arch cloud image, virtio-gpu, serial console).
set -e
VM_DIR="${KIT_VM_DIR:-/home/miles/vms/kit}"
cd "$VM_DIR"
[ -f arch-cloudimg.qcow2 ] || { echo "missing arch-cloudimg.qcow2 in $VM_DIR" >&2; exit 1; }
[ -f mon.sock ] && rm -f mon.sock
qemu-system-x86_64 \
    -enable-kvm -machine q35 -cpu host -smp 4 -m 3072 \
    -drive file=arch-cloudimg.qcow2,if=virtio,format=qcow2 \
    -drive file=seed.iso,if=virtio,format=raw,readonly=on \
    -device virtio-gpu-pci \
    -device virtio-keyboard-pci \
    -netdev user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22 \
    -device virtio-net-pci,netdev=net0 \
    -virtfs local,path=/home/miles/Documents/dev/mine/bwliss/kit,mount_tag=kit,security_model=none,readonly=on \
    -display none \
    -serial unix:serial.sock,server,nowait \
    -monitor unix:mon.sock,server,nowait \
    -daemonize -pidfile qemu.pid
echo "VM started (pid $(cat qemu.pid)); serial.sock, mon.sock in $VM_DIR"

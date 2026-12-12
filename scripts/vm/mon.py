#!/usr/bin/env python3
"""Send an HMP command to the VM monitor and print the reply."""
import os
import socket
import sys

command = " ".join(sys.argv[1:]) or "info status"
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ.get("KIT_VM_DIR", "/home/miles/vms/kit") + "/mon.sock")
s.settimeout(2.0)
# Drain banner.
try:
    while s.recv(65536):
        pass
except socket.timeout:
    pass
s.sendall((command + "\n").encode())
chunks = []
try:
    while True:
        data = s.recv(65536)
        if not data:
            break
        chunks.append(data)
        if b"(qemu)" in data:
            break
except socket.timeout:
    pass
print(b"".join(chunks).decode(errors="replace"))
s.close()

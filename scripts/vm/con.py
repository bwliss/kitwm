#!/usr/bin/env python3
"""Talk to the Kit VM serial console over QEMU's unix serial socket.

Usage: con.py [--login USER PASS] [--timeout SEC] COMMAND [COMMAND...]

Logs in if a login prompt is showing, runs each COMMAND as a shell line, and
prints everything the guest writes back.
"""
import re
import socket
import sys
import time

SOCK = "/home/miles/vms/kit/serial.sock"


class Console:
    def __init__(self, sock_path=SOCK):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(sock_path)
        self.sock.settimeout(0.2)
        self.buf = b""

    def text(self):
        return self.buf.decode(errors="replace")

    def read_until(self, pattern, timeout=60.0, echo=True):
        rx = re.compile(pattern)
        deadline = time.time() + timeout
        while time.time() < deadline:
            if rx.search(self.text()):
                return True
            try:
                data = self.sock.recv(65536)
            except socket.timeout:
                continue
            if not data:
                break
            self.buf += data
            if echo:
                sys.stdout.write(data.decode(errors="replace"))
                sys.stdout.flush()
        return bool(rx.search(self.text()))

    def send(self, text):
        self.sock.sendall(text.encode())

    def run(self, command, timeout=300.0):
        self.buf = b""
        self.send("{ " + command + " ; }; echo KITRC=$?\n")
        if not self.read_until(r"KITRC=\d+", timeout=timeout):
            return None
        m = re.search(r"KITRC=(\d+)", self.text())
        return int(m.group(1)) if m else None


def main(argv):
    user, password = "kit", "kit"
    timeout = 300.0
    commands = []
    i = 0
    while i < len(argv):
        if argv[i] == "--login":
            user, password = argv[i + 1], argv[i + 2]
            i += 3
        elif argv[i] == "--timeout":
            timeout = float(argv[i + 1])
            i += 2
        else:
            commands.append(argv[i])
            i += 1

    con = Console()
    # The serial stream drops output written before we connected; a bare
    # newline makes the shell or getty reprint its prompt.
    con.send("\n")
    con.read_until(r"login:|[$#] ", timeout=15)
    if "login:" in con.text() and not re.search(r"[$#] ", con.text().split("login:")[-1] or ""):
        con.buf = b""
        con.send(user + "\n")
        if not con.read_until(r"Password:", timeout=30):
            print("no password prompt", file=sys.stderr)
            return 1
        con.buf = b""
        con.send(password + "\n")
        if not con.read_until(r"[$#] ", timeout=30):
            print("login failed", file=sys.stderr)
            return 1

    rc = 0
    for command in commands:
        code = con.run(command, timeout=timeout)
        if code is None:
            print(f"timeout running: {command}", file=sys.stderr)
            return 2
        if code:
            rc = code
        print()
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

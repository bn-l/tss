"""Runs a terminal program in a pseudo-terminal, under `time`, until TEXT
appears on its screen; then presses q and prints the program's peak resident
memory in bytes. Used by scripts/peak-mem.sh, which checks the path first.

    peak_rss_interactive.py SECONDS TEXT COMMAND...
"""

import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time


def main() -> int:
    seconds, text, command = float(sys.argv[1]), sys.argv[2].encode(), sys.argv[3:]
    timer = ["/usr/bin/time", "-l" if sys.platform == "darwin" else "-v"]
    pid, fd = pty.fork()
    if pid == 0:
        os.environ["TERM"] = "xterm-256color"
        os.execv(timer[0], timer + command)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 160, 0, 0))
    out = bytearray()
    deadline = time.time() + seconds
    pressed = False
    while time.time() < deadline:
        ready, _, _ = select.select([fd], [], [], 0.1)
        if ready:
            try:
                chunk = os.read(fd, 1 << 16)
            except OSError:
                break
            if not chunk:
                break
            out += chunk
            if not pressed and text in out:
                os.write(fd, b"q")
                pressed = True
    else:
        os.kill(pid, signal.SIGKILL)
        print(f"{text.decode()!r} didn't appear within {seconds} s", file=sys.stderr)
        return 1
    os.waitpid(pid, 0)
    report = out.decode(errors="replace")
    darwin = re.search(r"(\d+)\s+maximum resident set size", report)
    linux = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", report)
    if darwin:
        print(int(darwin.group(1)))
    elif linux:
        print(int(linux.group(1)) * 1024)
    else:
        print("time printed no peak memory", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

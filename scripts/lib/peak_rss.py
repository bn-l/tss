"""Runs a program in a pseudo-terminal, under `time`, and prints its peak
resident memory in bytes. An interactive program is run until TEXT appears
on its screen, or, given as `log:FILE:TEXT`, in the file FILE, then sent q;
with TEXT empty, the program is left to end by itself. Used by
scripts/peak-mem.sh, which checks the path first.

    peak_rss.py SECONDS TEXT COMMAND...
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
    # Waiting for a line in a log file rather than on the screen.
    log = None
    if text.startswith(b"log:"):
        _, path, text = text.split(b":", 2)
        log = path.decode()
    timer = ["/usr/bin/time", "-l" if sys.platform == "darwin" else "-v"]
    pid, fd = pty.fork()
    if pid == 0:
        os.environ["TERM"] = "xterm-256color"
        os.execv(timer[0], timer + command)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 160, 0, 0))
    out = bytearray()
    deadline = time.time() + seconds
    pressed = False
    answered = 0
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
            # Every device attributes query (DA1) answered, as a terminal
            # without the keyboard protocol or colour reports answers: the
            # program's keyboard and colour queries each end with one, so
            # it doesn't wait for an answer that never comes.
            asked = out.count(b"\x1b[c")
            for _ in range(answered, asked):
                os.write(fd, b"\x1b[?62;c")
            answered = asked
        seen = out
        if log is not None:
            try:
                with open(log, "rb") as f:
                    seen = f.read()
            except OSError:
                seen = b""
        if text and not pressed and text in seen:
            os.write(fd, b"q")
            pressed = True
    else:
        os.kill(pid, signal.SIGKILL)
        waited_for = f"{text.decode()!r} didn't appear" if text else "the program didn't end"
        print(f"{waited_for} within {seconds} s", file=sys.stderr)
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

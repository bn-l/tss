"""Runs a command in a pseudo-terminal, presses scripted keys, and records
everything it draws as an asciinema v2 recording, for scripts/shot.sh.

    pty_record.py OUT.cast COLSxROWS "wait:2 key:Down key:Enter" -- COMMAND ARGS...

The script's steps: `wait:S` waits S seconds; `key:NAME` presses Down, Up,
Left, Right, Enter, Backspace, Esc, Space or a single character. After the
last step it presses q and waits for the command to end.
"""

import fcntl
import json
import os
import pty
import select
import signal
import struct
import sys
import termios
import time

KEYS = {
    "Down": b"\x1b[B",
    "Up": b"\x1b[A",
    "Right": b"\x1b[C",
    "Left": b"\x1b[D",
    "Enter": b"\r",
    "Backspace": b"\x7f",
    "Esc": b"\x1b",
    "Space": b" ",
}

# A cell's size in pixels, which the terminal reports: about 2.1 to 1.
CELL = (8, 17)


def main() -> int:
    out_path, size, script = sys.argv[1], sys.argv[2], sys.argv[3]
    command = sys.argv[sys.argv.index("--") + 1 :]
    cols, rows = (int(v) for v in size.split("x"))
    steps = []
    for step in script.split():
        kind, _, value = step.partition(":")
        if kind == "wait":
            steps.append(("wait", float(value)))
        elif kind == "key":
            steps.append(("key", KEYS.get(value, value.encode())))
        else:
            raise SystemExit(f"unknown step {step!r}")
    steps += [("wait", 0.5), ("key", b"q")]

    pid, fd = pty.fork()
    if pid == 0:
        os.environ["TERM"] = "xterm-256color"
        os.environ["COLORTERM"] = "truecolor"
        os.execvp(command[0], command)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, cols * CELL[0], rows * CELL[1]))
    start = time.time()
    events = []
    answered = 0
    seen = bytearray()
    at = start + 0.5
    deadline = None
    quit_at = None
    while True:
        r, _, _ = select.select([fd], [], [], 0.02)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            events.append([round(time.time() - start, 4), "o", chunk.decode("utf-8", "replace")])
            seen += chunk
            # Every device attributes query (DA1) answered, as a terminal
            # without the keyboard protocol or colour reports answers: tss's
            # keyboard and colour queries each end with one, so it doesn't
            # wait.
            asked = seen.count(b"\x1b[c")
            for _ in range(answered, asked):
                os.write(fd, b"\x1b[?62;22c")
            answered = asked
        now = time.time()
        if steps and now >= at:
            kind, value = steps.pop(0)
            if kind == "wait":
                at = now + value
            else:
                os.write(fd, value)
                at = now + 0.15
            if not steps:
                deadline = now + 5
                quit_at = now - start
        if deadline and now > deadline:
            os.kill(pid, signal.SIGKILL)
            break
    _, status = os.waitpid(pid, 0)
    with open(out_path, "w") as f:
        f.write(json.dumps({"version": 2, "width": cols, "height": rows}) + "\n")
        # What it drew until it was asked to quit: the last frame is the
        # interface, not the shell it gave the terminal back to.
        for e in events:
            if quit_at is None or e[0] < quit_at:
                f.write(json.dumps(e) + "\n")
    return os.waitstatus_to_exitcode(status)


if __name__ == "__main__":
    sys.exit(main())

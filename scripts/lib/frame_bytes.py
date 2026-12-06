"""Bytes per frame and frames per second in a recording of tss (plan,
section 6.3), from the synchronized-update markers each frame is wrapped in.

    frame_bytes.py RECORDING.cast

Prints how many frames there were, their bytes (median, 99th percentile,
largest), and the busiest second's frame count.
"""

import json
import statistics
import sys

BEGIN = "\x1b[?2026h"
END = "\x1b[?2026l"


def main() -> int:
    lines = open(sys.argv[1], encoding="utf-8").read().splitlines()[1:]
    text, times = "", []
    for line in lines:
        t, kind, chunk = json.loads(line)
        if kind == "o":
            times.extend([t] * len(chunk))
            text += chunk
    frames, at = [], 0
    while (start := text.find(BEGIN, at)) >= 0:
        end = text.find(END, start)
        if end < 0:
            break
        body = text[start + len(BEGIN) : end]
        frames.append((times[start], len(body.encode("utf-8"))))
        at = end + len(END)
    if not frames:
        print("no frames")
        return 1
    sizes = sorted(b for _, b in frames)
    p99 = sizes[min(len(sizes) - 1, round(0.99 * (len(sizes) - 1)))]
    per_second: dict[int, int] = {}
    for t, _ in frames:
        per_second[int(t)] = per_second.get(int(t), 0) + 1
    print(
        f"{len(frames)} frames: bytes median {statistics.median(sizes):,.0f}, "
        f"p99 {p99:,}, largest {sizes[-1]:,}; at most {max(per_second.values())} frames in a second"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())

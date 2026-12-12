# Benchmarks

How long disk tools take to scan the same trees, and how much memory they use (plan, section 12.8). The first results are from GitHub Actions' runners, on macOS, Linux and Windows; the rest were measured locally, on the Mac below and in a Linux container on it.

Every tree comes from `tss-fakefs`'s generator, so the same commands make the same trees:

| Tree | Made with | Entries |
|---|---|---|
| large | `cargo xtask fixture --size large` (seed 1) | 951,319 on macOS; Linux plants one more name |
| 10m | `just bench-linux 10m`, in a loop-mounted ext4 image | 8,494,373: the generator, asked for 10 million, makes fewer at this size |
| 10m-wide | `just bench-linux 10m-wide`: one folder of 9,999,999 files | 9,999,999 |

Fixture files are written as a short header and a hole, and benchmark trees as holes only, so a tree claiming hundreds of gigabytes takes a few: tools that count allocated bytes report small totals, which doesn't change how much work a scan does.

## On GitHub Actions (12 Dec)

The large fixture on GitHub's standard runners, `macos-latest` (macOS 26, Apple silicon), `ubuntu-latest` (Ubuntu 26.04, x86-64) and `windows-latest` (Windows Server 2025, x86-64), by the Benchmarks workflow (`.github/workflows/bench.yml`): `scripts/bench.sh`, every tool in each of ten interleaved rounds warm, and five cold. Run [48942565008](https://github.com/bn-l/tss/actions/runs/48942565008), at commit 1828e02. Shared runners are noisy and their disks virtual, so the numbers rank the tools against each other on each system; a local disk is faster.

- `tss` is `tss -s`, totals only, as the other tools run; `tss-tree` is `tss -n -d 0`, keeping the whole tree as the interface does.
- The tools are the versions in the table under "Tools and commands", as `cargo install` and their own builds give them; on macOS ncdu 2.9.2 and gdu 5.39.0 are Homebrew's. On Windows `du` is Git for Windows's, and ncdu has no Windows build.
- NTFS has holes only in files marked sparse one by one, so on Windows the fixture's files are written without their length. The tree's entries, which a scan's work depends on, are the same.
- Windows has no way to empty its file cache, so it has no cold runs, and hyperfine can't measure peak memory there.

### Linux, warm

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| ncdu | 702 ms (677 ms–745 ms) | 1.0× | 275 ms + 2.29 s | 45 MiB | 10 |
| tss | 711 ms (678 ms–856 ms) | 1.0× | 311 ms + 2.46 s | 16 MiB | 10 |
| tss-tree | 765 ms (734 ms–1.04 s) | 1.1× | 497 ms + 2.46 s | 43 MiB | 10 |
| diskus | 992 ms (962 ms–1.04 s) | 1.4× | 442 ms + 3.47 s | 23 MiB | 10 |
| gdu | 1.30 s (1.24 s–1.47 s) | 1.9× | 1.18 s + 3.52 s | 53 MiB | 10 |
| dust | 1.47 s (1.42 s–1.52 s) | 2.1× | 989 ms + 3.86 s | 370 MiB | 10 |
| dua | 1.93 s (1.88 s–2.02 s) | 2.7× | 1.89 s + 4.89 s | 8 MiB | 10 |
| dfdu | 2.53 s (2.48 s–2.62 s) | 3.6× | 1.85 s + 5.65 s | 95 MiB | 10 |
| du | 2.89 s (2.74 s–3.03 s) | 4.1× | 753 ms + 2.34 s | 112 MiB | 10 |

### Linux, cold

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| diskus | 3.55 s (3.53 s–3.60 s) | 1.0× | 1.01 s + 8.45 s | 22 MiB | 5 |
| ncdu | 3.64 s (3.60 s–4.13 s) | 1.0× | 356 ms + 6.84 s | 45 MiB | 5 |
| tss | 4.04 s (3.94 s–4.27 s) | 1.1× | 396 ms + 6.85 s | 14 MiB | 5 |
| gdu | 4.05 s (3.94 s–4.12 s) | 1.1× | 1.64 s + 8.44 s | 44 MiB | 5 |
| tss-tree | 4.14 s (3.96 s–4.42 s) | 1.2× | 718 ms + 6.94 s | 44 MiB | 5 |
| dust | 4.79 s (4.60 s–4.92 s) | 1.4× | 1.19 s + 8.13 s | 370 MiB | 5 |
| dfdu | 4.81 s (4.66 s–5.07 s) | 1.4× | 1.29 s + 8.37 s | 94 MiB | 5 |
| dua | 4.81 s (4.70 s–5.05 s) | 1.4× | 1.60 s + 9.11 s | 8 MiB | 5 |
| du | 15.96 s (15.77 s–16.03 s) | 4.5× | 882 ms + 6.46 s | 111 MiB | 5 |

### macOS, warm

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dua | 3.98 s (3.69 s–4.72 s) | 1.0× | 676 ms + 8.91 s | 15 MiB | 10 |
| tss-tree | 5.23 s (4.80 s–6.54 s) | 1.3× | 824 ms + 7.16 s | 50 MiB | 10 |
| tss | 5.32 s (4.91 s–6.58 s) | 1.3× | 465 ms + 7.33 s | 13 MiB | 10 |
| dfdu | 6.01 s (5.71 s–6.80 s) | 1.5× | 1.15 s + 7.76 s | 115 MiB | 10 |
| diskus | 6.03 s (5.74 s–7.16 s) | 1.5× | 828 ms + 13.33 s | 26 MiB | 10 |
| ncdu | 6.85 s (6.61 s–7.23 s) | 1.7× | 538 ms + 13.16 s | 48 MiB | 10 |
| gdu | 9.18 s (8.38 s–10.03 s) | 2.3× | 2.03 s + 13.67 s | 46 MiB | 10 |
| du | 9.65 s (9.37 s–11.24 s) | 2.4× | 193 ms + 5.43 s | 28 MiB | 10 |
| dust | 12.89 s (12.45 s–14.27 s) | 3.2× | 11.21 s + 13.60 s | 383 MiB | 10 |

### macOS, cold

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dua | 4.96 s (4.47 s–6.02 s) | 1.0× | 717 ms + 9.09 s | 15 MiB | 5 |
| tss | 5.91 s (5.43 s–6.50 s) | 1.2× | 459 ms + 7.34 s | 13 MiB | 5 |
| tss-tree | 6.48 s (6.09 s–6.93 s) | 1.3× | 880 ms + 7.60 s | 51 MiB | 5 |
| dfdu | 6.71 s (6.05 s–8.07 s) | 1.4× | 1.14 s + 7.87 s | 115 MiB | 5 |
| diskus | 7.29 s (6.61 s–9.07 s) | 1.5× | 866 ms + 13.65 s | 26 MiB | 5 |
| ncdu | 7.70 s (7.18 s–9.26 s) | 1.6× | 563 ms + 13.33 s | 48 MiB | 5 |
| gdu | 9.57 s (9.29 s–10.74 s) | 1.9× | 2.01 s + 13.59 s | 46 MiB | 5 |
| du | 10.91 s (9.81 s–11.48 s) | 2.2× | 195 ms + 5.50 s | 28 MiB | 5 |
| dust | 15.09 s (14.78 s–16.10 s) | 3.0× | 11.20 s + 14.16 s | 384 MiB | 5 |

### Windows, warm

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss | 758 ms (733 ms–848 ms) | 1.0× | 562 ms + 2.08 s | not measured | 10 |
| tss-tree | 861 ms (845 ms–878 ms) | 1.1× | 906 ms + 2.17 s | not measured | 10 |
| gdu | 1.27 s (1.26 s–1.58 s) | 1.7× | 1.11 s + 3.16 s | not measured | 10 |
| dua | 1.48 s (1.46 s–2.25 s) | 2.0× | 1.70 s + 3.30 s | not measured | 10 |
| dfdu | 4.26 s (4.18 s–4.31 s) | 5.6× | 1.77 s + 12.40 s | not measured | 10 |
| diskus | 6.28 s (6.25 s–8.54 s) | 8.3× | 2.63 s + 21.75 s | not measured | 10 |
| dust | 7.69 s (7.63 s–8.97 s) | 10.1× | 3.98 s + 23.50 s | not measured | 10 |
| du | 36.55 s (36.25 s–36.82 s) | 48.2× | 4.08 s + 29.78 s | not measured | 10 |

## Machines

- **Mac:** Apple M5 (4 performance and 6 efficiency cores), 32 GB, macOS 26.5.2, internal SSD with APFS.
- **Linux:** Docker Desktop 29.9.3's virtual machine on that Mac: 10 CPUs, 8 GB, Linux 7.0.14 for arm64. Trees sit on ext4: the large fixture in a Docker volume, the 10M trees in a loop-mounted ext4 image formatted with 24M inodes. A container in a virtual machine ranks the tools against each other; it doesn't measure Linux on real hardware.

## Tools and commands

Each tool scans, prints a total and keeps nothing else, as dfdu's published benchmarks run them. `scripts/bench.sh` runs them with hyperfine 2.0.0: two warm-up runs, then ten, unless a table says otherwise. Folders the fixture makes unreadable on purpose make some tools exit with a non-zero status after printing their total; those runs count.

| Tool | Mac | Linux | Command |
|---|---|---|---|
| dfdu | 0.6.0 | 0.6.0 | `dfdu scan --bytes --no-history DIR` |
| dua | 2.45.1 | 2.45.1 | `dua aggregate DIR` |
| gdu | 5.39.0 (`gdu-go`) | 5.39.0 | `gdu -n -p -s DIR` |
| Dust | 1.2.4 | 1.2.4 | `dust -d 0 DIR` |
| ncdu | 2.9.2 | 2.9.1 | `ncdu -t 8 -0 -o /dev/null DIR` |
| diskus | 0.9.0 | 0.9.0 | `diskus DIR` |
| du | macOS's (BSD) | GNU coreutils 9.7 | `du -s DIR` |

On the Mac the tools are Homebrew's builds (dfdu from `cargo install`); on Linux, `cargo install` builds, and ncdu's and gdu's own static binaries.

## Scan time, warm

### Mac, large fixture (951,319 entries, APFS)

Phase 5, every tool in each of ten interleaved rounds (`just bench large`), so whatever else the Mac is doing falls on all of them alike.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dua | 1.84 s (1.70 s–1.93 s) | 1.0× | 551 ms + 7.22 s | 15 MiB | 10 |
| tss | 2.20 s (1.69 s–2.34 s) | 1.2× | 288 ms + 7.80 s | 12 MiB | 10 |
| diskus | 2.79 s (2.67 s–3.04 s) | 1.5× | 1.04 s + 22.95 s | 33 MiB | 10 |
| dfdu | 2.83 s (2.65 s–3.25 s) | 1.5× | 642 ms + 5.31 s | 117 MiB | 10 |
| dust | 3.37 s (3.29 s–3.42 s) | 1.8× | 1.28 s + 19.78 s | 428 MiB | 10 |
| ncdu | 3.47 s (2.97 s–3.63 s) | 1.9× | 405 ms + 15.68 s | 48 MiB | 10 |
| gdu | 3.79 s (3.74 s–4.05 s) | 2.1× | 2.05 s + 23.57 s | 50 MiB | 10 |
| du | 8.33 s (8.02 s–8.64 s) | 4.5× | 103 ms + 3.05 s | 28 MiB | 10 |

Almost all of every tool's time goes to the kernel. Timed against dua alone, eight runs each, tss took 1.81 s (±0.09) and dua 1.77 s (±0.06); 6, 10 and 12 threads were no faster than tss's 8. The macOS target is not met: tss is about level with dua, not faster, and 1.7× to 2.3× faster than gdu, not 3×.

### Linux, large fixture (951,320 entries, ext4)

Phase 5, every tool in each of ten interleaved rounds (`just bench-linux large`).

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss | 152 ms (143 ms–162 ms) | 1.0× | 326 ms + 864 ms | 16 MiB | 10 |
| ncdu | 210 ms (195 ms–226 ms) | 1.4× | 347 ms + 820 ms | 46 MiB | 10 |
| dfdu | 213 ms (191 ms–233 ms) | 1.4× | 544 ms + 1.01 s | 174 MiB | 10 |
| diskus | 431 ms (412 ms–510 ms) | 2.8× | 482 ms + 3.81 s | 24 MiB | 10 |
| gdu | 549 ms (505 ms–575 ms) | 3.6× | 945 ms + 3.04 s | 57 MiB | 10 |
| dust | 592 ms (571 ms–673 ms) | 3.9× | 623 ms + 4.00 s | 321 MiB | 10 |
| du | 721 ms (713 ms–752 ms) | 4.8× | 180 ms + 538 ms | 24 MiB | 10 |
| dua | 831 ms (758 ms–902 ms) | 5.5× | 1.08 s + 2.33 s | 11 MiB | 10 |

### Linux, 10m-wide tree (one folder of 9,999,999 files, ext4)

Phase 4, tss and dfdu in five interleaved rounds (`just bench-linux 10m-wide --only tss,dfdu`). The target is within 10% of dfdu.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dfdu | 24.77 s (21.12 s–28.05 s) | 1.0× | 2.46 s + 69.98 s | 773 MiB | 5 |
| tss | 25.96 s (23.90 s–33.59 s) | 1.0× | 1.84 s + 70.03 s | 8 MiB | 5 |

`tss -s` keeps no tree, so its memory is the scan's alone: at most 32 blocks of a folder's names wait for their sizes at once.

Phase 8, again, three interleaved rounds (`just bench-linux 10m-wide --runs 3 --only tss,dfdu`): still within 10%. One of tss's rounds took 35.6 s with the same minute of system time as every other round, so the wait was the container's; without it the two are 2.6% and 6.6% apart.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dfdu | 24.93 s (22.74 s–25.96 s) | 1.0× | 2.27 s + 58.91 s | 771 MiB | 3 |
| tss | 26.70 s (23.34 s–35.64 s) | 1.07× | 1.76 s + 62.19 s | 10 MiB | 3 |

### Linux, 10m tree (8,494,373 entries, ext4)

Phase 2's baseline, without tss. Three runs each, after two warm-up runs.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| ncdu | 14.28 s (13.95 s–15.08 s) | 1.0× | 3.97 s + 48.38 s | 400 MiB | 3 |
| diskus | 16.68 s (15.27 s–17.32 s) | 1.2× | 8.48 s + 76.47 s | 32 MiB | 3 |
| dust | 18.89 s (18.18 s–19.36 s) | 1.3× | 8.38 s + 64.79 s | 2.89 GiB | 3 |
| dua | 19.64 s (18.46 s–23.62 s) | 1.4× | 11.66 s + 68.16 s | 25 MiB | 3 |
| dfdu | 20.06 s (19.58 s–20.42 s) | 1.4× | 6.73 s + 52.41 s | 534 MiB | 3 |
| gdu | 20.48 s (18.79 s–21.27 s) | 1.4× | 20.61 s + 74.38 s | 87 MiB | 3 |
| du | 44.97 s (40.25 s–45.45 s) | 3.1× | 2.26 s + 29.09 s | 29 MiB | 3 |

## Scan time, cold

Before each run the file system's caches are emptied, so every tool reads from disk: on Linux with `echo 3 > /proc/sys/vm/drop_caches` (`just bench-linux TREE --cold`). The Mac needs `sudo purge` before each run, which asks for your password, so its cold runs are for you to start in your own terminal: `just bench large --cold`.

### Linux, large fixture

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| ncdu | 1.45 s (1.33 s–1.82 s) | 1.0× | 488 ms + 4.02 s | 45 MiB | 10 |
| diskus | 1.46 s (1.06 s–1.70 s) | 1.0× | 909 ms + 9.91 s | 22 MiB | 10 |
| dfdu | 1.53 s (1.20 s–3.24 s) | 1.1× | 898 ms + 4.96 s | 113 MiB | 10 |
| dust | 1.70 s (1.38 s–3.34 s) | 1.2× | 991 ms + 6.70 s | 329 MiB | 10 |
| dua | 1.84 s (1.72 s–2.76 s) | 1.3× | 1.28 s + 5.76 s | 10 MiB | 10 |
| gdu | 1.85 s (1.60 s–2.13 s) | 1.3× | 1.93 s + 6.82 s | 48 MiB | 10 |
| du | 4.23 s (3.73 s–5.60 s) | 2.9× | 285 ms + 2.19 s | 24 MiB | 10 |

### Linux, 10m tree

Three runs each. A short low-priority compile on the Mac overlapped dfdu's first runs; its spread is no wider than the other tools'.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| ncdu | 15.08 s (12.00 s–17.05 s) | 1.0× | 4.39 s + 50.86 s | 400 MiB | 3 |
| dua | 16.78 s (16.69 s–21.97 s) | 1.1× | 11.41 s + 58.26 s | 25 MiB | 3 |
| gdu | 18.96 s (17.71 s–19.58 s) | 1.3× | 19.27 s + 76.57 s | 91 MiB | 3 |
| diskus | 19.04 s (17.24 s–33.06 s) | 1.3× | 8.81 s + 98.73 s | 31 MiB | 3 |
| dfdu | 21.14 s (20.19 s–22.35 s) | 1.4× | 8.35 s + 60.59 s | 787 MiB | 3 |
| dust | 26.41 s (21.99 s–28.73 s) | 1.8× | 10.46 s + 81.10 s | 2.91 GiB | 3 |
| du | 48.63 s (42.85 s–57.04 s) | 3.2× | 2.51 s + 31.96 s | 29 MiB | 3 |

## Peak memory while browsing

ncdu keeps the whole tree in memory to browse it, as tss does, so its peak while browsing is the reference for tss's memory targets (plan, section 1). `scripts/peak-mem.sh` opens it on the tree in a pseudo-terminal, waits for the scan to finish, quits, and reads the peak resident memory. Until its interface arrives in phase 5, tss runs as `tss -n`, which builds the whole tree as the interface will, in the same pseudo-terminal, showing its progress. Both tools are measured in the same run, three runs each; the median, with the range.

| Tool | Mac, large fixture | Linux, large fixture | Linux, 10m tree |
|---|---|---|---|
| ncdu | 49.1 MiB (49.1–49.3) | 48.1 MiB (48.0–48.3) | 261.2 MiB (236.9–266.7) |
| tss (phase 3) | 47.8 MiB (47.6–47.9), 0.97× ncdu | 45.5 MiB (45.1–47.0), 0.95× ncdu | 245.1 MiB (218.2–260.4), 0.94× ncdu |
| ncdu (phase 5) | 49.2 MiB (49.1–49.2) | | |
| tss -n (phase 5) | 54.8 MiB (53.4–55.1), 1.11× ncdu | | |
| tss's interface (phase 5) | 65.9 MiB (65.0–66.9), 1.34× ncdu | | |

From phase 5 `scripts/peak-mem.sh` measures tss's interface itself, quit once its log says the scan finished. **Neither phase 5 figure meets the 1.0× target.** The heap is not the cause: counted exactly (`just heap large`), it peaks at 47.9 MiB, as in phase 3, with the tree 41.2 MiB at the end. Resident memory outside the heap has grown from about 4 to 7 MiB since phase 3, and the interface adds about 11 MiB more. Neither is placed yet; finding them is phase 8's work, which must reach 0.6×. Folders of 131,072 files or more are now sorted on a thread of their own as they close (so a key is never held up while a vast folder closes), holding them twice for a moment; below that they are sorted in place, as in phase 3.

Phase 3's gate is at most 1.0× ncdu. What tss holds at its peak, on the Mac: the tree itself, 41.7 MiB, 46 bytes an entry; the names of the fixture's one very wide folder (83,333 files) twice for a moment, as the folder closes and its files are copied in sorted order; up to 25 batches of entries on their way to the engine (the queue holds 16, and each worker fills one); and 2.9 MiB of program and threads, measured on an empty folder. Two changes got it under ncdu's figure. The `tss` binary takes blocks of 64 KiB and more straight from the OS (`tss-os`'s `Pages`): macOS's allocator held on to freed blocks the tree couldn't reuse, 1.5 MiB at the peak. And the hard-link table keeps a file's first two folders inline, 0.8 MiB less on this fixture. mimalloc, tried instead, peaked at 53.3 MiB. The rest is phase 8's work (0.6×).

## The interface (phase 5)

Measured in demo mode (`tss --demo`), which runs the real scanner, scheduler and engine on a generated tree in memory, at 250×70 cells, from tss's own log: each key is timed from when it is read to the end of the frame that shows its effect.

| What | Target | Measured |
|---|---|---|
| Key to frame during a scan, a 10M-file folder closing (`--demo --entries 200000 --wide 10000000 --rate 1500000`) | under 16 ms at the 99th percentile | 7.7 ms median, 15.4 ms p99, 16.5 ms at most, over 115 keys |
| A frame built (layout and paint) during that scan | | 3.0 ms median, 7.7 ms p99 |
| First frame after launch, large fixture | under 50 ms | 5 to 13 ms (214 ms the first time a newly built binary runs, which macOS checks once) |
| CPU while idle, 10 s after a scan | 0% | none measurable (`ps` counts in 10 ms) |
| Bytes a frame, truecolor, a demo session of scanning, moving and zooming | | 129 KB median, 293 KB p99; at most 60 frames a second, while animating (`scripts/lib/frame_bytes.py`) |

Microbenchmarks (`cargo bench`, divan, median):

| Benchmark | Budget | Measured |
|---|---|---|
| Layout at 250×70, 1M-entry tree (`-p tss-tui --bench frame`) | 1 ms | 0.22 ms; a folder's first layout 0.20 ms, or 1.96 ms in Type colouring, which works out every closed folder's colour |
| Paint at 250×70 | 3 ms | 1.68 ms |
| A whole frame of the Tree tab | | 1.86 ms |
| Filter recompute, 10M files (`just bench-filter`) | | 9 ms by type, size and age; 29 ms excluding a folder pattern; 126 ms by three name patterns (phase 8: see Memory) |
| Message apply, one core (`just bench-engine`) | 3M entries a second | 7.1M entries a second, whole tree (phase 8, names packed: 5.2M) |

## Duplicates (phase 6)

`just bench-dupes-linux TREE` compares tss's finder (`tss --duplicates --format json`) with fclones 0.35.0 (`fclones group --min 1048576 --hidden --no-ignore`) in the Linux container (`scripts/bench-dupes.sh`): both look at every file of 1 MiB or more, and tss starts each run with an empty hash cache. The tools take turns, five rounds after a warm-up. Bytes read are counted afterwards with strace, one trace a thread, every read of a file under the tree; strace's count of tss's reading equals tss's own.

Two trees: the large fixture, whose planted duplicates are files of up to 2.5 GB (sparse, so reading them costs memory bandwidth, not the disk), and near-identical: eight pairs of 1 GiB files, each pair the same but for one byte in the middle, so prefix and suffix checks can't tell them apart.

| Tree | fclones | tss | Bytes read, fclones | Bytes read, tss |
|---|---|---|---|---|
| large fixture | 7.96 s (7.67–8.41), 13.3 s + 8.1 s CPU, 58 MiB | 10.02 s (8.76–10.96), 43.9 s + 18.2 s CPU, 321 MiB | 60.9 GB | 62.3 GB |
| near-identical | 1.33 s (1.22–1.35), 1.9 s + 0.8 s CPU | 1.54 s (1.36–1.97), 6.1 s + 1.5 s CPU | 17.2 GB | 8.9 GB |

**Reading:** on nearly identical large files tss reads half what fclones reads, as the gate asks: lockstep hashing stops where the files differ, while fclones hashes both whole once their prefixes and suffixes match.

**Time: not within 10% of fclones** (1.26× on the large fixture, 1.16× on near-identical). The difference is the hash. tss hashes with BLAKE3, which is cryptographic, so files crafted to collide are no risk and no second byte-by-byte pass is needed (plan, section 9.2); fclones' default, MetroHash, is several times cheaper and not cryptographic. Hashing the same way, tss is the faster by far:

| fclones' hash | fclones, large fixture | tss |
|---|---|---|
| MetroHash (its default) | 6.4 s (6.0–6.7), 10.9 s + 6.4 s CPU | 10.0 s |
| BLAKE3, as tss | 32.0 s (31.9–32.0), 62.1 s + 6.3 s CPU | 10.0 s |

What got tss from 15.0 s to 10.0 s on the large fixture, each measured: the Docker VM's virtual disk says it spins, which put the finder on one reader in on-disk order, so virtual disks (virtio, Xen, nbd, rbd, loop, zram) are no longer believed; a large block is hashed across a pool of background-priority threads; a size group's files are read together, a block each, in 16 MiB a reader; small files inside folders that may be copies go out in jobs of 512 rather than one; which stored copy of its data a file is (clone id, extents) is asked only of files found to be copies; and readers are one a core, up to eight, rather than four. Dropping each block from the page cache as it is read (drop-behind) costs nothing measurable.

## Saved scans and live updates (phase 7)

| What | Target | Measured |
|---|---|---|
| A cached 10M-entry scan reopened (`cargo run --release -p tss-snapshot --example reopen`): the 10m tree's shape, 8,494,296 entries, in memory | under 1 s | 0.36 s: 0.06 s to decompress 142 MB of zstd frames, 0.30 s to check every part of the tree and rebuild it. Reading the file from the page cache adds a few hundredths; the example keeps it in memory, as a 10M-entry snapshot is over 100 MB on disk |
| Writing that snapshot | | 0.35 s: 0.24 s to take the tree's sections, on the interface's thread; the rest, compressing, on others |
| A file written into the folder on screen shown, on the Mac (`tui` test `a_file_written_into_the_watched_folder…`) | under 1 s | 0.53 to 0.89 s, of which 0.5 s is the plan's gathering of changes before they are read |

Phase 8 changed both snapshot figures; see the next section.

## Memory (phase 8)

**Neither the 0.6× target nor phase 3's 1.0× is met.** Browsing the large fixture on the Mac, `scripts/peak-mem.sh` (three runs each, median and range):

| What | Mac, peak resident memory | vs ncdu | Linux container | vs ncdu |
|---|---|---|---|---|
| ncdu (2.9.2 on the Mac, 2.9.1 in the container) | 49.2 MiB (49.1–49.2) | | 47.7 MiB (47.4–48.1) | |
| tss, keeping no scan (`--no-cache`) | 61.1 MiB (59.5–62.4) | 1.24× | 54.7 MiB (50.2–56.1) | 1.15× |
| tss, a first look at a folder, saving its scan (`--refresh`) | 80.0 MiB (79.7–82.0) | 1.63× | 74.3 MiB (74.0–74.7) | 1.56× |
| tss, a later look: the saved scan shown while a fresh one runs (the default) | 86.7 MiB (85.6–87.1) | 1.76× | 84.2 MiB (82.8–84.3) | 1.77× |
| Before phase 8's work: a first look; a later one | 96.4 MiB; 101.0–101.9 | 1.96×; 2.06× | | |

Phase 5's 65.9 MiB was measured before scans were saved (phase 7), so it compares with `--no-cache`.

### After reopening by catching up (7 Dec, `PLAN_scan-cache-and-keys.md`)

A later look on macOS now opens the saved scan and reads only the folders FSEvents says changed since, so it holds no second tree. Linux and Windows keep no scan, so a look there is always a scan: the Linux row is what `--no-cache` measured above (54.7 MiB), not yet measured again. Mac, `just mem large`, three runs each, median and range:

| What | Mac, peak resident memory | vs ncdu |
|---|---|---|
| ncdu 2.9.2 | 49.1 MiB (49.1–49.1) | |
| tss, keeping no scan (`--no-cache`) | 62.3 MiB (60.7–62.5) | 1.27× |
| tss, a first look at a folder, saving its scan (`--refresh`) | 83.5 MiB (82.6–85.5) | 1.70× |
| tss, a later look: the saved scan caught up with what changed (the default) | 71.5 MiB (71.4–71.5) | 1.46× |

The later look fell 15.2 MiB, as no fresh tree is built behind the saved one. The first two rose 1.2 and 3.5 MiB since phase 8, from the audit fixes (`PLAN_audit-remediation.md`); which of them hasn't been measured.

Reopening the large fixture after five files were added in five folders (`just bench-reopen large`, three runs each): the snapshot loads in 0.03 s, and catching up, five folders read, ends 0.03 s after the interface opens. A full scan (`--refresh`) takes 2.3 to 3.0 s to its end. These 7 Dec figures came from a script kept in `target/`, lost with it; its harness also waited 2 s for an answer to the keyboard-protocol query, which a real terminal gives at once. Again on 8 Dec, with the script now `scripts/reopen-time.sh` and the query answered, timed from tss's first log line: the snapshot loaded at 0.043–0.045 s and catching up ended at 0.047–0.049 s; the fresh scan took 2.7 s.

What tss holds, measured (`just heap large` for the tree; `vmmap` and `ps` sampled every 10 ms for the rest):

| Part | Size | Note |
|---|---|---|
| The tree | 29.4 MiB, 32 bytes an entry | was 41.2 MiB: file names 18.8 → 6.9 MiB, packed |
| Blocks of names decompressed for reading | up to 4 MiB | the cache packed names are read through |
| The program, with nothing scanned | 10.8 MiB | 9.8 MiB without watching for changes; ncdu's is about 1 MiB |
| Freed by the scan, kept by the allocator | 4 to 6 MiB | `vmmap`: the small-block zone holds about 9 MiB, 4 MiB of it in use; `malloc_zone_pressure_relief` gives none of it back, as it is scattered, not whole pages |
| With a saved scan: the saved tree, beside the fresh scan's | one more tree, until the fresh one takes its place | the cost of opening at once (plan, section 10.2) |
| Saving a scan: the tree's sections | 24 MiB, briefly, as the scan ends | records copied, names copied packed; compressed and written on another thread |

What phase 8 changed, each measured:

- **File names are packed** (plan, section 5.4): each full 64 KiB block compressed with zstd at level 3, 35% of its size on the large fixture. Read through a cache of 64 decompressed blocks, and a note of each thread's last block, so a walk folder after folder takes no lock. Applying messages costs 53 ns more an entry: 5.2M entries a second (`just bench-engine`), against 7.3M without. A whole scan is no slower (2.25 s against 2.35 s on the large fixture, ten runs each). Key to frame during a 10M-file scan: 7.1 ms median, 14.2 ms p99, 18.8 ms at most, over 128 keys.
- **Snapshots hold names as the tree packs them**, and the file arena as it is, so saving copies and loading checks, and neither compresses a name. The 10M-entry snapshot (`cargo run --release -p tss-snapshot --example reopen`): written in 0.42 s, 0.13 s of it on the interface's thread (was 0.24 s); reopened in 0.24 s (was 0.36 s).
- **A snapshot is written a frame at a time**, each as it is compressed, and read back straight into its place: saving held 3.2 times the sections' bytes, now the sections and one frame; loading held the file, every frame, and the sections twice (`tss-snapshot`'s `memory` test).
- **Spare batches are freed when the scan ends**: the scan's pool kept up to 64 of them, 4 MiB.
- **Walks that need no names read none** (`Tree::stats_at`): totals, checking a snapshot, and filters by size and age. Filter recompute, 10M files (`just bench-filter`): 19 ms by type, size and age; 16 ms excluding a folder pattern; 139 ms by three name patterns; 141 ms by path patterns.

**The memory limit keeps totals exact** (`just sim`): three seeds in ten scan within a limit of 5 to 25 bytes an entry, far under what the tree takes. Of 5,000 seeds, 1,179 folded folders as they went, and after every engine slice every folder left in the tree had exactly the totals the simulator's own account gives.

Two experiments the plan asked for were not adopted:

- **12-byte file records**, keeping the allocated size only where it differs from the length rounded up to the block. Only 13.6% of the large fixture's 883,175 files are so rounded (its files are mostly holes), so it would save under 0.5 MiB here. On trees of ordinary files, nearly all, it would save 4 bytes a file: 3.4 MiB on a tree this size, 6% of the peak. Every sparse, compressed or cloned file would then keep its size in a side table that must follow its record through every sort, compaction and folder read again. Left for when the bigger costs above are gone.
- **The memory target itself.** What would reach 1.0× next, largest first: a fresh scan refreshing the saved tree in place, rather than building a second; saving without copying, the saver sharing the tree's chunks of records copy-on-write; the scan's short-lived buffers in an arena of their own, so the allocator isn't left holding them.

## The interface on a busy tree (`PLAN_responsive-interface.md`)

`just bench-busy` (`crates/tss-tui/benches/busy.rs`), release build, this Mac: the real loop, engine, rescans and Duplicates readers on a generated tree of 8,494,374 entries in memory, after its scan, at 250×70, the frames drawn into a buffer. Five folders change a second, a file in each grown, and a key is pressed every 50 ms on the ncdu and Duplicates tabs, for 30 s. It runs twice: with the Duplicates search at the top finished before, and with it reading all through.

### Baseline, 8 Dec, before any fix

| What | Target | Search finished | Search reading |
|---|---|---|---|
| Key to frame, p50 | | 34.8 ms | 1.2 ms |
| Key to frame, p99 | 16 ms | 950 ms | 573 ms |
| Key to frame, at most | | 1,808 ms | 2,760 ms |
| Frames a second | | 11.0 | 13.1 |
| The interface thread busy | | 84% | 45% |

Where the time went, the jobs of most time in all:

| Job | Search finished: p50, p99, max, total | Search reading: p50, p99, max, total |
|---|---|---|
| `watch tick`: reading changed folders, and the whole tree's hard links after each | 0, 475, 1,404, 12,952 ms | 0, 401, 1,006, 11,204 ms |
| `frame: tab bar`: the whole Duplicates list built for its figure | 17.9, 35.8, 61.7, 6,398 ms | 0.4, 3.3, 6.6, 228 ms |
| `frame: duplicates`: the list built again to draw it | 17.4, 35.8, 40.0, 2,326 ms | 0.7, 3.0, 3.9, 131 ms |
| `input`: each key builds the list a third time | 0, 36.9, 46.1, 3,397 ms | 0, 2.0, 3.9, 86 ms |
| `tick`: the search grouping sizes and matching folders | 0, 0, 0, 0 ms | 0, 0.03, 1,806, 1,814 ms |

The search at the top took 120 s to finish before the first run. The raw figures are in `target/bench-busy-baseline.log`.

### After the plan, 8 Dec, the Smart tab's rules on

The same benchmark, now pressing keys on the ncdu, Smart and Duplicates tabs, with the cleanup rules matching the whole generated tree again on a worker as it changes (`Places` home: the tree's root).

| What | Target | Search finished | Search reading |
|---|---|---|---|
| Key to frame, p50 | | 0.4 ms | 0.4 ms |
| Key to frame, p99 | 16 ms | 4.0 ms | 1.2 ms |
| Key to frame, at most | | 63.3 ms | 5.6 ms |
| Frames a second | | 21.6 | 31.0 |
| The interface thread busy | | 2% | 2% |

- **The worst key, 63 ms,** waited on `tick: duplicates` (46.5 ms at most): taking a list built on a worker into the tab, which still walks every group of the list once (O(groups)). It happened once in 564 keys.
- **The Smart tab on the interface thread:** `tick: smart` at most 5.6 ms (p99 0.02 ms), `frame: smart` at most 0.7 ms.
- **The matcher on its worker:** 511 matches in 1.0–1.2 s a run on the 8.5M entries, so, paced at a tenth of the time, it runs again at most every 10–12 s while the tree changes.
- **The search at the top** took 65 s before the first run, against 120 s.
- **Peak memory** of the whole benchmark: 1.95 GiB (`scripts/lib/peak_rss.py`), which holds the generated tree it scans from as well as tss's. There is no figure from before to compare it with.

### The Smart tab's cost to a scan (8 Dec)

The matcher runs on a worker in the interface, so a scan without the interface (`tss -s`, `just bench`) is untouched. In the interface, the large fixture scanned to its end, the Smart tab's matching on (the default) and off (`--show-only ncdu`), alternating, seven pairs, from the log's `the scan finished`: 2.74 s (2.39–3.04 s) on and 2.72 s (2.51–2.82 s) off, a median 0.7% apart, within the noise; the target was within 5%.

### Scan threads on macOS (8 Dec, section 7.1)

Performance cores plus two, at most eight: six on this Mac, against eight before.

| Fixture | 8 threads | 6 threads |
|---|---|---|
| large | 2.29–2.31 s | 2.45–2.61 s, 7–13% slower, with 25% less CPU |
| small | 87 ms | 78 ms, with 23% less CPU |

**The large fixture misses the plan's bar of about 6%.** Six was kept, as the plan decided. `/opt/homebrew` and the 350k-entry tree weren't measured: disk tools run only inside `fixtures/`.

### The duplicate finder (8 Dec, section 6)

| What | Target | Before | Now |
|---|---|---|---|
| `tss --duplicates` on the large fixture, a fresh hash cache each run (5 runs) | ≤ 10.8 s | 26.5 s | 10.39 s (10.31–11.44 s) |
| The Duplicates tab's search on the large fixture, at utility, from its log line (5 runs) | ≤ 15.6 s | about 26.5 s | 9.51 s (9.22–9.74 s) |
| Two 3 GiB files (`fixtures/bigpair`), 9 runs | ≥ 6 GB/s | about 3.3 GB/s | 5.70 GB/s (median 1.13 s) |
| A second run of 200 same-size files | reads no more than the first | 1,510 MB against 180 MB | a test (`tss-duplicates`) |
| A family of clones | read once | read each | a test (macOS) |

**Two 3 GiB files miss 6 GB/s by 5%.** On the large fixture each run reads 57.7 GB, since its files are mostly holes, read as zeros. The tab's search is timed from its folder's scan ending to its own end (`the duplicates search finished`, a log line added for this); `--duplicates` includes its scan, about 2.7 s.

### 32 readers (9 Dec)

A search of `/` on 9 Dec read about 300 MB/s through many small files with its CPU 40% busy: waiting on the disk with too few reads in flight. Readers went from one a core, up to eight, to 32 on an SSD. Size groups are still hashed one a core at most, in the hashing pool, and small files are read on the readers' own threads, 32 at once. `tss --duplicates` on the large fixture, a fresh hash cache each run, 5 runs each, this Mac, one session:

| Build | Time (mean) | Peak memory |
|---|---|---|
| 8 readers (the new code, readers set back) | 11.06 s (10.43–12.73 s) | 132 MiB |
| 32 readers, a hashing pool of one thread a reader | 13.24 s (12.89–13.59 s) | 237 MiB |
| 32 readers, the pool one thread a core | 9.50 s (9.38–9.60 s) | 221 MiB |
| The same, big read buffers given back between jobs (kept) | 10.11 s (9.88–10.23 s) | 164 MiB |

The fixture's files are mostly holes, so this measures hashing, where more readers help least; what they do for small files on a real disk shows in the log of the next run of `/` (`duplicates: reading`, every 5 s). The 32 readers hold about 30 MiB more at the peak than 8 did. Target ≤ 10.8 s: met.

### Peak memory, large fixture (8 Dec)

`scripts/peak-mem.sh fixtures/large --label large-responsive`, three runs each, median; the Smart tab's rules on.

| What | Peak resident memory | vs ncdu | 7 Dec |
|---|---|---|---|
| ncdu 2.9.2 | 45.2 MiB | | 49.1 MiB |
| tss, keeping no scan (`--no-cache`) | 62.3 MiB | 1.38× | 62.3 MiB |
| tss, a first look, saving its scan (`--refresh`) | 74.5 MiB | 1.65× | 83.5 MiB |
| tss, a later look, caught up (the default) | 68.8 MiB | 1.52× | 71.5 MiB |

Saving fell 9.0 MiB: the saver works from a clone sharing the tree's chunks rather than a copy (section 3.4). ncdu measured 3.9 MiB less than on 7 Dec, so the ratios read worse though tss's own figures held or fell.

### Linux (8 Dec, in the container)

`just bench-linux large --only tss,tss-tree --runs 5`: `tss-tree` is `tss -n -d 0`, the tree kept whole as the interface keeps it, a row `scripts/bench.sh` gained for this.

| Tool | Wall time, median (range) | CPU, user + system | Peak memory |
|---|---|---|---|
| tss (`-s`) | 146 ms (137–149 ms) | 330 ms + 854 ms | 17 MiB |
| tss-tree | 194 ms (189–195 ms) | 491 ms + 878 ms | 55 MiB |

Keeping the tree took 285–386 ms before section 3.10, so it is about 40% faster, where the target was about a quarter.

`just bench-linux 10m-wide --only tss,tss-tree --runs 5`: `tss -s` 33.79 s (20.87–35.74 s), against 25.96 s and 26.70 s in phases 4 and 8; `tss-tree` 39.17 s (36.49–65.64 s) and 784 MiB, its first measure. Then tss from before this plan (`5ae568f`) and tss now, `-s`, alternating, five rounds in one container (`/tmp/tss-ab/ab-linux.sh`):

| tss | Wall time, median (range) | User, median | System, median |
|---|---|---|---|
| before | 28.45 s (25.00–35.34 s) | 1.96 s | 60.33 s |
| now | 33.36 s (26.05–36.73 s) | 2.17 s | 63.45 s (one run 121.8 s) |

**Not settled.** The medians are 17% apart, but the ranges all but coincide and the kernel's time dominates and swings, one run of tss now taking twice the system time of any other. The code on this path didn't change: the Linux backend, the workers and the engine's totals-only path are as they were but for the crates' new names. The disk is an ext4 image in a file on the Mac's disk, under Docker's VM; a bare-metal Linux run would settle it (section 7.2).

`just bench-dupes-linux large`, five rounds: fclones 8.03 s (7.47–10.57 s), 14.2 s + 9.2 s CPU, 58 MiB; tss 16.78 s (16.09–16.95 s), 53.5 s + 31.8 s CPU, 132 MiB; bytes read as before, 60.9 GB and 62.3 GB. Against phase 6's 10.02 s that looks 67% slower, but the container drifts from day to day: tss from before this plan and tss now, alternating in one container, four rounds each (`/tmp/tss-ab/ab-dupes.sh`):

| tss | Wall time (range) | Peak memory |
|---|---|---|
| before this plan (`5ae568f`) | 13.37–14.83 s | 321–327 MiB |
| now | 15.07–17.42 s | 135–138 MiB |
| now, largest block 16 MiB as before 6.3, against 4 MiB, in a later session | 11.04–12.02 s, against 11.92–12.78 s | 303–333 MiB, against 137 MiB |

**About 12% slower than before this plan on Linux, in a VM,** with 58% less memory; the smaller largest block (6.3) is about 5 points of it, kept for less than half the memory, and on the Mac and the two 3 GiB files it reads as fast as 16 MiB did. The same tree takes 11 to 17 s from one session to the next, so a bare-metal Linux run should check both figures (section 7.2).

## dua and fclones, read and timed again (10 Dec)

Their source, at the versions above, was read to see what they do differently (dua 2.45.1, fclones 0.35.0).

### Scanning: level with dua at the same thread count

dua scans the Mac as tss does: `getattrlistbulk` per folder, folders shared out through a work-stealing queue, 8 threads. The large fixture, ten interleaved rounds, each tool once a round (`hyperfine -N`):

| Tool | Wall time, median (range) | CPU, user + system |
|---|---|---|
| dua | 2.21 s (2.00–2.56 s) | 0.57 s + 8.86 s |
| tss (6 threads, its default here) | 2.36 s (2.04–2.94 s) | 0.33 s + 7.20 s |
| tss -j 8 | 2.23 s (2.03–2.58 s) | 0.34 s + 8.74 s |

The 7% between dua and tss is the thread count (7.1): 19% less kernel time for it.

**dua's one extra, not taken.** When a folder's first two bulk reads each spend more than half their time waiting, dua lists the rest by name alone and hands out the size lookups to every thread. On APFS that can't help: listing an uncached folder by name alone took as long as listing it whole. Uncached, from an APFS disk image detached and attached again before each run, a folder of 200,000 files took 4.5–5.6 s by name alone (`ls -f`), 5.0–6.8 s with tss, 4.3–5.2 s with dua, and 4.1–5.3 s with dua on one thread, where it never switches; the same folder cached took tss 0.34 s. The folder's own records are read one after another however little is asked of each entry. The image does serve reads in parallel: its tree of 2,000 folders took tss 1.7 s on one thread and 1.0 s on six. dua and tss were level on every uncached tree.

### Duplicates on real bytes: `fixtures/copies`

The large fixture's duplicate files are mostly holes, read back as zeros from memory, so it times hashing alone. `cargo xtask copies` writes 7.77 GB of generated bytes instead, every copy written again, not cloned, in 1,044 files: 12 pairs of 64 MiB; 12 more files of 64 MiB, all different; 2 pairs of 512 MiB differing in one byte in the middle; 2 pairs of 256 MiB differing in their last byte; 400 files of 1–3 MiB and a copy of their folder; and 200 files the size of one of those, with other bytes. Both tools find the same copies: the 12 pairs and the 400 files, 1.66 GB.

`just bench-dupes copies`, warm, the page cache holding the whole tree, five rounds, tss with an empty hash cache each run:

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| fclones | 196 ms (176 ms–250 ms) | 1.0× | 412 ms + 757 ms | 21 MiB | 5 |
| tss | 571 ms (546 ms–867 ms) | 2.9× | 2.64 s + 1.12 s | 103 MiB | 5 |

- **Bytes read:** tss 4.42 GB, by its own count. fclones reads about 5.4 GB, worked out from the stages its log reports: the files left after its prefix and suffix checks, read whole. tss reads less because it stops halfway through the pairs that differ in the middle.
- **The time is the hash.** From memory, reading is nearly free, and BLAKE3 takes 2.64 s of CPU against MetroHash's 0.41 s: about 1.7 GB/s a core on this Mac, against about 13. That is a larger gap than the large fixture's 1.26× in the Linux container, where reading holes added kernel time to both tools (8 and 18 s), so the hash was a smaller share of each.
- **Cold:** `just bench-dupes copies --cold` empties the page cache before every run with `sudo purge`, so it asks for your password. From the disk, the SSD sets the pace for both tools, and tss reads a fifth less; not yet measured.

**The end of each file, as fclones checks it.** Before this, tss read the pairs differing in their last byte whole, 1.07 GB, which fclones' 4 KiB suffix check tells apart: tss read 5.49 GB of the tree. Now each file's last 4 KiB is read after its first block and the group splits by it (plan, section 9.2), and tss reads 4.42 GB.

**A benchmark bug fixed.** hyperfine 2.0 runs commands without a shell unless asked. `bench-dupes.sh`'s fresh cache folder for each run, and both scripts' `--cold`, which runs `sync && sudo purge`, need one: without it every tss run shared one cache, and `--cold` never emptied the page cache. Both now ask for bash. No figure above came from the broken runs; the Mac's cold scans hadn't been run.

## Deleting and replacing (11 Dec, `PLAN_marks-delete-progress.md`)

On 10 Dec, moving 232 items (140 GB, about 2.3 million entries) to the Trash took 4 min 12 s, and cloning 18,421 small files took 4 min 18 s, about 14 ms each. Measured since, on this Mac:

| What | Before | Now |
|---|---|---|
| A journal record, written and waited for (`sync_all`, which is `F_FULLFSYNC` on macOS) | 3.6 ms, twice an item | once a batch of 64; the record of an item done isn't waited for (a plain write: 0.03 ms) |
| Moving an item to the Trash | about 1.1 s (Finder, asked through `osascript`, from the 10 Dec log) | 0.3–0.6 ms (`NSFileManager`), after a first call of 5.2 s |
| Replacing 2,000 small files with clones (`cargo test --release -p tss-duplicates replacing_speed -- --ignored`) | 4.48 ms a pair, one at a time on one thread | 0.274 ms a pair, eight threads, each writing 64 intents at once |

The "before" for replacing already has the record of an item done unwaited-for; the code before also waited for that, another 3.6 ms a pair. The Trash's first call took 5.2 s in the shell these were measured from, which can't ask Finder anything (macOS refused it Apple events), so it may be this environment's; the log of a run in a terminal will say. `cargo test -p tss-delete trash_speed -- --ignored` measures it, putting five small folders in your Trash.

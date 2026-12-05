# Benchmarks

How long disk tools take to scan the same trees, and how much memory they use (plan, section 12.8). Until phase 9 everything here is measured locally, on the Mac below and in a Linux container on it. Phase 9 adds runs in GitHub Actions.

Every tree comes from `tss-sim`'s generator, so the same commands make the same trees:

| Tree | Made with | Entries |
|---|---|---|
| large | `cargo xtask fixture --size large` (seed 1) | 951,319 on macOS; Linux plants one more name |
| 10m | `just bench-linux 10m`, in a loop-mounted ext4 image | 8,494,373: the generator, asked for 10 million, makes fewer at this size |
| 10m-wide | `just bench-linux 10m-wide`: one folder of 9,999,999 files | 9,999,999 |

Fixture files are written as a short header and a hole, and benchmark trees as holes only, so a tree claiming hundreds of gigabytes takes a few: tools that count allocated bytes report small totals, which doesn't change how much work a scan does.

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

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dua | 2.18 s (2.00 s–2.40 s) | 1.0× | 567 ms + 8.51 s | 15 MiB | 10 |
| dfdu | 2.96 s (2.74 s–3.22 s) | 1.4× | 719 ms + 5.58 s | 117 MiB | 10 |
| diskus | 3.17 s (3.11 s–3.23 s) | 1.4× | 1.08 s + 23.92 s | 33 MiB | 10 |
| ncdu | 3.45 s (3.25 s–3.60 s) | 1.6× | 425 ms + 16.55 s | 48 MiB | 10 |
| dust | 3.95 s (3.57 s–4.16 s) | 1.8× | 1.32 s + 19.60 s | 428 MiB | 10 |
| gdu | 4.53 s (4.15 s–5.14 s) | 2.1× | 2.09 s + 21.67 s | 52 MiB | 10 |
| du | 8.90 s (8.82 s–8.94 s) | 4.1× | 103 ms + 3.00 s | 28 MiB | 10 |

Almost all of every tool's time goes to the kernel.

### Linux, large fixture (951,320 entries, ext4)

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| ncdu | 239 ms (209 ms–259 ms) | 1.0× | 355 ms + 884 ms | 46 MiB | 10 |
| dfdu | 269 ms (253 ms–352 ms) | 1.1× | 602 ms + 1.14 s | 179 MiB | 10 |
| gdu | 631 ms (585 ms–1.21 s) | 2.6× | 1.10 s + 3.23 s | 67 MiB | 10 |
| diskus | 707 ms (487 ms–2.60 s) | 3.0× | 572 ms + 6.46 s | 24 MiB | 10 |
| du | 785 ms (735 ms–837 ms) | 3.3× | 189 ms + 599 ms | 24 MiB | 10 |
| dust | 968 ms (642 ms–1.91 s) | 4.0× | 826 ms + 6.58 s | 325 MiB | 10 |
| dua | 1.12 s (948 ms–1.19 s) | 4.7× | 1.19 s + 2.75 s | 11 MiB | 10 |

### Linux, 10m tree (8,494,373 entries, ext4)

Three runs each, after two warm-up runs.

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

ncdu keeps the whole tree in memory to browse it, as tss does, so its peak while browsing is the reference for tss's memory targets (plan, section 1). `scripts/peak-mem.sh` opens it on the tree in a pseudo-terminal, waits for the scan to finish, quits, and reads the peak resident memory. Three runs each; the median, with the range.

| Tool | Mac, large fixture | Linux, large fixture |
|---|---|---|
| ncdu | 49.1 MiB (49.0–49.2) | 48.7 MiB (46.4–49.2) |

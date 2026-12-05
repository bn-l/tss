# Benchmarks

How long disk tools take to scan the same trees, and how much memory they use (plan, section 12.8). Until phase 9 everything here is measured locally, on the Mac below and in a Linux container on it. Phase 9 adds runs in GitHub Actions that anyone can repeat.

Every tree comes from `tss-sim`'s generator, so the same commands make the same trees:

| Tree | Made with | Entries |
|---|---|---|
| large | `cargo xtask fixture --size large` (seed 1) | 951,319 on macOS; Linux plants one more name |
| 10m | `just bench-linux 10m`, in a loop-mounted ext4 image | about 10 million |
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

Almost all of every tool's time goes to the kernel. Cold runs on the Mac need `sudo purge` before each run: `just bench large --cold`, run in your own terminal, since it asks for your password.

# Benchmarks

These benchmarks compare scan time and peak memory on the same directory trees (plan section 12.8). The first two sets ran on macOS, Linux and Windows in GitHub Actions. The local tests ran on a Mac and in a Linux container on the same machine.

You can recreate the test trees with `tss-fakefs` using the commands below.

| Tree | Made with | Entries |
|---|---|---|
| big | `cargo xtask gen --entries 12000000 --name big` (the generator falls short of the requested 12 million) | 10,200,996 on Linux |
| large | `cargo xtask fixture --size large` (seed 1) | 951,319 on macOS, plus one extra entry on Linux |
| 10m | `just bench-linux 10m` in a loop-mounted ext4 image | 8,494,373 (the generator falls short of the requested 10 million) |
| 10m-wide | `just bench-linux 10m-wide` creates one folder with 9,999,999 files | 9,999,999 |

The files are sparse. Each fixture file starts with a short header followed by a hole. Files in the benchmark trees consist entirely of holes. A few gigabytes of disk space can therefore hold hundreds of gigabytes of apparent data. Tools that count allocated bytes report smaller totals, but they still visit the same entries.

## GitHub Actions, ten million entries (13 Dec)

The Benchmarks workflow (`.github/workflows/bench.yml`) wrote the big tree on each runner and scanned it. The tree is laid out like a large home folder: projects with their build output, `Library` with caches and app data, media, downloads and dot folders. Most folders hold 20 entries or fewer and one holds 100,000. tss counted 10,200,996 entries in 538,984 folders on Linux.

These results come from [run 49107763139](https://github.com/bn-l/tss/actions/runs/49107763139), except Windows’s, which come from [run 49187297629](https://github.com/bn-l/tss/actions/runs/49187297629) with the same scanner. The runners were `ubuntu-latest` (4 cores, 16 GB, ext4), `macos-latest` (3 cores, 7 GB, APFS) and `windows-latest` (4 cores, 16 GB, NTFS), all on virtual disks.

- **First scan (cold):** the file cache was emptied before every run: `drop_caches` on Linux, `sudo purge` on macOS, and RAMMap on Windows, which empties every working set, the modified pages and the standby list.
- **Scanning again (warm):** each timed run came straight after an untimed run of the same tool. Before 13 Dec, two warm-up runs came only before the first round. At this size, the other tools’ scans pushed a tool’s own scan out of the cache, so later rounds started partly cold: tss took 6.0 s in the first round on Windows and 33–38 s in the rest.
- Each round started one tool further on, so no tool always ran first. On Windows, tss had run 18 s slower than tss-tree from a cold cache when it always ran first, right after du.
- In the first run, Windows finished four of its five warm rounds before the job reached GitHub’s six-hour limit. The workflow now runs at most three there.
- The second Windows run was the first to measure memory there. hyperfine reports none on Windows, so after the timed rounds each tool ran once more under `cargo xtask peak-memory`, which reads the peak working set Windows keeps for a finished process. Its runner was faster than the first run’s: tss’s first scan took 72.6 s against 148 s, and the tools ranked about the same.
- The Linux and macOS runners can’t cache ten million entries, so scanning again takes about as long as the first scan there.

On Linux, diskus, ncdu and tss finish a cold scan within 10% of each other. All three make the same reads, and which leads depends on the runner’s virtual disk: see [Why diskus leads some first scans on Linux](#why-diskus-leads-some-first-scans-on-linux-14-dec). Two of eight Linux runners have an Azure disk that reports itself as spinning, on a bus tss didn’t recognise as virtual. tss used one thread there and took 174 s instead of 34 s. It now uses every thread on any disk and recognises that disk as virtual.

tss’s threads were chosen on these runners. On the large fixture, macOS on 3 cores was fastest with 16 threads: 4.34 s warm and 6.10 s cold, against 8.38 s and 10.21 s with 3. Linux on 4 cores was fastest with 8 to 16, and on ten million entries 16 beat 8 by 3–6%. tss now uses 16 threads on macOS and three a core elsewhere, from 4 to 48.

### Linux, first scan

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| diskus | 30.73 s (30.70 s–30.80 s) | 1.0× | 8.34 s + 78.31 s | 30 MiB | 3 |
| ncdu | 32.57 s (32.25 s–41.09 s) | 1.1× | 4.48 s + 68.90 s | 480 MiB | 3 |
| tss-tree | 33.24 s (32.83 s–42.66 s) | 1.1× | 9.60 s + 72.70 s | 339 MiB | 3 |
| tss | 33.61 s (32.99 s–40.53 s) | 1.1× | 5.02 s + 72.32 s | 22 MiB | 3 |
| gdu | 39.68 s (39.03 s–39.95 s) | 1.3× | 27.48 s + 77.86 s | 103 MiB | 3 |
| dust | 49.83 s (49.45 s–53.13 s) | 1.6× | 17.08 s + 73.86 s | 3.66 GiB | 3 |
| dfdu | 52.48 s (51.85 s–53.33 s) | 1.7× | 22.36 s + 83.01 s | 910 MiB | 3 |
| dua | 53.50 s (52.66 s–53.85 s) | 1.7× | 34.46 s + 87.24 s | 40 MiB | 3 |
| du | 151.20 s (145.24 s–153.45 s) | 4.9× | 11.60 s + 51.04 s | 805 MiB | 3 |

### Linux, scanning again

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss | 29.76 s (27.55 s–31.77 s) | 1.0× | 4.37 s + 79.77 s | 23 MiB | 5 |
| tss-tree | 33.15 s (30.53 s–34.50 s) | 1.1× | 8.43 s + 80.67 s | 256 MiB | 5 |
| ncdu | 33.98 s (27.08 s–39.84 s) | 1.1× | 4.34 s + 74.51 s | 480 MiB | 5 |
| diskus | 34.58 s (31.14 s–43.84 s) | 1.2× | 7.13 s + 87.88 s | 30 MiB | 5 |
| gdu | 40.64 s (38.89 s–46.41 s) | 1.4× | 28.72 s + 88.27 s | 112 MiB | 5 |
| dfdu | 46.84 s (44.62 s–48.16 s) | 1.6× | 25.46 s + 101.66 s | 909 MiB | 5 |
| dust | 47.72 s (43.09 s–73.70 s) | 1.6× | 18.34 s + 87.95 s | 3.65 GiB | 5 |
| dua | 49.44 s (47.47 s–51.13 s) | 1.7× | 33.33 s + 100.71 s | 40 MiB | 5 |
| du | 98.40 s (92.00 s–103.05 s) | 3.3× | 11.49 s + 64.72 s | 804 MiB | 5 |

### macOS, first scan

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss | 53.99 s (43.56 s–61.65 s) | 1.0× | 5.44 s + 113.73 s | 29 MiB | 3 |
| tss-tree | 58.34 s (56.07 s–68.04 s) | 1.1× | 11.14 s + 128.86 s | 373 MiB | 3 |
| dua | 70.12 s (54.86 s–74.96 s) | 1.3× | 9.54 s + 140.86 s | 51 MiB | 3 |
| dfdu | 100.60 s (85.46 s–120.88 s) | 1.9× | 15.14 s + 106.90 s | 946 MiB | 3 |
| ncdu | 106.33 s (85.35 s–116.30 s) | 2.0× | 8.58 s + 210.52 s | 484 MiB | 3 |
| diskus | 109.26 s (78.15 s–121.66 s) | 2.0× | 13.45 s + 214.62 s | 34 MiB | 3 |
| gdu | 146.35 s (116.32 s–150.46 s) | 2.7× | 38.96 s + 224.34 s | 94 MiB | 3 |
| du | 215.18 s (185.68 s–218.76 s) | 4.0× | 2.87 s + 83.39 s | 38 MiB | 3 |
| dust | 220.82 s (217.08 s–235.45 s) | 4.1× | 145.05 s + 211.60 s | 3.69 GiB | 3 |

### macOS, scanning again

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss | 55.25 s (51.06 s–57.83 s) | 1.0× | 5.99 s + 129.16 s | 28 MiB | 5 |
| tss-tree | 65.59 s (52.88 s–67.91 s) | 1.2× | 12.57 s + 144.41 s | 372 MiB | 5 |
| dua | 68.41 s (59.95 s–71.38 s) | 1.2× | 9.91 s + 149.15 s | 51 MiB | 5 |
| dfdu | 104.55 s (100.50 s–118.24 s) | 1.9× | 15.93 s + 114.59 s | 946 MiB | 5 |
| diskus | 110.41 s (101.03 s–116.80 s) | 2.0× | 14.39 s + 223.83 s | 36 MiB | 5 |
| ncdu | 114.09 s (92.99 s–130.90 s) | 2.1× | 9.22 s + 224.43 s | 484 MiB | 5 |
| gdu | 151.44 s (149.21 s–160.61 s) | 2.7× | 40.13 s + 237.24 s | 95 MiB | 5 |
| du | 207.16 s (179.63 s–219.34 s) | 3.7× | 2.88 s + 80.50 s | 38 MiB | 5 |
| dust | 230.47 s (221.06 s–273.63 s) | 4.2× | 150.80 s + 237.46 s | 3.53 GiB | 5 |

### Windows, first scan

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss-tree | 72.06 s (69.77 s–78.17 s) | 1.0× | 8.73 s + 24.48 s | 294 MiB | 3 |
| tss | 72.63 s (68.98 s–78.71 s) | 1.0× | 5.98 s + 24.23 s | 23 MiB | 3 |
| gdu | 73.39 s (72.25 s–75.08 s) | 1.0× | 8.86 s + 30.00 s | 57 MiB | 3 |
| dua | 75.59 s (73.82 s–76.68 s) | 1.0× | 12.97 s + 27.75 s | 610 MiB | 3 |
| dfdu | 231.17 s (229.75 s–234.96 s) | 3.2× | 12.53 s + 91.89 s | 919 MiB | 3 |
| diskus | 232.12 s (177.37 s–237.35 s) | 3.2× | 67.64 s + 273.80 s | 28 MiB | 3 |
| dust | 250.00 s (243.80 s–256.09 s) | 3.5× | 32.66 s + 210.59 s | 3.06 GiB | 3 |
| du | 536.07 s (533.78 s–540.49 s) | 7.4× | 35.05 s + 269.34 s | 38 MiB | 3 |

### Windows, scanning again

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| tss | 6.09 s (5.56 s–6.14 s) | 1.0× | 4.02 s + 15.39 s | 22 MiB | 3 |
| tss-tree | 7.28 s (6.87 s–7.44 s) | 1.2× | 6.91 s + 15.02 s | 294 MiB | 3 |
| gdu | 8.76 s (8.15 s–8.85 s) | 1.4× | 8.30 s + 21.09 s | 52 MiB | 3 |
| dua | 22.74 s (10.46 s–25.01 s) | 3.7× | 15.05 s + 27.16 s | 610 MiB | 3 |
| dfdu | 190.20 s (29.43 s–198.20 s) | 31.2× | 12.88 s + 90.98 s | 925 MiB | 3 |
| diskus | 190.90 s (79.26 s–197.77 s) | 31.3× | 60.58 s + 273.53 s | 27 MiB | 3 |
| dust | 243.53 s (101.18 s–249.05 s) | 40.0× | 33.59 s + 219.12 s | 3.05 GiB | 3 |
| du | 539.21 s (525.84 s–541.09 s) | 88.5× | 34.67 s + 272.30 s | 38 MiB | 3 |

tss, tss-tree and gdu were as fast in every round. dfdu, diskus, dust and dua were fastest in the first round, at 29 s, 79 s, 101 s and 10.5 s. In the other two rounds, dfdu, diskus and dust were about as slow as a first scan, and dua took 23–25 s. du was as slow as a first scan in every round.

### Why diskus leads some first scans on Linux (14 Dec)

Three probe runs on GitHub’s Linux runners timed cold scans of the big tree and counted the disk’s own reads from `/sys/block/DEV/stat` ([49176121120](https://github.com/bn-l/tss/actions/runs/49176121120), [49179262721](https://github.com/bn-l/tss/actions/runs/49179262721) and [49183790295](https://github.com/bn-l/tss/actions/runs/49183790295)).

- tss, diskus and ncdu made the same reads: about 605,000 reads of 8 KB, 4.7 GB in all. The disk was busy for about 21 s of a 38 s scan. The kernel used about three of the four cores loading the files’ records.
- `ubuntu-latest` ran on three kinds of machine: Azure with a SCSI virtual disk, Azure with an NVMe virtual disk, and Amazon EC2 with local NVMe storage. The gap depended on the machine, not the tools.
- More threads didn’t close it. With 24 or 32 threads, tss was 2–5% faster from a cold cache and 2–6% slower from a warm one than with its default of 12.
- Changing the order tss reads in didn’t close it either. Depth-first from the top was 2% faster on average, which is within the noise. Breadth-first to six levels was slower. Sharing a folder’s lookups across threads, as diskus does, made no difference.

Medians of three cold scans, in seconds, from the last run:

| Machine (disk) | tss | tss, depth-first | tss, breadth-first to 6 | tss, lookups shared from 16 | diskus |
|---|---|---|---|---|---|
| Amazon EC2 (local NVMe) | 18.5 | 18.1 | 19.2 | 18.5 | 18.7 |
| Azure (NVMe) | 33.9 | 32.2 | 33.7 | 35.1 | 31.2 |
| Azure (NVMe) | 36.1 | 36.0 | 35.8 | 37.4 | 34.9 |
| Azure (SCSI) | 37.4 | 37.8 | 39.9 | 37.8 | 37.7 |
| Azure (SCSI) | 38.6 | 37.4 | 40.1 | 38.6 | 38.1 |
| Azure (SCSI) | 40.1 | 39.9 | 43.2 | 39.7 | 38.7 |

diskus was 3–9% ahead on Azure’s NVMe disks. The tools were level on the SCSI disks. On local NVMe storage, which is the closest to a real SSD, tss was ahead. tss is unchanged. A few percent between tools on a first scan here comes from the virtual disks and says little about a local SSD.

## GitHub Actions (12 Dec)

The Benchmarks workflow (`.github/workflows/bench.yml`) scanned the large fixture on `macos-latest` (macOS 26, Apple silicon), `ubuntu-latest` (Ubuntu 26.04, x86-64) and `windows-latest` (Windows Server 2025, x86-64). Each tool ran once per round. `scripts/bench.sh` ran ten rounds with a warm cache and, where possible, five with a cold cache.

These results come from [run 48942565008](https://github.com/bn-l/tss/actions/runs/48942565008) at commit 1828e02. Shared runners use virtual disks and timings vary with load. The most useful comparison is between tools on the same runner.

- `tss` runs `tss -s` for totals only. `tss-tree` runs `tss -n -d 0` and keeps the whole tree in memory for browsing.
- See [Tools and commands](#tools-and-commands) for versions. The builds came from `cargo install` or the projects themselves, except for Homebrew’s ncdu 2.9.2 and gdu 5.39.0 on macOS. Windows used `du` from Git for Windows. ncdu has no Windows build.
- NTFS requires a sparse flag on each file. The Windows fixture skips setting file lengths but has the same directory entries.
- The Windows runner couldn’t clear the file cache, so it only ran warm scans. hyperfine couldn’t measure peak memory there.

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

## Local test machines

- **Mac** with an Apple M5 (4 performance and 6 efficiency cores), 32 GB of RAM, macOS 26.5.2 and an internal APFS SSD.
- **Linux** in a Docker Desktop 29.9.3 virtual machine on the Mac, with 10 CPUs, 8 GB of RAM and Linux 7.0.14 for arm64. The large fixture used an ext4 Docker volume. The 10M trees used a loop-mounted ext4 image formatted with 24M inodes. These results reflect the overhead of running Linux in a VM.

## Tools and commands

Each command prints a total and exits, following dfdu’s benchmark setup. By default, `scripts/bench.sh` uses hyperfine 2.0.0 for ten rounds, each running every tool once. Since 13 Dec, each timed run from a warm cache comes straight after an untimed run of the same tool, and each round starts with a different tool. The results below from before 13 Dec had two warm-up runs before the first round only. The fixture includes deliberately unreadable folders. Some tools print their total and then return a non-zero exit status. Those runs count.

| Tool | Mac | Linux | Command |
|---|---|---|---|
| dfdu | 0.6.0 | 0.6.0 | `dfdu scan --bytes --no-history DIR` |
| dua | 2.45.1 | 2.45.1 | `dua aggregate DIR` |
| gdu | 5.39.0 (`gdu-go`) | 5.39.0 | `gdu -n -p -s DIR` |
| Dust | 1.2.4 | 1.2.4 | `dust -d 0 DIR` |
| ncdu | 2.9.2 | 2.9.1 | `ncdu -t 8 -0 -o /dev/null DIR` |
| diskus | 0.9.0 | 0.9.0 | `diskus DIR` |
| du | macOS's (BSD) | GNU coreutils 9.7 | `du -s DIR` |

The Mac used Homebrew builds except for dfdu, installed with `cargo install`. Linux used `cargo install` for the Rust tools and the static binaries published by ncdu and gdu.

## Scan time with a warm cache

### Mac, large fixture (951,319 entries, APFS)

In phase 5, `just bench large` ran each tool once per round for ten rounds. Alternating tools spread the effects of other activity on the Mac across the runs.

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

All the tools spent most of their CPU time in the kernel. In a separate comparison with eight runs each, tss took 1.81 s (±0.09) and dua took 1.77 s (±0.06). Using 6, 10 or 12 threads gave tss no advantage over its default of 8.

tss missed both macOS targets. It roughly tied dua and ran 1.7× to 2.3× faster than gdu, short of the 3× goal.

### Linux, large fixture (951,320 entries, ext4)

In phase 5, `just bench-linux large` ran each tool once per round for ten rounds.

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

In phase 4, tss and dfdu alternated for five rounds (`just bench-linux 10m-wide --only tss,dfdu`). The goal was to finish within 10% of dfdu’s time.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dfdu | 24.77 s (21.12 s–28.05 s) | 1.0× | 2.46 s + 69.98 s | 773 MiB | 5 |
| tss | 25.96 s (23.90 s–33.59 s) | 1.0× | 1.84 s + 70.03 s | 8 MiB | 5 |

`tss -s` discards the tree as it scans. At most 32 blocks of file names from a folder wait for size lookups at any time.

Phase 8 repeated the comparison over three rounds (`just bench-linux 10m-wide --runs 3 --only tss,dfdu`). The median stayed within 10% of dfdu’s. One tss run took 35.6 s but used about a minute of system time, much like the other runs. That suggests a delay in the container. In the other two rounds, the times differed by 2.6% and 6.6%.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| dfdu | 24.93 s (22.74 s–25.96 s) | 1.0× | 2.27 s + 58.91 s | 771 MiB | 3 |
| tss | 26.70 s (23.34 s–35.64 s) | 1.07× | 1.76 s + 62.19 s | 10 MiB | 3 |

### Linux, 10m tree (8,494,373 entries, ext4)

The phase 2 baseline predates tss. Each tool ran three times after two warm-up runs.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| ncdu | 14.28 s (13.95 s–15.08 s) | 1.0× | 3.97 s + 48.38 s | 400 MiB | 3 |
| diskus | 16.68 s (15.27 s–17.32 s) | 1.2× | 8.48 s + 76.47 s | 32 MiB | 3 |
| dust | 18.89 s (18.18 s–19.36 s) | 1.3× | 8.38 s + 64.79 s | 2.89 GiB | 3 |
| dua | 19.64 s (18.46 s–23.62 s) | 1.4× | 11.66 s + 68.16 s | 25 MiB | 3 |
| dfdu | 20.06 s (19.58 s–20.42 s) | 1.4× | 6.73 s + 52.41 s | 534 MiB | 3 |
| gdu | 20.48 s (18.79 s–21.27 s) | 1.4× | 20.61 s + 74.38 s | 87 MiB | 3 |
| du | 44.97 s (40.25 s–45.45 s) | 3.1× | 2.26 s + 29.09 s | 29 MiB | 3 |

## Scan time with a cold cache

The benchmark clears the file system cache before each run so the tools have to read from disk. On Linux, `echo 3 > /proc/sys/vm/drop_caches` clears the cache as part of `just bench-linux TREE --cold`. On macOS, `sudo purge` prompts for a password, so run `just bench large --cold` in a terminal.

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

Each tool ran three times. A brief, low-priority build on the Mac overlapped the first dfdu runs. The variation in dfdu’s times was similar to that of the other tools.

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

Both ncdu and tss keep the directory tree in memory while you browse. The memory targets use ncdu’s peak resident memory as the baseline (plan section 1).

`scripts/peak-mem.sh` runs ncdu in a pseudo-terminal, waits for the scan to finish, quits and records peak resident memory. Before the interface was available in phase 5, the script ran `tss -n` in the same terminal to build the full tree and display progress. The table gives the median and range for three runs of each tool.

| Tool | Mac, large fixture | Linux, large fixture | Linux, 10m tree |
|---|---|---|---|
| ncdu | 49.1 MiB (49.1–49.3) | 48.1 MiB (48.0–48.3) | 261.2 MiB (236.9–266.7) |
| tss (phase 3) | 47.8 MiB (47.6–47.9), 0.97× ncdu | 45.5 MiB (45.1–47.0), 0.95× ncdu | 245.1 MiB (218.2–260.4), 0.94× ncdu |
| ncdu (phase 5) | 49.2 MiB (49.1–49.2) | | |
| tss -n (phase 5) | 54.8 MiB (53.4–55.1), 1.11× ncdu | | |
| Interactive tss (phase 5) | 65.9 MiB (65.0–66.9), 1.34× ncdu | | |

Starting in phase 5, `scripts/peak-mem.sh` also ran the interactive version of tss and quit when the log reported that the scan had finished. Both phase 5 results exceeded the 1.0× target.

Heap usage peaked at 47.9 MiB (`just heap large`), unchanged from phase 3. The tree accounted for 41.2 MiB at the end of the scan. Resident memory outside the heap grew from about 4 to 7 MiB since phase 3, and the interface added about 11 MiB more. The source of both increases was still unknown going into phase 8, which had a target of 0.6×.

To keep the interface responsive, tss sorts folders with at least 131,072 files on a separate thread. That briefly requires two copies. Smaller folders still get sorted in place, as in phase 3.

Phase 3 met its target of at most 1.0× ncdu’s peak memory. On the Mac, the tree took 41.7 MiB, or 46 bytes per entry. Sorting the widest folder (83,333 files) briefly doubled the storage for its file names. Up to 25 batches of entries could be in flight, with 16 in the queue and one per worker. The program and its threads used 2.9 MiB on an empty folder.

Two changes brought tss below ncdu. For blocks of 64 KiB or larger, `tss` now requests memory directly from the OS through `Pages` in `tss-os`. The macOS allocator had retained 1.5 MiB of freed blocks that the tree couldn’t reuse. Storing the first two folders for each hard link inline saved another 0.8 MiB on this fixture. A trial with mimalloc peaked at 53.3 MiB. Phase 8 set a lower target of 0.6×.

## Interface responsiveness (phase 5)

Demo mode (`tss --demo`) runs the scanner, scheduler and engine on a generated tree in memory. The terminal measured 250×70 cells. The log records the time from reading a keypress to finishing the frame that shows its effect.

| Metric | Target | Measured |
|---|---|---|
| Keypress to frame as the scan finishes a 10M-file folder (`--demo --entries 200000 --wide 10000000 --rate 1500000`) | under 16 ms at the 99th percentile | 7.7 ms median, 15.4 ms p99, 16.5 ms at most, over 115 keys |
| Frame layout and painting during the scan | | 3.0 ms median, 7.7 ms p99 |
| First frame after launch, large fixture | under 50 ms | 5 to 13 ms (214 ms the first time a newly built binary runs, which macOS checks once) |
| CPU while idle, 10 s after a scan | 0% | none measurable (`ps` counts in 10 ms) |
| Bytes per frame in truecolor during a demo scan, navigation and zoom | | 129 KB median, 293 KB p99, up to 60 frames per second during animation (`scripts/lib/frame_bytes.py`) |

The following microbenchmarks report median times from divan (`cargo bench`).

| Benchmark | Budget | Measured |
|---|---|---|
| Layout at 250×70, 1M-entry tree (`-p tss-tui --bench frame`) | 1 ms | 0.22 ms overall. The first layout of a folder took 0.20 ms, or 1.96 ms with Type colouring enabled because it calculates a colour for each closed folder. |
| Paint at 250×70 | 3 ms | 1.68 ms |
| Full frame on the Tree tab | | 1.86 ms |
| Filter updates on 10M files (`just bench-filter`) | | 9 ms for type, size and age, 29 ms to exclude a folder pattern and 126 ms for three name patterns (see phase 8 memory results) |
| Processing scan messages on one core (`just bench-engine`) | 3M entries per second | 7.1M entries per second for the full tree, dropping in phase 8 to 5.2M with compressed names |

## Duplicates (phase 6)

`just bench-dupes-linux TREE` runs `tss --duplicates --format json` and fclones 0.35.0 (`fclones group --min 1048576 --hidden --no-ignore`) in the Linux container. The script (`scripts/bench-dupes.sh`) includes all files of at least 1 MiB. After a warm-up, the tools alternate for five rounds. tss starts each run with an empty hash cache.

A separate strace run counts bytes read from files in the tree, with one trace per thread. The count for tss matched its own log.

The large fixture contains duplicate files up to 2.5 GB each. Most of their contents are holes, so reading them mainly uses memory bandwidth. The near-identical tree contains eight pairs of 1 GiB files. Each pair differs by one byte in the middle, beyond the reach of prefix and suffix checks.

| Tree | fclones | tss | Bytes read, fclones | Bytes read, tss |
|---|---|---|---|---|
| large fixture | 7.96 s (7.67–8.41), 13.3 s + 8.1 s CPU, 58 MiB | 10.02 s (8.76–10.96), 43.9 s + 18.2 s CPU, 321 MiB | 60.9 GB | 62.3 GB |
| near-identical | 1.33 s (1.22–1.35), 1.9 s + 0.8 s CPU | 1.54 s (1.36–1.97), 6.1 s + 1.5 s CPU | 17.2 GB | 8.9 GB |

On the near-identical files, tss read about half as much data as fclones. It hashes corresponding blocks together and stops at the first difference. Once the prefixes and suffixes match, fclones hashes both files in full.

tss missed the goal of finishing within 10% of fclones. It took 1.26× as long on the large fixture and 1.16× as long on the near-identical files.

The choice of hash accounts for much of the difference. tss uses BLAKE3, a cryptographic hash, to resist deliberate collisions without a second byte-by-byte comparison (plan section 9.2). The default in fclones is MetroHash, a faster, non-cryptographic hash. When both tools used the same hash, tss finished first.

| fclones' hash | fclones, large fixture | tss |
|---|---|---|
| MetroHash (its default) | 6.4 s (6.0–6.7), 10.9 s + 6.4 s CPU | 10.0 s |
| BLAKE3 (same as tss) | 32.0 s (31.9–32.0), 62.1 s + 6.3 s CPU | 10.0 s |

Several changes cut the time for the large fixture from 15.0 s to 10.0 s.

- Docker’s virtual disk reported itself as a spinning disk, so tss used a single reader in disk order. tss now ignores that flag for virtio, Xen, nbd, rbd, loop and zram devices.
- A pool of background threads shares the work of hashing large blocks. Readers process files of the same size together, one block per file, using 16 MiB per reader.
- When comparing folders, tss schedules small files in batches of 512. It checks clone IDs and extents only for confirmed duplicates.
- The reader count rose from four to one per core, capped at eight.

Dropping blocks from the page cache after reading them had no measurable cost.

## Saved scans and live updates (phase 7)

| Metric | Target | Measured |
|---|---|---|
| Reopening a cached 10M-entry scan (`cargo run --release -p tss-snapshot --example reopen`) using the 10m tree layout with 8,494,296 entries in memory | under 1 s | 0.36 s total, including 0.06 s to decompress 142 MB of zstd frames and 0.30 s to validate and rebuild the tree. Reading from the page cache adds a few hundredths of a second. The example keeps the snapshot in memory because a 10M-entry snapshot exceeds 100 MB on disk. |
| Writing the same snapshot | | 0.35 s total. The interface thread spent 0.24 s collecting the tree sections. Other threads handled compression. |
| Time until a new file appears in the open folder on macOS (`tui` test `a_file_written_into_the_watched_folder…`) | under 1 s | 0.53 to 0.89 s, including 0.5 s to collect changes before reading them |

The next section shows how phase 8 changed both snapshot timings.

## Memory (phase 8)

Peak memory exceeded both the 0.6× target and the earlier phase 3 target of 1.0×. The table shows median and range across three runs of `scripts/peak-mem.sh` while browsing the large fixture.

| Configuration | Mac, peak resident memory | vs ncdu | Linux container | vs ncdu |
|---|---|---|---|---|
| ncdu (2.9.2 on the Mac, 2.9.1 in the container) | 49.2 MiB (49.1–49.2) | | 47.7 MiB (47.4–48.1) | |
| tss without caching (`--no-cache`) | 61.1 MiB (59.5–62.4) | 1.24× | 54.7 MiB (50.2–56.1) | 1.15× |
| tss saving a fresh scan (`--refresh`) | 80.0 MiB (79.7–82.0) | 1.63× | 74.3 MiB (74.0–74.7) | 1.56× |
| tss showing the saved scan during a full rescan (default at the time) | 86.7 MiB (85.6–87.1) | 1.76× | 84.2 MiB (82.8–84.3) | 1.77× |
| Before phase 8, first scan and reopening respectively | 96.4 MiB; 101.0–101.9 | 1.96×; 2.06× | | |

The phase 5 result of 65.9 MiB predates saved scans (phase 7). Use the `--no-cache` row for comparison.

### Reopening a saved scan on macOS (7 Dec)

When you reopen a folder on macOS, tss loads the saved tree and rescans only the folders that FSEvents reports as changed. That avoids holding two trees in memory. Linux and Windows run a full scan every time. The earlier Linux result for `--no-cache` (54.7 MiB) still applies, though the test hasn’t been repeated.

The table shows the median and range of three runs per configuration on the Mac (`just mem large`).

| Configuration | Mac, peak resident memory | vs ncdu |
|---|---|---|
| ncdu 2.9.2 | 49.1 MiB (49.1–49.1) | |
| tss without caching (`--no-cache`) | 62.3 MiB (60.7–62.5) | 1.27× |
| tss saving a fresh scan (`--refresh`) | 83.5 MiB (82.6–85.5) | 1.70× |
| tss updating a saved scan (default) | 71.5 MiB (71.4–71.5) | 1.46× |

Reopening a folder used 15.2 MiB less memory once tss stopped building a second tree. Peak memory rose by 1.2 MiB without caching and 3.5 MiB when saving a fresh scan. Several fixes landed after phase 8, and the tests didn’t isolate their individual effects.

The reopening test added five files in five different folders to the large fixture (`just bench-reopen large`, three runs each). Loading the snapshot took 0.03 s. The five folders finished updating 0.03 s after the interface opened. A full scan (`--refresh`) took 2.3 to 3.0 s.

The original 7 Dec script was lost when `target/` was cleared. It also introduced a 2 s wait for a keyboard protocol response that a real terminal sends immediately. On 8 Dec, `scripts/reopen-time.sh` answered that query and timed each step from the first log line. The snapshot loaded at 0.043–0.045 s, the update finished at 0.047–0.049 s and a fresh scan took 2.7 s.

The breakdown below uses `just heap large` for the tree and samples from `vmmap` and `ps` every 10 ms for the other figures.

| Part | Size | Note |
|---|---|---|
| Directory tree | 29.4 MiB, 32 bytes per entry | Previously 41.2 MiB. Compressing file names reduced their size from 18.8 to 6.9 MiB. |
| File name cache | up to 4 MiB | Holds decompressed blocks for reuse |
| Program before scanning | 10.8 MiB | 9.8 MiB with file watching disabled. ncdu uses about 1 MiB. |
| Memory the allocator retains after a scan | 4 to 6 MiB | `vmmap` reports about 9 MiB in the small-block zone with 4 MiB in use. Free space is scattered across pages, so `malloc_zone_pressure_relief` can’t release any of them. |
| Saved tree during a full rescan | One extra tree until the new scan finishes | Allows immediate browsing of the previous scan (plan section 10.2) |
| Snapshot data | 24 MiB briefly at the end of the scan | tss copies records and packed names, then compresses and writes them on another thread. |

### Memory changes in phase 8

- **File names.** tss compresses full blocks of file names with zstd (plan section 5.4). Each 64 KiB block compressed at level 3 took about 35% of its original space on the large fixture. A cache holds 64 decompressed blocks. Each thread also remembers its last block so it can read consecutive names without taking a lock. Processing scan messages took an extra 53 ns per entry. Throughput fell to 5.2M entries per second (`just bench-engine`) from 7.3M. Full scans took about the same time (2.25 s versus 2.35 s on the large fixture, ten runs each). During a 10M-file scan, the delay from keypress to frame was 7.1 ms at the median, 14.2 ms at p99 and 18.8 ms at most across 128 keypresses.
- **Snapshot format.** Snapshots store the compressed names and file records in their existing layout. Saving copies the data and loading validates it, with no need to recompress names. Writing a 10M-entry snapshot (`cargo run --release -p tss-snapshot --example reopen`) took 0.42 s. The interface thread spent 0.13 s on the write, down from 0.24 s. Reopening took 0.24 s, down from 0.36 s.
- **Snapshot buffers.** tss writes each frame as soon as it’s compressed and reads it straight into its final location. Saving used to take 3.2 times the size of the sections. It now needs only the sections and one frame. Loading previously held the file, all the frames and two copies of the sections (see the `tss-snapshot` test named `memory`).
- **Scan buffers.** tss frees unused batches when the scan ends. The pool previously kept up to 64 batches, or 4 MiB.
- **Filters and totals.** Calculating totals, checking snapshots and filtering by size or age can all skip file names (`Tree::stats_at`). On 10M files (`just bench-filter`), updating a filter took 19 ms for type, size and age, 16 ms to exclude a folder pattern, 139 ms for three name patterns and 141 ms for path patterns.

The simulator (`just sim`) checks that totals stay exact under memory pressure. Three seeds in ten set a limit of 5 to 25 bytes per entry, too little for the full tree. Of 5,000 seeds, 1,179 forced tss to discard folder details and keep just the totals. After every processing step, the totals for every remaining folder matched the simulator’s independent count.

### Further options for reducing memory use

**12-byte file records** would store the allocated size separately only when it differs from the file length rounded up to a whole block. Only 13.6% of the large fixture’s 883,175 files match that rounding rule because most are sparse. The saving would be under 0.5 MiB. For ordinary files, the saving would be closer to 4 bytes per file, or 3.4 MiB on a tree this size (6% of peak memory). The trade-off is a separate table for sparse, compressed and cloned files that has to stay in sync through sorts, compaction and rescans. This change was deferred.
Of the options considered for reaching 1.0× ncdu’s memory use, updating the saved tree in place offered the largest potential saving. Other options included sharing records with the snapshot writer through copy-on-write and giving temporary scan buffers their own memory arena.

## Interface responsiveness while files change

`just bench-busy` (`crates/tss-tui/benches/busy.rs`) runs a release build on the Mac. The benchmark scans a generated tree of 8,494,374 entries in memory, then draws frames into a 250×70 buffer. It uses the regular event loop, engine, rescans and duplicate readers.

Every second, one file grows in each of five folders. The benchmark sends a keypress every 50 ms to the ncdu and Duplicates tabs for 30 s. In the first run, the duplicate search at the root finishes before timing starts. In the second, the search runs throughout the test.

### Baseline (8 Dec)

| Metric | Target | Search finished | Search in progress |
|---|---|---|---|
| Keypress to frame, p50 | | 34.8 ms | 1.2 ms |
| Keypress to frame, p99 | 16 ms | 950 ms | 573 ms |
| Keypress to frame, at most | | 1,808 ms | 2,760 ms |
| Frames per second | | 11.0 | 13.1 |
| Time the interface thread was busy | | 84% | 45% |

The following jobs accounted for most of the time on the interface thread.

| Job | Search finished: p50, p99, max, total | Search in progress: p50, p99, max, total |
|---|---|---|
| `watch tick` rescans changed folders and checks all hard links after each one | 0, 475, 1,404, 12,952 ms | 0, 401, 1,006, 11,204 ms |
| `frame: tab bar` builds the full list to count duplicates | 17.9, 35.8, 61.7, 6,398 ms | 0.4, 3.3, 6.6, 228 ms |
| `frame: duplicates` rebuilds the list for display | 17.4, 35.8, 40.0, 2,326 ms | 0.7, 3.0, 3.9, 131 ms |
| `input` builds the list a third time for each keypress | 0, 36.9, 46.1, 3,397 ms | 0, 2.0, 3.9, 86 ms |
| `tick` groups files by size and matches folders | 0, 0, 0, 0 ms | 0, 0.03, 1,806, 1,814 ms |

The initial duplicate search took 120 s. The benchmark wrote the raw timings to `target/bench-busy-baseline.log`.

### After the changes, with Smart enabled (8 Dec)

The second benchmark also sent keypresses to the Smart tab. A background worker checked the entire tree against the cleanup rules as files changed, using the root of the test tree as the home folder in `Places`.

| Metric | Target | Search finished | Search in progress |
|---|---|---|---|
| Keypress to frame, p50 | | 0.4 ms | 0.4 ms |
| Keypress to frame, p99 | 16 ms | 4.0 ms | 1.2 ms |
| Keypress to frame, at most | | 63.3 ms | 5.6 ms |
| Frames per second | | 21.6 | 31.0 |
| Time the interface thread was busy | | 2% | 2% |

- The slowest keypress took 63 ms. It waited for `tick: duplicates`, which took up to 46.5 ms to load a list from a background worker. The interface still visits every group once when it accepts the list. This delay occurred once in 564 keypresses.
- On the interface thread, `tick: smart` took at most 5.6 ms (p99 of 0.02 ms) and `frame: smart` took at most 0.7 ms.
- The Smart worker found 511 matches in 1.0–1.2 s per pass over 8.5M entries. It runs at most a tenth of the time, allowing one pass every 10–12 s while files change.
- The initial duplicate search took 65 s, down from 120 s.
- Peak memory reached 1.95 GiB (`scripts/lib/peak_rss.py`). This includes both the generated input tree and the tree tss builds. The baseline run didn’t record memory use.

### How Smart affects scan time (8 Dec)

Smart runs on a background thread in the interface. Command-line scans (`tss -s`, `just bench`) skip it.

The test alternated between the default settings and `--show-only ncdu` for seven pairs of scans of the large fixture. Using the log entry `the scan finished` as the endpoint, the median was 2.74 s (2.39–3.04 s) with Smart enabled and 2.72 s (2.51–2.82 s) with it disabled. The 0.7% difference was within normal variation and below the 5% limit.

### Scan threads on macOS (8 Dec, section 7.1)

The new default uses two more threads than the number of performance cores, up to eight threads. On this Mac that means six threads, down from eight.

| Fixture | 8 threads | 6 threads |
|---|---|---|
| large | 2.29–2.31 s | 2.45–2.61 s, 7–13% slower, with 25% less CPU |
| small | 87 ms | 78 ms, with 23% less CPU |

The slowdown on the large fixture exceeded the target of about 6%. The default stayed at six threads to reduce CPU use. The tests skipped `/opt/homebrew` and the 350k-entry tree because the disk benchmarks only run inside `fixtures/`.

### The duplicate finder (8 Dec, section 6)

| Metric | Target | Before | Now |
|---|---|---|---|
| `tss --duplicates` on the large fixture, a fresh hash cache each run (5 runs) | ≤ 10.8 s | 26.5 s | 10.39 s (10.31–11.44 s) |
| Duplicates tab on the large fixture at utility priority, timed from the log (5 runs) | ≤ 15.6 s | about 26.5 s | 9.51 s (9.22–9.74 s) |
| Two 3 GiB files (`fixtures/bigpair`), 9 runs | ≥ 6 GB/s | about 3.3 GB/s | 5.70 GB/s (median 1.13 s) |
| A second run of 200 same-size files | reads no more than the first | 1,510 MB against 180 MB | a test (`tss-duplicates`) |
| A family of clones | read once | read each | a test (macOS) |

Throughput on the pair of 3 GiB files fell short of 6 GB/s by 5%. On the large fixture, each run read 57.7 GB, mostly zeros from sparse files.

Timing for the Duplicates tab starts when the folder scan ends and stops at the log entry `the duplicates search finished`. The `--duplicates` command includes the scan itself, which takes about 2.7 s.

### 32 readers (9 Dec)

On 9 Dec, a search of `/` read many small files at about 300 MB/s with CPU usage at 40%. That suggested the readers were waiting on disk I/O. The SSD setting changed from one reader per core, capped at eight, to 32 readers. The hashing pool still uses at most one thread per core for groups of equal-sized files. The reader threads handle small files directly, up to 32 at a time.

The Mac ran `tss --duplicates` on the large fixture 5 times per configuration in a single session, starting each run with an empty hash cache.

| Build | Time (mean) | Peak memory |
|---|---|---|
| 8 readers (new build with the previous reader count) | 11.06 s (10.43–12.73 s) | 132 MiB |
| 32 readers, one hashing thread per reader | 13.24 s (12.89–13.59 s) | 237 MiB |
| 32 readers, one hashing thread per core | 9.50 s (9.38–9.60 s) | 221 MiB |
| Same setup, with large buffers released between jobs (final configuration) | 10.11 s (9.88–10.23 s) | 164 MiB |

The large fixture mainly measures hashing because the files are sparse. To check throughput on small files on disk, look for `duplicates: reading` in the log from a scan of `/`. It appears every 5 s. With 32 readers, peak memory rose by about 30 MiB over the 8-reader configuration. The final configuration met the ≤ 10.8 s target.

### Peak memory, large fixture (8 Dec)

The table shows median peak memory across three runs of `scripts/peak-mem.sh fixtures/large --label large-responsive` with Smart enabled.

| Configuration | Peak resident memory | vs ncdu | 7 Dec |
|---|---|---|---|
| ncdu 2.9.2 | 45.2 MiB | | 49.1 MiB |
| tss without caching (`--no-cache`) | 62.3 MiB | 1.38× | 62.3 MiB |
| tss saving a fresh scan (`--refresh`) | 74.5 MiB | 1.65× | 83.5 MiB |
| tss updating a saved scan (default) | 68.8 MiB | 1.52× | 71.5 MiB |

Saving a scan used 9.0 MiB less memory because the snapshot writer now shares the tree’s storage (section 3.4). ncdu also used 3.9 MiB less than on 7 Dec. That explains why the ratios rose even where tss used the same amount of memory or less.

### Linux container (8 Dec)

`just bench-linux large --only tss,tss-tree --runs 5` compares a totals-only scan with `tss-tree`. The latter runs `tss -n -d 0` and keeps the full tree in memory, just as the interface does. Both modes are available in `scripts/bench.sh`.

| Tool | Wall time, median (range) | CPU, user + system | Peak memory |
|---|---|---|---|
| tss (`-s`) | 146 ms (137–149 ms) | 330 ms + 854 ms | 17 MiB |
| tss-tree | 194 ms (189–195 ms) | 491 ms + 878 ms | 55 MiB |

Building the tree previously took 285–386 ms. The changes in section 3.10 cut that time by about 40%, beating the target of roughly a quarter.

On the wider tree (`just bench-linux 10m-wide --only tss,tss-tree --runs 5`), `tss -s` took 33.79 s (20.87–35.74 s), up from 25.96 s and 26.70 s in phases 4 and 8. The first measurement of `tss-tree` on this fixture was 39.17 s (36.49–65.64 s) with peak memory of 784 MiB.

To check the slowdown, the earlier build (`5ae568f`) and the new build alternated with `-s` for five rounds in the same container (`/tmp/tss-ab/ab-linux.sh`).

| tss | Wall time, median (range) | User, median | System, median |
|---|---|---|---|
| before | 28.45 s (25.00–35.34 s) | 1.96 s | 60.33 s |
| now | 33.36 s (26.05–36.73 s) | 2.17 s | 63.45 s (one run 121.8 s) |

The medians differed by 17%, but the ranges overlapped substantially. Most of the time went to the kernel, and one run of the new build used twice as much system time as any other run. Apart from crate names, the Linux backend, workers and totals-only code were unchanged. The container used an ext4 image stored on the Mac through Docker’s VM. A run on native Linux would help determine whether the slowdown is reproducible (section 7.2).

Over five rounds of `just bench-dupes-linux large`, fclones took 8.03 s (7.47–10.57 s), used 14.2 s + 9.2 s of CPU time and peaked at 58 MiB. tss took 16.78 s (16.09–16.95 s), used 53.5 s + 31.8 s of CPU time and peaked at 132 MiB. Bytes read stayed at 60.9 GB and 62.3 GB respectively.

Compared with the phase 6 result of 10.02 s, tss looked 67% slower. To account for day-to-day variation in the container, the two builds alternated for four rounds each in a single session (`/tmp/tss-ab/ab-dupes.sh`).

| tss | Wall time (range) | Peak memory |
|---|---|---|
| Earlier build (`5ae568f`) | 13.37–14.83 s | 321–327 MiB |
| now | 15.07–17.42 s | 135–138 MiB |
| Later comparison of maximum block sizes, 16 MiB (before section 6.3) versus 4 MiB | 11.04–12.02 s, against 11.92–12.78 s | 303–333 MiB, against 137 MiB |

In the same VM session, the new build ran about 12% slower and used 58% less memory. Reducing the maximum block size (section 6.3) accounted for about 5 percentage points of the slowdown. The smaller blocks cut memory use by more than half and, on the Mac with two 3 GiB files, matched the throughput of 16 MiB blocks.

The same tree took anywhere from 11 to 17 s across sessions. Both results need checking on native Linux (section 7.2).

## Comparing tss with dua and fclones (10 Dec)

These tests follow up on differences in the source code of dua 2.45.1 and fclones 0.35.0.

### Scan times with the same thread count

On macOS, both tools use `getattrlistbulk` to read folders and a work-stealing queue to share them across threads. dua uses 8 threads. Each configuration scanned the large fixture once per round for ten rounds (`hyperfine -N`).

| Tool | Wall time, median (range) | CPU, user + system |
|---|---|---|
| dua | 2.21 s (2.00–2.56 s) | 0.57 s + 8.86 s |
| tss (6 threads, its default here) | 2.36 s (2.04–2.94 s) | 0.33 s + 7.20 s |
| tss -j 8 | 2.23 s (2.03–2.58 s) | 0.34 s + 8.74 s |

Matching dua’s thread count closed the 7% gap. With the default thread count (section 7.1), tss used 19% less kernel time.

dua changes strategy if it spends more than half of each of the first two bulk reads waiting. It then lists only the names in the rest of the folder and distributes size lookups across threads. On this APFS volume, listing names alone took about as long as reading all the metadata.

The test detached and reattached an APFS disk image before each run to clear the cache. For a folder with 200,000 files, listing names alone took 4.5–5.6 s (`ls -f`). tss took 5.0–6.8 s, dua took 4.3–5.2 s and single-threaded dua took 4.1–5.3 s. With one thread, dua never switches strategies. With a warm cache, tss took 0.34 s.

APFS reads the records within a folder sequentially even when the caller requests fewer fields. Separate folders can still be read in parallel. On the same image, tss scanned 2,000 folders in 1.7 s with one thread and 1.0 s with six. The two tools had similar times on every uncached tree.

### Duplicate searches on non-sparse files (`fixtures/copies`)

Most bytes in the large fixture read back as zeros from memory. To include the cost of reading file data, `cargo xtask copies` writes 7.77 GB across 1,044 files. It writes each copy separately, without cloning.

- 12 pairs of identical files, each 64 MiB
- 12 distinct 64 MiB files
- 2 pairs of 512 MiB files that differ by one byte in the middle
- 2 pairs of 256 MiB files that differ in the last byte
- A folder of 400 files of 1–3 MiB each and a copy of that folder
- 200 more files that match the size of a file in that folder but have different contents

Both tools found the same duplicates, comprising the 12 pairs and the 400 copied files, totalling 1.66 GB.

For the five rounds of `just bench-dupes copies`, the entire tree fit in the page cache. tss started each run with an empty hash cache.

| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |
|---|---|---|---|---|---|
| fclones | 196 ms (176 ms–250 ms) | 1.0× | 412 ms + 757 ms | 21 MiB | 5 |
| tss | 571 ms (546 ms–867 ms) | 2.9× | 2.64 s + 1.12 s | 103 MiB | 5 |

- tss reported reading 4.42 GB. The estimate for fclones is about 5.4 GB, based on the files left to read in full after the prefix and suffix checks in its log. tss saved reads by stopping halfway through pairs that differed in the middle.
- With files in memory, most of the difference came from hashing. BLAKE3 used 2.64 s of CPU time and MetroHash used 0.41 s. That works out to about 1.7 GB/s per core on this Mac versus about 13. The gap was smaller on the large fixture in the Linux container (1.26×), where reading sparse files added substantial kernel time to both tools (8 and 18 s).
- For cold runs, `just bench-dupes copies --cold` clears the page cache before each run with `sudo purge`, which prompts for a password. tss reads about a fifth less data. How that affects timing when the SSD limits throughput hasn’t been measured.

**Checking file endings.** tss previously read both pairs that differed in the last byte in full (1.07 GB). The 4 KiB suffix check in fclones caught the difference early. To cut the total from 5.49 GB, tss now reads the last 4 KiB after the first block and splits each group by suffix (plan section 9.2). That brought the total down to 4.42 GB.

**Benchmark correction.** hyperfine 2.0 runs commands without a shell by default. As a result, `bench-dupes.sh` reused the same hash cache across runs, and neither script ran `sync && sudo purge` with `--cold`. Both scripts now use bash so that `--cold` clears the page cache. The tables exclude the affected runs. The local Mac cold scans were still pending at the time.

## Deleting and replacing files (11 Dec)

On 10 Dec, moving 232 items (140 GB across about 2.3 million entries) to the Trash took 4 min 12 s. Cloning 18,421 small files took 4 min 18 s, or about 14 ms per file. The table compares follow-up measurements on the same Mac.

| Operation | Before | Now |
|---|---|---|
| Syncing the journal (`sync_all`, which calls `F_FULLFSYNC` on macOS) | 3.6 ms per sync, twice per item | One sync per batch of 64. Writing a completion record without waiting for a sync takes 0.03 ms. |
| Moving an item to the Trash | about 1.1 s (Finder via `osascript`, 10 Dec log) | 0.3–0.6 ms (`NSFileManager`), after a first call of 5.2 s |
| Replacing 2,000 small files with clones (`cargo test --release -p tss-duplicates replacing_speed -- --ignored`) | 4.48 ms per pair on a single thread | 0.274 ms per pair on eight threads, each logging 64 planned replacements at a time |

The earlier replacement timing already includes a change that lets tss continue without waiting for the completion record to sync. Before that change, the wait cost another 3.6 ms per pair.

The first call to the Trash took 5.2 s. macOS blocked Apple events from the test shell to Finder, which may have contributed to the delay. A run from a regular terminal would help check that. The command `cargo test -p tss-delete trash_speed -- --ignored` measures this delay and moves five small folders to your Trash.

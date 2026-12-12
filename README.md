# tss

A fast disk-usage analyser for the terminal. It shows what takes up your disk, suggests what can safely go, and finds duplicate files and folders.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/demo-dark.svg">
    <img alt="tss scanning a home folder, moving the caches and build output it suggests to the Trash, and finding duplicates" src="assets/demo-light.svg" width="100%">
  </picture>
</p>

## Speed

Each tool scanning the same generated tree of about a million files and folders on GitHub's runners, the cache warm: the median of ten runs, the tools taking turns, each printing the total and keeping nothing else.

| | Linux | macOS | Windows |
|---|---|---|---|
| **tss** | **711 ms** | **5.32 s** | **758 ms** |
| ncdu | 702 ms | 6.85 s | no Windows build |
| dua | 1.93 s | 3.98 s | 1.48 s |
| gdu | 1.30 s | 9.18 s | 1.27 s |
| diskus | 992 ms | 6.03 s | 6.28 s |
| dust | 1.47 s | 12.89 s | 7.69 s |
| dfdu | 2.53 s | 6.01 s | 4.26 s |
| du | 2.89 s | 9.65 s | 36.55 s |

tss held 13 to 16 MiB of memory doing it, against ncdu's 45 to 48 MiB and dust's 370 to 384 MiB. [BENCHMARKS.md](BENCHMARKS.md) has the runs from a cold cache, CPU time and memory for every tool, and how each was run.

## What it does

tss has three tabs:

- **ncdu**: every folder and file by size, as in ncdu. Browse, sort, mark, and move to the Trash or delete for good.
- **Smart**: caches, build output, dependencies, old installers and large videos, grouped by how safe they are to delete. Each item says what deleting it loses. Before anything goes, it is checked again: not tracked by git, and its program not running.
- **Duplicates**: identical files and folders. Each file is read at most once, and a group splits the moment its copies differ. Copies can go to the Trash, or be replaced by clones or hard links.

It also:

- keeps watching the disk after the scan, so changes show as they happen;
- on macOS, keeps each scan, so opening a folder again reads only what changed;
- keeps its memory under a limit, 1 GiB by default, however large the disk: past it, finished folders are folded to their totals, which stay exact;
- prints its results without the interface (`tss -n`): sizes, the largest files or duplicates, as text, JSON or CSV, or as an ncdu export;
- opens ncdu and gdu exports.

## Install

```
cargo install --locked --git https://github.com/bn-l/tss tss
```

It runs on macOS, Linux and Windows, and needs Rust 1.95 or later.

## Use

```
tss [PATH]...
```

With no path, it scans the current folder. `tss --help` lists the options. See [hotkeys](hotkeys.md).

# tss

A fast disk-usage analyser for the terminal. It shows what takes up your disk, suggests what can safely go, and finds duplicate files and folders.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/demo-dark.svg">
    <img alt="tss scanning a home folder, moving the caches and build output it suggests to the Trash, and finding duplicates" src="assets/demo-light.svg" width="100%">
  </picture>
</p>

## Speed

Each tool scanning the same generated tree on GitHub's runners: 864,649 files and folders, 61,316 of them folders, the files 1.85 TiB long in all but mostly holes, 3 GiB on disk. The cache warm: the median time of ten runs, and the most memory the tool held at once, the tools taking turns, each printing the total and keeping nothing else.

<table>
  <tr><th rowspan="2"></th><th colspan="2">Linux</th><th colspan="2">macOS</th><th>Windows</th></tr>
  <tr><th>time</th><th>memory</th><th>time</th><th>memory</th><th>time</th></tr>
  <tr><td>tss</td><td>711 ms</td><td>16 MiB</td><td>5.32 s</td><td><b>13 MiB</b></td><td><b>758 ms</b></td></tr>
  <tr><td>ncdu</td><td><b>702 ms</b></td><td>45 MiB</td><td>6.85 s</td><td>48 MiB</td><td>no Windows build</td></tr>
  <tr><td>dua</td><td>1.93 s</td><td><b>8 MiB</b></td><td><b>3.98 s</b></td><td>15 MiB</td><td>1.48 s</td></tr>
  <tr><td>gdu</td><td>1.30 s</td><td>53 MiB</td><td>9.18 s</td><td>46 MiB</td><td>1.27 s</td></tr>
  <tr><td>diskus</td><td>992 ms</td><td>23 MiB</td><td>6.03 s</td><td>26 MiB</td><td>6.28 s</td></tr>
  <tr><td>dust</td><td>1.47 s</td><td>370 MiB</td><td>12.89 s</td><td>383 MiB</td><td>7.69 s</td></tr>
  <tr><td>dfdu</td><td>2.53 s</td><td>95 MiB</td><td>6.01 s</td><td>115 MiB</td><td>4.26 s</td></tr>
  <tr><td>du</td><td>2.89 s</td><td>112 MiB</td><td>9.65 s</td><td>28 MiB</td><td>36.55 s</td></tr>
</table>

The best in each column is in bold. The benchmark tool can't measure memory on Windows. [BENCHMARKS.md](BENCHMARKS.md) has the runs from a cold cache, CPU time for every tool, and how each was run.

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

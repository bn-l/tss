# tss

A fast disk-usage analyser for the terminal. It shows what takes up your disk, suggests what can safely go, and finds duplicate files and folders.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/demo-dark.svg">
    <img alt="tss scanning a home folder, moving the caches and build output it suggests to the Trash, and finding duplicates" src="assets/demo-light.svg" width="100%">
  </picture>
</p>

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

It runs on macOS and Linux, and needs Rust 1.95 or later.

## Use

```
tss [PATH]...
```

With no path, it scans the current folder. `tss --help` lists the options. See [hotkeys](hotkeys.md).

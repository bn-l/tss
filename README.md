# tss

tss shows you what’s taking up space on your disk. Browse folders by size, find duplicates and review cleanup suggestions from your terminal.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/demo-dark.svg">
    <img alt="tss scans a home folder of a million items. The user sorts Downloads by date added, filters for videos and lists the largest files. Photos being imported show up as they arrive. On the Smart tab, suggested caches and build output go to the Trash. On the Duplicates tab, a copied video is replaced with a clone. Quit and opened again, tss shows the folder at once from its saved scan. A caption explains each scene and shows the keys pressed." src="assets/demo-light.svg" width="100%">
  </picture>
</p>

## Speed

Each tool scanned the same directory tree on GitHub Actions. It was laid out like a large home folder and contained 10.2 million entries, including 539,000 folders. The files were sparse, so they used almost no disk space.

The tools took turns. Each printed a total and exited. The tables show median scan time and peak memory.

### First scan

The file cache was emptied before each run, so every tool read the tree from disk. Each tool ran three times.

<table>
  <tr><th rowspan="2"></th><th colspan="2">Linux</th><th colspan="2">macOS</th><th colspan="2">Windows</th></tr>
  <tr><th>time</th><th>memory</th><th>time</th><th>memory</th><th>time</th><th>memory</th></tr>
  <tr><td>tss</td><td>33.6 s</td><td><b>22 MiB</b></td><td><b>54.0 s</b></td><td><b>29 MiB</b></td><td><b>72.6 s</b></td><td><b>23 MiB</b></td></tr>
  <tr><td>ncdu</td><td>32.6 s</td><td>480 MiB</td><td>106 s</td><td>484 MiB</td><td colspan="2">no Windows build</td></tr>
  <tr><td>dua</td><td>53.5 s</td><td>40 MiB</td><td>70.1 s</td><td>51 MiB</td><td>75.6 s</td><td>610 MiB</td></tr>
  <tr><td>gdu</td><td>39.7 s</td><td>103 MiB</td><td>146 s</td><td>94 MiB</td><td>73.4 s</td><td>57 MiB</td></tr>
  <tr><td>diskus</td><td><b>30.7 s</b></td><td>30 MiB</td><td>109 s</td><td>34 MiB</td><td>232 s</td><td>28 MiB</td></tr>
  <tr><td>dust</td><td>49.8 s</td><td>3.66 GiB</td><td>221 s</td><td>3.69 GiB</td><td>250 s</td><td>3.06 GiB</td></tr>
  <tr><td>dfdu</td><td>52.5 s</td><td>910 MiB</td><td>101 s</td><td>946 MiB</td><td>231 s</td><td>919 MiB</td></tr>
  <tr><td>du</td><td>151 s</td><td>805 MiB</td><td>215 s</td><td>38 MiB</td><td>536 s</td><td>38 MiB</td></tr>
</table>

### Scanning again

Each tool scanned the tree once more just before each timed run. Each tool ran five times, or three on Windows.

<table>
  <tr><th rowspan="2"></th><th colspan="2">Linux</th><th colspan="2">macOS</th><th colspan="2">Windows</th></tr>
  <tr><th>time</th><th>memory</th><th>time</th><th>memory</th><th>time</th><th>memory</th></tr>
  <tr><td>tss</td><td><b>29.8 s</b></td><td><b>23 MiB</b></td><td><b>55.3 s</b></td><td><b>28 MiB</b></td><td><b>6.09 s</b></td><td><b>22 MiB</b></td></tr>
  <tr><td>ncdu</td><td>34.0 s</td><td>480 MiB</td><td>114 s</td><td>484 MiB</td><td colspan="2">no Windows build</td></tr>
  <tr><td>dua</td><td>49.4 s</td><td>40 MiB</td><td>68.4 s</td><td>51 MiB</td><td>22.7 s</td><td>610 MiB</td></tr>
  <tr><td>gdu</td><td>40.6 s</td><td>112 MiB</td><td>151 s</td><td>95 MiB</td><td>8.76 s</td><td>52 MiB</td></tr>
  <tr><td>diskus</td><td>34.6 s</td><td>30 MiB</td><td>110 s</td><td>36 MiB</td><td>191 s</td><td>27 MiB</td></tr>
  <tr><td>dust</td><td>47.7 s</td><td>3.65 GiB</td><td>230 s</td><td>3.53 GiB</td><td>244 s</td><td>3.05 GiB</td></tr>
  <tr><td>dfdu</td><td>46.8 s</td><td>909 MiB</td><td>105 s</td><td>946 MiB</td><td>190 s</td><td>925 MiB</td></tr>
  <tr><td>du</td><td>98.4 s</td><td>804 MiB</td><td>207 s</td><td>38 MiB</td><td>539 s</td><td>38 MiB</td></tr>
</table>

The lowest value in each column is in bold. The Linux and macOS runners don’t have enough memory to cache the whole tree, so scanning again there takes about as long as the first scan. On Windows, that was also true of du, and of diskus, dust and dfdu in two of their three runs. GitHub’s runners use virtual disks, so every tool is slower there than on a local SSD. On a first scan, differences of a few percent between tools are within how much these machines vary from run to run. See [the full benchmarks](BENCHMARKS.md) for CPU times, the machines and the commands used.

## Browsing and cleanup

The three tabs share the same marks. You can mark files in one tab and review them in another.

- **ncdu** lists files and folders by size. Sort the list by name, item count or date, filter it, or list the largest files anywhere below. Mark items to move to the Trash or delete permanently. On macOS, you can also sort by the date each item was added.
- **Smart** groups caches, build output, dependencies, old installers and large videos by how safe they are to remove. Each suggestion explains what you’d lose. Before deleting anything, tss checks again whether Git tracks it or the program that uses it is running.
- **Duplicates** groups identical files and folders. It reads each file at most once and splits a group as soon as it finds a difference. You can move extra copies to the Trash or replace them with clones or hard links. tss leaves a copy alone if another program has it open for writing.

## Scans and reports

tss keeps the results up to date as files change. On macOS it also saves the scan. When you reopen a folder, or open one inside a folder you’ve scanned, tss only scans what’s changed.

The default memory limit is 1 GiB. When tss reaches it, it keeps just the totals for some folders it’s finished scanning. The totals stay exact.

Use `tss -n` to print sizes, the largest files or duplicates as text, JSON or CSV. You can also save a scan in ncdu format or open a scan from ncdu or gdu.

## Install

```
cargo install --locked --git https://github.com/bn-l/tss tss
```

tss runs on macOS, Linux and Windows. Building it requires Rust 1.95 or later.

## Use

```
tss [PATH]...
```

Run `tss` on its own to scan the current folder. Use `tss --help` for command-line options or press `?` while browsing to see the [keyboard shortcuts](hotkeys.md).

Over SSH, tss copies paths through your own terminal and opens nothing on the other machine’s screen. If it can’t tell you’re connected over SSH, as under `sudo`, use `--ssh yes`.

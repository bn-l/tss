# tss keys

Every key tss responds to. A key that isn't listed does nothing. `cargo xtask hotkeys` writes this file from the key bindings; don't edit it by hand.

## Every tab

| Key | What it does |
|---|---|
| `1` `2` `3` | Switch to the Tree, ncdu or Duplicates tab. Without the Tree (Simple mode, or a terminal without colour), `1` is ncdu and `2` is Duplicates. With `--show-only`, they do nothing. |
| `o` | Open the options. In a terminal without colour there's nothing to set, so it does nothing. |
| `f` | Open the filter. |
| `!` | Open the errors and warnings. |
| `i` | Show or hide the info panel. |
| `r` | Rescan the selected folder. |
| `b` | Open a shell in the current folder. |
| `Ctrl-r` `⌘r` | Show the selected item in Finder, or the system's file manager. |
| `?` | Show or hide the help. |
| `q`, `Ctrl-c` | Quit. |
| Click a tab | Switch to it. |
| Click a folder in the path | Go to that folder. |
| Click the unreadable count | Open the errors and warnings. |

## Tree

| Key | What it does |
|---|---|
| `←` `→` `↑` `↓`, `h` `j` `k` `l` | Select the next tile in that direction. |
| Click | Select the tile. |
| `Enter`, double-click | Zoom into the selected folder. |
| `Backspace`, `u`, right-click | Zoom out to the folder above. |
| Mouse wheel | Zoom in or out one level at the pointer. |
| `[` `]`, `Alt-←` `Alt-→` | Go back or forward through the folders you visited. |
| `g` | Go to the top folder. |
| `+` `=` `-` | Show more or fewer levels of folders. |
| `Space` | Mark or unmark the selected item. |
| `Esc` | Clear all marks. |
| `y` | Copy the paths of the marked items, or of the selected item when nothing is marked. |
| `d` | Move the marked items, or the selected item when nothing is marked, to the Trash. |

## ncdu

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Navigate. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Home` `End` | Go to the first or last row. |
| Click | Select the row. |
| `Enter`, `→`, `l`, double-click | Open the selected folder. |
| `←`, `h` `<`, `Backspace` | Go up to the folder above. |
| `s` | Sort by size; again to reverse. |
| `n` | Sort by name; again to reverse. |
| `C` | Sort by number of items; again to reverse. |
| `M` | Sort by date modified; again to reverse. |
| `t` | Folders first, or mixed in with files. |
| `c` | Show or hide the number of items. |
| `m` | Show or hide the date modified. |
| `e` | Show or hide hidden files. |
| `F` | List the largest files in and below this folder; again to go back. |
| `Space` | Mark or unmark the selected item. |
| `Esc` | Clear all marks. |
| `y` | Copy the paths of the marked items, or of the selected item when nothing is marked. |
| `d` | Move the marked items, or the selected item when nothing is marked, to the Trash. |

## Duplicates

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Navigate. |
| `Enter` `Space`, `→` | Show or hide a group's copies. |
| `p` | Pause or resume reading files. |
| `R` | Mark the folder holding the chosen copy as a reference folder: it holds originals, so nothing in it is ever proposed for removal. |
| `O` | Change how each group's original is chosen: the oldest, the one fewest folders deep, or the one with the shortest name. A file in a reference folder always comes first. |
| `c` | Replace the chosen copy, or every copy of the chosen group, with a clone of its original: a separate file that shares the original's data on disk, so changing one leaves the other alone. Where the file system has no clones, it says so and does nothing. |
| `l` | Replace the chosen copy, or every copy of the chosen group, with a hard link to its original: both paths become one file, so changing either changes both. |
| `d` | Move the chosen copy, or every copy of the chosen group, to the Trash. |

A group's copies are all its files or folders except its original, which is marked ★.

## Delete and replace dialogs

| Key | What it does |
|---|---|
| `y`, `Enter` | Move to the Trash. |
| `n` `q`, `Esc` | Keep. |

When deleting permanently (`--delete permanent`, or where there's no Trash), type `delete` and press `Enter`.

## Options

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a setting. |
| `←` `→`, `h` `l` | Change it. |
| `1` `2` `3` | Switch tab, with this still open. |
| `q` `o`, `Esc` | Close. |

`Enter` and `Space` do nothing.

## Filter

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a row; on Include and Exclude, `j` and `k` are typed. |
| `←` `→`, `h` `l` | Change the chosen row's value; on Include and Exclude, `h` and `l` are typed. |
| `Backspace` | Set the row back to "any". |
| `1` `2` `3` | Switch tab, with the filter still open, except on Include and Exclude. |
| `q` `f`, `Esc` | Close; on Include and Exclude, `q` and `f` are typed. |

On Include and Exclude, letters, numbers and `Space` are typed, and `Backspace` deletes a letter. `Enter` does nothing.

## Errors and warnings

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a problem. |
| `r` | Try the chosen one again. |
| `1` `2` `3` | Switch tab, with this still open. |
| `q` `!`, `Esc` | Close. |

## Help

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Scroll a line. |
| `Space` `Page Up` `Page Down` | Scroll a page. |
| `Home` `End` | Go to the top or bottom. |
| `?` `q`, `Esc` `Enter` | Close. |

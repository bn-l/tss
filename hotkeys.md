# tss keys

Every key tss responds to. A key that isn't listed does nothing. `cargo xtask hotkeys` writes this file from the key bindings; don't edit it by hand.

## Every tab

| Key | What it does |
|---|---|
| `1` `2` `3` | Switch to the ncdu, Smart or Duplicates tab. With `--show-only`, they do nothing. |
| `o` | Open the options. Without colour or braille there's nothing to set, so it does nothing. |
| `f` | Open the filter. |
| `x` | Clear the filter. |
| `!` | Open the errors and warnings. |
| `i` | Show or hide the info panel. |
| `Esc` | Close the info panel when it's open; with it closed, clear all marks, which are the same on every tab. |
| `r` | Rescan the selected folder. |
| `b` | Open a shell in the current folder. |
| `Ctrl-r` `⌘r` | Show the selected item in Finder, or the system's file manager. |
| `y` | Copy the paths of the marked items, or of the chosen item when nothing is marked; on Smart and Duplicates, a group's line copies every item in it. |
| `Y` | Copy the path of the folder open on the ncdu tab; on Smart and Duplicates, of the folders holding what `y` copies. |
| `?` | Show or hide the help. |
| `q`, `Ctrl-c` | Quit; while a delete or replace runs, ask first. |
| Click a tab | Switch to it. |
| Click a folder in the path | Go to that folder. |
| Click the unreadable count | Open the errors and warnings. |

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
| `Space` | Mark or unmark the selected item, and move to the next. |
| `d` | Move the marked items, or the selected item when nothing is marked, to the Trash; what is in the Trash already is deleted for good. |
| `D` | Delete the marked items, or the selected item when nothing is marked, for good: press D twice more to be sure. |

## Smart

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Navigate. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Home` `End` | Go to the first or last row. |
| `→`, `l` | Open the chosen group. |
| `←`, `h` | Close the chosen group, or go up to it from one of its items. |
| `Enter` | On a group, open or close it; on an item, show it on the ncdu tab. |
| `Space` | Mark or unmark the chosen item, or every item of the chosen group, and move to the next row. |
| `s` | Mark every suggested item. |
| `d` | Move the marked items, or the chosen one when nothing is marked, to the Trash, once each is checked again: still not tracked by git, and its program not running. |
| `D` | Delete the marked items, or the chosen one when nothing is marked, for good, once each is checked again: press D twice more to be sure. |

Marks are the same on every tab, so what is marked here shows marked on the others too. Protected items, and those only their own tool can clean, can't be marked.

## Duplicates

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Navigate. |
| `Enter` | Show or hide a group's copies. |
| `Space` | Mark or unmark the chosen copy, or every copy of the chosen group that may go, and move to the next row: d, D, c and L then act on everything marked. |
| `→`, `l` | Open the chosen group. |
| `←`, `h` | Hide a group's copies, from its line or one of them. |
| `p` | Pause or resume reading files. |
| `R` | Mark the folder holding the chosen copy as a reference folder: it holds originals, so nothing in it is ever proposed for removal. |
| `O` | Change how each group's original is chosen: the oldest, the one fewest folders deep, or the one with the shortest name. A file in a reference folder always comes first. |
| `K` | Make the chosen copy its group's original, which stays, for this session: a copy in a reference folder still comes first. |
| `c` | Replace the chosen copy, or every copy of the chosen group, with a clone of its original: a separate file that shares the original's data on disk, so changing one leaves the other alone. Where the file system has no clones, it says so and does nothing. |
| `L` | Replace the chosen copy, or every copy of the chosen group, with a hard link to its original: both paths become one file, so changing either changes both. |
| `d` | Move the chosen copy, or every copy of the chosen group, to the Trash. |
| `D` | Delete the chosen copy, or every copy of the chosen group, for good: press D twice more to be sure. |

A group's copies are all its files or folders except its original, which is marked ★.

## Delete and replace dialogs

| Key | What it does |
|---|---|
| `y`, `Enter` | Do what the dialog asks: move to the Trash, delete what is in it already, or replace. |
| `n` `q`, `Esc` | Keep. |

When deleting for good (`D`), press `D` twice more, each time once the dialog shows; `y` and `Enter` do nothing there.

## Quitting while a delete or replace runs

| Key | What it does |
|---|---|
| `q` `y`, `Enter`, `Ctrl-c` | Stop it as soon as it safely can, then quit: an item in hand is finished, except a folder being deleted for good, which stops part way. The rest are left as they are, and nothing is done to them later. |
| `n`, `Esc` | Carry on, and don't quit. |

## Options

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a setting. |
| `←` `→`, `h` `l` | Change it. |
| `1` `2` `3` | Switch tab, with this still open. |
| `Enter`, `q` `o`, `Esc` | Close. |

Every change is saved as it's made. `Space` does nothing.

## Filter

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a row; on Include and Exclude, `j` and `k` are typed. |
| `←` `→`, `h` `l` | Change the chosen row's value; on Include and Exclude, `h` and `l` are typed. |
| `Backspace` | Set the row back to "any". |
| `x` | Clear the filter. |
| `1` `2` `3` | Switch tab, with the filter still open, except on Include and Exclude. |
| `q` `f`, `Esc` | Close; on Include and Exclude, `q` and `f` are typed. |

On Include and Exclude, letters, numbers and `Space` are typed, `Backspace` deletes a letter, and `Ctrl-Backspace`, `⌘Backspace` or `Ctrl-u` clears the pattern. `Enter` does nothing.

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
| `↑` `↓` | Scroll a line. |
| `Page Up` `Page Down` | Scroll a page. |
| `Home` `End` | Go to the top or bottom. |
| `Esc` | Clear the search; with nothing searched for, close the help. |
| `Enter` | Close. |

Type to search: only the keys whose keys or description hold what you type are listed. Backspace deletes a letter, and Ctrl-Backspace, ⌘Backspace or Ctrl-u clears the search.

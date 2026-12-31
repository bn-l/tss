# tss keyboard and mouse shortcuts

Press `?` in tss to search these shortcuts. Unlisted keys have no effect.

<!-- Generated from the key bindings by `cargo xtask hotkeys`. Edit the source, then regenerate this file. -->

## Every tab

| Key | What it does |
|---|---|
| `1` `2` `3` | Switch to ncdu, Smart or Duplicates. Disabled with `--show-only`. |
| `o` | Open Options. Available when you can change the theme or the ncdu bars. |
| `f` | Open the filter. |
| `x` | Clear the filter. |
| `!` | Show errors and warnings. |
| `Q` | Show the delete or replace under way and those waiting their turn. |
| `i` | Show or hide the info panel, in a window more than 80 columns wide. |
| `[` `]` | Scroll the info panel half a page, when it holds more than fits. In Smart, with the panel closed, scroll the text under the list. |
| `Esc` | Close the info panel. If it isn't open, clear all marks across all tabs. |
| `r` | Rescan the selected folder, or the folder of the selected item. On a group's line in Smart or Duplicates, rescan the folders of all its items. |
| `b` | Open a shell in the current folder. |
| `Ctrl-r` `⌘r` | Show the selected item in Finder or your system's file manager. |
| `y` | Copy the path of the item under the cursor, or all paths in the group under it. Marks don't change what's copied. |
| `Y` | In ncdu, copy the current folder's path. In Smart and Duplicates, copy the parent folders of the items `y` would copy. |
| `?` | Show or hide help. |
| `q`, `Ctrl-c` | Quit. If tss is deleting or replacing files, it asks you to confirm. |
| Click a tab | Switch to it. |
| Click a folder in the path | Go to that folder. |
| Click the unreadable count | Show errors and warnings. |
| The wheel | Move up or down the list, or scroll what is open over it. Over the info panel, scroll that. |

## ncdu

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Move up or down one row. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Ctrl-u` `Ctrl-d` | Move half a page up or down. |
| `Home` `End`, `g` `G` | Go to the first or last row. |
| Click | Select the row. |
| `Enter`, `→`, `l`, double-click | Open the selected folder. |
| `←`, `h` `<`, `Backspace` | Go to the parent folder. |
| `s` | Sort by size. Press again to reverse the order. |
| `n` | Sort by name. Press again to reverse the order. |
| `C` | Sort by item count. Press again to reverse the order. |
| `M` | Sort by modification date. Press again to reverse the order. |
| `A` | Sort by date added: when an item was created in its folder or moved there. Press again to reverse the order. macOS only. |
| `t` | Toggle between listing folders first and mixing them with files. |
| `c` | Show or hide item counts. |
| `m` | Show or hide modification dates. |
| `a` | Show or hide dates added. macOS only. |
| `e` | Show or hide hidden files. |
| `F` | List the largest files in this folder and its subfolders. Press again to return. |
| `Space` | Mark or unmark the selected item, then move down one row. |
| `d` | Move marked items to the Trash, or the selected item if nothing is marked. Items already in the Trash are deleted permanently. |
| `D` | Permanently delete marked items, or the selected item if nothing is marked. Press `D` twice more to confirm. |

## Smart

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Move up or down one row. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Ctrl-u` `Ctrl-d` | Move half a page up or down. |
| `Home` `End`, `g` `G` | Go to the first or last row. |
| `s` | Sort by size. Press again to reverse the order. |
| `n` | Sort by name. Press again to reverse the order. |
| `C` | Sort by item count. Press again to reverse the order. |
| `M` | Sort by modification date. Press again to reverse the order. |
| `A` | Sort by date added: when an item was created in its folder or moved there. Press again to reverse the order. macOS only. |
| `→`, `l` | Expand the selected group, or open the selected folder in ncdu. |
| `←`, `h` | Collapse the selected group. From an item, move up to its group heading. |
| `Enter` | Expand or collapse a group, open the selected folder in ncdu, or show the selected file there. |
| `Space` | Mark or unmark the selected item or group, then move down one row. |
| `S` | Mark all suggested items. |
| `d` | Recheck marked items and move them to the Trash. If nothing is marked, use the selected item. |
| `D` | Recheck marked items before deleting them permanently. If nothing is marked, use the selected item. Press `D` twice more to confirm. |

Marks carry over to every tab. You can't mark protected items or items that require their own cleanup tool. Before deleting anything, tss checks again whether Git tracks it or the program that uses it is running.

## Duplicates

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Move up or down one row. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Ctrl-u` `Ctrl-d` | Move half a page up or down. |
| `Home` `End`, `g` `G` | Go to the first or last row. |
| `s` | Sort by size. Press again to reverse the order. |
| `n` | Sort by name. Press again to reverse the order. |
| `C` | Sort by item count. Press again to reverse the order. |
| `M` | Sort by modification date. Press again to reverse the order. |
| `A` | Sort by date added: when an item was created in its folder or moved there. Press again to reverse the order. macOS only. |
| `Enter` | Show or hide a group's copies. |
| `Space` | Mark or unmark the selected copy or all eligible copies in the group, then move down one row. |
| `→`, `l` | Expand the selected group, or show the selected copy in ncdu. |
| `←`, `h` | Collapse the group from its heading or any of its copies. |
| `p` | Pause or resume reading files. |
| `R` | Set the selected copy's parent folder as a reference folder. tss treats its files as originals and never suggests removing them. |
| `O` | Keep the oldest item, the one closest to the root or the one with the shortest name in each group. Reference folders take priority, then an item with other names (hard links), as removing it would free nothing. |
| `K` | Keep the selected copy as the original for this session. Reference folders still take priority. |
| `c` | Replace the selected copy or group of copies with clones of the original. Clones share disk space, but you can edit each file independently. If the file system doesn't support clones, tss warns you and leaves the files alone. |
| `L` | Replace the selected copy or group of copies with hard links to the original. All paths point to the same file, so edits through any path affect them all. |
| `d` | Move the selected copy or group of copies to the Trash. |
| `D` | Permanently delete the selected copy or group of copies. Press `D` twice more to confirm. |

The star (★) marks the original in each group. All other files or folders in the group are copies. If you've marked any items, `d`, `D`, `c` and `L` apply to those marks instead of the current selection.

## Delete and replace dialogs

| Key | What it does |
|---|---|
| `y`, `Enter` | Confirm the move to Trash, permanent deletion of items already in the Trash, or replacement. |
| `n` `q`, `Esc` | Cancel without changing any files. |
| `↑` `↓`, `j` `k` | Scroll a line. |
| `Page Up` `Page Down` | Scroll a page. |
| `Ctrl-u` `Ctrl-d` | Scroll half a page. |
| `Home` `End`, `g` `G` | Go to the top or bottom. |

If you start a permanent deletion with `D`, press `D` at each of the next two prompts. `y` and `Enter` won't work.

## Quitting during a deletion or replacement

| Key | What it does |
|---|---|
| `q` `y`, `Enter`, `Ctrl-c` | Finish the current item and quit. A permanent folder deletion can stop partway through, leaving some files in place. tss skips all remaining items and won't resume later. |
| `n`, `Esc` | Continue the operation and keep tss open. |
| `↑` `↓`, `j` `k` | Scroll a line. |
| `Page Up` `Page Down` | Scroll a page. |
| `Ctrl-u` `Ctrl-d` | Scroll half a page. |
| `Home` `End`, `g` `G` | Go to the top or bottom. |

## Options

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a setting. |
| `←` `→`, `h` `l` | Change the selected setting. |
| `1` `2` `3` | Switch tabs without closing this panel. |
| `Enter`, `q` `o`, `Esc` | Close. |

tss saves changes immediately. `Space` has no effect.

## Filter

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Select a row. In Include and Exclude, `j` and `k` are part of the pattern. |
| `←` `→`, `h` `l` | Change the selected value. In Include and Exclude, `h` and `l` are part of the pattern. |
| `Backspace` | Reset the selected row to "any". |
| `x` | Clear the filter. |
| `1` `2` `3` | Switch tabs and leave the filter open. In Include and Exclude, numbers are part of the pattern. |
| `q` `f`, `Esc` | Close the filter. In Include and Exclude, `q` and `f` are part of the pattern. Use `Esc` to close. |

In Include and Exclude, type letters, numbers and spaces to enter a pattern. `Backspace` deletes one character. `Ctrl-Backspace`, `⌘Backspace` or `Ctrl-u` clears the pattern. `Enter` has no effect.

## Errors and warnings

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose a problem. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Ctrl-u` `Ctrl-d` | Move half a page up or down. |
| `Home` `End`, `g` `G` | Go to the first or last row. |
| `r` | Retry the selected item. |
| `1` `2` `3` | Switch tabs without closing this panel. |
| `q` `!`, `Esc` | Close. |

## Deletes and replaces under way and waiting

| Key | What it does |
|---|---|
| `↑` `↓`, `j` `k` | Choose one waiting its turn. |
| `Page Up` `Page Down` | Move a page up or down. |
| `Ctrl-u` `Ctrl-d` | Move half a page up or down. |
| `Home` `End`, `g` `G` | Go to the first or last row. |
| `x` | Call off the chosen one before it starts. |
| `1` `2` `3` | Switch tabs without closing this panel. |
| `q` `Q`, `Esc` | Close. |

## Help

| Key | What it does |
|---|---|
| `↑` `↓` | Scroll a line. |
| `Page Up` `Page Down` | Scroll a page. |
| `Home` `End` | Go to the top or bottom. |
| `Esc` | Clear the search. If the search is empty, close help. |
| `Enter` | Close. |

Type to filter shortcuts by key or description. `Backspace` deletes one character. `Ctrl-Backspace`, `⌘Backspace` or `Ctrl-u` clears the search.

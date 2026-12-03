# The words tss shows

Every word tss shows comes from this file. Edit it, then run `just demo`:
the app is rebuilt with what is here.

- Each `## name` heading is one piece of text. tss finds it by that name, so
  leave the names as they are.
- Words in braces, like `{count}`, are filled in by tss. Keep them.
- `{s}` becomes "s" when the number before it isn't 1: "1 item", "2 items".
- A list of keys is lines like ``- `key` what it does``. In the help,
  `### Title` starts a group.
- A list of choices is lines starting with `- `.
- Text between backticks in a drawer's description is shown brighter, as
  code, without the backticks.

# Tabs

## tab.tree
Tree

## tab.ncdu
ncdu

## tab.smart
Smart

## tab.dupes
Duplicates

## tab.summary
{size_mode} · {layout}

## layout.squarified
squarified

## layout.spacemonger
SpaceMonger

## size_mode.disk
disk usage

## size_mode.apparent
apparent size

## size_mode.count
item count

# Breadcrumb

## breadcrumb.here
{size} · {items} items

## breadcrumb.below_root
{size} of {total} · {percent}% · {items} items

## breadcrumb.filter
filter: {filter}

# Status bar

## status.scanning
⟳ scanning {percent}% · {rate}/s · {items} items

## status.items
{count} items

## status.hashing
hashing duplicates

## status.unreadable
! {count} unreadable

## hints.tree
- `↵` zoom
- `⌫` up
- `?` help

## hints.ncdu
- `↵` open
- `←` up
- `s n C M` sort
- `F` largest
- `?` help

## hints.smart
- `␣` tick
- `S` suggest
- `X` untick
- `s` levels
- `↵` open
- `?` help

## hints.dupes
- `↵` expand
- `R` reference
- `?` help

# Messages

## message.too_small
tss: window too small

## message.rescanning
rescanning · demo: the simulated scan starts again

## message.at_top
already at the top

## message.reveal
reveal in Finder: not in demo mode

## message.size_mode
showing {size_mode}

## message.moved
moved {count} item{s} ({size}) to the Trash · demo: nothing on disk was touched

## message.detail
detail: {detail} levels

## message.showing
showing {what}

## message.largest
largest files below here

## message.folder_contents
folder contents

## message.hidden
hidden files are always shown in the demo

## message.shell
shell: not in demo mode

# Help

## help.title
Keys

## help.position
lines {from}–{to} of {total}, ↑↓ to scroll

## help
### All tabs
- `1 2 3 4` switch to the Tree, ncdu, Smart or Duplicates tab
- `o` options
- `f` filter what the tabs show
- `!` errors and warnings
- `i` show or hide the info panel
- `a` switch between disk usage and apparent size
- `r` rescan
- `ctrl-r or ⌘r` reveal the selected item in Finder
- `?` show or hide this help
- `q` quit
### Tree
- `arrows, h j k l` select the next tile in that direction
- `Enter, double-click` zoom into the selected folder
- `Backspace, u, right-click` zoom out to the folder above
- `[  ]` go back or forward through the folders you visited
- `g` go to the top folder
- `+  -` show more or fewer levels of folders
- `d` move the selected item to the Trash
### ncdu
- `↑ ↓, j k` navigate
- `Enter, →, l` open the selected folder
- `←, h, Backspace` go up to the folder above
- `s` sort by size; again to reverse
- `n` sort by name; again to reverse
- `C` sort by number of items; again to reverse
- `M` sort by date modified; again to reverse
- `t` folders first, or mixed in with files
- `c` show or hide the number of items
- `m` show or hide the date modified
- `F` list the largest files in and below this folder
- `d` move the selected item to the Trash
### Smart
- `↑ ↓, j k` navigate
- `Enter, →, l` open a group
- `←, h` close the group
- `Space` tick or untick the selected item or group
- `S` tick everything suggested
- `X` untick everything
- `s` show safe, regenerable or review items, or all
- `c` show the command that would clean the item
- `d` move the ticked items to the Trash
### Duplicates
- `↑ ↓, j k` navigate
- `Enter, Space, →` show or hide a group's copies

# Tree tab

## map.too_small
Too small to name

## map.unreadable
unreadable

## map.folded
folded

## map.smaller
{count} smaller

# ncdu tab

## ncdu.size
Size

## ncdu.graph
Graph

## ncdu.items
Items

## ncdu.modified
Modified

## ncdu.name
Name

## ncdu.largest
Largest files below here

## ncdu.totals
Total disk usage: {disk}   Apparent size: {apparent}   Items: {items}

# Info panel

## info.title
Info

## info.disk
Disk usage

## info.apparent
Apparent size

## info.items
Items

## info.newest
Newest change

## info.modified
Modified

## info.type
Type

## info.by_type
By type

## info.unreadable
could not be read: permission denied

## info.error_below
something below could not be read

## info.hardlink
hard-linked: counted once

## info.compressed
stored compressed: uses less disk

## info.dataless
in iCloud only: uses no disk here

## info.folded
folded by the memory limit: open to rescan

## info.scanning
still being scanned

# Delete dialog

## delete.title
Move to Trash

## delete.question
Move {count} item{s} ({size}) to the Trash?

## delete.demo
Demo mode: this only changes memory.

## delete.keys
- `y` move
- `n` keep

# Options drawer

## options.title
Options

## options.keys
↑↓ choose  ←→ change  esc close

## options.style
Style

## options.tree
Tree

## options.tree_colours
Tree colours

## options.tree_colours.choices
- Purple
- Type colouring

## options.tree_colours.about
Purple: purple folders, lavender files. Type colouring: each file type its
own colour. Purple here and for the ncdu bars themes the whole app in purple.

## options.ncdu_bars
ncdu bars

## options.ncdu_bars.choices
- Classic
- Purple
- Type coloured

## options.ncdu_bars.about
Classic is ncdu's [#####]. Purple and Type coloured are braille: every bar
lavender, or each row in its type's colour.

## options.layout
Layout

## options.layout.choices
- Squarified
- SpaceMonger

## options.layout.about
Squarified keeps tiles close to square; SpaceMonger keeps the biggest top left.

## options.detail
Detail, in levels

## options.detail.about
How many levels below the current folder the tree opens. + and - change it too.

# Filter drawer

## filter.title
Filter

## filter.type
Type

## filter.include
Include

## filter.exclude
Exclude

## filter.bigger
Bigger than

## filter.older
Older than

## filter.include.about
Separate these filters with a comma. A `*` is a wildcard for any letters,
e.g `*.mp4`. A filter ending in a `/` is considered a folder, e.g
`node_modules/`.

## filter.include.example
*.mkv, *.mp4

## filter.exclude.example
*.part

## filter.any
any

## filter.sizes
- any
- 1 MiB
- 10 MiB
- 100 MiB
- 1 GiB
- 10 GiB

## filter.ages
- any
- a week
- a month
- 6 months
- a year
- 2 years
- 5 years

## filter.nothing_set
Nothing set: everything shows.

## filter.passing
{count} file{s} · {size}

## filter.keys.typing
type a pattern  ↑↓ choose  esc close

## filter.keys
↑↓ choose  ←→ change  ⌫ clear  esc close

## filter.summary.exclude
not {patterns}

## filter.summary.bigger
≥ {size}

## filter.summary.older
older than {age}

# Errors and warnings

## errors.title
Errors and warnings

## errors.keys
↑↓ choose  r retry  esc close

## errors.retried
retried: demo, so nothing is read again

## errors.eperm
EPERM

## errors.eperm.meaning
operation not permitted

## errors.eperm.advice
macOS lets only apps with Full Disk Access read these, whatever their
permissions say. Give your terminal Full Disk Access in System Settings ›
Privacy & Security, then press r.

## errors.eacces
EACCES

## errors.eacces.meaning
permission denied

## errors.eacces.advice
Their permissions don't let you in, so their sizes are missing from the totals.

## errors.timed_out
Timed out

## errors.timed_out.advice
The network share stopped answering, so tss skipped it rather than wait.
Press r to try again.

## errors.warnings
Warnings

## errors.warnings.advice
From the log: nothing is missing, but worth knowing.

## errors.list_folder
list folder

## errors.demo.timed_out
list folder · no answer for 30 s, skipped

## errors.demo.exfat
/Volumes/Photos is exFAT: disk usage there is the apparent size

## errors.demo.cache
The scan cache was written by an older tss and was rebuilt

## errors.demo.hardlinks
3 hard-linked files are counted once

# Smart tab

## smart.ticked
{count} ticked · {size}

## smart.showing
showing {levels}

## smart.levels.all
all levels

## smart.levels.safe
safe only

## smart.levels.regenerable
safe and regenerable

## smart.levels.review
up to review

## smart.purgeable
purgeable {size}: macOS frees this itself

## smart.keys
d trash · c runs the tool's own command

## smart.looking
Looking for things to clean up as the scan finds them…

## smart.nothing
Nothing to clean up below this folder.

## smart.items
{count} item{s}

## smart.preselected
Ticked {count} suggested item{s} ({size}) · X unticks all

## smart.protected
protected: cannot be ticked

## smart.all_ticked
every suggested item is ticked already

## smart.unticked
unticked everything

## smart.nothing_ticked
nothing ticked

## smart.would_run
would run `{command}`, dry run first (demo)

## smart.no_command
no tool command for this item; d deletes it

## smart.safe
Safe

## smart.regenerable
Regenerable

## smart.review
Review

## smart.manual
Manual

## smart.protected_level
Protected

## verdict.idle
idle {age}

## verdict.review
look before deleting

## verdict.level
{level} only

## verdict.in_use
in use by {process}

## verdict.tracked
tracked by git

## verdict.scanning
still scanning

## verdict.changed_today
changed today

## verdict.changed
changed {age} ago

## verdict.below
below {size}

## action.trash
trash

## action.delete
delete

## action.evict
evict

## action.report
report

# Duplicates tab

## dupes.estimate
≤ {size} could be duplicates, from sizes alone · waiting for the scan to finish

## dupes.hashing
{low}–{high} in duplicates · {candidates} candidates · {read} of {total} read · each file read once

## dupes.done
{size} in duplicates · {groups} groups · read {read} once

## dupes.lockstep
lockstep hashing: groups split the moment copies differ

## dupes.keys
↵ open a group · ★ proposed original · R mark a reference folder · d replace copies with clones

## dupes.none
No duplicates below this folder.

## dupes.waiting
Groups appear here as hashing confirms them.

## dupes.folder
folder

## dupes.file
file

## dupes.clones
already clones, frees nothing

## dupes.each
{size} each

## dupes.modified
modified {age}

## dupes.reference
reference folders: phase 7

## dupes.replace
replace copies with clones: phase 7 (demo shows the layout only)

# File types

## class.video
video

## class.images
images

## class.audio
audio

## class.archives
archives

## class.code
code

## class.documents
documents

## class.programs
programs

## class.data
data

## class.caches
caches

## class.system
system

## class.other
other

## class.folders
folders

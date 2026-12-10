//! Every setting, defined once (plan, section 11): its flag, its key in the
//! config file, its help and its default. The command line and the config
//! file are both made from these definitions, and from phase 5 so are the
//! options drawer and the help screen, so none of them can disagree.
//!
//! A setting is a typed [`Setting`]: `settings.get(&THREADS)` is a
//! [`Threads`]. [`ALL`] lists them for whatever needs every one.

use std::any::Any;
use std::collections::HashMap;
use std::time::Duration;

use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches};

use crate::file::ConfigFile;
use crate::value::{
    Colour, ColourMode, ColourScheme, Delete, Glyphs, Hidden, MemoryLimit, NcduBars, NcduSort, Original, Paths,
    ShowOnly, Size, StartTab, Threads, Value,
};

/// The groups settings come in: a heading in `--help`, and an object in the
/// config file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Scan,
    Ui,
    Ncdu,
    Duplicates,
    Changes,
}

impl Group {
    /// The group's object in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Group::Scan => "scan",
            Group::Ui => "ui",
            Group::Ncdu => "ncdu",
            Group::Duplicates => "duplicates",
            Group::Changes => "changes",
        }
    }

    /// The group's heading in `--help`.
    pub fn heading(self) -> &'static str {
        match self {
            Group::Scan => "Scanning",
            Group::Ui => "UI",
            Group::Ncdu => "ncdu",
            Group::Duplicates => "Duplicates",
            Group::Changes => "Changes",
        }
    }
}

/// One setting.
#[derive(Debug)]
pub struct Setting<T> {
    pub group: Group,
    /// Its key inside the group's object in the config file.
    pub key: &'static str,
    /// Its long flag, without the dashes; empty for a setting kept only in
    /// the config file (plan, section 11.2).
    pub long: &'static str,
    pub short: Option<char>,
    pub help: &'static str,
    pub default: T,
}

pub static ONE_FILE_SYSTEM: Setting<bool> = Setting {
    group: Group::Scan,
    key: "one-file-system",
    long: "one-file-system",
    short: Some('x'),
    help: "Stay on the file system of each PATH",
    default: false,
};

pub static FOLLOW_SYMLINKS: Setting<bool> = Setting {
    group: Group::Scan,
    key: "follow-symlinks",
    long: "follow-symlinks",
    short: Some('L'),
    help: "Follow symbolic links to folders, with loop detection: never into a folder above the link",
    default: false,
};

pub static BACKGROUND: Setting<bool> = Setting {
    group: Group::Scan,
    key: "background",
    long: "background",
    short: None,
    help: "Scan at the lowest disk and processor priority, out of everything else's way",
    default: false,
};

pub static THREADS: Setting<Threads> = Setting {
    group: Group::Scan,
    key: "threads",
    long: "threads",
    short: Some('j'),
    help: "Scan threads [default: auto: on macOS the performance cores and two more, up to 8; elsewhere every core, up to 16]",
    default: Threads::Auto,
};

pub static SCAN_EXCLUDE_KERNFS: Setting<bool> = Setting {
    group: Group::Scan,
    key: "exclude-kernfs",
    long: "scan-exclude-kernfs",
    short: None,
    help: "Don't scan /proc, /sys, /dev, /run or other pseudo file systems",
    default: true,
};

pub static SCAN_EXCLUDE_FIRMLINKS: Setting<bool> = Setting {
    group: Group::Scan,
    key: "exclude-firmlinks",
    long: "scan-exclude-firmlinks",
    short: None,
    help: "Scanning /, don't count /System/Volumes/Data twice: its folders are reached through firmlinks too",
    default: true,
};

pub static EXCLUSIVE_SIZE: Setting<bool> = Setting {
    group: Group::Scan,
    key: "exclusive-size",
    long: "exclusive-size",
    short: None,
    help: "Count each file's size on disk as what deleting it alone would free: data it shares with clones, or that snapshots hold, left out, so a folder shows at least what deleting it frees. Slower: on Linux each file is opened",
    default: false,
};

pub static MEMORY_LIMIT: Setting<MemoryLimit> = Setting {
    group: Group::Scan,
    key: "memory-limit",
    long: "memory-limit",
    short: None,
    help: "The most memory the scanned tree may take: past it, finished folders are folded to their totals, which stay exact, and opening one scans it again; none for no limit [default: 1G]",
    default: MemoryLimit(Some(1 << 30)),
};

/// The most the scan cache holds (plan, section 10.2); in the config file
/// only, and on macOS only, where scans are kept.
#[cfg(target_os = "macos")]
pub static CACHE_MAX: Setting<Size> = Setting {
    group: Group::Scan,
    key: "cache-max",
    long: "",
    short: None,
    help: "",
    default: Size(200 << 20),
};

pub static STALL_TIMEOUT: Setting<Duration> = Setting {
    group: Group::Scan,
    key: "stall-timeout",
    long: "stall-timeout",
    short: None,
    help: "Report a system call blocked this long, and skip its folder at three times it [default: 10]",
    default: Duration::from_secs(10),
};

pub static TAB: Setting<StartTab> = Setting {
    group: Group::Ui,
    key: "tab",
    long: "tab",
    short: None,
    help: "Tab to open on [default: ncdu]",
    default: StartTab::Ncdu,
};

pub static SHOW_ONLY: Setting<ShowOnly> = Setting {
    group: Group::Ui,
    key: "show-only",
    long: "show-only",
    short: None,
    help: "Show this tab and no other",
    default: ShowOnly::All,
};

pub static COLOR: Setting<Colour> = Setting {
    group: Group::Ui,
    key: "color",
    long: "color",
    short: None,
    help: "always: colour even when NO_COLOR is set; never: no colour [default: auto]",
    default: Colour::Auto,
};

pub static COLOR_MODE: Setting<ColourMode> = Setting {
    group: Group::Ui,
    key: "color-mode",
    long: "color-mode",
    short: None,
    help: "How many colours the terminal shows [default: auto]",
    default: ColourMode::Auto,
};

pub static GLYPHS: Setting<Glyphs> = Setting {
    group: Group::Ui,
    key: "glyphs",
    long: "glyphs",
    short: None,
    help: "ascii: no braille, box lines or symbols [default: auto]",
    default: Glyphs::Auto,
};

pub static THEME: Setting<ColourScheme> = Setting {
    group: Group::Ui,
    key: "theme",
    long: "theme",
    short: None,
    help: "light: the terminal's own background and text, with colours that read on them; auto: light on a \
           light terminal, else dark [default: auto]",
    default: ColourScheme::Auto,
};

pub static MOUSE: Setting<bool> = Setting {
    group: Group::Ui,
    key: "mouse",
    long: "mouse",
    short: None,
    help: "Report the mouse: clicks on the tabs, the path and the list",
    default: true,
};

pub static NCDU_BARS: Setting<NcduBars> = Setting {
    group: Group::Ncdu,
    key: "bars",
    long: "ncdu-bars",
    short: None,
    help: "[default: purple]",
    default: NcduBars::Purple,
};

pub static NCDU_SORT: Setting<NcduSort> = Setting {
    group: Group::Ncdu,
    key: "sort",
    long: "ncdu-sort",
    short: None,
    help: "[default: size]",
    default: NcduSort::Size,
};

pub static NCDU_REVERSE: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "reverse",
    long: "ncdu-reverse",
    short: None,
    help: "Reverse the sort",
    default: false,
};

pub static NCDU_FOLDERS_FIRST: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "folders-first",
    long: "ncdu-folders-first",
    short: None,
    help: "Folders before files",
    default: false,
};

pub static NCDU_SHOW_ITEMS: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "show-items",
    long: "ncdu-show-items",
    short: None,
    help: "Show the Items column",
    default: false,
};

pub static NCDU_SHOW_MODIFIED: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "show-modified",
    long: "ncdu-show-modified",
    short: None,
    help: "Show the Modified column",
    default: false,
};

pub static NCDU_HIDDEN: Setting<Hidden> = Setting {
    group: Group::Ncdu,
    key: "hidden",
    long: "ncdu-hidden",
    short: None,
    help: "Hidden files [default: show]",
    default: Hidden::Show,
};

pub static READ_ONLY: Setting<bool> = Setting {
    group: Group::Changes,
    key: "read-only",
    long: "read-only",
    short: None,
    help: "Disable deleting and every other change",
    default: false,
};

pub static DELETE: Setting<Delete> = Setting {
    group: Group::Changes,
    key: "delete",
    long: "delete",
    short: None,
    help: "Where deleted items go [default: trash]",
    default: Delete::Trash,
};

pub static DUPLICATES_MIN_SIZE: Setting<Size> = Setting {
    group: Group::Duplicates,
    key: "min-size",
    long: "duplicates-min-size",
    short: None,
    help: "Smallest file considered [default: 1M]",
    default: Size(1 << 20),
};

pub static DUPLICATES_PARANOID: Setting<bool> = Setting {
    group: Group::Duplicates,
    key: "paranoid",
    long: "duplicates-paranoid",
    short: None,
    help: "Also compare bytes while hashing",
    default: false,
};

pub static DUPLICATES_SAME_LAYOUT: Setting<bool> = Setting {
    group: Group::Duplicates,
    key: "same-layout",
    long: "duplicates-same-layout",
    short: None,
    help: "Duplicate folders must also match file layout: the same names at the same paths",
    default: false,
};

pub static DUPLICATES_REFERENCE: Setting<Paths> = Setting {
    group: Group::Duplicates,
    key: "reference",
    long: "duplicates-reference",
    short: None,
    help: "Treat DIR as holding originals: nothing in it is proposed for removal (repeatable)",
    default: Paths(Vec::new()),
};

pub static DUPLICATES_ORIGINAL: Setting<Original> = Setting {
    group: Group::Duplicates,
    key: "original",
    long: "duplicates-original",
    short: None,
    help: "Which copy is kept as the original [default: oldest]",
    default: Original::Oldest,
};

/// Folders deleting refuses, besides tss's own list; in the config file
/// only, since it may add to the list but never take from it.
pub static PROTECT: Setting<Paths> = Setting {
    group: Group::Changes,
    key: "protect",
    long: "",
    short: None,
    help: "",
    default: Paths(Vec::new()),
};

/// Every setting this OS has. A setting for another OS's file systems
/// keeps its default here, and offers no flag that would do nothing.
pub static ALL: &[&dyn Defined] = &[
    &ONE_FILE_SYSTEM,
    &FOLLOW_SYMLINKS,
    &THREADS,
    &BACKGROUND,
    #[cfg(target_os = "linux")]
    &SCAN_EXCLUDE_KERNFS,
    #[cfg(target_os = "macos")]
    &SCAN_EXCLUDE_FIRMLINKS,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    &EXCLUSIVE_SIZE,
    &STALL_TIMEOUT,
    &MEMORY_LIMIT,
    #[cfg(target_os = "macos")]
    &CACHE_MAX,
    &TAB,
    &SHOW_ONLY,
    &COLOR,
    &COLOR_MODE,
    &GLYPHS,
    &THEME,
    &MOUSE,
    &NCDU_BARS,
    &NCDU_SORT,
    &NCDU_REVERSE,
    &NCDU_FOLDERS_FIRST,
    &NCDU_SHOW_ITEMS,
    &NCDU_SHOW_MODIFIED,
    &NCDU_HIDDEN,
    &DUPLICATES_MIN_SIZE,
    &DUPLICATES_PARANOID,
    &DUPLICATES_SAME_LAYOUT,
    &DUPLICATES_REFERENCE,
    &DUPLICATES_ORIGINAL,
    &READ_ONLY,
    &DELETE,
    &PROTECT,
];

/// Settings tss once had, by group and key: the Tree tab's, and the mode,
/// which went with it. A config file naming one still loads; the key is
/// ignored, and logged rather than reported as a mistake.
pub static RETIRED: &[(&str, &str)] = &[
    ("ui", "mode"),
    ("ui", "fps"),
    ("tree", "colors"),
    ("tree", "layout"),
    ("tree", "detail"),
];

/// What every setting has, whatever the type of its values.
pub trait Defined: Sync {
    fn group(&self) -> Group;
    fn key(&self) -> &'static str;
    /// Its flags, for the command line: one, or a switch's two.
    fn args(&self) -> Vec<Arg>;
    /// Its value for this run: from the command line if given there, else
    /// from the config file, else its default. A value in the config file
    /// that can't be read is reported, and the default used instead.
    fn resolve(
        &self,
        matches: &ArgMatches,
        file: Option<&ConfigFile>,
        warnings: &mut Vec<String>,
    ) -> Box<dyn Any + Send + Sync>;
    /// `value`, one of this setting's, as the config file holds it.
    fn json(&self, value: &(dyn Any + Send + Sync)) -> Option<serde_json::Value>;
}

impl<T: Value> Defined for Setting<T> {
    fn group(&self) -> Group {
        self.group
    }

    fn json(&self, value: &(dyn Any + Send + Sync)) -> Option<serde_json::Value> {
        value.downcast_ref::<T>().map(Value::to_json)
    }

    fn key(&self) -> &'static str {
        self.key
    }

    fn args(&self) -> Vec<Arg> {
        // A setting kept only in the config file has no flag.
        if self.long.is_empty() {
            return Vec::new();
        }
        // The long flag is unique on the command line, so it is the id too.
        let arg = Arg::new(self.long)
            .long(self.long)
            .short(self.short)
            .help_heading(self.group.heading());
        let Some(placeholder) = T::PLACEHOLDER else {
            // A switch. Whichever of its two flags comes last wins. The
            // `--no-` flag is listed only for a switch that is on by default;
            // for one that is off, it can only undo the config file.
            let on = self.default == T::on();
            let no = negated(self.long);
            let help = if on {
                format!("{} [default: on]", self.help)
            } else {
                self.help.to_owned()
            };
            return vec![
                arg.help(help).action(ArgAction::SetTrue).overrides_with(&no),
                Arg::new(&no)
                    .long(&no)
                    .help(format!("Turn off --{}", self.long))
                    .hide(!on)
                    .help_heading(self.group.heading())
                    .action(ArgAction::SetTrue)
                    .overrides_with(self.long),
            ];
        };
        let arg = arg
            .help(self.help)
            .value_name(placeholder)
            .value_parser(T::parse as fn(&str) -> Result<T, String>);
        vec![if T::MANY { arg.action(ArgAction::Append) } else { arg }]
    }

    fn resolve(
        &self,
        matches: &ArgMatches,
        file: Option<&ConfigFile>,
        warnings: &mut Vec<String>,
    ) -> Box<dyn Any + Send + Sync> {
        let given = |id: &str| !self.long.is_empty() && matches.value_source(id) == Some(ValueSource::CommandLine);
        if given(self.long) {
            let value = match T::PLACEHOLDER {
                None => T::on(),
                Some(_) if T::MANY => T::join(
                    matches
                        .get_many::<T>(self.long)
                        .expect("clap parsed it")
                        .cloned()
                        .collect(),
                ),
                Some(_) => matches.get_one::<T>(self.long).expect("clap parsed it").clone(),
            };
            return Box::new(value);
        }
        if T::PLACEHOLDER.is_none() && given(&negated(self.long)) {
            return Box::new(T::off());
        }
        if let Some(json) = file.and_then(|f| f.value(self.group.key(), self.key)) {
            match T::from_json(json) {
                Ok(value) => return Box::new(value),
                Err(e) => warnings.push(format!(
                    "{}: \"{}\" in \"{}\": {e}; using the default",
                    file.expect("read from it").path().display(),
                    self.key,
                    self.group.key()
                )),
            }
        }
        Box::new(self.default.clone())
    }
}

/// Every setting's value for this run.
#[derive(Debug, Default)]
pub struct Settings {
    values: HashMap<(Group, &'static str), Box<dyn Any + Send + Sync>>,
}

impl Settings {
    /// Resolves every setting from the command line's `matches` and the
    /// config file, if there is one. Returns them with what couldn't be
    /// used: unknown keys and values that can't be read.
    pub fn resolve(matches: &ArgMatches, file: Option<&ConfigFile>) -> (Settings, Vec<String>) {
        let mut warnings = file.map(ConfigFile::unknown_keys).unwrap_or_default();
        let values = ALL
            .iter()
            .map(|s| ((s.group(), s.key()), s.resolve(matches, file, &mut warnings)))
            .collect();
        let mut settings = Settings { values };
        // The retired `mode: simple` meant no colour, which `color: never`
        // now says, unless the file or the command line says otherwise.
        let simple = file.is_some_and(|f| {
            f.value(Group::Ui.key(), "mode") == Some(&serde_json::Value::from("simple"))
                && f.value(COLOR.group.key(), COLOR.key).is_none()
        });
        if simple && !Settings::given(matches, &COLOR) {
            settings.set(&COLOR, Colour::Never);
        }
        (settings, warnings)
    }

    /// True if `setting` was given on the command line.
    pub fn given(matches: &ArgMatches, setting: &Setting<impl Value>) -> bool {
        !setting.long.is_empty() && matches.value_source(setting.long) == Some(ValueSource::CommandLine)
    }

    /// Sets `setting` to `value`, over what the flags and file said.
    pub fn set<T: Value>(&mut self, setting: &Setting<T>, value: T) {
        self.values.insert((setting.group, setting.key), Box::new(value));
    }

    /// Every setting's value for this run, by its group and key, as the
    /// config file holds it: for the log.
    pub fn in_force(&self) -> Vec<(String, serde_json::Value)> {
        ALL.iter()
            .filter_map(|s| {
                let value = self.values.get(&(s.group(), s.key()))?;
                Some((format!("{}.{}", s.group().key(), s.key()), s.json(value.as_ref())?))
            })
            .collect()
    }

    /// The value of `setting`.
    pub fn get<T: Value>(&self, setting: &Setting<T>) -> T {
        self.values
            .get(&(setting.group, setting.key))
            .and_then(|v| v.downcast_ref::<T>())
            .cloned()
            .unwrap_or_else(|| setting.default.clone())
    }
}

/// Every setting's flags, to add to the command line.
pub fn args() -> impl Iterator<Item = Arg> {
    ALL.iter().flat_map(|s| s.args())
}

/// The flag that turns the switch `long` off.
fn negated(long: &str) -> String {
    format!("no-{long}")
}

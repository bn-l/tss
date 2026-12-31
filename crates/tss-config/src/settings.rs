//! Every setting, defined once (plan, section 11): its flag, its key in the
//! config file, its help and its default. The command line and the config
//! file are both made from these definitions, and from phase 5 so are the
//! options drawer and the help screen, so none of them can disagree.
//!
//! A setting is a typed [`Setting`]: `settings.get(&THREADS)` is a
//! [`Threads`]. [`ALL`] lists them for whatever needs every one.

use std::any::Any;
use std::collections::HashMap;
use std::fmt::Display;
use std::time::Duration;

use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches};
use tss_strings::{STRINGS, fill};

use crate::file::ConfigFile;
use crate::value::{
    Colour, ColourMode, ColourScheme, Glyphs, Hidden, MemoryLimit, NcduBars, NcduSort, Original, OverSsh, Paths,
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
            Group::Scan => STRINGS.flags.heading_scanning,
            Group::Ui => STRINGS.flags.heading_ui,
            Group::Ncdu => STRINGS.flags.heading_ncdu,
            Group::Duplicates => STRINGS.flags.heading_duplicates,
            Group::Changes => STRINGS.flags.heading_changes,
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
    help: STRINGS.flags.one_file_system,
    default: false,
};

pub static FOLLOW_SYMLINKS: Setting<bool> = Setting {
    group: Group::Scan,
    key: "follow-symlinks",
    long: "follow-symlinks",
    short: Some('L'),
    help: STRINGS.flags.follow_symlinks,
    default: false,
};

pub static BACKGROUND: Setting<bool> = Setting {
    group: Group::Scan,
    key: "background",
    long: "background",
    short: None,
    help: STRINGS.flags.background,
    default: false,
};

pub static THREADS: Setting<Threads> = Setting {
    group: Group::Scan,
    key: "threads",
    long: "threads",
    short: Some('j'),
    help: STRINGS.flags.threads,
    default: Threads::Auto,
};

pub static SCAN_EXCLUDE_KERNFS: Setting<bool> = Setting {
    group: Group::Scan,
    key: "exclude-kernfs",
    long: "scan-exclude-kernfs",
    short: None,
    help: STRINGS.flags.scan_exclude_kernfs,
    default: true,
};

pub static SCAN_EXCLUDE_FIRMLINKS: Setting<bool> = Setting {
    group: Group::Scan,
    key: "exclude-firmlinks",
    long: "scan-exclude-firmlinks",
    short: None,
    help: STRINGS.flags.scan_exclude_firmlinks,
    default: true,
};

pub static EXCLUSIVE_SIZE: Setting<bool> = Setting {
    group: Group::Scan,
    key: "exclusive-size",
    long: "exclusive-size",
    short: None,
    help: STRINGS.flags.exclusive_size,
    default: false,
};

pub static MEMORY_LIMIT: Setting<MemoryLimit> = Setting {
    group: Group::Scan,
    key: "memory-limit",
    long: "memory-limit",
    short: None,
    help: STRINGS.flags.memory_limit,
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
    help: STRINGS.flags.stall_timeout,
    default: Duration::from_secs(10),
};

pub static TAB: Setting<StartTab> = Setting {
    group: Group::Ui,
    key: "tab",
    long: "tab",
    short: None,
    help: STRINGS.flags.tab,
    default: StartTab::Ncdu,
};

pub static SHOW_ONLY: Setting<ShowOnly> = Setting {
    group: Group::Ui,
    key: "show-only",
    long: "show-only",
    short: None,
    help: STRINGS.flags.show_only,
    default: ShowOnly::All,
};

pub static COLOR: Setting<Colour> = Setting {
    group: Group::Ui,
    key: "color",
    long: "color",
    short: None,
    help: STRINGS.flags.color,
    default: Colour::Auto,
};

pub static COLOR_MODE: Setting<ColourMode> = Setting {
    group: Group::Ui,
    key: "color-mode",
    long: "color-mode",
    short: None,
    help: STRINGS.flags.color_mode,
    default: ColourMode::Auto,
};

pub static GLYPHS: Setting<Glyphs> = Setting {
    group: Group::Ui,
    key: "glyphs",
    long: "glyphs",
    short: None,
    help: STRINGS.flags.glyphs,
    default: Glyphs::Auto,
};

pub static SSH: Setting<OverSsh> = Setting {
    group: Group::Ui,
    key: "ssh",
    long: "ssh",
    short: None,
    help: STRINGS.flags.ssh,
    default: OverSsh::Auto,
};

pub static THEME: Setting<ColourScheme> = Setting {
    group: Group::Ui,
    key: "theme",
    long: "theme",
    short: None,
    help: STRINGS.flags.theme,
    default: ColourScheme::Auto,
};

pub static MOUSE: Setting<bool> = Setting {
    group: Group::Ui,
    key: "mouse",
    long: "mouse",
    short: None,
    help: STRINGS.flags.mouse,
    default: true,
};

pub static NCDU_BARS: Setting<NcduBars> = Setting {
    group: Group::Ncdu,
    key: "bars",
    long: "ncdu-bars",
    short: None,
    help: STRINGS.flags.ncdu_bars,
    default: NcduBars::Purple,
};

pub static NCDU_SORT: Setting<NcduSort> = Setting {
    group: Group::Ncdu,
    key: "sort",
    long: "ncdu-sort",
    short: None,
    help: STRINGS.flags.ncdu_sort,
    default: NcduSort::Size,
};

pub static NCDU_REVERSE: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "reverse",
    long: "ncdu-reverse",
    short: None,
    help: STRINGS.flags.ncdu_reverse,
    default: false,
};

pub static NCDU_FOLDERS_FIRST: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "folders-first",
    long: "ncdu-folders-first",
    short: None,
    help: STRINGS.flags.ncdu_folders_first,
    default: false,
};

pub static NCDU_SHOW_ITEMS: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "show-items",
    long: "ncdu-show-items",
    short: None,
    help: STRINGS.flags.ncdu_show_items,
    default: false,
};

pub static NCDU_SHOW_MODIFIED: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "show-modified",
    long: "ncdu-show-modified",
    short: None,
    help: STRINGS.flags.ncdu_show_modified,
    default: false,
};

pub static NCDU_SHOW_ADDED: Setting<bool> = Setting {
    group: Group::Ncdu,
    key: "show-added",
    long: "ncdu-show-added",
    short: None,
    help: STRINGS.flags.ncdu_show_added,
    default: false,
};

pub static NCDU_HIDDEN: Setting<Hidden> = Setting {
    group: Group::Ncdu,
    key: "hidden",
    long: "ncdu-hidden",
    short: None,
    help: STRINGS.flags.ncdu_hidden,
    default: Hidden::Show,
};

pub static READ_ONLY: Setting<bool> = Setting {
    group: Group::Changes,
    key: "read-only",
    long: "read-only",
    short: None,
    help: STRINGS.flags.read_only,
    default: false,
};

pub static DUPLICATES_MIN_SIZE: Setting<Size> = Setting {
    group: Group::Duplicates,
    key: "min-size",
    long: "duplicates-min-size",
    short: None,
    help: STRINGS.flags.duplicates_min_size,
    default: Size(1 << 20),
};

pub static DUPLICATES_PARANOID: Setting<bool> = Setting {
    group: Group::Duplicates,
    key: "paranoid",
    long: "duplicates-paranoid",
    short: None,
    help: STRINGS.flags.duplicates_paranoid,
    default: false,
};

pub static DUPLICATES_SAME_LAYOUT: Setting<bool> = Setting {
    group: Group::Duplicates,
    key: "same-layout",
    long: "duplicates-same-layout",
    short: None,
    help: STRINGS.flags.duplicates_same_layout,
    default: false,
};

pub static DUPLICATES_REFERENCE: Setting<Paths> = Setting {
    group: Group::Duplicates,
    key: "reference",
    long: "duplicates-reference",
    short: None,
    help: STRINGS.flags.duplicates_reference,
    default: Paths(Vec::new()),
};

pub static DUPLICATES_ORIGINAL: Setting<Original> = Setting {
    group: Group::Duplicates,
    key: "original",
    long: "duplicates-original",
    short: None,
    help: STRINGS.flags.duplicates_original,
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

/// What resolving the settings found wrong.
#[derive(Debug, Default)]
pub struct Problems {
    /// Unknown keys, and values that can't be read, the default used.
    pub warnings: Vec<Problem>,
    /// Values that can't be read of settings that guard what may be
    /// deleted, which tss doesn't start without.
    pub errors: Vec<Problem>,
}

/// Something wrong in the config file, in words.
#[derive(Debug)]
pub struct Problem {
    /// For the user: which file, and what it says there.
    pub said: String,
    /// For the log, which names no file or folder: neither the config file
    /// nor what a setting, which may be one, was given.
    pub logged: String,
}

/// What the log calls the config file.
pub(crate) const THE_FILE: &str = "the config file";

/// The settings that guard what may be deleted, by group and key: one
/// written wrong in the config file stops tss rather than leave it at its
/// default, which guards less. Comparing bytes is one: it is what may make
/// two files copies.
fn guarding() -> [(Group, &'static str); 4] {
    [
        (READ_ONLY.group, READ_ONLY.key),
        (PROTECT.group, PROTECT.key),
        (DUPLICATES_REFERENCE.group, DUPLICATES_REFERENCE.key),
        (DUPLICATES_PARANOID.group, DUPLICATES_PARANOID.key),
    ]
}

/// Whether the setting `key` of `group` guards what may be deleted.
pub(crate) fn guards(group: Group, key: &str) -> bool {
    guarding().contains(&(group, key))
}

/// The keys of the settings that guard what may be deleted, in whatever
/// group.
pub(crate) fn guard_keys() -> [&'static str; 4] {
    guarding().map(|(_, k)| k)
}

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
    &SSH,
    &THEME,
    &MOUSE,
    &NCDU_BARS,
    &NCDU_SORT,
    &NCDU_REVERSE,
    &NCDU_FOLDERS_FIRST,
    &NCDU_SHOW_ITEMS,
    &NCDU_SHOW_MODIFIED,
    #[cfg(target_os = "macos")]
    &NCDU_SHOW_ADDED,
    &NCDU_HIDDEN,
    &DUPLICATES_MIN_SIZE,
    &DUPLICATES_PARANOID,
    &DUPLICATES_SAME_LAYOUT,
    &DUPLICATES_REFERENCE,
    &DUPLICATES_ORIGINAL,
    &READ_ONLY,
    &PROTECT,
];

/// Settings tss once had, by group and key: the Tree tab's, and the mode,
/// which went with it; and where deleted items went, now chosen with `d`
/// or `D` each time. A config file naming one still loads; the key is
/// ignored, and logged rather than reported as a mistake.
pub static RETIRED: &[(&str, &str)] = &[
    ("changes", "delete"),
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
        problems: &mut Problems,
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
                    .help(fill(STRINGS.flags.turn_off, &[("flag", &self.long)]))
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
        problems: &mut Problems,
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
                Err(e) => {
                    // Its default would guard less than was asked for.
                    let (words, into) = if guards(self.group, self.key) {
                        (STRINGS.config.bad_guard, &mut problems.errors)
                    } else {
                        (STRINGS.config.bad_value, &mut problems.warnings)
                    };
                    let says = |at: &dyn Display, error: &str| {
                        let (key, group) = (self.key, self.group.key());
                        fill(
                            words,
                            &[("at", at), ("key", &key), ("group", &group), ("error", &error)],
                        )
                    };
                    into.push(Problem {
                        said: says(&file.expect("read from it").path().display(), &e),
                        logged: says(&THE_FILE, "its value can't be used"),
                    });
                }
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
    /// used: unknown keys and values that can't be read, warned of, and
    /// values of settings that guard what may be deleted, which stop tss.
    pub fn resolve(matches: &ArgMatches, file: Option<&ConfigFile>) -> (Settings, Problems) {
        let mut problems = file.map(ConfigFile::unknown_keys).unwrap_or_default();
        let values = ALL
            .iter()
            .map(|s| ((s.group(), s.key()), s.resolve(matches, file, &mut problems)))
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
        (settings, problems)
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

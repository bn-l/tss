//! Every setting, defined once (plan, section 11): its flag, its key in the
//! config file, its help and its default. The command line and the config
//! file are both made from these definitions, and from phase 5 so are the
//! options drawer and the help screen, so none of them can disagree.
//!
//! A setting is a typed [`Setting`]: `settings.get(&THREADS)` is a
//! [`Threads`]. [`ALL`] lists them for whatever needs every one.

use std::any::Any;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::Value as Json;

use crate::file::ConfigFile;

/// The groups settings come in: a heading in `--help`, and an object in the
/// config file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Scan,
}

impl Group {
    /// The group's object in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Group::Scan => "scan",
        }
    }

    /// The group's heading in `--help`.
    pub fn heading(self) -> &'static str {
        match self {
            Group::Scan => "Scanning",
        }
    }
}

/// What a setting's values are, and how to read one from the command line
/// and from the config file.
pub trait Value: Clone + Send + Sync + 'static {
    /// The placeholder `--help` shows for the value, or `None` for a switch,
    /// whose flag takes no value and turns it on.
    const PLACEHOLDER: Option<&'static str>;

    /// Reads a value given on the command line.
    fn parse(text: &str) -> Result<Self, String>;

    /// Reads a value from the config file.
    fn from_json(json: &Json) -> Result<Self, String>;

    /// The value a switch's flag gives.
    fn on() -> Self {
        unreachable!("only a switch has a flag without a value")
    }
}

impl Value for bool {
    const PLACEHOLDER: Option<&'static str> = None;

    fn parse(text: &str) -> Result<bool, String> {
        text.parse().map_err(|_| format!("{text:?} isn't true or false"))
    }

    fn from_json(json: &Json) -> Result<bool, String> {
        json.as_bool().ok_or_else(|| format!("{json} isn't true or false"))
    }

    fn on() -> bool {
        true
    }
}

/// How many threads to scan with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Threads {
    /// Chosen for the machine and its storage (plan, section 4.5).
    Auto,
    Count(NonZeroUsize),
}

impl Value for Threads {
    const PLACEHOLDER: Option<&'static str> = Some("N|auto");

    fn parse(text: &str) -> Result<Threads, String> {
        match text {
            "auto" => Ok(Threads::Auto),
            n => n
                .parse()
                .map(Threads::Count)
                .map_err(|_| format!("{n:?} isn't auto or a number above 0")),
        }
    }

    fn from_json(json: &Json) -> Result<Threads, String> {
        match json {
            Json::String(s) => Threads::parse(s),
            Json::Number(n) => n
                .as_u64()
                .and_then(|n| NonZeroUsize::new(usize::try_from(n).ok()?))
                .map(Threads::Count)
                .ok_or_else(|| format!("{n} isn't a number above 0")),
            other => Err(format!("{other} isn't \"auto\" or a number")),
        }
    }
}

/// A length of time, given in whole seconds.
impl Value for Duration {
    const PLACEHOLDER: Option<&'static str> = Some("SECS");

    fn parse(text: &str) -> Result<Duration, String> {
        text.parse()
            .map(Duration::from_secs)
            .map_err(|_| format!("{text:?} isn't a whole number of seconds"))
    }

    fn from_json(json: &Json) -> Result<Duration, String> {
        json.as_u64()
            .map(Duration::from_secs)
            .ok_or_else(|| format!("{json} isn't a whole number of seconds"))
    }
}

/// One setting.
#[derive(Debug)]
pub struct Setting<T> {
    pub group: Group,
    /// Its key inside the group's object in the config file.
    pub key: &'static str,
    /// Its long flag, without the dashes.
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

pub static THREADS: Setting<Threads> = Setting {
    group: Group::Scan,
    key: "threads",
    long: "threads",
    short: Some('j'),
    help: "Scan threads [default: auto: every core, up to 8 on macOS and 16 elsewhere]",
    default: Threads::Auto,
};

pub static STALL_TIMEOUT: Setting<Duration> = Setting {
    group: Group::Scan,
    key: "stall-timeout",
    long: "stall-timeout",
    short: None,
    help: "Report a system call blocked this long [default: 10]",
    default: Duration::from_secs(10),
};

/// Every setting.
pub static ALL: &[&dyn Defined] = &[&ONE_FILE_SYSTEM, &THREADS, &STALL_TIMEOUT];

/// What every setting has, whatever the type of its values.
pub trait Defined: Sync {
    fn group(&self) -> Group;
    fn key(&self) -> &'static str;
    /// Its flag, for the command line.
    fn arg(&self) -> Arg;
    /// Its value for this run: from the command line if given there, else
    /// from the config file, else its default. A value in the config file
    /// that can't be read is reported, and the default used instead.
    fn resolve(
        &self,
        matches: &ArgMatches,
        file: Option<&ConfigFile>,
        warnings: &mut Vec<String>,
    ) -> Box<dyn Any + Send + Sync>;
}

impl<T: Value> Defined for Setting<T> {
    fn group(&self) -> Group {
        self.group
    }

    fn key(&self) -> &'static str {
        self.key
    }

    fn arg(&self) -> Arg {
        // The long flag is unique on the command line, so it is the id too.
        let arg = Arg::new(self.long)
            .long(self.long)
            .short(self.short)
            .help(self.help)
            .help_heading(self.group.heading());
        match T::PLACEHOLDER {
            None => arg.action(ArgAction::SetTrue),
            Some(placeholder) => arg
                .value_name(placeholder)
                .value_parser(T::parse as fn(&str) -> Result<T, String>),
        }
    }

    fn resolve(
        &self,
        matches: &ArgMatches,
        file: Option<&ConfigFile>,
        warnings: &mut Vec<String>,
    ) -> Box<dyn Any + Send + Sync> {
        let id = self.long;
        if matches.value_source(id) == Some(ValueSource::CommandLine) {
            let value = match T::PLACEHOLDER {
                None => T::on(),
                Some(_) => matches.get_one::<T>(id).expect("clap parsed it").clone(),
            };
            return Box::new(value);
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
        (Settings { values }, warnings)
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

/// Every setting's flag, to add to the command line.
pub fn args() -> impl Iterator<Item = Arg> {
    ALL.iter().map(|s| s.arg())
}

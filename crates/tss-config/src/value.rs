//! What settings' values are (plan, section 11): how each is read from the
//! command line and the config file, and written back to the file.

use std::num::NonZeroUsize;
use std::time::Duration;

use serde_json::Value as Json;
use tss_strings::{STRINGS, fill};

/// What a setting's values are, and how to read one from the command line
/// and from the config file, and write it back there.
pub trait Value: Clone + PartialEq + Send + Sync + 'static {
    /// The placeholder `--help` shows for the value, or `None` for a switch,
    /// whose flag takes no value: `--NAME` turns it on and `--no-NAME` off.
    const PLACEHOLDER: Option<&'static str>;

    /// Reads a value given on the command line.
    fn parse(text: &str) -> Result<Self, String>;

    /// Reads a value from the config file.
    fn from_json(json: &Json) -> Result<Self, String>;

    /// The value as the config file holds it.
    fn to_json(&self) -> Json;

    /// A list, whose flag may be given again to add to it.
    const MANY: bool = false;

    /// The values a repeated flag gave, as one: for a list.
    fn join(_values: Vec<Self>) -> Self {
        unreachable!("only a list's flag repeats")
    }

    /// The value a switch's flag gives.
    fn on() -> Self {
        unreachable!("only a switch has a flag without a value")
    }

    /// The value a switch's `--no-` flag gives.
    fn off() -> Self {
        unreachable!("only a switch has a flag without a value")
    }
}

impl Value for bool {
    const PLACEHOLDER: Option<&'static str> = None;

    fn parse(text: &str) -> Result<bool, String> {
        text.parse()
            .map_err(|_| fill(STRINGS.values.not_bool, &[("value", &format!("{text:?}"))]))
    }

    fn from_json(json: &Json) -> Result<bool, String> {
        json.as_bool()
            .ok_or_else(|| fill(STRINGS.values.not_bool, &[("value", json)]))
    }

    fn to_json(&self) -> Json {
        Json::Bool(*self)
    }

    fn on() -> bool {
        true
    }

    fn off() -> bool {
        false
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
                .map_err(|_| fill(STRINGS.values.not_threads, &[("value", &format!("{n:?}"))])),
        }
    }

    fn from_json(json: &Json) -> Result<Threads, String> {
        match json {
            Json::String(s) => Threads::parse(s),
            Json::Number(n) => n
                .as_u64()
                .and_then(|n| NonZeroUsize::new(usize::try_from(n).ok()?))
                .map(Threads::Count)
                .ok_or_else(|| fill(STRINGS.values.not_positive, &[("value", &n)])),
            other => Err(fill(STRINGS.values.not_auto_or_number, &[("value", &other)])),
        }
    }

    fn to_json(&self) -> Json {
        match self {
            Threads::Auto => Json::from("auto"),
            Threads::Count(n) => Json::from(n.get()),
        }
    }
}

/// The longest a length of time may be: a day.
const SECS_MOST: u64 = 86_400;

/// A length of time, given in whole seconds, from 1 to a day: none would
/// give up on every folder at once, and much longer is never waited for.
impl Value for Duration {
    const PLACEHOLDER: Option<&'static str> = Some("SECS");

    fn parse(text: &str) -> Result<Duration, String> {
        let secs: u64 = text
            .parse()
            .map_err(|_| fill(STRINGS.values.not_seconds, &[("value", &format!("{text:?}"))]))?;
        seconds(secs)
    }

    fn from_json(json: &Json) -> Result<Duration, String> {
        let secs = json
            .as_u64()
            .ok_or_else(|| fill(STRINGS.values.not_seconds, &[("value", json)]))?;
        seconds(secs)
    }

    fn to_json(&self) -> Json {
        Json::from(self.as_secs())
    }
}

/// `secs` seconds, if that is from 1 to a day.
fn seconds(secs: u64) -> Result<Duration, String> {
    if (1..=SECS_MOST).contains(&secs) {
        Ok(Duration::from_secs(secs))
    } else {
        Err(fill(
            STRINGS.values.seconds_range,
            &[("value", &secs), ("most", &SECS_MOST)],
        ))
    }
}

/// Defines a setting whose value is one of a few words: the type, its words
/// on the command line and in the config file, and its default. A word its
/// placeholder leaves out is none this OS takes.
macro_rules! choices {
    ($(#[$doc:meta])* $name:ident ($placeholder:expr) {
        $($(#[$vdoc:meta])* $variant:ident = $word:literal),+ $(,)?
    } default $default:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vdoc])* $variant),+
        }

        impl $name {
            /// Every choice, in the order the options show them.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// Its word, on the command line and in the config file.
            pub fn word(self) -> &'static str {
                match self {
                    $($name::$variant => $word),+
                }
            }
        }

        impl Default for $name {
            fn default() -> $name {
                $name::$default
            }
        }

        impl Value for $name {
            const PLACEHOLDER: Option<&'static str> = Some($placeholder);

            fn parse(text: &str) -> Result<$name, String> {
                $name::ALL
                    .iter()
                    .copied()
                    .find(|c| c.word() == text && $placeholder.split('|').any(|word| word == text))
                    .ok_or_else(|| tss_strings::fill(tss_strings::STRINGS.values.not_one_of, &[("value", &format!("{text:?}")), ("choices", &$placeholder.replace('|', ", "))]))
            }

            fn from_json(json: &Json) -> Result<$name, String> {
                json.as_str()
                    .ok_or_else(|| tss_strings::fill(tss_strings::STRINGS.values.not_one_of, &[("value", json), ("choices", &$placeholder.replace('|', ", "))]))
                    .and_then($name::parse)
            }

            fn to_json(&self) -> Json {
                Json::from(self.word())
            }
        }
    };
}

choices! {
    /// The tab tss opens on.
    StartTab("ncdu|smart|duplicates") { Ncdu = "ncdu", Smart = "smart", Duplicates = "duplicates" } default Ncdu
}

choices! {
    /// The one tab shown, or all of them (plan, section 11.1).
    ShowOnly("all|ncdu|smart|duplicates") {
        All = "all",
        Ncdu = "ncdu",
        Smart = "smart",
        Duplicates = "duplicates"
    } default All
}

choices! {
    /// `always`: colour even when `NO_COLOR` is set or the output is piped;
    /// `never`: none, whatever the terminal shows.
    Colour("auto|always|never") { Auto = "auto", Always = "always", Never = "never" } default Auto
}

choices! {
    /// How many colours the terminal shows: found out, or as given.
    ColourMode("auto|16|256|truecolor") {
        Auto = "auto",
        Sixteen = "16",
        Fixed256 = "256",
        Truecolor = "truecolor",
    } default Auto
}

choices! {
    /// The characters the interface may draw with (plan, section 6.4).
    Glyphs("auto|unicode|ascii") { Auto = "auto", Unicode = "unicode", Ascii = "ascii" } default Auto
}

choices! {
    /// Whether the terminal is on another machine, reached over SSH: found
    /// out, or as given, for where the environment doesn't say.
    OverSsh("auto|yes|no") { Auto = "auto", Yes = "yes", No = "no" } default Auto
}

choices! {
    /// The interface's theme (plan, section 7.4): tss's own dark
    /// background, or the terminal's own light one; `auto`, whichever the
    /// terminal's background is.
    ColourScheme("auto|dark|light") { Auto = "auto", Dark = "dark", Light = "light" } default Auto
}

choices! {
    /// The ncdu tab's bars (plan, section 7.3).
    NcduBars("classic|purple|type") { Classic = "classic", Purple = "purple", Type = "type" } default Purple
}

/// What the lists may be sorted by here: macOS alone keeps when an item was
/// added to its folder.
const SORTS: &str = if cfg!(target_os = "macos") {
    "size|name|items|modified|added"
} else {
    "size|name|items|modified"
};

choices! {
    /// How the ncdu list is sorted.
    NcduSort(SORTS) {
        Size = "size",
        Name = "name",
        Items = "items",
        Modified = "modified",
        /// When it was put in its folder: created there, or moved there.
        Added = "added",
    } default Size
}

/// Paths, from the config file, each with `~` standing for the home folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Paths(pub Vec<std::path::PathBuf>);

impl Value for Paths {
    const PLACEHOLDER: Option<&'static str> = Some("PATH");
    const MANY: bool = true;

    fn join(values: Vec<Paths>) -> Paths {
        Paths(values.into_iter().flat_map(|p| p.0).collect())
    }

    /// An empty path would stand for every path: it is refused.
    fn parse(text: &str) -> Result<Paths, String> {
        if text.is_empty() {
            return Err(STRINGS.values.empty_path.to_owned());
        }
        Ok(Paths(vec![text.into()]))
    }

    /// Each whole or from `~`: a relative path in the config file would
    /// mean the folder tss happened to be started in.
    fn from_json(json: &Json) -> Result<Paths, String> {
        let whole = |p: &std::path::Path| p.is_absolute() || p.starts_with("~");
        json.as_array()
            .and_then(|a| {
                a.iter()
                    .map(|p| p.as_str().map(std::path::PathBuf::from).filter(|p| whole(p)))
                    .collect::<Option<Vec<_>>>()
            })
            .map(Paths)
            .ok_or_else(|| fill(STRINGS.values.not_paths, &[("value", json)]))
    }

    fn to_json(&self) -> Json {
        Json::from(
            self.0
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
        )
    }
}

choices! {
    /// Which copy of a group is proposed as the original, after one in a
    /// reference folder (plan, section 9.6).
    Original("oldest|shallowest|shortest-name") {
        Oldest = "oldest",
        Shallowest = "shallowest",
        ShortestName = "shortest-name"
    } default Oldest
}

choices! {
    /// Whether the ncdu list shows names starting with a dot.
    Hidden("show|hide") { Show = "show", Hide = "hide" } default Show
}

/// A number of bytes, given as `250M`, `1.5G`, `4KiB` or `4096`: each
/// unit is 1,024 of the one before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Size(pub u64);

impl Value for Size {
    const PLACEHOLDER: Option<&'static str> = Some("SIZE");

    fn parse(text: &str) -> Result<Size, String> {
        let t = text.trim();
        let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
        let (number, unit) = t.split_at(split);
        let n: f64 = number
            .parse()
            .map_err(|_| fill(STRINGS.values.not_size, &[("value", &format!("{text:?}"))]))?;
        let unit = unit.trim().to_ascii_uppercase();
        let bare = unit
            .strip_suffix("IB")
            .or_else(|| unit.strip_suffix('B'))
            .unwrap_or(&unit);
        let power = ["", "K", "M", "G", "T", "P"]
            .iter()
            .position(|&u| u == bare)
            .filter(|_| unit != "IB")
            .ok_or_else(|| fill(STRINGS.values.not_size_unit, &[("value", &format!("{unit:?}"))]))?;
        let bytes = n * 1024f64.powi(power as i32);
        if bytes >= u64::MAX as f64 {
            return Err(fill(STRINGS.values.too_large, &[("value", &format!("{text:?}"))]));
        }
        Ok(Size(bytes.round() as u64))
    }

    fn from_json(json: &Json) -> Result<Size, String> {
        match json {
            Json::String(s) => Size::parse(s),
            Json::Number(n) => n
                .as_u64()
                .map(Size)
                .ok_or_else(|| fill(STRINGS.values.not_bytes, &[("value", &n)])),
            other => Err(fill(STRINGS.values.not_size, &[("value", &other)])),
        }
    }

    fn to_json(&self) -> Json {
        Json::from(self.0)
    }
}

/// The most memory the tree may take (`--memory-limit`, plan section 5.6):
/// a size, or `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryLimit(pub Option<u64>);

impl MemoryLimit {
    /// The least a limit may be: near nothing, an empty tree is already
    /// over, and every folder closed would be folded again.
    pub const LEAST: u64 = 64 << 10;

    fn at_least_the_least(size: Size) -> Result<MemoryLimit, String> {
        if size.0 < MemoryLimit::LEAST {
            return Err(fill(STRINGS.values.below_memory_limit, &[("value", &size.0)]));
        }
        Ok(MemoryLimit(Some(size.0)))
    }
}

impl Value for MemoryLimit {
    const PLACEHOLDER: Option<&'static str> = Some("SIZE|none");

    fn parse(text: &str) -> Result<MemoryLimit, String> {
        if text.trim().eq_ignore_ascii_case("none") {
            return Ok(MemoryLimit(None));
        }
        Size::parse(text).and_then(MemoryLimit::at_least_the_least)
    }

    fn from_json(json: &Json) -> Result<MemoryLimit, String> {
        match json {
            Json::String(s) => MemoryLimit::parse(s),
            Json::Null => Ok(MemoryLimit(None)),
            other => Size::from_json(other).and_then(MemoryLimit::at_least_the_least),
        }
    }

    fn to_json(&self) -> Json {
        self.0.map_or_else(|| Json::from("none"), Json::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_limit_is_a_size_or_none() {
        // Act
        let read: Vec<Result<MemoryLimit, String>> = ["1G", "none", "NONE", "x"]
            .iter()
            .map(|t| MemoryLimit::parse(t))
            .collect();

        // Assert
        assert_eq!(read[0], Ok(MemoryLimit(Some(1 << 30))));
        assert_eq!(read[1], Ok(MemoryLimit(None)));
        assert_eq!(read[2], Ok(MemoryLimit(None)));
        assert!(read[3].is_err());
        assert_eq!(MemoryLimit(None).to_json(), Json::from("none"));
    }

    #[test]
    fn a_choice_reads_its_word_and_writes_it_back_and_names_the_others_when_wrong() {
        // Act
        let read = NcduBars::parse("classic");
        let from_file = NcduBars::from_json(&Json::from("type"));
        let wrong = NcduBars::parse("blue");

        // Assert
        assert_eq!(read, Ok(NcduBars::Classic));
        assert_eq!(from_file.map(|b| b.to_json()), Ok(Json::from("type")));
        assert_eq!(wrong, Err("\"blue\" isn't one of classic, purple, type".to_owned()));
    }

    #[test]
    fn sizes_read_with_or_without_units_in_1024s() {
        // Act
        let read: Vec<Result<u64, String>> = ["4096", "250M", "1.5G", "4KiB", "2 gb", "1T"]
            .iter()
            .map(|t| Size::parse(t).map(|s| s.0))
            .collect();

        // Assert
        assert_eq!(
            read,
            [Ok(4096), Ok(250 << 20), Ok(3 << 29), Ok(4096), Ok(2 << 30), Ok(1 << 40)]
        );
        for bad in ["", "M", "12X", "1iB", "-3M", "99999999999P"] {
            assert!(Size::parse(bad).is_err(), "{bad:?} read as a size");
        }
    }

    #[test]
    fn values_that_would_misbehave_are_refused_from_flags_and_the_file_alike() {
        // Act
        let stall = |t: &str| Duration::parse(t).is_ok();
        let stall_json = |j: Json| Duration::from_json(&j).is_ok();
        let limit = |t: &str| MemoryLimit::parse(t).map(|m| m.0);

        // Assert: no stall timeout of nothing or past a day; no empty path;
        // no memory limit near nothing.
        assert!(stall("1") && stall("86400"));
        assert!(!stall("0") && !stall("86401") && !stall("18446744073709551615"));
        assert!(!stall_json(Json::from(0)) && stall_json(Json::from(30)));
        assert!(Paths::parse("").is_err());
        assert!(Paths::from_json(&serde_json::json!(["~/a", ""])).is_err());
        assert_eq!(limit("none"), Ok(None));
        assert_eq!(limit("64K"), Ok(Some(64 << 10)));
        assert!(limit("0").is_err() && limit("20").is_err());
        assert!(MemoryLimit::from_json(&Json::from(0)).is_err());
    }
}

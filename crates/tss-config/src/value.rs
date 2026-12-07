//! What settings' values are (plan, section 11): how each is read from the
//! command line and the config file, and written back to the file.

use std::num::NonZeroUsize;
use std::time::Duration;

use serde_json::Value as Json;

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
        text.parse().map_err(|_| format!("{text:?} isn't true or false"))
    }

    fn from_json(json: &Json) -> Result<bool, String> {
        json.as_bool().ok_or_else(|| format!("{json} isn't true or false"))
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
            .map_err(|_| format!("{text:?} isn't a whole number of seconds"))?;
        seconds(secs)
    }

    fn from_json(json: &Json) -> Result<Duration, String> {
        let secs = json
            .as_u64()
            .ok_or_else(|| format!("{json} isn't a whole number of seconds"))?;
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
        Err(format!("{secs} seconds isn't from 1 to {SECS_MOST}"))
    }
}

/// How many levels the map opens below the folder on screen: 1 to 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detail(u8);

impl Detail {
    pub const MOST: u8 = 8;
    /// Three levels, the map's default (plan, section 7.2).
    pub const DEFAULT: Detail = Detail(3);

    /// `levels`, held between 1 and [`Detail::MOST`].
    pub fn new(levels: u8) -> Detail {
        Detail(levels.clamp(1, Detail::MOST))
    }

    pub fn levels(self) -> u8 {
        self.0
    }
}

impl Value for Detail {
    const PLACEHOLDER: Option<&'static str> = Some("1-8");

    fn parse(text: &str) -> Result<Detail, String> {
        text.parse::<u8>()
            .ok()
            .filter(|n| (1..=Detail::MOST).contains(n))
            .map(Detail)
            .ok_or_else(|| format!("{text:?} isn't a number from 1 to {}", Detail::MOST))
    }

    fn from_json(json: &Json) -> Result<Detail, String> {
        json.as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| (1..=Detail::MOST).contains(n))
            .map(Detail)
            .ok_or_else(|| format!("{json} isn't a number from 1 to {}", Detail::MOST))
    }

    fn to_json(&self) -> Json {
        Json::from(self.0)
    }
}

/// Defines a setting whose value is one of a few words: the type, its words
/// on the command line and in the config file, and its default.
macro_rules! choices {
    ($(#[$doc:meta])* $name:ident ($placeholder:literal) {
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
                    .find(|c| c.word() == text)
                    .ok_or_else(|| format!("{text:?} isn't one of {}", $placeholder.replace('|', ", ")))
            }

            fn from_json(json: &Json) -> Result<$name, String> {
                json.as_str()
                    .ok_or_else(|| format!("{json} isn't one of {}", $placeholder.replace('|', ", ")))
                    .and_then($name::parse)
            }

            fn to_json(&self) -> Json {
                Json::from(self.word())
            }
        }
    };
}

choices! {
    /// Flashy, the look with its fallbacks, or Simple: no colour and no
    /// Tree, in any terminal (plan, section 7.4).
    Mode("flashy|simple") { Simple = "simple", Flashy = "flashy" } default Flashy
}

choices! {
    /// The tab tss opens on.
    StartTab("tree|ncdu|duplicates") { Tree = "tree", Ncdu = "ncdu", Duplicates = "duplicates" } default Tree
}

choices! {
    /// The one tab shown, or all of them (plan, section 11.1).
    ShowOnly("tree|ncdu|duplicates") {
        All = "all",
        Tree = "tree",
        Ncdu = "ncdu",
        Duplicates = "duplicates"
    } default All
}

/// The most frames a second an animation draws: 1 to 240.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fps(u16);

impl Fps {
    pub const MOST: u16 = 240;
    pub const DEFAULT: Fps = Fps(60);
    /// Over ssh, where a frame can be hundreds of kilobytes (section 6.2).
    pub const SSH: Fps = Fps(30);

    pub fn get(self) -> u16 {
        self.0
    }
}

impl Value for Fps {
    const PLACEHOLDER: Option<&'static str> = Some("N");

    fn parse(text: &str) -> Result<Fps, String> {
        text.parse::<u16>()
            .ok()
            .filter(|n| (1..=Fps::MOST).contains(n))
            .map(Fps)
            .ok_or_else(|| format!("{text:?} isn't a number from 1 to {}", Fps::MOST))
    }

    fn from_json(json: &Json) -> Result<Fps, String> {
        json.as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| (1..=Fps::MOST).contains(n))
            .map(Fps)
            .ok_or_else(|| format!("{json} isn't a number from 1 to {}", Fps::MOST))
    }

    fn to_json(&self) -> Json {
        Json::from(self.0)
    }
}

choices! {
    /// `always`: colour even when `NO_COLOR` is set or the output is piped.
    Colour("auto|always") { Auto = "auto", Always = "always" } default Auto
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
    /// The tree's colours: SpaceSniffer's purple, or each file type its own
    /// hue (plan, section 7.4).
    TreeColours("purple|type") { Purple = "purple", Type = "type" } default Purple
}

choices! {
    /// How the map is laid out (plan, section 7.2).
    TreeLayout("squarified|spacemonger") { Squarified = "squarified", SpaceMonger = "spacemonger" } default Squarified
}

choices! {
    /// The ncdu tab's bars (plan, section 8.2).
    NcduBars("classic|purple|type") { Classic = "classic", Purple = "purple", Type = "type" } default Purple
}

choices! {
    /// How the ncdu list is sorted.
    NcduSort("size|name|items|modified") { Size = "size", Name = "name", Items = "items", Modified = "modified" } default Size
}

choices! {
    /// Where deleted items go: the Trash, or nowhere (plan, section 8.6).
    Delete("trash|permanent") { Trash = "trash", Permanent = "permanent" } default Trash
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
            return Err("an empty path".to_owned());
        }
        Ok(Paths(vec![text.into()]))
    }

    fn from_json(json: &Json) -> Result<Paths, String> {
        json.as_array()
            .and_then(|a| {
                a.iter()
                    .map(|p| p.as_str().filter(|s| !s.is_empty()).map(Into::into))
                    .collect::<Option<Vec<_>>>()
            })
            .map(Paths)
            .ok_or_else(|| format!("{json} isn't a list of paths, none of them empty"))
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
            .map_err(|_| format!("{text:?} isn't a size such as 250M or 1G"))?;
        let unit = unit.trim().to_ascii_uppercase();
        let bare = unit
            .strip_suffix("IB")
            .or_else(|| unit.strip_suffix('B'))
            .unwrap_or(&unit);
        let power = ["", "K", "M", "G", "T", "P"]
            .iter()
            .position(|&u| u == bare)
            .filter(|_| unit != "IB")
            .ok_or_else(|| format!("{unit:?} isn't a unit of size: K, M, G, T or P"))?;
        let bytes = n * 1024f64.powi(power as i32);
        if bytes >= u64::MAX as f64 {
            return Err(format!("{text:?} is too large"));
        }
        Ok(Size(bytes.round() as u64))
    }

    fn from_json(json: &Json) -> Result<Size, String> {
        match json {
            Json::String(s) => Size::parse(s),
            Json::Number(n) => n
                .as_u64()
                .map(Size)
                .ok_or_else(|| format!("{n} isn't a number of bytes")),
            other => Err(format!("{other} isn't a size such as \"250M\"")),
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
            return Err(format!("{} bytes is below the least memory limit, 64K", size.0));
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
    fn detail_takes_one_to_eight_levels() {
        // Act
        let read: Vec<bool> = ["0", "1", "8", "9", "x"]
            .iter()
            .map(|t| Detail::parse(t).is_ok())
            .collect();

        // Assert
        assert_eq!(read, [false, true, true, false, false]);
        assert_eq!(Detail::new(20).levels(), 8);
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

//! Plausible random names, and the odd names every view must survive.
//!
//! Generated names use ASCII letters, digits, spaces, dots, dashes and
//! underscores only, so the only odd names in a tree are the planted ones.

use crate::rng::Rng;

const ADJECTIVES: &[&str] = &[
    "amber", "bold", "brisk", "calm", "cobalt", "coral", "crisp", "deep", "dusty", "eager", "early", "faded", "fierce",
    "frozen", "gentle", "golden", "hollow", "humble", "icy", "ivory", "jagged", "jolly", "keen", "lofty", "lucky",
    "lunar", "mellow", "misty", "narrow", "noble", "olive", "pale", "polar", "quick", "quiet", "rapid", "rusty",
    "silver", "solar", "stormy", "sunny", "tender", "tidy", "upper", "urban", "velvet", "vivid", "wild", "windy",
    "young",
];

const NOUNS: &[&str] = &[
    "anchor", "basalt", "beacon", "canyon", "cedar", "delta", "dune", "ember", "estuary", "falcon", "fern", "fjord",
    "glacier", "grove", "harbor", "heron", "inlet", "island", "jetty", "juniper", "kelp", "kestrel", "lagoon",
    "lantern", "ledge", "marble", "meadow", "mesa", "nebula", "nectar", "oasis", "orchid", "otter", "pebble", "pine",
    "prairie", "quarry", "reef", "sparrow", "summit", "thicket", "tundra", "umbra", "valley", "vortex", "wharf",
    "willow", "yarrow", "zephyr", "harrier",
];

pub(crate) const PLACES: &[&str] = &[
    "Accra", "Bergen", "Cusco", "Dakar", "Galway", "Hanoi", "Hobart", "Izmir", "Jaipur", "Krakow", "Kyoto", "Lima",
    "Lisbon", "Lyon", "Malmo", "Oslo", "Perth", "Porto", "Quito", "Tallinn",
];

/// Reverse-DNS names of made-up apps, on `example` domains.
pub(crate) const APPS: &[&str] = &[
    "com.example.notes",
    "com.example.studio",
    "com.example.mail",
    "com.example.browser",
    "com.example.music",
    "com.example.chat",
    "com.example.photos",
    "com.example.maps",
    "org.example.editor",
    "org.example.player",
    "io.example.sync",
    "io.example.design",
    "net.example.terminal",
    "dev.example.ide",
];

pub(crate) const NPM_PACKAGES: &[&str] = &[
    "lodash",
    "react",
    "react-dom",
    "typescript",
    "esbuild",
    "vite",
    "rollup",
    "webpack",
    "eslint",
    "prettier",
    "postcss",
    "tailwindcss",
    "jest",
    "vitest",
    "axios",
    "zod",
    "date-fns",
    "chalk",
    "commander",
    "yargs",
    "semver",
    "glob",
    "minimatch",
    "rxjs",
    "three",
    "d3",
    "sharp",
    "next",
    "svelte",
    "vue",
    "undici",
    "ws",
    "uuid",
];

pub(crate) const CRATES: &[&str] = &[
    "serde",
    "tokio",
    "ratatui",
    "clap",
    "regex",
    "syn",
    "quote",
    "rayon",
    "crossbeam",
    "hyper",
    "rustls",
    "tracing",
    "anyhow",
    "thiserror",
    "rand",
    "itertools",
    "bytes",
    "futures",
    "libc",
    "memchr",
];

/// `quiet-harbor`
pub(crate) fn pair(r: &mut Rng) -> String {
    format!("{}-{}", r.pick(ADJECTIVES), r.pick(NOUNS))
}

/// `quiet-harbor-0412.ext`
pub(crate) fn file(r: &mut Rng, ext: &str) -> String {
    format!("{}-{:04}.{ext}", pair(r), r.range(0, 10_000))
}

/// `Quiet Harbor`
pub(crate) fn title(r: &mut Rng) -> String {
    format!("{} {}", capitalised(r.pick(ADJECTIVES)), capitalised(r.pick(NOUNS)))
}

/// `QuietHarbor`
pub(crate) fn camel(r: &mut Rng) -> String {
    title(r).replace(' ', "")
}

/// Lowercase hexadecimal of `digits` digits.
pub(crate) fn hex(r: &mut Rng, digits: usize) -> String {
    let full = format!("{:016x}{:016x}", r.next_u64(), r.next_u64());
    full[..digits.min(32)].to_string()
}

/// `notes` → `Notes`.
pub(crate) fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

/// `n` random lowercase letters.
pub(crate) fn letters(r: &mut Rng, n: usize) -> String {
    (0..n).map(|_| char::from(b'a' + r.range(0, 26) as u8)).collect()
}

/// What a name needs from the file system it is written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Any file system takes it.
    Nothing,
    /// It contains control characters, which Windows refuses.
    ControlCharacters,
    /// It isn't valid UTF-8, which APFS and Windows refuse.
    AnyBytes,
}

/// Which odd names a destination accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameRules {
    pub control_characters: bool,
    pub any_bytes: bool,
}

impl NameRules {
    /// Every name: Linux file systems and the in-memory file system.
    pub const ANY: NameRules = NameRules {
        control_characters: true,
        any_bytes: true,
    };
    /// APFS: valid UTF-8 only.
    pub const APFS: NameRules = NameRules {
        control_characters: true,
        any_bytes: false,
    };
    /// NTFS through Windows: no control characters, valid Unicode only.
    pub const WINDOWS: NameRules = NameRules {
        control_characters: false,
        any_bytes: false,
    };

    /// The rules of the usual file system on the platform this runs on.
    pub const fn native() -> NameRules {
        if cfg!(target_os = "macos") {
            NameRules::APFS
        } else if cfg!(windows) {
            NameRules::WINDOWS
        } else {
            NameRules::ANY
        }
    }

    pub fn allows(self, needs: Needs) -> bool {
        match needs {
            Needs::Nothing => true,
            Needs::ControlCharacters => self.control_characters,
            Needs::AnyBytes => self.any_bytes,
        }
    }
}

/// Names that must be shown escaped, measured carefully or cut short, with
/// what each needs from the file system.
pub(crate) fn odd() -> Vec<(Vec<u8>, Needs)> {
    let long = format!("{}.zip", "a-very-long-file-name-that-keeps-going".repeat(5));
    // 255 bytes, the longest name APFS, ext4 and NTFS all take.
    let longest = format!("{}.txt", "x".repeat(251));
    vec![
        (b"\x1b[31mred-alert\x1b[0m.txt".to_vec(), Needs::ControlCharacters),
        (b"line\nbreak.txt".to_vec(), Needs::ControlCharacters),
        (b"invalid-\xff\xfe-utf8.bin".to_vec(), Needs::AnyBytes),
        ("naïve café menu.pdf".into(), Needs::Nothing),
        ("日本語のファイル名.pdf".into(), Needs::Nothing),
        ("🎉 party mix.mp3".into(), Needs::Nothing),
        // A family emoji: four code points joined by zero-width joiners.
        ("👨\u{200d}👩\u{200d}👧 family.jpg".into(), Needs::Nothing),
        ("right-to-left \u{202e}fdp.exe".into(), Needs::Nothing),
        (long.into_bytes(), Needs::Nothing),
        (longest.into_bytes(), Needs::Nothing),
        (b"-starts-with-dash.txt".to_vec(), Needs::Nothing),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_are_plain_ascii() {
        // Arrange
        let mut r = Rng::new(5);

        // Act
        let names: Vec<String> = (0..2_000)
            .flat_map(|_| {
                [
                    pair(&mut r),
                    file(&mut r, "mkv"),
                    title(&mut r),
                    camel(&mut r),
                    hex(&mut r, 16),
                ]
            })
            .collect();

        // Assert
        let plain = |c: char| c.is_ascii_alphanumeric() || " .-_".contains(c);
        let bad: Vec<&String> = names.iter().filter(|n| !n.chars().all(plain)).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }

    #[test]
    fn odd_names_fit_every_file_system_limit_and_say_what_they_need() {
        // Arrange
        let odd = odd();

        // Act
        let utf8 = |n: &[u8]| std::str::from_utf8(n).is_ok();
        let control = |n: &[u8]| n.iter().any(|b| b.is_ascii_control());

        // Assert
        for (name, needs) in &odd {
            let shown = String::from_utf8_lossy(name);
            assert!(name.len() <= 255, "{shown} is longer than 255 bytes");
            assert!(!name.contains(&b'/') && !name.contains(&0), "{shown} can't be a name");
            let truly = if !utf8(name) {
                Needs::AnyBytes
            } else if control(name) {
                Needs::ControlCharacters
            } else {
                Needs::Nothing
            };
            assert_eq!(*needs, truly, "{shown}");
        }
        assert!(odd.iter().any(|(n, _)| n.len() == 255), "one name is exactly 255 bytes");
    }

    #[test]
    fn each_file_system_takes_exactly_the_names_it_allows() {
        // Arrange
        let needs = [Needs::Nothing, Needs::ControlCharacters, Needs::AnyBytes];

        // Act
        let table: Vec<[bool; 3]> = [NameRules::ANY, NameRules::APFS, NameRules::WINDOWS]
            .iter()
            .map(|r| needs.map(|n| r.allows(n)))
            .collect();

        // Assert
        assert_eq!(table, [[true, true, true], [true, true, false], [true, false, false]]);
    }
}

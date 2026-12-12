//! Where tss keeps its files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tss_strings::STRINGS;

/// Where tss reads and writes its own files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locations {
    /// The config file (section 11.2).
    pub config: PathBuf,
    /// The folder for saved scans and file hashes (sections 9.4 and 10.2).
    pub cache: PathBuf,
    /// The log file (section 12.7).
    pub log: PathBuf,
    /// Where deleted items go. `None` means the system's Trash.
    pub trash: Option<PathBuf>,
}

/// The platforms whose conventions decide the default locations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    /// Linux and other Unix systems, which follow the XDG base directories.
    Unix,
    Windows,
}

impl Platform {
    /// The platform this runs on.
    pub const fn current() -> Platform {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LocationError {
    #[error("{}", tss_strings::fill(STRINGS.config.no_home, &[("variable", .0), ("what", .1)]))]
    NoHome(&'static str, &'static str),
}

/// The environment variables that override each location.
const CONFIG_VAR: &str = "TSS_CONFIG_PATH";
const CACHE_VAR: &str = "TSS_CACHE_DIR";
const LOG_VAR: &str = "TSS_LOG";
const TRASH_VAR: &str = "TSS_TRASH_DIR";

impl Locations {
    /// The locations for this process: each `TSS_*` variable that is set
    /// wins, and the platform's conventions decide the rest.
    ///
    /// As root they are root's own, from the user database: `sudo` can
    /// pass on another user's `HOME` (macOS does by default) and XDG
    /// folders, and files root wrote there would sit where that user can
    /// put links (plan, section 10.2). Only the `TSS_*` variables, set on
    /// purpose, still say where.
    pub fn from_env() -> Result<Locations, LocationError> {
        Locations::for_user(
            Platform::current(),
            tss_os::user::is_root(),
            |name| std::env::var_os(name),
            std::env::home_dir(),
            tss_os::user::root_home,
        )
    }

    /// As [`Locations::from_env`] says, for a process that is `root` or
    /// not, with its environment, home folder, and root's.
    fn for_user(
        platform: Platform,
        root: bool,
        var: impl Fn(&str) -> Option<OsString>,
        home: Option<PathBuf>,
        root_home: impl FnOnce() -> Option<PathBuf>,
    ) -> Result<Locations, LocationError> {
        if root {
            let only_tss = |name: &str| name.starts_with("TSS_").then(|| var(name)).flatten();
            return Locations::resolve(platform, only_tss, root_home());
        }
        Locations::resolve(platform, var, home)
    }

    /// The locations on `platform`, given its environment variables and home
    /// folder. Separate from [`Locations::from_env`] so every platform can be
    /// tested anywhere.
    pub fn resolve(
        platform: Platform,
        var: impl Fn(&str) -> Option<OsString>,
        home: Option<PathBuf>,
    ) -> Result<Locations, LocationError> {
        let env = Env { var: &var, home };
        Ok(Locations {
            config: match env.set(CONFIG_VAR) {
                Some(path) => path,
                None => env.default_config(platform)?,
            },
            cache: match env.set(CACHE_VAR) {
                Some(path) => path,
                None => env.default_cache(platform)?,
            },
            log: match env.set(LOG_VAR) {
                Some(path) => path,
                None => env.default_log(platform)?,
            },
            trash: env.set(TRASH_VAR),
        })
    }
}

struct Env<'a> {
    var: &'a dyn Fn(&str) -> Option<OsString>,
    home: Option<PathBuf>,
}

impl Env<'_> {
    /// A variable's value as a path, if it is set and not empty.
    fn set(&self, name: &str) -> Option<PathBuf> {
        (self.var)(name).filter(|v| !v.is_empty()).map(PathBuf::from)
    }

    /// An XDG base directory: its variable if that holds an absolute path,
    /// as the specification requires, otherwise `fallback` in the home folder.
    fn xdg(&self, name: &str, fallback: &str, var: &'static str, what: &'static str) -> Result<PathBuf, LocationError> {
        match self.set(name).filter(|p| p.is_absolute()) {
            Some(dir) => Ok(dir),
            None => Ok(self.home(var, what)?.join(fallback)),
        }
    }

    /// A Windows known folder from its variable, or its usual place in the
    /// home folder.
    fn windows(
        &self,
        name: &str,
        fallback: &str,
        var: &'static str,
        what: &'static str,
    ) -> Result<PathBuf, LocationError> {
        match self.set(name) {
            Some(dir) => Ok(dir),
            None => Ok(self.home(var, what)?.join(fallback)),
        }
    }

    fn home(&self, var: &'static str, what: &'static str) -> Result<&Path, LocationError> {
        self.home.as_deref().ok_or(LocationError::NoHome(var, what))
    }

    fn default_config(&self, platform: Platform) -> Result<PathBuf, LocationError> {
        let what = STRINGS.config.config_file;
        Ok(match platform {
            // The config file is in the XDG place on macOS too (section 11.2),
            // where command-line tools keep theirs.
            Platform::MacOs | Platform::Unix => self.xdg("XDG_CONFIG_HOME", ".config", CONFIG_VAR, what)?,
            Platform::Windows => self.windows("APPDATA", "AppData/Roaming", CONFIG_VAR, what)?,
        }
        .join("tss/config.json"))
    }

    fn default_cache(&self, platform: Platform) -> Result<PathBuf, LocationError> {
        let what = STRINGS.config.cache;
        Ok(match platform {
            Platform::MacOs => self.home(CACHE_VAR, what)?.join("Library/Caches/tss"),
            Platform::Unix => self.xdg("XDG_CACHE_HOME", ".cache", CACHE_VAR, what)?.join("tss"),
            Platform::Windows => self
                .windows("LOCALAPPDATA", "AppData/Local", CACHE_VAR, what)?
                .join("tss/cache"),
        })
    }

    fn default_log(&self, platform: Platform) -> Result<PathBuf, LocationError> {
        let what = STRINGS.config.log;
        Ok(match platform {
            Platform::MacOs => self.home(LOG_VAR, what)?.join("Library/Logs/tss/tss.log"),
            Platform::Unix => self
                .xdg("XDG_STATE_HOME", ".local/state", LOG_VAR, what)?
                .join("tss/tss.log"),
            Platform::Windows => self
                .windows("LOCALAPPDATA", "AppData/Local", LOG_VAR, what)?
                .join("tss/logs/tss.log"),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn resolve(platform: Platform, vars: &[(&str, &str)], home: Option<&str>) -> Result<Locations, LocationError> {
        let vars: HashMap<String, OsString> = vars.iter().map(|(k, v)| (k.to_string(), OsString::from(v))).collect();
        Locations::resolve(platform, |name| vars.get(name).cloned(), home.map(PathBuf::from))
    }

    fn paths(l: &Locations) -> [&Path; 3] {
        [&l.config, &l.cache, &l.log]
    }

    #[test]
    fn each_tss_variable_overrides_its_location_on_every_platform() {
        for platform in [Platform::MacOs, Platform::Unix, Platform::Windows] {
            // Arrange
            let vars = [
                ("TSS_CONFIG_PATH", "target/dev-state/config.json"),
                ("TSS_CACHE_DIR", "target/dev-state/cache"),
                ("TSS_LOG", "target/dev-state/tss.log"),
                ("TSS_TRASH_DIR", "target/dev-state/trash"),
            ];

            // Act: with no home folder, so nothing can fall back to it.
            let l = resolve(platform, &vars, None).expect("every location is given");

            // Assert
            assert_eq!(
                l,
                Locations {
                    config: "target/dev-state/config.json".into(),
                    cache: "target/dev-state/cache".into(),
                    log: "target/dev-state/tss.log".into(),
                    trash: Some("target/dev-state/trash".into()),
                },
                "{platform:?}"
            );
        }
    }

    #[test]
    fn macos_keeps_the_cache_and_log_in_library_and_the_config_in_dot_config() {
        // Act
        let l = resolve(Platform::MacOs, &[], Some("/Users/a")).expect("a home folder");

        // Assert
        assert_eq!(
            paths(&l),
            [
                Path::new("/Users/a/.config/tss/config.json"),
                Path::new("/Users/a/Library/Caches/tss"),
                Path::new("/Users/a/Library/Logs/tss/tss.log"),
            ]
        );
        assert_eq!(l.trash, None, "the system's Trash");
    }

    // Whether `/x/config` is absolute depends on the system running the
    // test: on Windows it has no drive, so it isn't.
    #[test]
    #[cfg(unix)]
    fn unix_follows_the_xdg_variables_when_they_hold_absolute_paths() {
        // Arrange
        let vars = [
            ("XDG_CONFIG_HOME", "/x/config"),
            ("XDG_CACHE_HOME", "/x/cache"),
            ("XDG_STATE_HOME", "/x/state"),
        ];

        // Act
        let l = resolve(Platform::Unix, &vars, Some("/home/a")).expect("a home folder");

        // Assert
        assert_eq!(
            paths(&l),
            [
                Path::new("/x/config/tss/config.json"),
                Path::new("/x/cache/tss"),
                Path::new("/x/state/tss/tss.log"),
            ]
        );
    }

    #[test]
    fn empty_and_relative_xdg_variables_are_ignored_as_the_specification_says() {
        // Arrange
        let vars = [
            ("XDG_CONFIG_HOME", ""),
            ("XDG_CACHE_HOME", "relative/cache"),
            ("XDG_STATE_HOME", ""),
        ];

        // Act
        let l = resolve(Platform::Unix, &vars, Some("/home/a")).expect("a home folder");

        // Assert
        assert_eq!(
            paths(&l),
            [
                Path::new("/home/a/.config/tss/config.json"),
                Path::new("/home/a/.cache/tss"),
                Path::new("/home/a/.local/state/tss/tss.log"),
            ]
        );
    }

    #[test]
    fn an_empty_tss_variable_counts_as_unset() {
        // Act
        let l = resolve(
            Platform::Unix,
            &[("TSS_LOG", ""), ("TSS_TRASH_DIR", "")],
            Some("/home/a"),
        )
        .expect("home");

        // Assert
        assert_eq!(l.log, Path::new("/home/a/.local/state/tss/tss.log"));
        assert_eq!(l.trash, None);
    }

    #[test]
    fn windows_uses_its_app_data_folders() {
        // Arrange
        let vars = [
            ("APPDATA", r"C:\Users\a\AppData\Roaming"),
            ("LOCALAPPDATA", r"C:\Users\a\AppData\Local"),
        ];

        // Act
        let l = resolve(Platform::Windows, &vars, Some(r"C:\Users\a")).expect("a home folder");

        // Assert
        assert_eq!(
            l.config,
            Path::new(r"C:\Users\a\AppData\Roaming").join("tss/config.json")
        );
        assert_eq!(l.cache, Path::new(r"C:\Users\a\AppData\Local").join("tss/cache"));
        assert_eq!(l.log, Path::new(r"C:\Users\a\AppData\Local").join("tss/logs/tss.log"));
    }

    #[test]
    fn without_a_home_folder_the_error_names_the_variable_that_would_fix_it() {
        // Act
        let err = resolve(Platform::MacOs, &[("TSS_CONFIG_PATH", "c.json")], None).expect_err("no home");

        // Assert
        assert_eq!(
            err.to_string(),
            "can't find your home folder, so set TSS_CACHE_DIR to say where tss should keep its cache"
        );
    }

    #[test]
    fn without_a_home_folder_every_path_given_is_enough_on_every_platform() {
        // Arrange
        let given = [
            ("TSS_CONFIG_PATH", "/s/config.json"),
            ("TSS_CACHE_DIR", "/s/cache"),
            ("TSS_LOG", "/s/tss.log"),
        ];

        // Act
        let found: Vec<_> = [Platform::MacOs, Platform::Unix, Platform::Windows]
            .into_iter()
            .map(|p| resolve(p, &given, None).map(|l| paths(&l).map(Path::to_path_buf)))
            .collect();

        // Assert
        for f in found {
            assert_eq!(
                f.expect("no home folder needed"),
                [
                    Path::new("/s/config.json"),
                    Path::new("/s/cache"),
                    Path::new("/s/tss.log")
                ]
            );
        }
    }

    #[test]
    fn as_root_the_files_are_in_roots_home_whatever_home_and_xdg_sudo_passed_on() {
        // Arrange: sudo kept a user's HOME and XDG folders; TSS_LOG is set.
        let vars: HashMap<&str, OsString> = [
            ("XDG_CONFIG_HOME", "/home/a/.config"),
            ("XDG_CACHE_HOME", "/home/a/.cache"),
            ("XDG_STATE_HOME", "/home/a/.local/state"),
            ("TSS_LOG", "/tmp/tss.log"),
        ]
        .into_iter()
        .map(|(k, v)| (k, OsString::from(v)))
        .collect();
        let var = |name: &str| vars.get(name).cloned();

        // Act
        let root = Locations::for_user(Platform::Unix, true, var, Some("/home/a".into()), || {
            Some("/root".into())
        })
        .expect("root's home");
        let user = Locations::for_user(Platform::Unix, false, var, Some("/home/a".into()), || {
            Some("/root".into())
        })
        .expect("the user's home");

        // Assert: root's own folders, but the TSS_ variable still says where.
        assert_eq!(root.config, Path::new("/root/.config/tss/config.json"));
        assert_eq!(root.cache, Path::new("/root/.cache/tss"));
        assert_eq!(root.log, Path::new("/tmp/tss.log"));
        assert_eq!(user.cache, Path::new("/home/a/.cache/tss"));
    }
}

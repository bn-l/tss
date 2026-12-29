//! The config file (plan, section 11.2): JSON, holding one object for each
//! group of settings.

use std::fmt::Display;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json};

use tss_strings::{STRINGS, fill};

use crate::settings::{ALL, Problem, Problems, RETIRED, Setting, THE_FILE, guard_keys, guards};
use crate::value::Value;

/// What went wrong with the config file. Each says what caused it itself,
/// so none has it as a source too: a report of the chain would say it
/// twice.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{}", fill(STRINGS.config.read, &[("path", &.path.display()), ("error", .error)]))]
    Read { path: PathBuf, error: io::Error },
    #[error("{}", fill(STRINGS.config.json, &[("path", &.path.display()), ("error", .error)]))]
    Json { path: PathBuf, error: serde_json::Error },
    #[error("{}", fill(STRINGS.config.not_an_object, &[("path", &.path.display())]))]
    NotAnObject { path: PathBuf },
    #[error("{}", fill(STRINGS.config.write, &[("path", &.path.display()), ("error", .error)]))]
    Write { path: PathBuf, error: io::Error },
}

impl ConfigError {
    /// What went wrong, for the log, which names no file.
    pub fn logged(&self) -> String {
        match self {
            ConfigError::Read { error, .. } => format!("can't read {THE_FILE}: {error}"),
            ConfigError::Json { error, .. } => format!("{THE_FILE} isn't valid JSON: {error}"),
            ConfigError::NotAnObject { .. } => format!("{THE_FILE}, or a group in it, isn't an object"),
            ConfigError::Write { error, .. } => format!("can't write {THE_FILE}: {error}"),
        }
    }
}

/// A config file, as read.
#[derive(Debug)]
pub struct ConfigFile {
    path: PathBuf,
    groups: Map<String, Json>,
}

impl ConfigFile {
    /// Reads the config file at `path`, or returns `None` if there isn't one.
    ///
    /// # Errors
    ///
    /// If it can't be read, isn't JSON, or isn't a JSON object.
    pub fn read(path: &Path) -> Result<Option<ConfigFile>, ConfigError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(ConfigError::Read {
                    path: path.to_owned(),
                    error,
                });
            }
        };
        let json = serde_json::from_slice(&bytes).map_err(|error| ConfigError::Json {
            path: path.to_owned(),
            error,
        })?;
        let Json::Object(groups) = json else {
            return Err(ConfigError::NotAnObject { path: path.to_owned() });
        };
        Ok(Some(ConfigFile {
            path: path.to_owned(),
            groups,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The value of `key` in `group`, if the file sets it.
    pub fn value(&self, group: &str, key: &str) -> Option<&Json> {
        self.groups.get(group)?.get(key)
    }

    /// A message for every group and key that isn't a setting's, naming the
    /// nearest one that is, so a typo never silently does nothing. A setting
    /// tss no longer has isn't one: [`ConfigFile::retired_keys`] says those.
    /// What the file names that tss has no setting for: warned of; but
    /// one that looks meant for a setting that guards what may be deleted,
    /// put in the wrong group or misspelt, which then guards nothing, is an
    /// error, as one of those written wrong is; and so is a group of theirs
    /// that is no object, whatever it was to set being lost.
    pub fn unknown_keys(&self) -> Problems {
        let mut groups: Vec<&str> = ALL.iter().map(|s| s.group().key()).collect();
        groups.dedup();
        let holds_guards = |group: &str| {
            ALL.iter()
                .any(|s| s.group().key() == group && guards(s.group(), s.key()))
        };
        let mut out = Problems::default();
        // `guard`: what tss says besides, where it stops for it.
        let mut say = |problem: &str, with: &[(&str, &dyn Display)], guard: Option<&str>| {
            let says = |at: &dyn Display| {
                let problem = fill(problem, &[with, &[("at", at)]].concat());
                guard.map_or_else(|| problem.clone(), |g| fill(g, &[("problem", &problem)]))
            };
            let problem = Problem {
                said: says(&self.path.display()),
                logged: says(&THE_FILE),
            };
            match guard {
                Some(_) => out.errors.push(problem),
                None => out.warnings.push(problem),
            }
        };
        let (misplaced, lost) = (STRINGS.config.misplaced_guard, STRINGS.config.lost_guards);
        for (group, keys) in &self.groups {
            let retired_group = RETIRED.iter().any(|(g, _)| g == group);
            if !groups.contains(&group.as_str()) && !retired_group {
                let guard = match keys {
                    _ if meant_guard(group, &groups) => Some(misplaced),
                    Json::Object(k) if k.keys().any(|k| meant_guard(k, &[])) => Some(misplaced),
                    Json::Object(_) => None,
                    _ => closest(group, &groups).filter(|g| holds_guards(g)).map(|_| lost),
                };
                say(
                    STRINGS.config.no_group,
                    &[("group", group), ("nearest", &nearest(group, &groups))],
                    guard,
                );
                continue;
            }
            let Json::Object(keys) = keys else {
                let guard = holds_guards(group).then_some(lost);
                say(STRINGS.config.not_object, &[("group", group)], guard);
                continue;
            };
            let known: Vec<&str> = ALL
                .iter()
                .filter(|s| s.group().key() == group)
                .map(|s| s.key())
                .collect();
            let unknown =
                |k: &&String| !known.contains(&k.as_str()) && !RETIRED.contains(&(group.as_str(), k.as_str()));
            for key in keys.keys().filter(unknown) {
                let meant = closest(key, &known).is_some_and(|c| {
                    ALL.iter()
                        .any(|s| s.key() == c && s.group().key() == group && guards(s.group(), c))
                }) || meant_guard(key, &known);
                say(
                    STRINGS.config.no_setting,
                    &[("group", group), ("key", key), ("nearest", &nearest(key, &known))],
                    meant.then_some(misplaced),
                );
            }
        }
        out
    }

    /// A note for every setting the file names that tss no longer has, for
    /// the log.
    pub fn retired_keys(&self) -> Vec<String> {
        RETIRED
            .iter()
            .filter(|&&(group, key)| self.value(group, key).is_some())
            .map(|(group, key)| {
                format!("{THE_FILE}: \"{key}\" in \"{group}\" is a setting tss no longer has, so it's ignored")
            })
            .collect()
    }
}

/// "; did you mean ...?" for the word among `among` nearest to `word`, if
/// one is near enough to be a likely typo.
fn nearest(word: &str, among: &[&str]) -> String {
    closest(word, among)
        .map(|c| fill(STRINGS.config.nearest, &[("name", &c)]))
        .unwrap_or_default()
}

/// Whether `word`, a name the file uses that tss has no setting or group
/// for, is nearer the key of a setting that guards what may be deleted, in
/// any group, than any of `names`, the ones it might have meant instead.
fn meant_guard(word: &str, names: &[&str]) -> bool {
    let guards = guard_keys();
    let all: Vec<&str> = names.iter().copied().chain(guards).collect();
    closest(word, &all).is_some_and(|c| guards.contains(&c))
}

/// Of `among`, the name nearest `word`, in whatever letter case, if any is
/// near.
fn closest<'a>(word: &str, among: &[&'a str]) -> Option<&'a str> {
    let word = word.to_lowercase();
    among
        .iter()
        .map(|c| (strsim::levenshtein(&word, c), *c))
        .filter(|&(d, _)| d <= 3)
        .min()
        .map(|(_, c)| c)
}

/// Sets `setting` to `value` in the config file at `path`, creating it if
/// there isn't one, and keeping every other key, known or not, in its
/// order (plan, section 11.2). The file is written whole beside the old one
/// and then put in its place, so a crash never leaves half a file.
///
/// # Errors
///
/// If the file can't be read, isn't a JSON object, or can't be written.
pub fn save<T: Value>(path: &Path, setting: &Setting<T>, value: &T) -> Result<(), ConfigError> {
    let mut groups = match ConfigFile::read(path)? {
        Some(file) => file.groups,
        None => Map::new(),
    };
    let group = groups
        .entry(setting.group.key())
        .or_insert_with(|| Json::Object(Map::new()));
    let Json::Object(keys) = group else {
        return Err(ConfigError::NotAnObject { path: path.to_owned() });
    };
    keys.insert(setting.key.to_owned(), value.to_json());
    // Whole or not at all. A config file that is a link, as dotfile
    // managers make it, is written where it leads, so it stays a link: put
    // in its place, a file would leave the one it led to unused.
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
        _ => path.to_owned(),
    };
    let written = serde_json::to_string_pretty(&Json::Object(groups))
        .map_err(io::Error::other)
        .and_then(|text| {
            tss_os::fs::write_atomic(&target, |out| {
                out.write_all(text.as_bytes())?;
                out.write_all(b"\n")
            })
        });
    written.map(drop).map_err(|error| ConfigError::Write {
        path: path.to_owned(),
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{NCDU_BARS, READ_ONLY};
    use crate::value::NcduBars;

    #[cfg(unix)]
    #[test]
    fn a_config_file_that_is_a_link_as_a_dotfile_manager_makes_it_stays_one_and_its_target_gets_the_setting() {
        // Arrange: the config a link to a file kept elsewhere, as stow or
        // chezmoi keep it.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let kept = dir.path().join("dotfiles/tss.json");
        let path = dir.path().join("config/tss/config.json");
        fs::create_dir_all(kept.parent().expect("a folder")).expect("its folder");
        fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
        fs::write(&kept, r#"{"ncdu": {"sort": "name"}}"#).expect("the file");
        std::os::unix::fs::symlink(&kept, &path).expect("the link");

        // Act
        save(&path, &READ_ONLY, &true).expect("saved");

        // Assert: still the link, to the same file, which has both settings.
        assert!(
            fs::symlink_metadata(&path).expect("there").is_symlink(),
            "the link was replaced"
        );
        assert_eq!(fs::read_link(&path).expect("a link"), kept);
        let saved: Json = serde_json::from_str(&fs::read_to_string(&kept).expect("kept")).expect("JSON");
        assert_eq!(saved["ncdu"]["sort"], "name");
        assert_eq!(saved["changes"]["read-only"], true);
    }

    #[test]
    fn saving_a_setting_keeps_every_other_key_in_its_order_and_creates_the_file_when_missing() {
        // Arrange: a file with keys of its own, one unknown, in an order of
        // its own.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("tss/config.json");
        let fresh = dir.path().join("fresh/config.json");
        fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
        fs::write(
            &path,
            r#"{"zeta": {"x": 1}, "ncdu": {"sort": "name", "bars": "classic"}, "scan": {"threads": 3}}"#,
        )
        .expect("the file");

        // Act
        save(&path, &NCDU_BARS, &NcduBars::Type).expect("saved");
        save(&path, &READ_ONLY, &true).expect("saved");
        save(&fresh, &NCDU_BARS, &NcduBars::Classic).expect("created");

        // Assert
        let json: Json = serde_json::from_slice(&fs::read(&path).expect("read back")).expect("JSON");
        let groups: Vec<&str> = json
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(groups, ["zeta", "ncdu", "scan", "changes"]);
        let ncdu: Vec<(&str, &Json)> = json["ncdu"]
            .as_object()
            .expect("ncdu")
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        assert_eq!(ncdu, [("sort", &Json::from("name")), ("bars", &Json::from("type"))]);
        assert_eq!(json["changes"]["read-only"], Json::from(true));
        let created: Json = serde_json::from_slice(&fs::read(&fresh).expect("created")).expect("JSON");
        assert_eq!(created["ncdu"]["bars"], Json::from("classic"));
    }
}

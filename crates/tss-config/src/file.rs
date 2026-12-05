//! The config file (plan, section 11.2): JSON, holding one object for each
//! group of settings.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json};

use crate::settings::ALL;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("can't read {}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{} isn't valid JSON: {source}", .path.display())]
    Json { path: PathBuf, source: serde_json::Error },
    #[error("{} must hold a JSON object, with one object inside it for each group of settings", .path.display())]
    NotAnObject { path: PathBuf },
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
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let json = serde_json::from_slice(&bytes).map_err(|source| ConfigError::Json {
            path: path.to_owned(),
            source,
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
    /// nearest one that is, so a typo never silently does nothing.
    pub fn unknown_keys(&self) -> Vec<String> {
        let at = self.path.display();
        let mut groups: Vec<&str> = ALL.iter().map(|s| s.group().key()).collect();
        groups.dedup();
        let mut out = Vec::new();
        for (group, keys) in &self.groups {
            if !groups.contains(&group.as_str()) {
                out.push(format!("{at}: there's no group \"{group}\"{}", nearest(group, &groups)));
                continue;
            }
            let Json::Object(keys) = keys else {
                out.push(format!("{at}: \"{group}\" must be an object of settings"));
                continue;
            };
            let known: Vec<&str> = ALL
                .iter()
                .filter(|s| s.group().key() == group)
                .map(|s| s.key())
                .collect();
            for key in keys.keys().filter(|k| !known.contains(&k.as_str())) {
                out.push(format!(
                    "{at}: \"{group}\" has no setting \"{key}\"{}",
                    nearest(key, &known)
                ));
            }
        }
        out
    }
}

/// "; did you mean ...?" for the word among `among` nearest to `word`, if
/// one is near enough to be a likely typo.
fn nearest(word: &str, among: &[&str]) -> String {
    among
        .iter()
        .map(|c| (strsim::levenshtein(word, c), *c))
        .filter(|&(d, _)| d <= 3)
        .min()
        .map(|(_, c)| format!("; did you mean \"{c}\"?"))
        .unwrap_or_default()
}

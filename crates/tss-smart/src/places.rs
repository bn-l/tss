//! The places rules' paths name: `{home}`, `{cache}`, `{config}`, `{data}`,
//! `{downloads}`, `{temp}`, `{local_data}`, `{program_files}`, and
//! `{env:NAME|default}`, as dfdu has them.

use std::path::PathBuf;

use crate::Os;

/// Where the places rules name are, on one machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    home: Option<String>,
    cache: Option<String>,
    config: Option<String>,
    data: Option<String>,
    downloads: Option<String>,
    temp: Option<String>,
    local_data: Option<String>,
    program_files: Option<String>,
    /// The environment, as it was read.
    env: Vec<(String, String)>,
    /// These are this machine's: a place a variable names is looked up on
    /// its disk as a rule names it, not before, as any of them may be on a
    /// disk that no longer answers.
    on_disk: bool,
}

impl Places {
    /// This machine's, each by its real path, as the folder scanned is
    /// given: `/home` is a link on some Linux systems, and macOS's temporary
    /// folder is reached through one. A variable that isn't text names none.
    pub fn here() -> Places {
        let env = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        let home = std::env::home_dir().map(|h| h.to_string_lossy().into_owned());
        let mut here = Places::on(Os::here(), home, env);
        for place in [
            &mut here.home,
            &mut here.cache,
            &mut here.config,
            &mut here.data,
            &mut here.downloads,
            &mut here.temp,
            &mut here.local_data,
            &mut here.program_files,
        ] {
            *place = place.take().map(real);
        }
        here.on_disk = true;
        here
    }

    /// Those of a machine of `os`, its home `home`, its environment `env`.
    pub fn on(os: Os, home: Option<String>, env: Vec<(String, String)>) -> Places {
        let var = |name: &str| {
            env.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
        };
        let under = |rest: &str| home.as_ref().map(|h| format!("{h}/{rest}"));
        let (cache, config, data, local_data, temp, program_files) = match os {
            Os::MacOs => (
                under("Library/Caches"),
                under("Library/Application Support"),
                under("Library/Application Support"),
                None,
                var("TMPDIR").map(|t| t.trim_end_matches('/').to_owned()),
                None,
            ),
            Os::Linux => (
                var("XDG_CACHE_HOME").or_else(|| under(".cache")),
                var("XDG_CONFIG_HOME").or_else(|| under(".config")),
                var("XDG_DATA_HOME").or_else(|| under(".local/share")),
                None,
                var("TMPDIR").or_else(|| Some("/tmp".into())),
                None,
            ),
            Os::Windows => (
                var("LOCALAPPDATA"),
                var("APPDATA"),
                var("APPDATA"),
                var("LOCALAPPDATA"),
                var("TEMP"),
                var("ProgramFiles"),
            ),
        };
        Places {
            downloads: under("Downloads"),
            home,
            cache,
            config,
            data,
            temp,
            local_data,
            program_files,
            env,
            on_disk: false,
        }
    }

    /// The home folder, if known.
    pub fn home(&self) -> Option<PathBuf> {
        self.home.as_ref().map(PathBuf::from)
    }

    /// `pattern` with the places it names filled in; none if one isn't
    /// known here, so the pattern can't match.
    pub fn fill(&self, pattern: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = pattern;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let close = closing(&rest[open..])? + open;
            let inner = &rest[open + 1..close];
            out.push_str(&self.place(inner)?);
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
        Some(out)
    }

    /// The place `name` is, `env:NAME|default` an environment variable's
    /// value or else the default, itself a pattern.
    fn place(&self, name: &str) -> Option<String> {
        if let Some(env) = name.strip_prefix("env:") {
            let (var, default) = env.split_once('|').unwrap_or((env, ""));
            let set = self.env.iter().find(|(k, _)| k == var).map(|(_, v)| v.clone());
            return match set.filter(|v| !v.is_empty()) {
                Some(v) if self.on_disk => Some(real(v)),
                Some(v) => Some(v),
                None if default.is_empty() => None,
                None => self.fill(default),
            };
        }
        match name {
            "home" => self.home.clone(),
            "cache" => self.cache.clone(),
            "config" => self.config.clone(),
            "data" => self.data.clone(),
            "downloads" => self.downloads.clone(),
            "temp" => self.temp.clone(),
            "local_data" => self.local_data.clone(),
            "program_files" => self.program_files.clone(),
            _ => None,
        }
    }
}

/// `place` by its real path, if it is there; as it is on Windows, whose
/// real paths are in a form of their own (`\\?\`).
fn real(place: String) -> String {
    let real = place
        .starts_with('/')
        .then(|| std::fs::canonicalize(&place).ok())
        .flatten();
    real.map_or(place, |p| p.to_string_lossy().into_owned())
}

/// Where the brace opening `text` closes, braces nested inside counted.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

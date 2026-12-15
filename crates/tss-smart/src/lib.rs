//! The Smart tab's rules (plan, section 8.2): what
//! can go (caches, build output, dependencies, old installers), how safe
//! each is to delete, and which are worth suggesting.
//!
//! The rules are dfdu's 41 built-in ones, converted into Rust values
//! ([`RULES`]): nothing is parsed at start, and the compiler checks every
//! rule. [`Rules::find`] matches them against a tree, on a worker: it reads
//! the tree whole, and, for a few rules, a file's first bytes or whether a
//! link's target is there. [`suggest`] says whether a match is worth
//! suggesting, and why not.

mod builtin;
mod matcher;
mod places;
mod suggest;

#[cfg(test)]
mod tests;

pub use builtin::RULES;
pub use matcher::{At, Changed, Found, Refound, Rules};
pub use places::Places;
pub use suggest::{Checks, Why, guarded_inside, suggest, tracked_by_git};

/// An operating system a rule's paths are known on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
}

impl Os {
    /// The one tss runs on.
    pub fn here() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

/// Every system: a rule matching by name or marker alone has no paths to
/// check on a real machine.
pub const ANYWHERE: &[Os] = &[Os::MacOs, Os::Linux, Os::Windows];

/// How safe a match is to delete, safest first. A match's safety only ever
/// moves towards [`Safety::Review`] ([`Degrade`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Safety {
    /// A cache its program recreates.
    Safe,
    /// Rebuilt when needed, at a cost: a download, a recompile, a reinstall.
    Regenerable,
    /// May hold the user's work.
    Review,
    /// Only the owning tool can clean it: the tab names its command.
    Manual,
}

/// What dfdu does with a match. tss runs no tool's command: where dfdu
/// would, the tab names it ([`Native`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Delete,
    Trash,
    /// The owning tool's command.
    Native,
    /// Shown, never acted on.
    Report,
}

/// What a rule matches: folders, or files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
}

/// Path patterns, each system its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByOs {
    pub macos: &'static [&'static str],
    pub linux: &'static [&'static str],
    pub windows: &'static [&'static str],
}

impl ByOs {
    pub const NONE: ByOs = ByOs::all(&[]);

    /// The same patterns on every system.
    pub const fn all(patterns: &'static [&'static str]) -> ByOs {
        ByOs {
            macos: patterns,
            linux: patterns,
            windows: patterns,
        }
    }

    pub fn on(&self, os: Os) -> &'static [&'static str] {
        match os {
            Os::MacOs => self.macos,
            Os::Linux => self.linux,
            Os::Windows => self.windows,
        }
    }
}

/// A file a matched folder must hold, starting with `prefix`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker {
    pub file: &'static str,
    pub prefix: &'static str,
    pub required: bool,
}

/// What matches. Patterns are globs, `*` within a name and `**` across
/// folders; paths may name places ([`Places`]). Names and paths both
/// given, both must match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub kind: Kind,
    /// Its name.
    pub names: &'static [&'static str],
    /// Its whole path.
    pub paths: ByOs,
    /// Paths it must not have.
    pub exclude: ByOs,
    /// Nothing inside a match is matched again: its rule covers what it
    /// holds.
    pub stop_descent: bool,
    /// Only the outermost of nested matches.
    pub top_most: bool,
    /// Beside it, something named any of each of these; `{name_stem}` is
    /// its own name without its extensions.
    pub siblings: &'static [&'static [&'static str]],
    /// Inside it, something named any of each of these.
    pub children: &'static [&'static [&'static str]],
    pub markers: &'static [Marker],
    /// A file larger than this many bytes; 0, any size.
    pub larger_than: u64,
    /// A file not modified for this many days; 0, any age.
    pub not_modified_days: u32,
    /// A folder with nothing in it.
    pub empty: bool,
    /// A link whose target isn't there.
    pub broken_link: bool,
}

/// What keeps a match from being offered, or suggested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guard {
    /// Not while git tracks it.
    pub not_vcs_tracked: bool,
    /// Not while a program of one of these names runs.
    pub not_running: &'static [&'static str],
    /// Not inside a path of these.
    pub not_inside: &'static [&'static str],
}

/// A match becomes less safe when nothing named any of `missing_sibling`
/// is beside it: a `node_modules` with no lockfile reinstalls other
/// versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Degrade {
    pub missing_sibling: &'static [&'static str],
    pub safety: Safety,
    pub reason: &'static str,
}

/// The owning tool's command, which tss names and doesn't run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Native {
    pub command: &'static [&'static str],
    /// Where to run it: `{parent}` is the matched folder's parent.
    pub cwd: Option<&'static str>,
}

/// One cleanup rule, as dfdu has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// dfdu's id for it.
    pub id: &'static str,
    pub category: &'static str,
    pub name: &'static str,
    pub safety: Safety,
    pub action: Action,
    /// What it is.
    pub explanation: &'static str,
    /// What deleting it loses.
    pub lost: &'static str,
    /// Suggested only from this many bytes.
    pub min_size: u64,
    /// Suggested only once unchanged this many days; 0, a week.
    pub min_age_days: u32,
    /// Of the rules matching one place, only the highest's match is kept.
    pub priority: u8,
    /// Where it applies at all.
    pub platforms: &'static [Os],
    /// Where its paths were checked on a real machine: it is on only there.
    pub verified: &'static [Os],
    pub enabled: bool,
    pub matcher: Match,
    pub guard: Guard,
    pub degrade: &'static [Degrade],
    pub native: Option<Native>,
}

impl Rule {
    /// Whether it is on, on `os`.
    pub fn on(&self, os: Os) -> bool {
        self.enabled && self.platforms.contains(&os) && self.verified.contains(&os)
    }

    /// Whether a match may be deleted from the tab: not one only shown,
    /// nor one only its tool can clean (`manual`). Where dfdu runs a tool's
    /// command and deleting does the same, as `cargo clean` does for
    /// `target/`, deleting is offered too, the command named beside it.
    pub fn deletes(&self) -> bool {
        self.action != Action::Report && self.safety != Safety::Manual
    }
}

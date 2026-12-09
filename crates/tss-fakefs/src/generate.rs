//! The generator: a home-like folder tree from a seed.
//!
//! The tree is laid out like a home folder on a Mac (plan, section 2.2):
//! `projects` with Rust, Node and Python projects and their build output,
//! `Library` with caches, app data, containers and Xcode's DerivedData, then
//! `Pictures`, `Music`, `Movies`, `Downloads`, `Documents`, `Desktop`,
//! `Backups` and the dot folders. Sizes are heavy-tailed and most folders
//! hold 20 entries or fewer, as measured on real file systems (research 04).
//!
//! It plants every case the views and the scanner must handle: duplicate
//! files and folders, clones, hard links across folders, unreadable folders,
//! a sparse disk image, cloud placeholders and compressed files, symbolic
//! links including a loop, odd names, and one very wide folder.

use crate::content::Content;
use crate::names::{self, NameRules};
use crate::rng::Rng;
use crate::tree::{Dir, Entry, EntryId, File, Kind, Planted, PlantedKind, Storage, Tree};

/// The generator's present: 2026-12-02 00:00 UTC. Every time in a tree is
/// before it, so the same seed always gives the same ages.
pub const NOW: i64 = 1_796_169_600;

const DAY: i64 = 86_400;
const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// What tree to generate.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub seed: u64,
    /// About how many entries the tree has. Trees below 2,000 entries come
    /// out at about 2,000.
    pub entries: u64,
    /// Files in the one very wide folder. `None` gives a twelfth of
    /// `entries`, at least 500 and at most 100,000.
    pub wide: Option<u64>,
    /// Which odd names the destination accepts. The others aren't planted.
    pub names: NameRules,
}

impl Shape {
    pub fn new(seed: u64, entries: u64) -> Shape {
        Shape {
            seed,
            entries,
            wide: None,
            names: NameRules::ANY,
        }
    }

    /// About 50,000 entries: the fixture for quick runs.
    pub fn small(seed: u64) -> Shape {
        Shape::new(seed, 50_000)
    }

    /// About a million entries: the fixture for scale.
    pub fn large(seed: u64) -> Shape {
        Shape::new(seed, 1_000_000)
    }

    fn wide_files(&self) -> u64 {
        self.wide.unwrap_or((self.entries / 12).clamp(500, 100_000))
    }
}

/// Generates the tree `shape` describes. The same shape always gives the
/// same tree.
pub fn generate(shape: &Shape) -> Tree {
    let mut b = Builder::new(shape.seed);
    let n = shape.entries.max(2_000);
    let share = |percent: u64| n * percent / 100;
    let root = EntryId::ROOT;

    // Each part in turn, in the order they appear here.
    let projects = b.projects(root, share(32), n);
    let library = b.library(root, share(23), shape.wide_files());
    let pictures = b.pictures(root, share(10));
    b.music(root, share(5));
    let made = Made {
        projects,
        library,
        pictures,
        movies: b.movies(root),
        downloads: b.downloads(root, share(2), shape.names),
        documents: b.documents(root, share(6)),
        desktop: b.desktop(root),
    };
    b.dot_folders(root, share(9));
    b.backups(root, &made, share(2));
    b.store_unusually(&made);
    b.make_names_unique();
    b.count_links();
    Tree {
        entries: b.entries,
        planted: b.planted,
    }
}

/// The top folders made so far, which later parts copy from or change.
struct Made {
    projects: Vec<EntryId>,
    library: EntryId,
    pictures: EntryId,
    movies: EntryId,
    downloads: EntryId,
    documents: EntryId,
    desktop: EntryId,
}

/// What kind of files a folder holds, how big they are and how it branches.
struct Profile {
    exts: &'static [(&'static str, u32)],
    median: f64,
    sigma: f64,
    max: u64,
    /// Subfolders per folder, inclusive.
    dirs: (u64, u64),
    /// Files per folder, inclusive.
    files: (u64, u64),
    max_depth: u16,
    dir_name: fn(&mut Rng) -> String,
}

const CODE: Profile = Profile {
    exts: &[
        ("rs", 4),
        ("ts", 4),
        ("js", 3),
        ("json", 2),
        ("md", 1),
        ("py", 2),
        ("css", 1),
        ("svg", 1),
    ],
    median: 6.0 * KIB as f64,
    sigma: 1.3,
    max: 4 * MIB,
    dirs: (1, 5),
    files: (2, 14),
    max_depth: 6,
    dir_name: names::pair,
};

const PACKAGES: Profile = Profile {
    exts: &[("js", 8), ("json", 2), ("md", 1), ("map", 2), ("ts", 2), ("node", 1)],
    median: 4.0 * KIB as f64,
    sigma: 1.6,
    max: 40 * MIB,
    dirs: (1, 4),
    files: (3, 12),
    max_depth: 5,
    dir_name: names::pair,
};

const BUILD: Profile = Profile {
    exts: &[("rlib", 4), ("rmeta", 3), ("o", 4), ("d", 2), ("bin", 1), ("dylib", 1)],
    median: 300.0 * KIB as f64,
    sigma: 2.0,
    max: 900 * MIB,
    dirs: (1, 4),
    files: (4, 20),
    max_depth: 4,
    dir_name: names::pair,
};

const CACHE: Profile = Profile {
    exts: &[("cache", 6), ("db", 1), ("tmp", 2), ("bin", 1), ("json", 1)],
    median: 40.0 * KIB as f64,
    sigma: 2.2,
    max: 2 * GIB,
    dirs: (1, 5),
    files: (2, 16),
    max_depth: 4,
    dir_name: names::pair,
};

const LOGS: Profile = Profile {
    exts: &[("log", 6), ("ips", 2), ("diag", 1), ("json", 1)],
    median: 60.0 * KIB as f64,
    sigma: 1.8,
    max: 300 * MIB,
    dirs: (1, 4),
    files: (2, 16),
    max_depth: 3,
    dir_name: names::pair,
};

const APP_DATA: Profile = Profile {
    exts: &[
        ("db", 3),
        ("sqlite", 2),
        ("plist", 3),
        ("json", 2),
        ("ldb", 2),
        ("log", 1),
    ],
    median: 120.0 * KIB as f64,
    sigma: 2.4,
    max: 6 * GIB,
    dirs: (1, 4),
    files: (2, 10),
    max_depth: 4,
    dir_name: names::title,
};

const PHOTOS: Profile = Profile {
    exts: &[("heic", 6), ("jpg", 4), ("png", 1), ("mov", 1), ("dng", 1)],
    median: 3.5 * MIB as f64,
    sigma: 0.8,
    max: 900 * MIB,
    dirs: (1, 4),
    files: (6, 20),
    max_depth: 3,
    dir_name: names::title,
};

const ALBUMS: Profile = Profile {
    exts: &[("flac", 3), ("mp3", 4), ("m4a", 2), ("jpg", 1)],
    median: 9.0 * MIB as f64,
    sigma: 0.6,
    max: 120 * MIB,
    dirs: (2, 6),
    files: (6, 14),
    max_depth: 2,
    dir_name: names::title,
};

const DOCS: Profile = Profile {
    exts: &[
        ("pdf", 4),
        ("docx", 2),
        ("xlsx", 2),
        ("pages", 1),
        ("numbers", 1),
        ("txt", 2),
        ("key", 1),
        ("csv", 1),
    ],
    median: 300.0 * KIB as f64,
    sigma: 1.8,
    max: 800 * MIB,
    dirs: (1, 4),
    files: (2, 12),
    max_depth: 4,
    dir_name: names::title,
};

const CRATE_SOURCES: Profile = Profile {
    exts: &[("crate", 1)],
    median: 60.0 * KIB as f64,
    sigma: 1.4,
    max: 30 * MIB,
    dirs: (1, 4),
    files: (4, 16),
    max_depth: 2,
    dir_name: names::pair,
};

/// A folder at the depth limit takes at most this many extra files.
const MAX_FILES_AT_THE_BOTTOM: u64 = 60;

impl Profile {
    /// About how many entries a folder at `depth` can hold, everything below
    /// it included, before its share has to go to more folders.
    fn capacity(&self, depth: u16) -> u64 {
        let files = (self.files.0 + self.files.1) / 2;
        if depth >= self.max_depth {
            return files + MAX_FILES_AT_THE_BOTTOM;
        }
        let dirs = (self.dirs.0 + self.dirs.1) / 2;
        files + dirs * (1 + self.capacity(depth + 1))
    }
}

/// The signature that marks a cache folder (bford.info/cachedir).
const CACHEDIR_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n\
# This file is a cache directory tag created by cargo.\n\
# For information about cache directory tags see https://bford.info/cachedir/\n";

struct Builder {
    entries: Vec<Entry>,
    planted: Vec<Planted>,
    /// Seeds each part of the tree, so one part can change how many draws it
    /// makes without changing any other part.
    master: Rng,
    r: Rng,
    /// Content seeds, one per file. Consecutive draws never repeat, so no two
    /// files are identical unless one was copied from the other.
    contents: Rng,
    /// Seconds taken off every time drawn, so a whole project can sit idle.
    idle: i64,
}

impl Builder {
    fn new(seed: u64) -> Builder {
        let mut master = Rng::new(seed);
        let contents = master.fork();
        Builder {
            entries: vec![Entry {
                name: Box::default(),
                parent: None,
                kind: Kind::Dir(Dir::default()),
                mtime: NOW - DAY,
            }],
            planted: Vec::new(),
            r: master.fork(),
            master,
            contents,
            idle: 0,
        }
    }

    /// Starts a new part of the tree with its own random stream.
    fn section(&mut self) {
        self.r = self.master.fork();
        self.idle = 0;
    }

    fn add(&mut self, parent: EntryId, name: impl Into<Vec<u8>>, kind: Kind, mtime: i64) -> EntryId {
        let id = EntryId::from_index(self.entries.len());
        self.entries.push(Entry {
            name: name.into().into_boxed_slice(),
            parent: Some(parent),
            kind,
            mtime,
        });
        match &mut self.entries[parent.index()].kind {
            Kind::Dir(d) => d.children.push(id),
            _ => unreachable!("only folders have children"),
        }
        id
    }

    fn dir(&mut self, parent: EntryId, name: &str) -> EntryId {
        let mtime = self.age(400.0);
        self.add(parent, name, Kind::Dir(Dir::default()), mtime)
    }

    /// The folder at `path` below `parent`, making each folder on the way
    /// that isn't there yet, as `mkdir -p` does.
    fn dirs(&mut self, parent: EntryId, path: &str) -> EntryId {
        path.split('/').fold(parent, |at, part| {
            let existing = self.children(at).iter().copied().find(|&c| {
                let e = &self.entries[c.index()];
                &*e.name == part.as_bytes() && matches!(e.kind, Kind::Dir(_))
            });
            existing.unwrap_or_else(|| self.dir(at, part))
        })
    }

    fn file(&mut self, parent: EntryId, name: impl Into<Vec<u8>>, size: u64) -> EntryId {
        self.stored(parent, name, size, Storage::Full)
    }

    fn stored(&mut self, parent: EntryId, name: impl Into<Vec<u8>>, size: u64, storage: Storage) -> EntryId {
        let mtime = self.age(250.0);
        let content = Content::Seeded(self.contents.next_u64());
        let file = File {
            size,
            content,
            storage,
            origin: None,
            links: 1,
        };
        self.add(parent, name, Kind::File(file), mtime)
    }

    /// A file of uniformly drawn size in `[lo, hi)`.
    fn sized(&mut self, parent: EntryId, name: &str, lo: u64, hi: u64) -> EntryId {
        let size = self.r.range(lo, hi);
        self.file(parent, name, size)
    }

    /// A file holding exactly `bytes`.
    fn text(&mut self, parent: EntryId, name: &str, bytes: &[u8]) -> EntryId {
        let mtime = self.age(250.0);
        let file = File {
            size: bytes.len() as u64,
            content: Content::Text(bytes.into()),
            storage: Storage::Full,
            origin: None,
            links: 1,
        };
        self.add(parent, name, Kind::File(file), mtime)
    }

    fn symlink(&mut self, parent: EntryId, name: &str, target: &str) -> EntryId {
        let mtime = self.age(250.0);
        self.add(parent, name, Kind::Symlink(target.as_bytes().into()), mtime)
    }

    fn file_mut(&mut self, id: EntryId) -> &mut File {
        match &mut self.entries[id.index()].kind {
            Kind::File(f) => f,
            _ => unreachable!("entry {} is a file", id.index()),
        }
    }

    fn set_unreadable(&mut self, id: EntryId) {
        match &mut self.entries[id.index()].kind {
            Kind::Dir(d) => d.unreadable = true,
            _ => unreachable!("entry {} is a folder", id.index()),
        }
    }

    fn children(&self, id: EntryId) -> &[EntryId] {
        match &self.entries[id.index()].kind {
            Kind::Dir(d) => &d.children,
            _ => &[],
        }
    }

    /// A time about `mean_days` ago, exponentially distributed.
    fn age(&mut self, mean_days: f64) -> i64 {
        let days = -mean_days * (1.0 - self.r.f64()).ln();
        NOW - self.idle - (days * DAY as f64) as i64 - self.r.range(0, DAY as u64) as i64
    }

    fn profile_file(&mut self, parent: EntryId, p: &Profile) {
        let ext = *self.r.weighted(p.exts);
        let name = names::file(&mut self.r, ext);
        let size = self.r.size(p.median, p.sigma, 1, p.max);
        self.file(parent, name, size);
    }

    /// Fills `parent` with about `budget` entries shaped by `p`.
    fn grow(&mut self, parent: EntryId, budget: u64, depth: u16, p: &Profile) {
        if budget == 0 {
            return;
        }
        let files = self.r.range(p.files.0, p.files.1 + 1).min(budget);
        for _ in 0..files {
            self.profile_file(parent, p);
        }
        let left = budget - files;
        if left == 0 {
            return;
        }
        if depth >= p.max_depth {
            for _ in 0..left.min(MAX_FILES_AT_THE_BOTTOM) {
                self.profile_file(parent, p);
            }
            return;
        }
        // As many folders as the profile draws, sharing unevenly, or more if
        // they couldn't hold the share between them, sharing it evenly.
        let drawn = self.r.range(p.dirs.0, p.dirs.1 + 1);
        let needed = left.div_ceil(1 + p.capacity(depth + 1));
        let dirs = drawn.max(needed).min(left);
        let weights: Vec<f64> = if needed > drawn {
            vec![1.0; dirs as usize]
        } else {
            (0..dirs).map(|_| (1.2 * self.r.normal()).exp()).collect()
        };
        let total: f64 = weights.iter().sum();
        let mut remaining = left;
        for w in weights {
            if remaining == 0 {
                break;
            }
            let share = (((w / total) * left as f64).round() as u64).clamp(1, remaining);
            remaining -= share;
            let name = (p.dir_name)(&mut self.r);
            let d = self.dir(parent, &name);
            self.grow(d, share - 1, depth + 1, p);
        }
    }

    /// A copy of the subtree at `src` inside `dest`: the same names, contents
    /// and times, so the copy is a duplicate of the original.
    fn copy(&mut self, src: EntryId, dest: EntryId) -> EntryId {
        let entry = self.entries[src.index()].clone();
        let kind = match &entry.kind {
            Kind::Dir(_) => Kind::Dir(Dir::default()),
            Kind::File(f) => Kind::File(File {
                storage: Storage::Full,
                links: 1,
                ..f.clone()
            }),
            other => other.clone(),
        };
        let id = self.add(dest, entry.name, kind, entry.mtime);
        for child in self.children(src).to_vec() {
            self.copy(child, id);
        }
        id
    }

    fn projects(&mut self, root: EntryId, budget: u64, n: u64) -> Vec<EntryId> {
        self.section();
        let parent = self.dir(root, "projects");
        let count = (n / 1_250).clamp(4, 400);
        let projects: Vec<EntryId> = (0..count).map(|i| self.project(parent, budget / count, i)).collect();
        self.idle = 0;
        // A chain of folders that each hold only one folder.
        let legacy = self.dirs(parent, "archive/2019/old/legacy-app");
        self.grow(legacy, 120, 0, &CODE);
        projects
    }

    /// One project. The first three are one of each kind, so every tree has
    /// a Rust, a Node and a Python project.
    fn project(&mut self, parent: EntryId, budget: u64, index: u64) -> EntryId {
        // Most projects have been idle for a while; a few are being worked on.
        self.idle = if self.r.chance(0.25) {
            0
        } else {
            (self.r.f64() * 300.0) as i64 * DAY
        };
        let name = names::pair(&mut self.r);
        let p = self.dir(parent, &name);
        self.sized(p, "README.md", 800, 9_000);
        let src = self.dir(p, "src");
        self.grow(src, budget / 4, 0, &CODE);
        let git = self.dir(p, ".git");
        let pack = self.dirs(git, "objects/pack");
        for _ in 0..self.r.range(1, 4) {
            let name = format!("pack-{}.pack", names::hex(&mut self.r, 40));
            let size = self.r.size(60.0 * MIB as f64, 1.2, MIB, 3 * GIB);
            self.file(pack, name, size);
        }
        self.sized(git, "index", 20_000, 900_000);
        let kind = if index < 3 { index } else { self.r.range(0, 3) };
        match kind {
            0 => self.rust_project(p, budget),
            1 => self.node_project(p, budget, index == 1),
            _ => self.python_project(p, budget),
        }
        if index == 0 {
            // A link to its own folder: following links goes round forever.
            self.symlink(p, "self-link", ".");
        }
        p
    }

    fn rust_project(&mut self, p: EntryId, budget: u64) {
        self.sized(p, "Cargo.toml", 400, 3_000);
        self.sized(p, "Cargo.lock", 20_000, 200_000);
        let target = self.dir(p, "target");
        self.text(target, "CACHEDIR.TAG", CACHEDIR_TAG);
        let debug = self.dir(target, "debug");
        let deps = self.dir(debug, "deps");
        for c in 0..self.r.range(6, 16) {
            let krate = names::CRATES[c as usize % names::CRATES.len()];
            let hash = names::hex(&mut self.r, 16);
            for ext in ["rlib", "rmeta", "d"] {
                let size = self.r.size(2.0 * MIB as f64, 1.8, 2 * KIB, 400 * MIB);
                self.file(deps, format!("lib{krate}-{hash}.{ext}"), size);
            }
        }
        // The rest of the project's share is build output.
        let incremental = self.dir(debug, "incremental");
        if self.r.chance(0.5) {
            self.grow(incremental, budget / 2, 0, &BUILD);
            let release = self.dir(target, "release");
            self.grow(release, budget / 4, 0, &BUILD);
        } else {
            self.grow(incremental, budget * 3 / 4, 0, &BUILD);
        }
    }

    fn node_project(&mut self, p: EntryId, budget: u64, with_database: bool) {
        self.sized(p, "package.json", 400, 4_000);
        self.sized(p, "package-lock.json", 80_000, 900_000);
        let modules = self.dir(p, "node_modules");
        let bin = self.dir(modules, ".bin");
        // The rest of the project's share is its dependencies.
        let mut left = budget * 3 / 4;
        for &package in names::NPM_PACKAGES {
            if left < 4 || self.r.chance(0.3) {
                continue;
            }
            let share = self.r.range(3, (left / 6).max(4));
            left = left.saturating_sub(share);
            let d = self.dir(modules, package);
            self.grow(d, share, 0, &PACKAGES);
            if ["esbuild", "vite", "prettier", "eslint", "typescript"].contains(&package) {
                // The tool's command, linked from node_modules/.bin as npm does.
                let tool_dir = self.dir(d, "bin");
                self.sized(tool_dir, &format!("{package}.js"), 300, 20_000);
                self.symlink(bin, package, &format!("../{package}/bin/{package}.js"));
            }
        }
        if with_database {
            // A database a container wrote as another user: unreadable, yet
            // what's inside still takes space.
            let data = self.dirs(p, ".docker-data/postgres");
            self.set_unreadable(data);
            let base = self.dirs(data, "base/16384");
            for _ in 0..self.r.range(8, 20) {
                let name = self.r.range(10_000, 99_999).to_string();
                let size = self.r.size(8.0 * MIB as f64, 1.0, 8 * KIB, GIB);
                self.file(base, name, size);
            }
        }
        let tests = self.dir(p, "tests");
        self.text(tests, ".gitkeep", b"");
    }

    fn python_project(&mut self, p: EntryId, budget: u64) {
        self.sized(p, "pyproject.toml", 400, 3_000);
        let venv = self.dir(p, ".venv");
        self.sized(venv, "pyvenv.cfg", 100, 300);
        let packages = self.dirs(venv, "lib/python3.13/site-packages");
        self.grow(packages, budget * 3 / 4, 0, &PACKAGES);
        let package = self.dirs(p, "src");
        self.text(package, "__init__.py", b"");
        if self.r.chance(0.6) {
            let models = self.dir(p, "models");
            for _ in 0..self.r.range(1, 3) {
                let name = format!("{}.safetensors", names::pair(&mut self.r));
                let size = self.r.size(2.0 * GIB as f64, 0.7, 100 * MIB, 14 * GIB);
                self.file(models, name, size);
            }
        }
    }

    fn library(&mut self, root: EntryId, budget: u64, wide_files: u64) -> EntryId {
        self.section();
        let library = self.dir(root, "Library");
        let caches = self.dir(library, "Caches");
        for app in names::APPS {
            self.idle = (self.r.f64() * 90.0) as i64 * DAY;
            let d = self.dir(caches, app);
            self.grow(d, budget * 10 / 23 / names::APPS.len() as u64, 0, &CACHE);
        }
        self.idle = 0;
        // The one very wide folder.
        let wide = self.dirs(caches, "com.example.thumbnails/large");
        for _ in 0..wide_files {
            let name = format!("{}.jpg", names::hex(&mut self.r, 16));
            let size = self.r.size(60.0 * KIB as f64, 0.8, KIB, 4 * MIB);
            self.file(wide, name, size);
        }

        let support = self.dir(library, "Application Support");
        for app in &names::APPS[..8] {
            let name = app.rsplit('.').next().unwrap_or(app);
            let d = self.dir(support, &names::capitalised(name));
            self.grow(d, budget * 6 / 23 / 8, 0, &APP_DATA);
        }

        let containers = self.dir(library, "Containers");
        for app in names::APPS.iter().filter(|a| !a.ends_with(".mail")).skip(4).take(6) {
            let data = self.dirs(containers, &format!("{app}/Data"));
            self.grow(data, budget * 3 / 23 / 6, 0, &APP_DATA);
        }
        // A virtual machine's disk: tens of gigabytes long, mostly holes.
        let vm = self.dirs(containers, "com.docker.docker/Data/vms/0/data");
        let size = 64 * GIB;
        let allocated = self.r.range(12 * GIB, 24 * GIB);
        self.stored(vm, "Docker.raw", size, Storage::Sparse { allocated });
        // Mail keeps its folder private: unreadable, though it holds data.
        let mail = self.dir(containers, "com.example.mail");
        self.set_unreadable(mail);
        let messages = self.dirs(mail, "Data/Library/Mail/V10");
        self.grow(messages, 60, 0, &APP_DATA);

        let derived = self.dirs(library, "Developer/Xcode/DerivedData");
        for _ in 0..6 {
            let name = format!("{}-{}", names::camel(&mut self.r), names::letters(&mut self.r, 28));
            let build = self.dirs(derived, &format!("{name}/Build"));
            self.grow(build, budget * 3 / 23 / 6, 0, &BUILD);
        }
        let logs = self.dir(library, "Logs");
        self.grow(logs, budget / 23, 0, &LOGS);
        library
    }

    fn pictures(&mut self, root: EntryId, budget: u64) -> EntryId {
        self.section();
        let pictures = self.dir(root, "Pictures");
        let per_event = budget / 35;
        for year in 2017..=2026 {
            let y = self.dir(pictures, &year.to_string());
            for _ in 0..self.r.range(2, 6) {
                let month = self.r.range(1, 13);
                let place = *self.r.pick(names::PLACES);
                let event = self.dir(y, &format!("{year}-{month:02} {place}"));
                self.grow(event, per_event, 2, &PHOTOS);
            }
        }
        pictures
    }

    fn music(&mut self, root: EntryId, budget: u64) {
        self.section();
        let music = self.dir(root, "Music");
        for _ in 0..12 {
            let artist = names::title(&mut self.r);
            let a = self.dir(music, &artist);
            self.grow(a, budget / 12, 0, &ALBUMS);
        }
    }

    fn movies(&mut self, root: EntryId) -> EntryId {
        self.section();
        let movies = self.dir(root, "Movies");
        for _ in 0..self.r.range(8, 16) {
            let ext = *self.r.pick(&["mov", "mp4", "mkv"]);
            let name = format!("{}.{ext}", names::title(&mut self.r));
            let size = self.r.size(1.4 * GIB as f64, 0.9, 200 * MIB, 24 * GIB);
            self.file(movies, name, size);
        }
        let projects = self.dir(movies, "Final Cut Projects");
        for _ in 0..3 {
            let title = names::title(&mut self.r);
            let d = self.dir(projects, &title);
            for _ in 0..self.r.range(3, 9) {
                let name = names::file(&mut self.r, "braw");
                let size = self.r.size(2.2 * GIB as f64, 0.7, 400 * MIB, 16 * GIB);
                self.file(d, name, size);
            }
        }
        movies
    }

    fn downloads(&mut self, root: EntryId, budget: u64, rules: NameRules) -> EntryId {
        self.section();
        let downloads = self.dir(root, "Downloads");
        for _ in 0..self.r.range(10, 18) {
            let ext = *self.r.pick(&["dmg", "pkg", "zip", "iso", "xip"]);
            let (major, minor) = (self.r.range(1, 30), self.r.range(0, 10));
            let name = format!("{}-{major}.{minor}.{ext}", names::camel(&mut self.r));
            let size = self.r.size(400.0 * MIB as f64, 1.4, 5 * MIB, 14 * GIB);
            let id = self.file(downloads, name.as_str(), size);
            self.file_mut(id).origin = Some(format!("https://downloads.example.com/{name}").into());
        }
        self.grow(downloads, budget, 2, &DOCS);
        for (name, needs) in names::odd() {
            if rules.allows(needs) {
                let size = self.r.size(2.0 * MIB as f64, 1.0, KIB, GIB);
                self.file(downloads, name, size);
            }
        }
        downloads
    }

    fn documents(&mut self, root: EntryId, budget: u64) -> EntryId {
        self.section();
        let documents = self.dir(root, "Documents");
        self.grow(documents, budget, 0, &DOCS);
        documents
    }

    fn desktop(&mut self, root: EntryId) -> EntryId {
        self.section();
        let desktop = self.dir(root, "Desktop");
        for _ in 0..self.r.range(20, 60) {
            let (month, day) = (self.r.range(1, 12), self.r.range(1, 29));
            let (hour, minute) = (self.r.range(0, 24), self.r.range(0, 60));
            let name = format!("Screenshot 2026-{month:02}-{day:02} at {hour:02}.{minute:02}.png");
            let size = self.r.size(900.0 * KIB as f64, 0.5, 50 * KIB, 12 * MIB);
            self.file(desktop, name, size);
        }
        // A link to something deleted long ago, still inside the tree.
        self.symlink(desktop, "old shortcut", "../Documents/Gone/notes.txt");
        desktop
    }

    fn dot_folders(&mut self, root: EntryId, budget: u64) {
        self.section();
        let cache = self.dir(root, ".cache");
        self.grow(cache, budget * 4 / 9, 0, &CACHE);
        let crates = self.dirs(root, ".cargo/registry/cache");
        self.grow(crates, budget * 3 / 9, 0, &CRATE_SOURCES);
        let npm = self.dirs(root, ".npm/_cacache");
        self.grow(npm, budget * 2 / 9, 0, &CACHE);
    }

    /// Copies, clones and hard links: what the Duplicates tab and the
    /// hard-link accounting must get right.
    fn backups(&mut self, root: EntryId, made: &Made, budget: u64) {
        self.section();
        let backups = self.dir(root, "Backups");

        // A photo event folder copied whole from an old computer.
        let year = self.children(made.pictures)[2];
        let event = self.children(year)[0];
        let old_mac = self.dir(backups, "old-mac");
        let old_pictures = self.dir(old_mac, "Pictures");
        let copy = self.copy(event, old_pictures);
        self.planted.push(Planted {
            kind: PlantedKind::Folder,
            members: vec![event, copy],
            clones: false,
        });

        // Large files copied once, and every third one twice.
        let stuff = self.dir(old_mac, "stuff");
        let to_sort = self.dir(made.desktop, "To sort");
        let large = |b: &Builder, from: EntryId| -> Vec<EntryId> {
            b.children(from)
                .iter()
                .copied()
                .filter(|&c| matches!(&b.entries[c.index()].kind, Kind::File(f) if f.size > 50 * MIB))
                .take(5)
                .collect()
        };
        let mut sources = large(self, made.movies);
        sources.extend(large(self, made.downloads));
        for (i, src) in sources.into_iter().enumerate() {
            let mut members = vec![src, self.copy(src, stuff)];
            if i % 3 == 0 {
                members.push(self.copy(src, to_sort));
            }
            self.planted.push(Planted {
                kind: PlantedKind::File,
                members,
                clones: false,
            });
        }

        // One model in two projects, already cloned: removing either frees nothing.
        let size = 4 * GIB + 300 * MIB;
        let first = self.dir(made.projects[0], "weights");
        let model = self.file(first, "model.safetensors", size);
        let second = self.dir(made.projects[1], "weights");
        let clone = self.copy(model, second);
        self.file_mut(clone).storage = Storage::CloneOf(model);
        self.planted.push(Planted {
            kind: PlantedKind::File,
            members: vec![model, clone],
            clones: true,
        });

        // Two backup snapshots made the way rsync --link-dest and Time
        // Machine make them: files that didn't change between the two are
        // hard links to the earlier copy, so they are stored once.
        let first = self.dirs(backups, "snapshots/2026-11-01");
        self.grow(first, budget, 0, &DOCS);
        let second = self.dirs(backups, "snapshots/2026-11-29");
        self.snapshot_again(first, second);
    }

    /// Mirrors the folder `from` into `into`, each file a hard link to the
    /// earlier one unless it changed.
    fn snapshot_again(&mut self, from: EntryId, into: EntryId) {
        for child in self.children(from).to_vec() {
            let entry = &self.entries[child.index()];
            let name = entry.name.clone();
            match &entry.kind {
                Kind::Dir(_) => {
                    let mtime = entry.mtime;
                    let d = self.add(into, name, Kind::Dir(Dir::default()), mtime);
                    self.snapshot_again(child, d);
                }
                Kind::File(f) => {
                    if self.r.chance(0.15) {
                        let size = f.size;
                        self.file(into, name, size);
                    } else {
                        let mtime = entry.mtime;
                        self.add(into, name, Kind::HardLink(child), mtime);
                    }
                }
                _ => {}
            }
        }
    }

    /// Cloud placeholders in Documents, as iCloud Drive leaves them, and
    /// files compressed by the file system in Library, as macOS keeps some.
    fn store_unusually(&mut self, made: &Made) {
        self.section();
        let places = [
            (made.documents, Storage::Dataless, 0.08),
            (made.library, Storage::Compressed, 0.03),
        ];
        for (top, storage, chance) in places {
            let mut stack = vec![top];
            while let Some(at) = stack.pop() {
                for child in self.children(at).to_vec() {
                    match &mut self.entries[child.index()].kind {
                        Kind::Dir(_) => stack.push(child),
                        Kind::File(f) if f.storage == Storage::Full && self.r.chance(chance) => f.storage = storage,
                        _ => {}
                    }
                }
            }
        }
    }

    /// Gives every name in a folder its own spelling, ignoring ASCII case, as
    /// APFS and NTFS compare names. A later name that clashes becomes
    /// `name 2.ext`, `name 3.ext` and so on, as Finder names copies.
    fn make_names_unique(&mut self) {
        for i in 0..self.entries.len() {
            let children = match &self.entries[i].kind {
                Kind::Dir(d) if d.children.len() > 1 => d.children.clone(),
                _ => continue,
            };
            let mut seen = std::collections::HashSet::with_capacity(children.len());
            for child in children {
                let name = &self.entries[child.index()].name;
                if seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let renamed = (2..)
                    .map(|k| numbered(name, k))
                    .find(|n| !seen.contains(&n.to_ascii_lowercase()))
                    .expect("some number is free");
                seen.insert(renamed.to_ascii_lowercase());
                self.entries[child.index()].name = renamed.into_boxed_slice();
            }
        }
    }

    fn count_links(&mut self) {
        let targets: Vec<EntryId> = self
            .entries
            .iter()
            .filter_map(|e| match e.kind {
                Kind::HardLink(to) => Some(to),
                _ => None,
            })
            .collect();
        for to in targets {
            self.file_mut(to).links += 1;
        }
    }
}

/// `name` with ` k` before its extension: `notes.txt` → `notes 2.txt`.
fn numbered(name: &[u8], k: u32) -> Vec<u8> {
    let dot = name.iter().rposition(|&b| b == b'.').filter(|&d| d > 0);
    let (stem, ext) = name.split_at(dot.unwrap_or(name.len()));
    [stem, format!(" {k}").as_bytes(), ext].concat()
}

#[cfg(test)]
mod tests;

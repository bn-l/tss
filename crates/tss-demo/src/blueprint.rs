//! The full demo tree, generated up front. The simulated scan reveals it bit by bit.

use tss_model::analysis::DupeKind;
use tss_model::{Flags, Kind, NodeId};

use crate::rng::Rng;
use crate::words;

/// The demo's "now": 2026-12-02 00:00 UTC. Ages are drawn relative to it so the
/// same seed always gives the same ages.
pub const DEMO_NOW: i64 = 1_796_169_600;

const DAY: i64 = 86_400;
const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

/// One node of the generated tree.
#[derive(Clone, Debug)]
pub struct BpNode {
    pub name: Box<[u8]>,
    pub parent: Option<NodeId>,
    pub kind: Kind,
    pub depth: u16,
    /// Own sizes. For a folded directory these stand for everything below it.
    pub disk: u64,
    pub apparent: u64,
    pub own_items: u64,
    pub mtime: i64,
    pub flags: Flags,
    pub children: Vec<NodeId>,
}

/// A planted set of identical copies.
#[derive(Clone, Debug)]
pub struct PlantedDupes {
    pub kind: DupeKind,
    pub members: Vec<NodeId>,
    pub already_clones: bool,
}

/// The whole generated tree.
#[derive(Clone, Debug)]
pub struct Blueprint {
    pub nodes: Vec<BpNode>,
    pub dupes: Vec<PlantedDupes>,
}

/// File types a folder holds, with relative weights, and how big they are.
struct Profile {
    exts: &'static [(&'static str, u32)],
    median: f64,
    sigma: f64,
    max: u64,
    dirs: (u64, u64),
    files: (u64, u64),
    max_depth: u16,
    dir_name: fn(&mut Rng) -> String,
}

fn pair_name(r: &mut Rng) -> String {
    words::pair(r)
}

fn title_name(r: &mut Rng) -> String {
    words::title(r)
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
    dir_name: pair_name,
};

const NPM: Profile = Profile {
    exts: &[("js", 8), ("json", 2), ("md", 1), ("map", 2), ("ts", 2), ("node", 1)],
    median: 4.0 * KIB as f64,
    sigma: 1.6,
    max: 40 * MIB,
    dirs: (1, 4),
    files: (3, 12),
    max_depth: 5,
    dir_name: pair_name,
};

const BUILD: Profile = Profile {
    exts: &[("rlib", 4), ("rmeta", 3), ("o", 4), ("d", 2), ("bin", 1), ("dylib", 1)],
    median: 300.0 * KIB as f64,
    sigma: 2.0,
    max: 900 * MIB,
    dirs: (1, 4),
    files: (4, 20),
    max_depth: 4,
    dir_name: pair_name,
};

const CACHE: Profile = Profile {
    exts: &[("cache", 6), ("db", 1), ("tmp", 2), ("bin", 1), ("json", 1)],
    median: 40.0 * KIB as f64,
    sigma: 2.2,
    max: 2 * GIB,
    dirs: (1, 5),
    files: (2, 16),
    max_depth: 4,
    dir_name: pair_name,
};

const APPDATA: Profile = Profile {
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
    dir_name: title_name,
};

const PHOTOS: Profile = Profile {
    exts: &[("heic", 6), ("jpg", 4), ("png", 1), ("mov", 1), ("dng", 1)],
    median: 3.5 * MIB as f64,
    sigma: 0.8,
    max: 900 * MIB,
    dirs: (1, 4),
    files: (6, 40),
    max_depth: 3,
    dir_name: title_name,
};

const MUSIC: Profile = Profile {
    exts: &[("flac", 3), ("mp3", 4), ("m4a", 2), ("jpg", 1)],
    median: 9.0 * MIB as f64,
    sigma: 0.6,
    max: 120 * MIB,
    dirs: (2, 6),
    files: (6, 14),
    max_depth: 2,
    dir_name: title_name,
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
    dir_name: title_name,
};

struct Builder {
    nodes: Vec<BpNode>,
    r: Rng,
    /// Seconds added to every age drawn, so a project or app can be idle as a whole.
    offset: i64,
}

impl Builder {
    fn add(&mut self, parent: NodeId, name: &[u8], kind: Kind, apparent: u64, mtime: i64) -> NodeId {
        let id = self.nodes.len() as NodeId;
        let depth = self.nodes[parent as usize].depth + 1;
        let disk = if kind == Kind::Dir {
            0
        } else {
            apparent.div_ceil(4 * KIB) * 4 * KIB
        };
        self.nodes.push(BpNode {
            name: name.into(),
            parent: Some(parent),
            kind,
            depth,
            disk,
            apparent,
            own_items: 0,
            mtime,
            flags: Flags::NONE,
            children: Vec::new(),
        });
        self.nodes[parent as usize].children.push(id);
        id
    }

    fn dir(&mut self, parent: NodeId, name: &str) -> NodeId {
        let m = self.age(400.0);
        self.add(parent, name.as_bytes(), Kind::Dir, 0, m)
    }

    fn file(&mut self, parent: NodeId, name: &str, size: u64) -> NodeId {
        let m = self.age(250.0);
        self.add(parent, name.as_bytes(), Kind::File, size, m)
    }

    /// A file with a uniformly drawn size in `[lo, hi)`.
    fn sized(&mut self, parent: NodeId, name: &str, lo: u64, hi: u64) -> NodeId {
        let size = self.r.range(lo, hi);
        self.file(parent, name, size)
    }

    /// A modification time with an exponential age around `mean_days`.
    fn age(&mut self, mean_days: f64) -> i64 {
        let days = -mean_days * (1.0 - self.r.f64()).ln();
        DEMO_NOW - self.offset - (days * DAY as f64) as i64 - self.r.range(0, DAY as u64) as i64
    }

    fn pick_ext(&mut self, exts: &[(&'static str, u32)]) -> &'static str {
        let total: u32 = exts.iter().map(|e| e.1).sum();
        let mut x = self.r.range(0, total as u64) as u32;
        for (e, w) in exts {
            if x < *w {
                return e;
            }
            x -= w;
        }
        exts[0].0
    }

    /// Fills `parent` with about `budget` entries shaped by `p`.
    fn grow(&mut self, parent: NodeId, budget: u64, depth: u16, p: &Profile) {
        if budget == 0 {
            return;
        }
        let nfiles = self.r.range(p.files.0, p.files.1 + 1).min(budget);
        for _ in 0..nfiles {
            let ext = self.pick_ext(p.exts);
            let name = words::file(&mut self.r, ext);
            let size = self.r.size(p.median, p.sigma, 0, p.max);
            self.file(parent, &name, size);
        }
        let mut left = budget - nfiles;
        if left == 0 || depth >= p.max_depth {
            // Out of depth: spend what is left as files here.
            for _ in 0..left.min(400) {
                let ext = self.pick_ext(p.exts);
                let name = words::file(&mut self.r, ext);
                let size = self.r.size(p.median, p.sigma, 0, p.max);
                self.file(parent, &name, size);
            }
            return;
        }
        let ndirs = self.r.range(p.dirs.0, p.dirs.1 + 1).min(left);
        let weights: Vec<f64> = (0..ndirs).map(|_| (1.2 * self.r.normal()).exp()).collect();
        let sum: f64 = weights.iter().sum();
        for w in weights {
            if left == 0 {
                break;
            }
            let share = ((w / sum) * (budget - nfiles) as f64).round() as u64;
            let share = share.clamp(1, left);
            left -= share;
            let name = (p.dir_name)(&mut self.r);
            let d = self.dir(parent, &name);
            self.grow(d, share - 1, depth + 1, p);
        }
    }

    fn project(&mut self, parent: NodeId, budget: u64) {
        // Most projects have been idle for a while; a few are being worked on.
        self.offset = if self.r.chance(0.25) {
            0
        } else {
            (self.r.f64() * 300.0) as i64 * DAY
        };
        let name = words::pair(&mut self.r);
        let p = self.dir(parent, &name);
        let kind = self.r.range(0, 3);
        self.sized(p, "README.md", 800, 9000);
        let src = self.dir(p, "src");
        self.grow(src, budget / 6, 0, &CODE);
        let git = self.dir(p, ".git");
        let objects = self.dir(git, "objects");
        let pack = self.dir(objects, "pack");
        for _ in 0..self.r.range(1, 4) {
            let n = format!("pack-{:016x}.pack", self.r.next_u64());
            let s = self.r.size(60.0 * MIB as f64, 1.2, MIB, 3 * GIB);
            self.file(pack, &n, s);
        }
        self.sized(git, "index", 20_000, 900_000);
        match kind {
            0 => {
                self.sized(p, "Cargo.toml", 400, 3000);
                self.sized(p, "Cargo.lock", 20_000, 200_000);
                let target = self.dir(p, "target");
                self.file(target, "CACHEDIR.TAG", 177);
                let debug = self.dir(target, "debug");
                let deps = self.dir(debug, "deps");
                for c in 0..self.r.range(6, 16) {
                    let krate = words::CRATES[(c as usize) % words::CRATES.len()];
                    for ext in ["rlib", "rmeta", "d"] {
                        let n = format!("lib{krate}-{:016x}.{ext}", self.r.next_u64());
                        let s = self.r.size(2.0 * MIB as f64, 1.8, 2 * KIB, 400 * MIB);
                        self.file(deps, &n, s);
                    }
                }
                let inc = self.dir(debug, "incremental");
                self.grow(inc, budget / 4, 0, &BUILD);
                if self.r.chance(0.5) {
                    let release = self.dir(target, "release");
                    self.grow(release, budget / 8, 0, &BUILD);
                }
            }
            1 => {
                self.sized(p, "package.json", 400, 4000);
                self.sized(p, "package-lock.json", 80_000, 900_000);
                let nm = self.dir(p, "node_modules");
                let mut left = budget / 2;
                for pkg in words::NPM_PACKAGES {
                    if left < 4 || self.r.chance(0.3) {
                        continue;
                    }
                    let share = self.r.range(3, (left / 6).max(4));
                    left = left.saturating_sub(share);
                    let d = self.dir(nm, pkg);
                    self.grow(d, share, 0, &NPM);
                }
            }
            _ => {
                self.sized(p, "pyproject.toml", 400, 3000);
                let venv = self.dir(p, ".venv");
                self.file(venv, "pyvenv.cfg", 120);
                let lib = self.dir(venv, "lib");
                let sp = self.dir(lib, "site-packages");
                self.grow(sp, budget / 3, 0, &NPM);
                if self.r.chance(0.6) {
                    let models = self.dir(p, "models");
                    for _ in 0..self.r.range(1, 3) {
                        let n = format!("{}.safetensors", words::pair(&mut self.r));
                        let s = self.r.size(2.0 * GIB as f64, 0.7, 100 * MIB, 14 * GIB);
                        self.file(models, &n, s);
                    }
                }
            }
        }
    }
}

/// Generates the demo tree with about `entries` nodes.
pub fn generate(seed: u64, entries: u64) -> Blueprint {
    let mut b = Builder {
        nodes: vec![BpNode {
            name: b"~".to_vec().into_boxed_slice(),
            parent: None,
            kind: Kind::Dir,
            depth: 0,
            disk: 0,
            apparent: 0,
            own_items: 0,
            mtime: DEMO_NOW,
            flags: Flags::NONE,
            children: Vec::new(),
        }],
        r: Rng::new(seed),
        offset: 0,
    };
    let n = entries.max(2_000);
    let share = |pct: u64| n * pct / 100;
    let root: NodeId = 0;

    // Projects: many small files, build output and dependencies.
    let projects = b.dir(root, "Projects");
    let nproj = (n / 2_500).clamp(4, 40);
    for _ in 0..nproj {
        b.project(projects, share(34) / nproj);
    }
    b.offset = 0;
    // A chain of folders that each hold only one folder.
    let archive = b.dir(projects, "archive");
    let y = b.dir(archive, "2019");
    let old = b.dir(y, "old");
    let legacy = b.dir(old, "legacy-app");
    b.grow(legacy, 120, 0, &CODE);

    // Library: caches, app data, Xcode, containers.
    let library = b.dir(root, "Library");
    let caches = b.dir(library, "Caches");
    for app in words::APP_IDS {
        b.offset = (b.r.f64() * 90.0) as i64 * DAY;
        let d = b.dir(caches, app);
        b.grow(d, share(10) / words::APP_IDS.len() as u64, 0, &CACHE);
    }
    // One very wide folder.
    let thumbs_app = b.dir(caches, "com.example.thumbnails");
    let wide = b.dir(thumbs_app, "large");
    for _ in 0..(n / 12).clamp(500, 100_000) {
        let name = format!("{:016x}.jpg", b.r.next_u64());
        let s = b.r.size(60.0 * KIB as f64, 0.8, KIB, 4 * MIB);
        b.file(wide, &name, s);
    }
    b.offset = 0;
    let support = b.dir(library, "Application Support");
    for app in words::APP_IDS.iter().take(8) {
        let name = app.rsplit('.').next().unwrap_or(app);
        let d = b.dir(support, name);
        b.grow(d, share(6) / 8, 0, &APPDATA);
    }
    let containers = b.dir(library, "Containers");
    for app in words::APP_IDS.iter().skip(4).take(6) {
        let d = b.dir(containers, app);
        let data = b.dir(d, "Data");
        b.grow(data, share(3) / 6, 0, &APPDATA);
    }
    let locked = b.dir(containers, "com.example.mail");
    b.nodes[locked as usize].flags = Flags::UNREADABLE;
    let developer = b.dir(library, "Developer");
    let xcode = b.dir(developer, "Xcode");
    let derived = b.dir(xcode, "DerivedData");
    for _ in 0..6 {
        let name = format!("{}-{}", words::title(&mut b.r).replace(' ', ""), hash_suffix(&mut b.r));
        let d = b.dir(derived, &name);
        let build = b.dir(d, "Build");
        b.grow(build, share(3) / 6, 0, &BUILD);
    }
    let logs = b.dir(library, "Logs");
    b.grow(logs, share(1), 0, &CACHE);

    // Pictures: years and events, plus a photo library bundle.
    let pictures = b.dir(root, "Pictures");
    for year in 2017..=2026 {
        let yd = b.dir(pictures, &year.to_string());
        for _ in 0..b.r.range(2, 6) {
            let name = format!("{year}-{:02} {}", b.r.range(1, 13), b.r.pick(words::PLACES));
            let ev = b.dir(yd, &name);
            b.grow(ev, share(10) / 40, 2, &PHOTOS);
        }
    }

    // Music: artists and albums.
    let music = b.dir(root, "Music");
    for _ in 0..12 {
        let artist = words::title(&mut b.r);
        let a = b.dir(music, &artist);
        b.grow(a, share(5) / 12, 0, &MUSIC);
    }

    // Movies: few, large files.
    let movies = b.dir(root, "Movies");
    for _ in 0..b.r.range(8, 16) {
        let ext = *b.r.pick(&["mov", "mp4", "mkv"]);
        let name = format!("{}.{ext}", words::title(&mut b.r));
        let s = b.r.size(1.4 * GIB as f64, 0.9, 200 * MIB, 24 * GIB);
        b.file(movies, &name, s);
    }
    let fcp = b.dir(movies, "Final Cut Projects");
    for _ in 0..3 {
        let name = words::title(&mut b.r);
        let d = b.dir(fcp, &name);
        for _ in 0..b.r.range(3, 9) {
            let n = words::file(&mut b.r, "braw");
            let s = b.r.size(2.2 * GIB as f64, 0.7, 400 * MIB, 16 * GIB);
            b.file(d, &n, s);
        }
    }

    // Downloads: installers, archives and documents, and names that must be escaped.
    let downloads = b.dir(root, "Downloads");
    for _ in 0..b.r.range(10, 18) {
        let ext = *b.r.pick(&["dmg", "pkg", "zip", "iso", "xip"]);
        let name = format!(
            "{}-{}.{}.{ext}",
            words::title(&mut b.r).replace(' ', ""),
            b.r.range(1, 30),
            b.r.range(0, 10)
        );
        let s = b.r.size(400.0 * MIB as f64, 1.4, 5 * MIB, 14 * GIB);
        b.file(downloads, &name, s);
    }
    b.grow(downloads, share(2), 2, &DOCS);
    for odd in odd_names() {
        let s = b.r.size(2.0 * MIB as f64, 1.0, KIB, GIB);
        let m = b.age(30.0);
        b.add(downloads, &odd, Kind::File, s, m);
    }

    // Documents: some of it only in iCloud.
    let documents = b.dir(root, "Documents");
    b.grow(documents, share(6), 0, &DOCS);
    let desktop = b.dir(root, "Desktop");
    for _ in 0..b.r.range(20, 60) {
        let name = format!(
            "Screenshot 2026-{:02}-{:02} at {:02}.{:02}.png",
            b.r.range(1, 12),
            b.r.range(1, 29),
            b.r.range(0, 24),
            b.r.range(0, 60)
        );
        let s = b.r.size(900.0 * KIB as f64, 0.5, 50 * KIB, 12 * MIB);
        b.file(desktop, &name, s);
    }

    // Dot folders.
    let cache = b.dir(root, ".cache");
    b.grow(cache, share(4), 0, &CACHE);
    let old_builds = b.dir(cache, "old-builds");
    {
        let f = &mut b.nodes[old_builds as usize];
        f.flags = Flags::FOLDED;
        f.disk = 3 * GIB + 400 * MIB;
        f.apparent = 3 * GIB + 120 * MIB;
        f.own_items = 18_244;
    }
    let cargo = b.dir(root, ".cargo");
    let registry = b.dir(cargo, "registry");
    let rcache = b.dir(registry, "cache");
    b.grow(rcache, share(3), 0, &CODE);
    let npm = b.dir(root, ".npm");
    let cacache = b.dir(npm, "_cacache");
    b.grow(cacache, share(2), 0, &CACHE);

    let dupes = plant_dupes(&mut b, root, pictures, movies, downloads, projects);
    mark_flags(&mut b);
    Blueprint { nodes: b.nodes, dupes }
}

/// Folders under `~/Library` that macOS keeps private from programs without
/// Full Disk Access, whatever their permissions say.
pub const PRIVATE_FOLDERS: [&str; 12] = [
    "Mail",
    "Messages",
    "Safari",
    "Cookies",
    "Suggestions",
    "HomeKit",
    "IdentityServices",
    "Metadata/CoreSpotlight",
    "Application Support/AddressBook",
    "Application Support/CallHistoryDB",
    "Application Support/com.apple.TCC",
    "Containers/com.apple.Safari",
];

/// Adds [`PRIVATE_FOLDERS`] to `~/Library`, unreadable and empty, after
/// everything else, so the rest of the tree is the same as without them.
pub fn lock_private_folders(bp: &mut Blueprint) {
    let child = |bp: &Blueprint, parent: NodeId, name: &str| {
        bp.nodes[parent as usize]
            .children
            .iter()
            .copied()
            .find(|&c| &*bp.nodes[c as usize].name == name.as_bytes())
    };
    let Some(library) = child(bp, 0, "Library") else {
        return;
    };
    for path in PRIVATE_FOLDERS {
        let mut at = library;
        for part in path.split('/') {
            at = match child(bp, at, part) {
                Some(c) => c,
                None => {
                    let id = bp.nodes.len() as NodeId;
                    let depth = bp.nodes[at as usize].depth + 1;
                    bp.nodes.push(BpNode {
                        name: part.as_bytes().into(),
                        parent: Some(at),
                        kind: Kind::Dir,
                        depth,
                        disk: 0,
                        apparent: 0,
                        own_items: 0,
                        mtime: DEMO_NOW - 3 * DAY,
                        flags: Flags::NONE,
                        children: Vec::new(),
                    });
                    bp.nodes[at as usize].children.push(id);
                    id
                }
            };
        }
        bp.nodes[at as usize].flags = Flags::UNREADABLE;
        let mut up = bp.nodes[at as usize].parent;
        while let Some(p) = up {
            let node = &mut bp.nodes[p as usize];
            node.flags = node.flags | Flags::ERROR_BELOW;
            up = node.parent;
        }
    }
}

fn hash_suffix(r: &mut Rng) -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    (0..28).map(|_| A[r.range(0, 26) as usize] as char).collect()
}

/// Names that must be shown escaped or measured carefully.
fn odd_names() -> Vec<Vec<u8>> {
    vec![
        b"\x1b[31mred-alert\x1b[0m.txt".to_vec(),
        b"line\nbreak.txt".to_vec(),
        b"invalid-\xff\xfe-utf8.bin".to_vec(),
        "naïve café menu.pdf".as_bytes().to_vec(),
        "日本語のファイル名.pdf".as_bytes().to_vec(),
        "🎉 party mix.mp3".as_bytes().to_vec(),
        "right-to-left \u{202e}fdp.exe".as_bytes().to_vec(),
        format!("{}.zip", "a-very-long-file-name-that-keeps-going".repeat(5)).into_bytes(),
        b"-starts-with-dash.txt".to_vec(),
    ]
}

/// Plants copies of files and one copied folder, and records them as duplicates.
fn plant_dupes(
    b: &mut Builder,
    root: NodeId,
    pictures: NodeId,
    movies: NodeId,
    downloads: NodeId,
    projects: NodeId,
) -> Vec<PlantedDupes> {
    let mut out = Vec::new();
    let backups = b.dir(root, "Backups");
    let old_mac = b.dir(backups, "old-mac");

    // A copied photo event folder.
    let year = b.nodes[pictures as usize].children[2];
    let event = b.nodes[year as usize].children[0];
    let copy_pics = b.dir(old_mac, "Pictures");
    let copy = copy_tree(b, event, copy_pics);
    out.push(PlantedDupes {
        kind: DupeKind::Folder,
        members: vec![event, copy],
        already_clones: false,
    });

    // Copies of big files.
    let mut sources: Vec<NodeId> = Vec::new();
    for from in [movies, downloads] {
        let kids: Vec<NodeId> = b.nodes[from as usize]
            .children
            .iter()
            .copied()
            .filter(|&c| b.nodes[c as usize].kind == Kind::File && b.nodes[c as usize].apparent > 50 * MIB)
            .collect();
        sources.extend(kids.into_iter().take(5));
    }
    let stuff = b.dir(old_mac, "stuff");
    let desktop_copies = b.dir(root, "Desktop copies");
    for (i, &src) in sources.iter().enumerate() {
        let name = b.nodes[src as usize].name.clone();
        let size = b.nodes[src as usize].apparent;
        let m = b.nodes[src as usize].mtime;
        let mut members = vec![src];
        let a = b.add(stuff, &name, Kind::File, size, m);
        members.push(a);
        if i % 3 == 0 {
            let c = b.add(desktop_copies, &name, Kind::File, size, m);
            members.push(c);
        }
        out.push(PlantedDupes {
            kind: DupeKind::File,
            members,
            already_clones: false,
        });
    }

    // Two copies of a model that already share their blocks.
    let first_project = b.nodes[projects as usize].children[0];
    let clones_dir = b.dir(first_project, "weights");
    let size = 4 * GIB + 300 * MIB;
    let a = b.add(clones_dir, b"model.safetensors", Kind::File, size, DEMO_NOW - 40 * DAY);
    let second = b.nodes[projects as usize].children[1];
    let clones_dir2 = b.dir(second, "weights");
    let c = b.add(clones_dir2, b"model.safetensors", Kind::File, size, DEMO_NOW - 40 * DAY);
    out.push(PlantedDupes {
        kind: DupeKind::File,
        members: vec![a, c],
        already_clones: true,
    });
    out
}

/// Copies the subtree at `src` under `dest`, returning the copy's root.
fn copy_tree(b: &mut Builder, src: NodeId, dest: NodeId) -> NodeId {
    let n = b.nodes[src as usize].clone();
    let id = b.add(dest, &n.name, n.kind, n.apparent, n.mtime);
    for c in n.children {
        copy_tree(b, c, id);
    }
    id
}

/// Sprinkles per-file flags and marks the ancestors of unreadable folders.
fn mark_flags(b: &mut Builder) {
    let mut r = b.r.fork();
    for i in 0..b.nodes.len() {
        if b.nodes[i].kind != Kind::File {
            continue;
        }
        let x = r.f64();
        let node = &mut b.nodes[i];
        if x < 0.004 {
            node.flags = node.flags | Flags::HARDLINK;
        } else if x < 0.012 {
            node.flags = node.flags | Flags::COMPRESSED;
            node.disk = (node.apparent / 3).div_ceil(4 * KIB) * 4 * KIB;
        } else if x < 0.016 {
            node.flags = node.flags | Flags::DATALESS;
            node.disk = 0;
        }
    }
    for i in 0..b.nodes.len() {
        if !b.nodes[i].flags.contains(Flags::UNREADABLE) {
            continue;
        }
        let mut at = b.nodes[i].parent;
        while let Some(p) = at {
            let node = &mut b.nodes[p as usize];
            node.flags = node.flags | Flags::ERROR_BELOW;
            at = node.parent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locking_the_private_folders_adds_them_and_changes_nothing_else() {
        // Arrange
        let plain = generate(4, 6_000);
        let mut locked = generate(4, 6_000);

        // Act
        lock_private_folders(&mut locked);

        // Assert: every node that was there is as it was, but for the flags
        // of the folders above the locked ones.
        for (i, (a, b)) in plain.nodes.iter().zip(&locked.nodes).enumerate() {
            assert_eq!(
                (&a.name, a.parent, a.kind, a.disk, a.apparent, a.mtime),
                (&b.name, b.parent, b.kind, b.disk, b.apparent, b.mtime),
                "node {i} changed"
            );
        }
        let path = |n: usize| {
            let mut parts = Vec::new();
            let mut at = Some(n as NodeId);
            while let Some(x) = at.filter(|&x| x != 0) {
                parts.push(String::from_utf8_lossy(&locked.nodes[x as usize].name).into_owned());
                at = locked.nodes[x as usize].parent;
            }
            parts.reverse();
            parts.join("/")
        };
        let unreadable: Vec<String> = (0..locked.nodes.len())
            .filter(|&n| locked.nodes[n].flags.contains(Flags::UNREADABLE))
            .map(path)
            .collect();
        for folder in PRIVATE_FOLDERS {
            let want = format!("Library/{folder}");
            assert!(unreadable.contains(&want), "{want} isn't locked: {unreadable:?}");
        }
        assert_eq!(
            unreadable.len(),
            PRIVATE_FOLDERS.len() + 1,
            "plus the demo's own locked folder"
        );
    }

    #[test]
    fn same_seed_gives_the_same_tree() {
        // Arrange
        let (a, b) = (generate(42, 5_000), generate(42, 5_000));

        // Act
        let names = |bp: &Blueprint| bp.nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();

        // Assert
        assert_eq!(names(&a), names(&b));
    }

    #[test]
    fn parents_come_before_children_and_link_back() {
        // Arrange
        let bp = generate(3, 8_000);

        // Act
        let bad: Vec<usize> = (1..bp.nodes.len())
            .filter(|&i| {
                let p = bp.nodes[i].parent.expect("non-root has a parent") as usize;
                p >= i || !bp.nodes[p].children.contains(&(i as NodeId))
            })
            .collect();

        // Assert
        assert!(bad.is_empty(), "nodes with a bad parent link: {bad:?}");
    }

    #[test]
    fn size_of_tree_is_near_the_request() {
        // Arrange
        let want = 20_000u64;

        // Act
        let got = generate(9, want).nodes.len() as u64;

        // Assert
        assert!(got > want / 2 && got < want * 2, "asked for {want}, got {got}");
    }
}

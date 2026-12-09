//! How well real file names compress, measured on public collections of them
//! (plan, sections 2.2 and 5.4). Phase 2 decides from this whether name
//! compression goes ahead, and what memory per entry tss can expect.
//!
//! Each collection is turned into a tree and stored the way plan section 5.4
//! stores names: a folder's names back to back, each after a one-byte length,
//! in random order (files are sorted by size, which has nothing to do with
//! their names), folders in the order they finish (children before parents),
//! cut into 64 KiB blocks that each compress on their own.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use eyre::{Result, WrapErr, bail, ensure};
use tss_fakefs::Rng;

/// A block of names, compressed on its own so any one can be read alone.
const BLOCK: usize = 64 << 10;
/// The dictionary is trained on this much of the start of the names, as tss
/// would train it on the first names of a scan.
const TRAINING: usize = 2 << 20;

/// Debian's index of the files in every package, for amd64 and for all
/// architectures: millions of real paths.
const DEBIAN: [&str; 2] = [
    "https://deb.debian.org/debian/dists/trixie/main/Contents-amd64.gz",
    "https://deb.debian.org/debian/dists/trixie/main/Contents-all.gz",
];
/// The packages of a large web project, for a real `node_modules`.
const NPM_PACKAGES: &[&str] = &[
    "next",
    "react",
    "react-dom",
    "typescript",
    "eslint",
    "jest",
    "webpack",
    "webpack-cli",
    "@babel/core",
    "@babel/preset-env",
    "vite",
    "tailwindcss",
    "prettier",
    "@aws-sdk/client-s3",
    "firebase",
    "aws-cdk-lib",
];
const LINUX: &str = "https://github.com/torvalds/linux.git";

/// The paths of one public collection, relative and separated by `/`.
pub struct Collection {
    pub name: &'static str,
    pub paths: Vec<Vec<u8>>,
}

/// Fetches each collection into `dir` unless it is there already, and reads
/// its paths.
pub fn collections(dir: &Path) -> Result<Vec<Collection>> {
    fs::create_dir_all(dir)?;
    Ok(vec![debian(dir)?, npm(dir)?, linux(dir)?])
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().wrap_err_with(|| format!("running {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} failed: {status}");
    Ok(())
}

fn debian(dir: &Path) -> Result<Collection> {
    let mut paths = Vec::new();
    for url in DEBIAN {
        let file = dir.join(format!("debian-{}", url.rsplit('/').next().unwrap_or("contents.gz")));
        if !file.exists() {
            run(Command::new("curl")
                .args(["-fsSL", "--retry", "3", "-o"])
                .arg(&file)
                .arg(url))?;
        }
        let reader = BufReader::new(flate2::read::GzDecoder::new(fs::File::open(&file)?));
        for line in reader.split(b'\n') {
            // A path, spaces and all, then whitespace and the packages it is in.
            let line = line?;
            let end = line.iter().rposition(|b| b.is_ascii_whitespace()).unwrap_or(0);
            let path = line[..end].trim_ascii_end();
            if !path.is_empty() {
                paths.push(path.to_vec());
            }
        }
    }
    Ok(Collection {
        name: "Debian packages",
        paths,
    })
}

fn npm(dir: &Path) -> Result<Collection> {
    let project = dir.join("npm");
    let modules = project.join("node_modules");
    if !modules.exists() {
        fs::create_dir_all(&project)?;
        let deps: Vec<String> = NPM_PACKAGES.iter().map(|p| format!("\"{p}\": \"*\"")).collect();
        fs::write(
            project.join("package.json"),
            format!(
                "{{\"name\": \"names\", \"private\": true, \"dependencies\": {{{}}}}}\n",
                deps.join(", ")
            ),
        )?;
        // Downloaded code never runs: install scripts are off.
        run(Command::new("npm")
            .args([
                "install",
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                "--loglevel=error",
            ])
            .current_dir(&project))?;
    }
    let mut paths = Vec::new();
    walk(&modules, b"node_modules", &mut paths)?;
    Ok(Collection {
        name: "npm node_modules",
        paths,
    })
}

fn walk(dir: &Path, prefix: &[u8], out: &mut Vec<Vec<u8>>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = [prefix, b"/", entry.file_name().as_bytes()].concat();
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), &path, out)?;
        }
        out.push(path);
    }
    Ok(())
}

fn linux(dir: &Path) -> Result<Collection> {
    let repo = dir.join("linux");
    if !repo.exists() {
        // Only the trees: every path, none of the files' contents.
        run(Command::new("git")
            .args([
                "clone",
                "--quiet",
                "--depth",
                "1",
                "--filter=blob:none",
                "--no-checkout",
                LINUX,
            ])
            .arg(&repo))?;
    }
    let out = Command::new("git")
        .args(["ls-tree", "-r", "-t", "--name-only", "-z", "HEAD"])
        .current_dir(&repo)
        .output()?;
    ensure!(out.status.success(), "git ls-tree failed");
    let paths = out
        .stdout
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    Ok(Collection {
        name: "Linux kernel source",
        paths,
    })
}

/// What storing one collection's names costs, raw and compressed.
pub struct Report {
    pub name: &'static str,
    pub files: u64,
    pub folders: u64,
    pub lengths: Vec<usize>,
    /// Bytes as plan 5.4 stores them uncompressed: each name and its length.
    pub raw: u64,
    pub blocks: usize,
    pub compressed: Vec<Compressed>,
    /// Decompressing every block with the first setting's dictionary, MB/s of names.
    pub decode_mb_s: f64,
}

pub struct Compressed {
    pub setting: &'static str,
    /// All blocks plus the dictionary.
    pub bytes: u64,
}

/// The settings compared: the plan's (a dictionary, zstd's default level),
/// a larger dictionary, a higher level, and no dictionary at all.
const SETTINGS: [(&str, usize, i32); 4] = [
    ("16 KiB dictionary, level 3", 16 << 10, 3),
    ("64 KiB dictionary, level 3", 64 << 10, 3),
    ("16 KiB dictionary, level 9", 16 << 10, 9),
    ("no dictionary, level 3", 0, 3),
];

pub fn measure(c: &Collection, seed: u64) -> Result<Report> {
    let tree = Tree::new(&c.paths);
    let mut r = Rng::new(seed);
    let mut stream = Vec::new();
    let mut lengths = Vec::new();
    let mut block_starts = vec![0usize];
    tree.post_order(b"", &mut |names: &[&[u8]]| {
        let mut names = names.to_vec();
        for i in (1..names.len()).rev() {
            names.swap(i, r.range(0, i as u64 + 1) as usize);
        }
        for name in names {
            let len = u8::try_from(name.len()).expect("names are at most 255 bytes");
            if stream.len() + 1 + name.len() - block_starts.last().copied().unwrap_or(0) > BLOCK {
                block_starts.push(stream.len());
            }
            stream.push(len);
            stream.extend_from_slice(name);
            lengths.push(name.len());
        }
    });
    block_starts.push(stream.len());
    let blocks: Vec<&[u8]> = block_starts.windows(2).map(|w| &stream[w[0]..w[1]]).collect();
    let training = &stream[..stream.len().min(TRAINING)];
    let samples: Vec<usize> = training.chunks(1 << 10).map(<[u8]>::len).collect();

    let mut compressed = Vec::new();
    let mut decode_mb_s = 0.0;
    for (setting, dict_size, level) in SETTINGS {
        let dict = if dict_size > 0 {
            zstd::dict::from_continuous(training, &samples, dict_size).wrap_err("training a dictionary")?
        } else {
            Vec::new()
        };
        let mut compressor = zstd::bulk::Compressor::with_dictionary(level, &dict)?;
        let packed: Vec<Vec<u8>> = blocks
            .iter()
            .map(|b| compressor.compress(b))
            .collect::<Result<_, _>>()?;
        let bytes = dict.len() as u64 + packed.iter().map(|p| p.len() as u64).sum::<u64>();
        if compressed.is_empty() {
            let mut decompressor = zstd::bulk::Decompressor::with_dictionary(&dict)?;
            let started = Instant::now();
            let mut out = 0usize;
            for (p, b) in packed.iter().zip(&blocks) {
                let back = decompressor.decompress(p, BLOCK)?;
                if back.as_slice() != *b {
                    bail!("a block didn't decompress to what was compressed");
                }
                out += back.len();
            }
            decode_mb_s = out as f64 / 1e6 / started.elapsed().as_secs_f64();
        }
        compressed.push(Compressed { setting, bytes });
    }
    Ok(Report {
        name: c.name,
        files: tree.files,
        folders: tree.folders,
        lengths,
        raw: stream.len() as u64,
        blocks: blocks.len(),
        compressed,
        decode_mb_s,
    })
}

/// The folders of a set of paths, each with the names in it.
struct Tree {
    names: BTreeMap<Vec<u8>, BTreeSet<Vec<u8>>>,
    files: u64,
    folders: u64,
}

impl Tree {
    fn new(paths: &[Vec<u8>]) -> Tree {
        let mut names: BTreeMap<Vec<u8>, BTreeSet<Vec<u8>>> = BTreeMap::new();
        for path in paths {
            let mut parent: Vec<u8> = Vec::new();
            for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty() && *p != b".") {
                match names.get_mut(&parent) {
                    Some(set) if set.contains(part) => {}
                    Some(set) => {
                        set.insert(part.to_vec());
                    }
                    None => {
                        names.insert(parent.clone(), BTreeSet::from([part.to_vec()]));
                    }
                }
                if !parent.is_empty() {
                    parent.push(b'/');
                }
                parent.extend_from_slice(part);
            }
        }
        let folders = names.len() as u64 - 1;
        let entries: u64 = names.values().map(|n| n.len() as u64).sum();
        Tree {
            files: entries - folders,
            folders,
            names,
        }
    }

    /// Calls `visit` with each folder's names, children's folders first.
    fn post_order(&self, folder: &[u8], visit: &mut dyn FnMut(&[&[u8]])) {
        let Some(names) = self.names.get(folder) else {
            return;
        };
        for name in names {
            let child = if folder.is_empty() {
                name.clone()
            } else {
                [folder, b"/", name].concat()
            };
            if self.names.contains_key(&child) {
                self.post_order(&child, visit);
            }
        }
        let names: Vec<&[u8]> = names.iter().map(Vec::as_slice).collect();
        visit(&names);
    }
}

/// Bytes per entry tss's records take (plan 5.2 and 5.3): 16 for a file, 72
/// for a folder, plus the names.
fn per_entry(r: &Report, name_bytes: u64) -> f64 {
    (16 * r.files + 72 * r.folders + name_bytes) as f64 / (r.files + r.folders) as f64
}

/// ncdu 2's bytes per file on a 3.8M-file `/`, everything included (research 03).
const NCDU_PER_ENTRY: f64 = 42.6;

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut sorted = self.lengths.clone();
        sorted.sort_unstable();
        let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
        let mean = sorted.iter().sum::<usize>() as f64 / sorted.len() as f64;
        let entries = self.files + self.folders;
        writeln!(f, "### {}\n", self.name)?;
        writeln!(
            f,
            "{entries} entries ({} files, {} folders). Name length in bytes: mean {mean:.1}, median {}, 90th percentile {}, 99th {}, longest {}.\n",
            self.files,
            self.folders,
            at(0.5),
            at(0.9),
            at(0.99),
            at(1.0)
        )?;
        let buckets = [(1, 8), (9, 16), (17, 32), (33, 64), (65, 128), (129, 255)];
        let shares: Vec<String> = buckets
            .iter()
            .map(|&(lo, hi)| {
                let n = sorted.iter().filter(|&&l| (lo..=hi).contains(&l)).count();
                format!("{lo}–{hi}: {:.1}%", 100.0 * n as f64 / sorted.len() as f64)
            })
            .collect();
        writeln!(f, "Lengths: {}.\n", shares.join(", "))?;
        writeln!(
            f,
            "| Names stored | Bytes | Of raw | Bytes per entry, all records | Of ncdu's 42.6 |"
        )?;
        writeln!(f, "|---|---|---|---|---|")?;
        let raw_per = per_entry(self, self.raw);
        writeln!(
            f,
            "| raw (length + name) | {} | 100% | {raw_per:.1} | {:.2}× |",
            self.raw,
            raw_per / NCDU_PER_ENTRY
        )?;
        for c in &self.compressed {
            let per = per_entry(self, c.bytes);
            writeln!(
                f,
                "| {} | {} | {:.1}% | {per:.1} | {:.2}× |",
                c.setting,
                c.bytes,
                100.0 * c.bytes as f64 / self.raw as f64,
                per / NCDU_PER_ENTRY
            )?;
        }
        writeln!(
            f,
            "\n{} blocks of 64 KiB. Decompressing all of them with the 16 KiB dictionary: {:.0} MB/s of names on one core.",
            self.blocks, self.decode_mb_s
        )
    }
}

/// Where the collections are kept: `target/names`, never committed.
pub fn folder() -> PathBuf {
    crate::repo_root().join("target/names")
}

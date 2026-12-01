//! Word lists for random but plausible names.

use crate::rng::Rng;

pub const ADJECTIVES: &[&str] = &[
    "quiet", "amber", "brisk", "cobalt", "dusty", "early", "faded", "gentle", "hollow", "ivory", "jagged", "keen",
    "lucky", "misty", "narrow", "olive", "pale", "quick", "rusty", "silver", "tidy", "upper", "vivid", "wild", "young",
    "zesty", "bold", "crisp", "deep", "eager", "fierce", "golden", "humble", "icy", "jolly", "lunar", "mellow",
    "noble", "polar", "rapid", "solar", "tender", "urban", "velvet", "windy", "lofty", "frozen", "sunny", "stormy",
    "coral",
];

pub const NOUNS: &[&str] = &[
    "harbor", "meadow", "falcon", "lantern", "orchid", "pebble", "summit", "thicket", "valley", "willow", "anchor",
    "beacon", "canyon", "delta", "ember", "fjord", "glacier", "heron", "island", "juniper", "kestrel", "lagoon",
    "marble", "nebula", "oasis", "prairie", "quarry", "reef", "sparrow", "tundra", "umbra", "vortex", "wharf",
    "yarrow", "zephyr", "basalt", "cedar", "dune", "estuary", "fern", "grove", "hollow", "inlet", "jetty", "kelp",
    "ledge", "mesa", "nectar", "otter", "pine",
];

pub const PLACES: &[&str] = &[
    "Lisbon", "Kyoto", "Oslo", "Lima", "Hanoi", "Porto", "Tallinn", "Accra", "Quito", "Perth", "Bergen", "Cusco",
    "Dakar", "Galway", "Hobart", "Izmir", "Jaipur", "Krakow", "Lyon", "Malmo",
];

pub const APP_IDS: &[&str] = &[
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

pub const NPM_PACKAGES: &[&str] = &[
    "lodash",
    "react",
    "react-dom",
    "typescript",
    "esbuild",
    "vite",
    "rollup",
    "webpack",
    "babel",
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
    "@swc",
    "@types",
    "next",
    "svelte",
    "vue",
    "undici",
    "ws",
    "uuid",
];

pub const CRATES: &[&str] = &[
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
pub fn pair(r: &mut Rng) -> String {
    format!("{}-{}", r.pick(ADJECTIVES), r.pick(NOUNS))
}

/// `quiet-harbor-0412.ext`
pub fn file(r: &mut Rng, ext: &str) -> String {
    format!("{}-{:04}.{ext}", pair(r), r.range(0, 10_000))
}

/// `Quiet Harbor`
pub fn title(r: &mut Rng) -> String {
    let cap = |s: &str| {
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }
    };
    format!("{} {}", cap(r.pick(ADJECTIVES)), cap(r.pick(NOUNS)))
}

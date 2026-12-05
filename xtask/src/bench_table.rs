//! Turns a `scripts/bench.sh` result (hyperfine's JSON) into the table
//! `BENCHMARKS.md` shows: each tool's median wall-clock time with its range,
//! CPU time and peak memory, fastest first.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use eyre::{Result, WrapErr, eyre};
use serde_json::Value;

/// One tool's numbers.
struct Row {
    name: String,
    runs: u64,
    wall: [f64; 3],
    user: f64,
    system: f64,
    memory: f64,
}

/// The markdown table for the hyperfine JSON at `path`.
pub fn table(path: &Path) -> Result<String> {
    let json: Value =
        serde_json::from_slice(&fs::read(path)?).wrap_err_with(|| format!("reading {}", path.display()))?;
    let results = json["results"]
        .as_array()
        .ok_or_else(|| eyre!("{} has no results", path.display()))?;
    let mut rows: Vec<Row> = results.iter().map(row).collect::<Result<_>>()?;
    rows.sort_by(|a, b| a.wall[0].total_cmp(&b.wall[0]));
    let fastest = rows.first().map_or(1.0, |r| r.wall[0]);
    let mut out = String::from(
        "| Tool | Wall time, median (range) | vs fastest | CPU, user + system | Peak memory | Runs |\n|---|---|---|---|---|---|\n",
    );
    for r in &rows {
        writeln!(
            out,
            "| {} | {} ({}–{}) | {:.1}× | {} + {} | {} | {} |",
            r.name,
            seconds(r.wall[0]),
            seconds(r.wall[1]),
            seconds(r.wall[2]),
            r.wall[0] / fastest,
            seconds(r.user),
            seconds(r.system),
            bytes(r.memory),
            r.runs
        )?;
    }
    Ok(out)
}

fn row(result: &Value) -> Result<Row> {
    let summary = &result["summary"];
    let median = |metric: &str| {
        summary[metric]["median"]
            .as_f64()
            .ok_or_else(|| eyre!("no median {metric} for {}", result["name"]))
    };
    let wall = &summary["time_wall_clock"];
    Ok(Row {
        name: result["name"].as_str().unwrap_or("?").to_string(),
        runs: wall["count"].as_u64().unwrap_or(0),
        wall: [
            median("time_wall_clock")?,
            wall["min"].as_f64().unwrap_or(f64::NAN),
            wall["max"].as_f64().unwrap_or(f64::NAN),
        ],
        user: median("time_user")?,
        system: median("time_system")?,
        memory: median("memory_peak_resident")?,
    })
}

fn seconds(s: f64) -> String {
    if s < 1.0 {
        format!("{:.0} ms", s * 1e3)
    } else {
        format!("{s:.2} s")
    }
}

fn bytes(b: f64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    if b >= 1024.0 * MIB {
        format!("{:.2} GiB", b / (1024.0 * MIB))
    } else {
        format!("{:.0} MiB", b / MIB)
    }
}

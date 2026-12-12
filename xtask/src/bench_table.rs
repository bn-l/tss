//! Turns a `scripts/bench.sh` result (hyperfine's JSON, every round's runs
//! joined) into the table `BENCHMARKS.md` shows: each tool's median
//! wall-clock time with its range, CPU time and peak memory, fastest first.
//! The figures come from the runs themselves. Where peak memory wasn't
//! measured (hyperfine can't on Windows), its column says so.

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
    memory: Option<f64>,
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
            r.memory.map_or_else(|| "not measured".to_owned(), bytes),
            r.runs
        )?;
    }
    Ok(out)
}

fn row(result: &Value) -> Result<Row> {
    let name = result["name"].as_str().unwrap_or("?").to_string();
    let runs = result["measurements"]
        .as_array()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| eyre!("no runs for {name}"))?;
    // Each metric's values, sorted.
    let values = |metric: &str| -> Result<Vec<f64>> {
        let mut v: Vec<f64> = runs
            .iter()
            .map(|m| {
                m[metric]["value"]
                    .as_f64()
                    .ok_or_else(|| eyre!("no {metric} in a run of {name}"))
            })
            .collect::<Result<_>>()?;
        v.sort_by(f64::total_cmp);
        Ok(v)
    };
    let wall = values("time_wall_clock")?;
    Ok(Row {
        runs: runs.len() as u64,
        wall: [median(&wall), wall[0], wall[wall.len() - 1]],
        user: median(&values("time_user")?),
        system: median(&values("time_system")?),
        memory: values("memory_peak_resident").ok().map(|v| median(&v)),
        name,
    })
}

/// The middle of `sorted`, or the mean of the two middle values.
fn median(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool's result as bench.sh writes it: one run per round, joined.
    fn tool(name: &str, walls: &[f64]) -> Value {
        measured(name, walls, true)
    }

    /// The same, with peak memory measured or not.
    fn measured(name: &str, walls: &[f64], memory: bool) -> Value {
        let runs: Vec<Value> = walls
            .iter()
            .map(|&w| {
                let mut run = serde_json::json!({
                    "time_wall_clock": { "value": w, "unit": "second" },
                    "time_user": { "value": w / 10.0, "unit": "second" },
                    "time_system": { "value": w / 2.0, "unit": "second" },
                });
                if memory {
                    run["memory_peak_resident"] = serde_json::json!({ "value": 8.0 * 1024.0 * 1024.0, "unit": "byte" });
                }
                run
            })
            .collect();
        serde_json::json!({ "name": name, "measurements": runs })
    }

    #[test]
    fn the_table_gives_each_tools_median_and_range_from_its_runs_fastest_first() {
        // Arrange
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("bench.json");
        let json =
            serde_json::json!({ "results": [tool("slow", &[4.0, 9.0, 5.0, 6.0]), tool("quick", &[2.0, 1.0, 3.0])] });
        fs::write(&path, json.to_string()).expect("the results");

        // Act
        let table = table(&path).expect("a table");

        // Assert: an even count's median is the mean of the middle two.
        let rows: Vec<&str> = table.lines().skip(2).collect();
        assert_eq!(
            rows,
            [
                "| quick | 2.00 s (1.00 s–3.00 s) | 1.0× | 200 ms + 1.00 s | 8 MiB | 3 |",
                "| slow | 5.50 s (4.00 s–9.00 s) | 2.8× | 550 ms + 2.75 s | 8 MiB | 4 |",
            ]
        );
    }

    #[test]
    fn where_peak_memory_wasnt_measured_the_table_says_so() {
        // Arrange: a run as on Windows, where hyperfine can't measure it.
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("bench.json");
        let json = serde_json::json!({ "results": [measured("tool", &[2.0], false)] });
        fs::write(&path, json.to_string()).expect("the results");

        // Act
        let table = table(&path).expect("a table");

        // Assert
        assert_eq!(
            table.lines().nth(2),
            Some("| tool | 2.00 s (2.00 s–2.00 s) | 1.0× | 200 ms + 1.00 s | not measured | 1 |")
        );
    }
}

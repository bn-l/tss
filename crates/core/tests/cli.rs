//! The command line as people type it: the real binary, run as a process.

use std::path::PathBuf;
use std::process::{Command, Output};

/// Runs `tss` with `args`, logging into the test's own folder.
fn tss(args: &[&str]) -> Output {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    Command::new(env!("CARGO_BIN_EXE_tss"))
        .args(args)
        .env("TSS_LOG", dir.join("cli-tests.log"))
        .output()
        .expect("tss runs")
}

/// A headless recording of the demo running `script`, with `extra` arguments.
fn record(name: &str, script: &str, extra: &[&str]) -> Output {
    let cast = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.cast"));
    let cast = cast.to_string_lossy().into_owned();
    let mut args = vec![
        "--demo", "--record", &cast, "--size", "80x24", "--still", "--script", script,
    ];
    args.extend_from_slice(extra);
    tss(&args)
}

#[test]
fn rates_that_arent_a_number_of_entries_a_second_are_refused() {
    for rate in ["inf", "-inf", "NaN", "1e400", "-1", "abc", ""] {
        // Act
        let out = record("bad-rate", "wait:0.2", &[&format!("--rate={rate}")]);

        // Assert
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "--rate={rate} was accepted: {err}");
        assert!(
            err.contains("--rate"),
            "--rate={rate}: the error doesn't name the flag: {err}"
        );
    }
}

#[test]
fn ordinary_rates_still_run() {
    for rate in ["0", "2000", "12000.5"] {
        // Act
        let out = record("good-rate", "wait:0.2", &["--rate", rate]);

        // Assert
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "--rate {rate} failed: {err}");
    }
}

#[test]
fn a_script_that_would_never_end_is_refused_before_recording() {
    // Act
    let out = record("endless", "wait:inf", &[]);

    // Assert
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "wait:inf was accepted");
    assert!(err.contains("wait:inf"), "the error doesn't name the step: {err}");
}

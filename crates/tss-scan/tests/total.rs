//! The total a scan's progress is measured against (plan, section 4.7).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tss_fakefs::memfs::MemFs;
use tss_fakefs::{EntryId, Kind, Shape, Tree};
use tss_scan::{ScanOptions, Total, estimate, volume};

/// What Knuth's walks estimate: the bytes of every name a scan could read
/// below the root, a file with several names counted at each.
fn truth(sim: &Tree) -> u64 {
    let mut total = 0;
    let mut stack = vec![EntryId::ROOT];
    while let Some(d) = stack.pop() {
        if matches!(&sim.entry(d).kind, Kind::Dir(x) if x.unreadable) {
            continue;
        }
        for &c in sim.children(d) {
            total += match &sim.entry(c).kind {
                Kind::Dir(_) => {
                    stack.push(c);
                    0
                }
                Kind::File(f) => f.allocated(),
                Kind::HardLink(to) => sim.file(*to).expect("a file").allocated(),
                Kind::Symlink(_) => 0,
            };
        }
    }
    total
}

#[test]
fn the_estimate_is_unbiased_and_its_interval_holds_the_true_total_nearly_every_time() {
    // Arrange
    let mut held = 0;
    let mut ratios = Vec::new();
    let mut lines = Vec::new();

    for seed in 0..40u64 {
        let sim = Arc::new(tss_fakefs::generate(&Shape::new(seed, 4_000)));
        let want = truth(&sim);

        // Act
        let got = estimate(
            &MemFs::new(Arc::clone(&sim)),
            Path::new("/"),
            &ScanOptions::default(),
            Duration::from_secs(30),
            seed,
        );

        // Assert, per tree
        let Some(Total::Estimate { bytes, error }) = got else {
            panic!("seed {seed}: no estimate");
        };
        held += usize::from(bytes.abs_diff(want) <= error);
        ratios.push(bytes as f64 / want as f64);
        lines.push(format!("seed {seed}: {bytes} ± {error}, truth {want}"));
    }

    // Assert, overall: a 95% interval should miss about 2 times in 40;
    // measured, it missed once, and the mean ratio was 0.996.
    let mean = ratios.iter().sum::<f64>() / ratios.len() as f64;
    let report = lines.join("\n");
    assert!(held >= 34, "the interval held only {held} times in 40:\n{report}");
    assert!(
        (0.95..=1.05).contains(&mean),
        "biased: the mean ratio is {mean:.3}:\n{report}"
    );
}

#[test]
fn a_folder_that_isnt_the_top_of_a_volume_has_no_volume_total() {
    // Arrange
    let tmp = tempfile::tempdir().expect("a temporary folder");

    // Act
    let total = volume(tmp.path());

    // Assert
    assert_eq!(total, None);
}

#[test]
fn estimate_on_native_backend_is_accurate_not_2000x_too_low() {
    // Arrange: a real directory tree with 4 subdirs holding 16 x 64 KiB files (~1 MiB).
    let tmp = tempfile::tempdir().expect("tempdir");
    let payload = vec![0x5Au8; 64 << 10];
    let mut expected = 0u64;
    for sub in ["a", "b", "c", "d"] {
        let dir = tmp.path().join(sub);
        std::fs::create_dir(&dir).expect("subdir");
        for i in 0..4 {
            let file = dir.join(format!("f{i}.bin"));
            std::fs::write(&file, &payload).expect("file");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                expected += std::fs::metadata(&file).expect("meta").blocks() * 512;
            }
            #[cfg(not(unix))]
            {
                expected += payload.len() as u64;
            }
        }
    }

    // Act
    #[allow(
        clippy::default_constructed_unit_structs,
        reason = "the native backends keep state, but the DirInfo one on Windows is a unit struct"
    )]
    let native = tss_scan::Native::default();
    let got = estimate(&native, tmp.path(), &ScanOptions::default(), Duration::from_secs(5), 1);

    // Assert: within 2x of true size (broken non-rewinding bug produced ~1/2000th!).
    let Some(Total::Estimate { bytes, .. }) = got else {
        panic!("expected an estimate");
    };
    assert!(
        bytes >= expected / 2 && bytes <= expected * 2,
        "native estimate {bytes} is nowhere near true allocated bytes {expected}"
    );
}

#[cfg(windows)]
#[test]
fn the_top_of_a_drive_is_measured_by_what_the_drive_holds_and_a_folder_on_it_is_not() {
    // Arrange
    let dir = tempfile::tempdir().expect("a temporary folder");
    let top = dir.path().ancestors().last().expect("the drive");

    // Act
    let (drive, folder) = (volume(top), volume(dir.path()));

    // Assert
    assert!(drive.is_some_and(|bytes| bytes > 1 << 20), "{drive:?}");
    assert_eq!(folder, None);
}

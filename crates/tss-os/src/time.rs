//! Wall-clock conversions that preserve pre-1970 timestamps.

#![forbid(unsafe_code)]

use std::time::{SystemTime, UNIX_EPOCH};

/// Whole seconds since 1970-01-01T00:00:00Z (floored towards negative infinity
/// for pre-1970 timestamps, matching Unix `tv_sec`).
pub fn unix_seconds(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => {
            let d = e.duration();
            let secs = d.as_secs().saturating_add(u64::from(d.subsec_nanos() > 0));
            i64::try_from(secs).map_or(i64::MIN, |s| -s)
        }
    }
}

/// Signed nanoseconds since 1970-01-01T00:00:00Z.
pub fn unix_nanos(t: SystemTime) -> i128 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::try_from(d.as_nanos()).unwrap_or(i128::MAX),
        Err(e) => {
            let d = e.duration();
            i128::try_from(d.as_nanos()).map_or(i128::MIN, |n| -n)
        }
    }
}

/// Current time in whole seconds since 1970.
pub fn unix_now() -> i64 {
    unix_seconds(SystemTime::now())
}

/// When the file at `path`, whose attributes are `meta`, last changed, its
/// contents or its attributes, in nanoseconds since 1970: Unix's change
/// time from `meta`; on Windows, which keeps it only for an open file, its
/// `ChangeTime`, opening `path`. None where it can't be read.
pub fn changed_nanos_at(path: &std::path::Path, meta: &std::fs::Metadata) -> Option<i128> {
    #[cfg(windows)]
    {
        let _ = meta;
        crate::changed::times_at(path).ok().map(|(_, changed)| changed)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        changed_nanos(meta)
    }
}

/// When `meta`'s file last changed, its contents or its attributes, in
/// nanoseconds since 1970: Unix's change time, which no program can set
/// back. None where there is none.
pub fn changed_nanos(meta: &std::fs::Metadata) -> Option<i128> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn preserves_pre_and_post_epoch_timestamps() {
        // Arrange
        let before = UNIX_EPOCH - Duration::from_secs(86_400);
        // 100 ns: the smallest step Windows keeps a time in.
        let sub_before = UNIX_EPOCH - Duration::from_nanos(100);
        let after = UNIX_EPOCH + Duration::from_secs(123_456);

        // Act & Assert
        assert_eq!(unix_seconds(UNIX_EPOCH), 0);
        assert_eq!(unix_seconds(before), -86_400);
        assert_eq!(unix_seconds(sub_before), -1);
        assert_eq!(unix_seconds(after), 123_456);
        assert_eq!(unix_nanos(sub_before), -100);
        assert_eq!(unix_nanos(before), -86_400_000_000_000);
    }
}

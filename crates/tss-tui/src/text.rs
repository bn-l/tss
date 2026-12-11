//! Turning names and numbers into text that fits (plan, section 7.8):
//! widths in columns, cuts at grapheme boundaries, sizes, counts and ages.
//! Names are made safe to print first, by `tss_scan::names::escape`.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Columns `s` takes on screen.
pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Fits `s` into `max` columns, cutting graphemes from the end and adding `…`.
pub fn truncate_end(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0;
    for g in s.graphemes(true) {
        let gw = width(g);
        if w + gw > max - 1 {
            break;
        }
        out.push_str(g);
        w += gw;
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out.push('…');
    out
}

/// Fits `s` into `max` columns, cutting graphemes from the start and adding
/// `…`: the end of what is being typed stays in view.
pub fn truncate_start(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut w = 0;
    for g in s.graphemes(true).rev() {
        let gw = width(g);
        if w + gw > max - 1 {
            break;
        }
        kept.push(g);
        w += gw;
    }
    kept.reverse();
    format!("…{}", kept.concat())
}

/// Fits a file name into `max` columns, cutting from the middle and keeping
/// its extension: `holiday_footage_…_final.mkv`.
pub fn truncate_middle(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max < 6 {
        return truncate_end(s, max);
    }
    let gs: Vec<&str> = s.graphemes(true).collect();
    let budget = max - 1;
    // The tail holds the whole extension, dot and all, when that leaves at
    // least half for the start of the name.
    let ext = s
        .rsplit_once('.')
        .filter(|(stem, e)| !stem.is_empty() && !e.is_empty())
        .map(|(_, e)| width(e) + 1);
    let tail_w = match ext {
        Some(e) if e <= budget / 2 => (budget / 3).max(e),
        _ => (budget / 3).max(3),
    };
    let mut tail = Vec::new();
    let mut w = 0;
    for g in gs.iter().rev() {
        if w + width(g) > tail_w {
            break;
        }
        w += width(g);
        tail.push(*g);
    }
    tail.reverse();
    let mut head = String::new();
    let mut hw = 0;
    for g in &gs {
        if hw + width(g) > budget - w {
            break;
        }
        head.push_str(g);
        hw += width(g);
    }
    format!("{head}…{}", tail.concat())
}

const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];

/// `412 GiB`, `41.2 GiB`, `4.12 GiB`, `512 B`.
pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let last = UNITS.len() - 1;
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < last {
        v /= 1024.0;
        u += 1;
    }
    // Three figures, chosen by what the value rounds to: 99.96 is 100, not
    // 100.0; and 1023.6 of a unit is 1.00 of the next, not 1024.
    let decimals = |v: f64| match v {
        v if v >= 99.95 => 0,
        v if v >= 9.995 => 1,
        _ => 2,
    };
    if v >= 1023.5 && u < last {
        v /= 1024.0;
        u += 1;
    }
    format!("{:.*} {}", decimals(v), v, UNITS[u])
}

/// At most four characters: `5.7M`, `57M`, `571M`, `12K`, `512B`.
pub fn size_short(bytes: u64) -> String {
    let units = ["B", "K", "M", "G", "T", "P", "E"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 999.5 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u > 0 && v < 9.95 {
        format!("{v:.1}{}", units[u])
    } else {
        format!("{v:.0}{}", units[u])
    }
}

/// `41,233`.
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `today`, `3 days`, `4 months`, `2 years`; ahead of now, as a clock set
/// wrong or a file from an archive leaves, `tomorrow`, `in 3 days`.
pub fn age(days: i64) -> String {
    match days {
        i64::MIN..=-2 => format!("in {}", age(days.saturating_neg())),
        -1 => "tomorrow".into(),
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=60 => format!("{days} days"),
        61..=729 => format!("{} months", days / 30),
        _ => format!("{} years", days / 365),
    }
}

/// How long `secs` seconds is, roughly: "40 s", "5 min", "3 h", "2 days".
pub fn ago(secs: i64) -> String {
    match secs.max(0) {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3_600 => format!("{} min", s / 60),
        s @ 3_600..172_800 => format!("{} h", s / 3_600),
        s => format!("{} days", s / 86_400),
    }
}

/// Splits `s` into lines of at most `w` columns at spaces.
pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in s.split_whitespace() {
        if !line.is_empty() && width(&line) + 1 + width(word) > w {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_truncation_keeps_the_extension_and_fits() {
        // Arrange: plain, wide, emoji, dotless and short names.
        let names = [
            "holiday_footage_from_the_long_summer_final.mkv",
            "日本語のファイル名がとても長い場合.pdf",
            "🎉🎉🎉 party mix for the whole long night.mp3",
            "a-name-with-no-extension-at-all-and-going-on",
            "short.txt",
        ];

        for name in names {
            for max in [6, 9, 12, 24] {
                // Act
                let out = truncate_middle(name, max);

                // Assert
                assert!(width(&out) <= max, "{out:?} is wider than {max}");
                if width(name) <= max {
                    assert_eq!(out, name, "a name that fits is left alone");
                    continue;
                }
                assert!(out.contains('…'), "{out:?} doesn't show it was cut");
                if let Some(ext) = name.rsplit_once('.').map(|(_, e)| format!(".{e}"))
                    && max >= 12
                {
                    assert!(out.ends_with(&ext), "{out:?} lost {ext}");
                }
            }
        }
    }

    #[test]
    fn wide_characters_are_measured_by_columns() {
        // Arrange: two columns a character.
        let name = "日本語のファイル名.pdf";

        // Act
        let out = truncate_end(name, 9);

        // Assert: four characters fill eight columns, the ellipsis the ninth.
        assert_eq!(out, "日本語の…");
        assert_eq!(width(&out), 9);
    }

    #[test]
    fn sizes_and_counts_read_well() {
        // Arrange
        let gib = 1u64 << 30;

        // Act
        let got = (size(512), size(412 * gib), size(41 * gib + gib / 5), count(1_234_567));

        // Assert
        assert_eq!(
            got,
            ("512 B".into(), "412 GiB".into(), "41.2 GiB".into(), "1,234,567".into())
        );
    }
}

#[cfg(test)]
mod size_reads_back {
    use super::size;
    use proptest::prelude::*;

    /// Checks `size(bytes)` as a reader takes it: three figures, under 1024
    /// of its unit, reading back as `bytes` to within its last figure.
    fn reads_back(bytes: u64) -> Result<(), String> {
        let shown = size(bytes);
        let (number, unit) = shown.split_once(' ').ok_or_else(|| format!("{shown:?}"))?;
        let n: f64 = number.parse().map_err(|_| format!("{shown:?}"))?;
        let power = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
            .iter()
            .position(|u| *u == unit)
            .ok_or_else(|| format!("{shown:?}: no such unit"))?;
        if power == 0 {
            return (n == bytes as f64)
                .then_some(())
                .ok_or_else(|| format!("{bytes} shown as {shown:?}"));
        }
        let figures = number.chars().filter(char::is_ascii_digit).count();
        if !(1.0..1024.0).contains(&n) && power < 6 || figures != 3 && n < 1000.0 {
            return Err(format!("{bytes} shown as {shown:?}"));
        }
        let back = n * 1024f64.powi(power as i32);
        let last = if n >= 100.0 {
            0.5
        } else if n >= 10.0 {
            0.05
        } else {
            0.005
        };
        let slack = last * 1024f64.powi(power as i32) * 1.000_001;
        ((back - bytes as f64).abs() <= slack)
            .then_some(())
            .ok_or_else(|| format!("{bytes} shown as {shown:?}, which reads back as {back}"))
    }

    #[test]
    fn sizes_either_side_of_each_unit_and_each_figure_read_back() {
        // Arrange: either side of 1, 10, 100 and 1024 of each unit.
        let mut sizes = Vec::new();
        for p in 0..6u32 {
            let unit = 1024u64.pow(p);
            for k in [1u64, 10, 100, 1000, 1023, 1024] {
                let at = k * unit;
                sizes.extend([at - 1, at, at + 1, at.saturating_sub(unit / 200)]);
            }
        }

        // Act
        let wrong: Vec<String> = sizes.into_iter().filter_map(|b| reads_back(b).err()).collect();

        // Assert
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    proptest! {
        #[test]
        fn every_size_reads_back_within_its_last_figure(bytes in (1u32..64).prop_flat_map(|bits| 0..(1u64 << bits))) {
            prop_assert!(reads_back(bytes).is_ok(), "{}", reads_back(bytes).unwrap_err());
        }
    }
}

#[cfg(test)]
mod short_size_tests {
    use super::size_short;

    #[test]
    fn short_sizes_never_pass_four_characters() {
        // Arrange: every unit boundary, and either side of each.
        let mut sizes = vec![0u64, 1, 9, 10, 99, 100, 999, 1000, 1023, 1024, u64::MAX];
        for p in 1..6 {
            let b = 1024u64.pow(p);
            sizes.extend([b - 1, b, b + 1, 10 * b - 1, 10 * b, 100 * b - 1, 999 * b, 1000 * b - 1]);
        }

        // Act
        let shown: Vec<(u64, String)> = sizes.iter().map(|&b| (b, size_short(b))).collect();

        // Assert
        for (b, s) in shown {
            assert!(s.chars().count() <= 4, "{b} bytes shown as {s:?}");
        }
        assert_eq!(size_short(5_976_883), "5.7M");
        assert_eq!(size_short(512), "512B");
    }
}

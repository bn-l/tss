//! Names as tss keeps them (plan, section 3.3): raw bytes, lossless for any
//! name the file system allows. On Unix they are the name's own bytes; on
//! Windows, its UTF-16 code units, little-endian. This module is the only
//! code that knows which, so it converts names to and from the OS's, joins
//! them into paths, and turns them into text that is safe to print.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;

/// The path separator, in the same encoding as names.
#[cfg(unix)]
pub const SEPARATOR: &[u8] = b"/";
#[cfg(windows)]
pub const SEPARATOR: &[u8] = &[b'\\', 0];

/// `name` as tss keeps it.
#[cfg(unix)]
pub fn to_bytes(name: &OsStr) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(name.as_bytes())
}

/// A name tss keeps, as the OS's.
#[cfg(unix)]
pub fn to_os(name: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(name).to_os_string()
}

#[cfg(windows)]
pub fn to_bytes(name: &OsStr) -> Cow<'_, [u8]> {
    use std::os::windows::ffi::OsStrExt;
    Cow::Owned(name.encode_wide().flat_map(u16::to_le_bytes).collect())
}

#[cfg(windows)]
pub fn to_os(name: &[u8]) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&units(name))
}

#[cfg(windows)]
fn units(name: &[u8]) -> Vec<u16> {
    name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

/// `parts` joined into one path. A part that already ends in a separator,
/// such as a root of `/`, gets no second one.
pub fn join<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut path = Vec::new();
    for part in parts {
        if !path.is_empty() && !path.ends_with(SEPARATOR) {
            path.extend_from_slice(SEPARATOR);
        }
        path.extend_from_slice(part);
    }
    path
}

/// `name` as text that is safe to print (plan, section 7.8).
///
/// A name may hold anything a file system allows: control characters and
/// terminal escape sequences, bytes that aren't text, and invisible
/// characters that reorder or hide the text around them. Printed as they
/// are, they could move the cursor, change colours or disguise one name as
/// another. So each of them is written as an escape, the way Rust writes
/// them: `\n`, `\x1b`, `\u{202e}`. A byte that isn't part of any character
/// becomes `\xff`, and a backslash becomes `\\`, so an escape reads only one
/// way. Everything tss shows, prints or logs goes through this.
pub fn escape(name: &[u8]) -> Cow<'_, str> {
    #[cfg(unix)]
    {
        if name.iter().all(|&b| (b' '..=b'~').contains(&b) && b != b'\\') {
            return Cow::Borrowed(std::str::from_utf8(name).expect("printable ASCII is UTF-8"));
        }
        let mut out = String::with_capacity(name.len() + 8);
        for chunk in name.utf8_chunks() {
            chunk.valid().chars().for_each(|c| push(&mut out, c));
            for b in chunk.invalid() {
                write!(out, "\\x{b:02x}").expect("writing to a String");
            }
        }
        Cow::Owned(out)
    }
    #[cfg(windows)]
    {
        let mut out = String::with_capacity(name.len() / 2 + 8);
        for unit in char::decode_utf16(units(name)) {
            match unit {
                Ok(c) => push(&mut out, c),
                Err(e) => write!(out, "\\u{{{:x}}}", e.unpaired_surrogate()).expect("writing to a String"),
            }
        }
        Cow::Owned(out)
    }
}

fn push(out: &mut String, c: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if c.is_ascii_control() => write!(out, "\\x{:02x}", c as u32).expect("writing to a String"),
        c if hidden(c) => write!(out, "\\u{{{:x}}}", c as u32).expect("writing to a String"),
        c => out.push(c),
    }
}

/// Characters that control the terminal, or change how the text around
/// them displays without showing themselves: C1 controls, direction marks
/// and overrides, zero-width characters, the byte-order mark and the soft
/// hyphen.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn every_name_prints_without_a_raw_control_character_and_reads_back_one_way() {
        // Arrange
        let cases: [(&[u8], &str); 9] = [
            (b"plain-name.txt", "plain-name.txt"),
            ("日本語 😀.mkv".as_bytes(), "日本語 😀.mkv"),
            (b"evil\x1b[31mred", "evil\\x1b[31mred"),
            (b"two\nlines", "two\\nlines"),
            (b"\xff\xfe not text", "\\xff\\xfe not text"),
            (b"back\\slash", "back\\\\slash"),
            ("gnp.\u{202e}exe".as_bytes(), "gnp.\\u{202e}exe"),
            ("zero\u{200d}width".as_bytes(), "zero\\u{200d}width"),
            ("c1\u{9b}31m".as_bytes(), "c1\\u{9b}31m"),
        ];

        for (name, want) in cases {
            // Act
            let got = escape(name);

            // Assert
            assert_eq!(got, want);
            assert!(!got.chars().any(|c| c.is_control()), "{got:?}");
        }
    }

    #[test]
    fn a_root_ending_in_a_separator_gets_no_second_one() {
        // Arrange
        let sep = SEPARATOR;
        let root = [b"top".as_slice(), sep].concat();

        // Act
        let path = join([root.as_slice(), b"a".as_slice(), b"b".as_slice()]);

        // Assert
        assert_eq!(path, [b"top".as_slice(), sep, b"a", sep, b"b"].concat());
    }
}

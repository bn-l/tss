//! Names as tss keeps them (plan, section 3.3): raw bytes, lossless for any
//! name the file system allows. On Unix they are the name's own bytes; on
//! Windows they are WTF-8 (UTF-8 extended to encode unpaired UTF-16 surrogates
//! as 3-byte sequences `0xED 0xA0..0xBF 0x80..0xBF`), which is lossless for
//! every Windows `OsStr`, never contains NUL bytes for non-NUL characters, and
//! stays ASCII-compatible with `.`, `/`, `\`, globs, JSON, and snapshots.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;

/// The path separator, in the same encoding as names.
#[cfg(unix)]
pub const SEPARATOR: &[u8] = b"/";
#[cfg(windows)]
pub const SEPARATOR: &[u8] = b"\\";

/// Encodes UTF-16 code units into lossless WTF-8 bytes.
pub fn utf16_to_wtf8(units: impl IntoIterator<Item = u16>) -> Vec<u8> {
    let iter = units.into_iter();
    let mut out = Vec::with_capacity(iter.size_hint().0);
    for decoded in char::decode_utf16(iter) {
        match decoded {
            Ok(ch) => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            Err(unpaired) => {
                let cp = u32::from(unpaired.unpaired_surrogate());
                out.push(0xE0 | ((cp >> 12) as u8));
                out.push(0x80 | (((cp >> 6) & 0x3F) as u8));
                out.push(0x80 | ((cp & 0x3F) as u8));
            }
        }
    }
    out
}

/// Encodes little-endian UTF-16 bytes (such as Windows directory listings) into
/// lossless WTF-8 bytes.
pub fn utf16le_to_wtf8(bytes: &[u8]) -> Vec<u8> {
    utf16_to_wtf8(bytes.as_chunks::<2>().0.iter().map(|&u| u16::from_le_bytes(u)))
}

/// Decodes WTF-8 bytes back to UTF-16 code units. Any invalid byte sequences
/// fall back to U+FFFD so untrusted input never panics.
pub fn wtf8_to_utf16(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 < 0x80 {
            out.push(u16::from(b0));
            i += 1;
            continue;
        }
        // Check for a 3-byte WTF-8 unpaired surrogate: ED [A0..=BF] [80..=BF].
        if b0 == 0xED && i + 2 < bytes.len() {
            let (b1, b2) = (bytes[i + 1], bytes[i + 2]);
            if (0xA0..=0xBF).contains(&b1) && (0x80..=0xBF).contains(&b2) {
                let cp = ((u16::from(b0 & 0x0F)) << 12) | ((u16::from(b1 & 0x3F)) << 6) | u16::from(b2 & 0x3F);
                out.push(cp);
                i += 3;
                continue;
            }
        }
        // Decode valid UTF-8 prefix up to the next invalid byte or lone surrogate.
        let rest = &bytes[i..];
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.extend(s.encode_utf16());
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    let s = std::str::from_utf8(&rest[..valid]).expect("valid_up_to is UTF-8");
                    out.extend(s.encode_utf16());
                    i += valid;
                } else {
                    out.push(0xFFFD);
                    i += e.error_len().unwrap_or(1);
                }
            }
        }
    }
    out
}

/// Encodes WTF-8 bytes into little-endian UTF-16 bytes.
pub fn wtf8_to_utf16le(bytes: &[u8]) -> Vec<u8> {
    wtf8_to_utf16(bytes).into_iter().flat_map(u16::to_le_bytes).collect()
}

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
    Cow::Owned(utf16_to_wtf8(name.encode_wide()))
}

#[cfg(windows)]
pub fn to_os(name: &[u8]) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&wtf8_to_utf16(name))
}

/// True when `name` is a single safe path component: non-empty, not `.` or `..`,
/// without NUL or a path separator (`/` everywhere, and `\` on Windows).
pub fn is_valid_single_name(name: &[u8], max_len: usize) -> bool {
    if name.is_empty() || name == b"." || name == b".." || name.len() > max_len {
        return false;
    }
    !name
        .iter()
        .any(|&b| b == b'/' || b == 0 || (cfg!(windows) && b == b'\\'))
}

/// True when `name` is a dotfile (starts with `.`).
pub fn is_hidden(name: &[u8]) -> bool {
    name.starts_with(b".")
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
/// way. On Windows a backslash is only ever the separator, never part of a
/// name, so it stays as it is there. Everything tss shows, prints or logs
/// goes through this.
pub fn escape(name: &[u8]) -> Cow<'_, str> {
    if name
        .iter()
        .all(|&b| (b' '..=b'~').contains(&b) && (b != b'\\' || cfg!(windows)))
    {
        return Cow::Borrowed(std::str::from_utf8(name).expect("printable ASCII is UTF-8"));
    }
    #[cfg(unix)]
    {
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
        let mut out = String::with_capacity(name.len() + 8);
        for unit in char::decode_utf16(wtf8_to_utf16(name)) {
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
        '\\' if cfg!(unix) => out.push_str("\\\\"),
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
pub fn is_hidden_char(c: char) -> bool {
    hidden(c)
}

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
    #[cfg(windows)]
    fn on_windows_a_path_keeps_its_separators_and_the_rest_is_escaped() {
        // Arrange: `\` is only ever the separator there.
        let cases: [(&str, &str); 4] = [
            (r"C:\Users\me\a.txt", r"C:\Users\me\a.txt"),
            (r"\\?\C:\temp\home", r"\\?\C:\temp\home"),
            ("evil\x1b[31m red", r"evil\x1b[31m red"),
            ("gnp.\u{202e}exe", r"gnp.\u{202e}exe"),
        ];

        for (name, want) in cases {
            // Act
            let got = escape(name.as_bytes());

            // Assert
            assert_eq!(got, want);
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

    #[test]
    fn wtf8_roundtrips_ascii_unicode_surrogate_pairs_and_unpaired_surrogates_without_nuls() {
        // Arrange: ASCII, CJK, emoji (surrogate pair D83D DE00), lone high surrogate D800,
        // lone low surrogate DC00, and dot-extension.
        let cases: Vec<Vec<u16>> = vec![
            "video.mp4".encode_utf16().collect(),
            "日本語 😀.mkv".encode_utf16().collect(),
            vec![b'a' as u16, 0xD800, b'.' as u16, b't' as u16, b'x' as u16, b't' as u16],
            vec![0xDC00, 0xD800, b'z' as u16],
            vec![0xD83D, 0xDE00, 0xD83D, b'!' as u16],
        ];

        for units in cases {
            // Act
            let wtf8 = utf16_to_wtf8(units.iter().copied());
            let back = wtf8_to_utf16(&wtf8);

            // Assert
            assert_eq!(back, units);
            assert!(!wtf8.contains(&0), "WTF-8 must never contain NUL bytes: {wtf8:?}");
            assert!(is_valid_single_name(&wtf8, 1024));
        }
    }
}

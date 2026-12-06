use proptest::prelude::*;

use super::*;

/// One entry for a test buffer.
struct Record {
    name: &'static str,
    attributes: u32,
    size: u64,
    allocated: u64,
    ticks: i64,
    id: u128,
    tag: u32,
}

/// Ticks at 1970-01-01, and a second's worth.
const UNIX_ZERO: i64 = 116_444_736_000_000_000;
const SECOND: i64 = 10_000_000;

fn utf16(name: &str) -> Vec<u8> {
    name.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// `records` as the kernel lays them out: each padded to 8 bytes, linked to
/// the next by its offset, the last by none.
fn buffer(records: &[Record]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, r) in records.iter().enumerate() {
        let name = utf16(r.name);
        let len = (NAME + name.len()).next_multiple_of(8);
        let mut rec = vec![0u8; len];
        let next = if i + 1 == records.len() { 0 } else { len as u32 };
        rec[NEXT..NEXT + 4].copy_from_slice(&next.to_le_bytes());
        rec[LAST_WRITE..LAST_WRITE + 8].copy_from_slice(&r.ticks.to_le_bytes());
        rec[END_OF_FILE..END_OF_FILE + 8].copy_from_slice(&r.size.to_le_bytes());
        rec[ALLOCATION..ALLOCATION + 8].copy_from_slice(&r.allocated.to_le_bytes());
        rec[ATTRIBUTES..ATTRIBUTES + 4].copy_from_slice(&r.attributes.to_le_bytes());
        rec[NAME_LENGTH..NAME_LENGTH + 4].copy_from_slice(&(name.len() as u32).to_le_bytes());
        rec[REPARSE_TAG..REPARSE_TAG + 4].copy_from_slice(&r.tag.to_le_bytes());
        rec[FILE_ID..FILE_ID + 16].copy_from_slice(&r.id.to_le_bytes());
        rec[NAME..NAME + name.len()].copy_from_slice(&name);
        out.extend(rec);
    }
    out
}

fn three() -> Vec<u8> {
    buffer(&[
        Record {
            name: ".",
            attributes: 0x10,
            size: 0,
            allocated: 0,
            ticks: UNIX_ZERO,
            id: 5,
            tag: 0,
        },
        Record {
            name: "Ünïcode ☃.txt",
            attributes: 0x20,
            size: 1_234_567,
            allocated: 1_236_992,
            ticks: UNIX_ZERO + 1_800_000_000 * SECOND + 9_999_999,
            id: u128::MAX - 1,
            tag: 0,
        },
        Record {
            name: "link",
            attributes: 0x400,
            size: 0,
            allocated: 0,
            ticks: UNIX_ZERO - SECOND / 2,
            id: 7,
            tag: 0xA000_000C,
        },
    ])
}

#[test]
fn every_entry_comes_back_with_its_name_sizes_time_id_and_tag() {
    // Arrange
    let buf = three();

    // Act
    let got: Vec<Entry<'_>> = entries(&buf).collect::<Result<_, _>>().expect("well formed");

    // Assert
    assert_eq!(got.len(), 3);
    assert_eq!(got[0].name, utf16(".").as_slice());
    assert_eq!(got[1].name, utf16("Ünïcode ☃.txt").as_slice());
    assert_eq!(
        (got[1].size, got[1].allocated, got[1].attributes),
        (1_234_567, 1_236_992, 0x20)
    );
    assert_eq!(got[1].modified, 1_800_000_000, "whole seconds, rounded down");
    assert_eq!(got[1].file_id, u128::MAX - 1);
    assert_eq!((got[2].attributes, got[2].reparse_tag), (0x400, 0xA000_000C));
    assert_eq!(got[2].modified, -1, "half a second before 1970 is in the second before");
}

#[test]
fn a_negative_size_is_none() {
    // Arrange: sizes are signed in the record.
    let mut buf = three();
    let at = buf.len() - (NAME + utf16("link").len()).next_multiple_of(8);
    buf[at + END_OF_FILE..at + END_OF_FILE + 8].copy_from_slice(&(-5i64).to_le_bytes());

    // Act
    let last = entries(&buf).last().expect("entries").expect("well formed");

    // Assert
    assert_eq!(last.size, 0);
}

/// A change to a test buffer.
type Damage = fn(&mut Vec<u8>);

#[test]
fn damage_is_an_error_where_it_is_and_ends_the_entries() {
    let cases: [(&str, Damage); 4] = [
        ("a record shorter than its fixed part", |b| b.truncate(NAME - 1)),
        ("a name of half a UTF-16 unit", |b| b[NAME_LENGTH] = 3),
        ("a name past the buffer's end", |b| {
            b[NAME_LENGTH..NAME_LENGTH + 4].copy_from_slice(&10_000u32.to_le_bytes());
        }),
        ("a next record inside this one, or misaligned", |b| {
            b[NEXT..NEXT + 4].copy_from_slice(&8u32.to_le_bytes());
        }),
    ];
    for (why, damage) in cases {
        // Arrange
        let mut buf = three();
        damage(&mut buf);

        // Act
        let got: Vec<_> = entries(&buf).collect();

        // Assert
        assert_eq!(got.len(), 1, "{why}: nothing after the damage");
        assert_eq!(got[0], Err(Malformed { at: 0, what: why }));
    }
}

proptest! {
    #[test]
    fn any_bytes_parse_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        for e in entries(&bytes).flatten() {
            prop_assert!(e.name.len() % 2 == 0);
        }
    }

    #[test]
    fn a_damaged_buffer_fails_cleanly_and_names_stay_inside_it(
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
    ) {
        let mut buf = three();
        let i = at.index(buf.len());
        buf[i] = byte;
        let range = buf.as_ptr_range();
        let mut errors = 0;
        for e in entries(&buf) {
            match e {
                Ok(e) => prop_assert!(range.contains(&e.name.as_ptr()) || e.name.is_empty()),
                Err(_) => errors += 1,
            }
        }
        prop_assert!(errors <= 1, "the entries end at the first error");
    }
}

#[test]
fn windows_times_become_seconds_since_1970() {
    assert_eq!(unix_seconds(UNIX_ZERO), 0);
    assert_eq!(unix_seconds(0), -11_644_473_600);
    assert_eq!(unix_seconds(UNIX_ZERO + 86_400 * SECOND), 86_400);
}

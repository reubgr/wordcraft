use super::*;
#[path = "../tests/common/raw_zip.rs"]
mod raw_zip;
use raw_zip::{Record, build};

/// H6-P12: the independent ZIP reader is the oracle for every decoding branch.
#[test]
fn h6_p12_decoder_matches_zip_file_name() {
    let mut records = vec![
        Record::new(b"f\x80.xml", 0, b""),
        Record::new(b"f\x81.xml", 0, b""),
        Record::new("fü.xml", 0x800, b""),
        Record::new(b"f\xff\xff.xml", 0x800, b""),
        Record::new("f�.xml", 0x800, b""),
        Record::new(b"a", 0, b"").unicode(1, b"a", "α".as_bytes()),
        Record::new(b"a", 0, b"").unicode(7, b"a", "β".as_bytes()),
        Record::new("é", 0x800, b"").unicode(1, "é".as_bytes(), "γ".as_bytes()),
        Record::new(b"a", 0, b"").unicode(1, b"a", b"b").unicode(7, b"b", "δ".as_bytes()),
    ];
    // Pin the entire CP437 table, including ASCII/control bytes and its box-drawing range.
    records.extend((0u8..=255).map(|b| Record::new([b], 0, b"")));
    for record in records {
        let bytes = build(std::slice::from_ref(&record));
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let file = archive.by_index(0).unwrap();
        assert_eq!(decode_zip_name(&record.name, record.flags & 0x800 != 0, &record.extra).unwrap(), file.name());
    }
    assert_eq!(name_crc32(b"123456789"), 0xcbf43926);
}

#[test]
fn unicode_path_rejects_bad_crc_and_utf8_like_zip() {
    let mut bad_crc = Record::new(b"a", 0, b"").unicode(1, b"a", b"b");
    bad_crc.extra[5] ^= 1;
    for r in [bad_crc, Record::new(b"a", 0, b"").unicode(1, b"a", b"\xff")] {
        assert!(decode_zip_name(&r.name, false, &r.extra).is_none());
        assert!(zip::ZipArchive::new(Cursor::new(build(&[r]))).is_err());
    }
}

#[test]
fn directory_count_residual_is_signed_and_ignores_truncation() {
    assert_eq!(directory_residual(6, 4, 2, false), Some(0));
    assert_eq!(directory_residual(7, 4, 2, false), Some(1));
    assert_eq!(directory_residual(5, 4, 2, false), Some(-1));
    assert_eq!(directory_residual(7, 4, 2, true), None);
    assert_eq!(directory_residual(5, 4, 2, true), None);
}

#[test]
fn extra_field_io_and_rejection_match_zip_oracle() {
    let tlv = |tag: u16, len: u16, payload: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(4 + payload.len());
        v.extend_from_slice(&tag.to_le_bytes());
        v.extend_from_slice(&len.to_le_bytes());
        v.extend_from_slice(payload);
        v
    };
    let mut with_unicode_then_tail = Record::new(b"a", 0, b"").unicode(1, b"a", "α".as_bytes());
    with_unicode_then_tail.extra.extend_from_slice(&[0xFE, 0xCA, 0x04]);

    let mut short_0x7075_before_tlv = tlv(0x7075, 2, &[1, 0]);
    short_0x7075_before_tlv.extend_from_slice(&tlv(0xCAFE, 0, &[]));

    let mut short_0x5455_before_tlv = tlv(0x5455, 0, &[]);
    short_0x5455_before_tlv.extend_from_slice(&tlv(0xCAFE, 0, &[]));

    let cases: Vec<(&str, Record)> = vec![
        ("1B trailing header", Record { extra: vec![0x42], ..Record::new(b"a", 0, b"") }),
        ("3B trailing header", Record { extra: vec![0xFE, 0xCA, 0x04], ..Record::new(b"a", 0, b"") }),
        ("unicode then 3B tail", with_unicode_then_tail),
        ("overlong unknown TLV", Record { extra: tlv(0xCAFE, 16, &[1, 2, 3]), ..Record::new(b"a", 0, b"") }),
        ("truncated NTFS valid prefix", Record { extra: tlv(0x000a, 32, &[0, 0, 0, 0, 1, 0]), ..Record::new(b"a", 0, b"") }),
        ("truncated NTFS bad tag", Record { extra: tlv(0x000a, 32, &[0, 0, 0, 0, 2, 0]), ..Record::new(b"a", 0, b"") }),
        ("truncated AES len=7", Record { extra: tlv(0x9901, 7, &[0xFF; 6]), ..Record::new(b"a", 0, b"") }),
        ("rejected AES len=6", Record { extra: tlv(0x9901, 6, &[]), ..Record::new(b"a", 0, b"") }),
        ("truncated ext-ts valid flags", Record { extra: tlv(0x5455, 5, &[1, 2, 3]), ..Record::new(b"a", 0, b"") }),
        ("truncated ext-ts bad flags", Record { extra: tlv(0x5455, 5, &[0xFF, 0]), ..Record::new(b"a", 0, b"") }),
        ("ext-ts len=0 before TLV", Record { extra: short_0x5455_before_tlv, ..Record::new(b"a", 0, b"") }),
        ("truncated 0x7075 0B", Record { extra: tlv(0x7075, 0, &[]), ..Record::new(b"a", 0, b"") }),
        ("overlong 0x7075 bad CRC", Record { extra: tlv(0x7075, 10, &[1, 0xDE, 0xAD, 0xBE, 0xEF, 0xFF, 0xFE]), ..Record::new(b"a", 0, b"") }),
        ("short 0x7075 before TLV", Record { extra: short_0x7075_before_tlv, ..Record::new(b"a", 0, b"") }),
    ];

    for (label, record) in cases {
        let bytes = build(std::slice::from_ref(&record));
        let oracle = zip::ZipArchive::new(Cursor::new(bytes)).ok().map(|mut a| a.by_index(0).unwrap().name().to_string());
        let ours = decode_zip_name(&record.name, record.flags & 0x800 != 0, &record.extra);
        assert_eq!(ours, oracle, "{label}");
    }
}

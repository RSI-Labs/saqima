//! Functional tests for encoders, compression, crypto and calendar/time APIs.

use saqima_std::compress::{
    adler32, crc32, gzip_compress, gzip_decompress, gzip_is_gzip, tar_archive_single, tar_is_tar,
    zip_archive_single, zip_is_zip, zip_supported, zlib_compress, zlib_decompress, zstd_compress,
    zstd_decompress, zstd_is_zstd, zstd_supported,
};
use saqima_std::crypto::{
    aes_decrypt, aes_encrypt, aes_supported, constant_time_eq, hmac_sha256, hmac_sha256_hex,
    key_from_hex, random_bytes, random_key_hex, sha1_hex, sha256_hex, sign, signature_keypair,
    signature_supported, verify, verify_hmac,
};
use saqima_std::encoding::{
    base64_decode, base64_encode, bytes_push_u16_be, bytes_push_u16_le, bytes_push_u32_be,
    bytes_push_u32_le, bytes_read_u16_be, bytes_read_u16_le, csv_escape, csv_parse_row, csv_row,
    hex_decode, hex_encode, json_escape, json_is_valid, json_string, xml_attribute, xml_element,
    xml_escape, Bytes,
};
use saqima_std::time::{
    date_from_days, datetime_from_epoch, day_of_week, days_from_date, days_in_month,
    epoch_from_datetime, format_epoch, is_leap_year, measure_ns, timezone_from_hours, timezone_utc,
    Date, DateTime, Duration, Time,
};

#[test]
fn byte_buffer_supports_growth_clear_and_bounds_checks() {
    let mut bytes = Bytes::new(4);
    assert!(bytes.is_empty());
    assert_eq!(bytes.get(0), None);
    assert!(!bytes.set(0, 1));
    bytes.push(1);
    bytes.extend(&[2, 3, 4]);
    assert_eq!(bytes.len(), 4);
    assert!(bytes.capacity() >= 4);
    assert_eq!(bytes.get(2), Some(3));
    assert!(bytes.set(2, 9));
    assert_eq!(bytes.as_slice(), &[1, 2, 9, 4]);
    bytes.resize(6, 7);
    assert_eq!(bytes.as_slice(), &[1, 2, 9, 4, 7, 7]);
    bytes.clear();
    assert!(bytes.is_empty());
    assert_eq!(bytes.to_string_lossy(), "");
    assert_eq!(bytes.as_str(), Some(""));
}

#[test]
fn byte_text_conversion_distinguishes_utf8_and_invalid_data() {
    let bytes = Bytes::from_string("héllo");
    assert_eq!(bytes.len(), 6);
    assert_eq!(bytes.as_str(), Some("héllo"));
    assert_eq!(bytes.to_string_lossy(), "héllo");
    let invalid = Bytes::from_slice(&[0xFF, 0xFE]);
    assert_eq!(invalid.as_str(), None);
    assert_eq!(invalid.to_string_lossy(), "\u{FFFD}\u{FFFD}");
}

#[test]
fn base64_matches_rfc4648_vectors_and_round_trips() {
    let vectors = [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ];
    for (plain, encoded) in vectors {
        let raw = Bytes::from_string(plain);
        assert_eq!(base64_encode(&raw), encoded, "{plain}");
        assert_eq!(base64_decode(encoded).unwrap(), raw, "{plain}");
    }
    assert_eq!(base64_decode("***"), None);
    assert_eq!(
        base64_decode("aGVsbG8=").unwrap(),
        Bytes::from_string("hello")
    );
}

#[test]
fn hex_and_binary_endian_helpers_round_trip() {
    let raw = Bytes::from_string("hello");
    assert_eq!(hex_encode(&raw), "68656c6c6f");
    assert_eq!(hex_decode("68656c6c6f").unwrap(), raw);
    assert_eq!(
        hex_decode("ABCDEF").unwrap(),
        Bytes::from_slice(&[0xAB, 0xCD, 0xEF])
    );
    assert_eq!(hex_decode("abc"), None);
    assert_eq!(hex_decode("zz"), None);

    let mut binary = Bytes::new(16);
    bytes_push_u16_le(&mut binary, 0x1234);
    bytes_push_u16_be(&mut binary, 0x5678);
    bytes_push_u32_le(&mut binary, 0x90AB_CDEF);
    bytes_push_u32_be(&mut binary, 0x1020_3040);
    assert_eq!(bytes_read_u16_le(&binary, 0), Some(0x1234));
    assert_eq!(bytes_read_u16_be(&binary, 2), Some(0x5678));
    assert_eq!(bytes_read_u16_le(&binary, 11), None);
    assert_eq!(&binary.as_slice()[4..8], &[0xEF, 0xCD, 0xAB, 0x90]);
    assert_eq!(&binary.as_slice()[8..12], &[0x10, 0x20, 0x30, 0x40]);
}

#[test]
fn json_escaping_and_validation_cover_strings_and_structures() {
    assert_eq!(json_escape("a\"b\\c\nd\r\t"), "a\\\"b\\\\c\\nd\\r\\t");
    assert_eq!(json_string("hi"), "\"hi\"");
    assert!(json_is_valid("null"));
    assert!(json_is_valid("{\"a\":[1,true,null,\"x\"]}"));
    assert!(json_is_valid("[1,2,3]"));
    assert!(!json_is_valid("{\"a\":}"));
    assert!(!json_is_valid(""));
    assert!(!json_is_valid("{\"a\":1} trailing"));
}

#[test]
fn xml_and_csv_escaping_escape_delimiters_and_quotes() {
    assert_eq!(
        xml_escape("a&b<c>d\"e'f"),
        "a&amp;b&lt;c&gt;d&quot;e&apos;f"
    );
    assert_eq!(xml_element("name", "a&b<c"), "<name>a&amp;b&lt;c</name>");
    assert_eq!(xml_attribute("id", "a\"b"), "id=\"a&quot;b\"");
    assert_eq!(csv_escape("plain"), "plain");
    assert_eq!(csv_escape("a,b"), "\"a,b\"");
    assert_eq!(csv_escape("a\"b"), "\"a\"\"b\"");
    let fields = vec![
        "one".to_string(),
        "two,three".to_string(),
        "quote\"inside".to_string(),
        "line\nbreak".to_string(),
    ];
    let row = csv_row(&fields);
    assert_eq!(csv_parse_row(&row), fields);
    assert_eq!(csv_parse_row(""), vec!["".to_string()]);
}

#[test]
fn sha1_and_sha256_known_vectors_are_stable() {
    assert_eq!(
        sha256_hex(&Bytes::from_string("")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(&Bytes::from_string("abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha1_hex(&Bytes::from_string("")),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        sha1_hex(&Bytes::from_string("abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
}

#[test]
fn hmac_verification_rejects_tampered_messages_and_tags() {
    let key = Bytes::from_string("key");
    let message = Bytes::from_string("The quick brown fox jumps over the lazy dog");
    let tag = hmac_sha256(&key, &message);
    assert_eq!(
        hmac_sha256_hex(&key, &message),
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
    );
    assert!(verify_hmac(&key, &message, &tag));
    assert!(!verify_hmac(&key, &Bytes::from_string("tampered"), &tag));
    let mut changed = tag.clone();
    changed.set(0, changed.get(0).unwrap() ^ 1);
    assert!(!verify_hmac(&key, &message, &changed));
    assert!(!constant_time_eq(&tag, &Bytes::from_string("short")));
    assert!(constant_time_eq(&tag, &tag.clone()));
}

#[test]
fn random_keys_are_full_length_and_hex_decodable() {
    assert_eq!(random_bytes(0).len(), 0);
    let first = random_bytes(32);
    let second = random_bytes(32);
    assert_eq!(first.len(), 32);
    assert_eq!(second.len(), 32);
    assert_ne!(first, second);
    let hex = random_key_hex(16);
    assert_eq!(hex.len(), 32);
    assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(key_from_hex(&hex).unwrap().len(), 16);
    assert_eq!(key_from_hex("not-hex"), None);
}

#[test]
fn supported_crypto_capabilities_round_trip_and_reject_bad_inputs() {
    assert!(aes_supported());
    assert!(signature_supported());
    let key = Bytes::from_string("0123456789abcdef");
    let iv = Bytes::from_string("0123456789abcdef");
    let plaintext = Bytes::from_string("secret");
    let ciphertext = aes_encrypt(&key, &iv, &plaintext).unwrap();
    assert_ne!(ciphertext, plaintext);
    assert_eq!(aes_decrypt(&key, &iv, &ciphertext).unwrap(), plaintext);
    assert!(aes_encrypt(&Bytes::from_string("short"), &iv, &plaintext).is_none());
    assert!(aes_decrypt(&key, &Bytes::from_string("short"), &ciphertext).is_none());

    let pair = signature_keypair().unwrap();
    let signature = sign(&pair.private, &plaintext).unwrap();
    assert!(verify(&pair.public, &plaintext, &signature));
    assert!(!verify(
        &pair.public,
        &Bytes::from_string("tampered"),
        &signature
    ));
}

#[test]
fn crc_and_adler_match_standard_vectors() {
    assert_eq!(crc32(&Bytes::from_string("123456789")), 0xCBF4_3926);
    assert_eq!(crc32(&Bytes::from_string("")), 0);
    assert_eq!(adler32(&Bytes::from_string("Wikipedia")), 0x11E6_0398);
    assert_eq!(adler32(&Bytes::from_string("")), 1);
}

#[test]
fn gzip_and_zlib_round_trip_empty_short_and_multi_block_payloads() {
    let long_payload = "x".repeat(70_000);
    for payload in ["", "hello", long_payload.as_str()] {
        let raw = Bytes::from_string(payload);
        let gzip = gzip_compress(&raw);
        let zlib = zlib_compress(&raw);
        assert!(gzip_is_gzip(&gzip));
        assert_eq!(gzip_decompress(&gzip).unwrap(), raw);
        assert_eq!(zlib_decompress(&zlib).unwrap(), raw);
        if payload.len() > 1024 {
            assert!(gzip.len() < raw.len());
            assert!(zlib.len() < raw.len());
        }
    }

    // Standard streams produced by gzip(1) and Python's zlib.compress.
    let gzip_hello = hex_decode("1f8b0800000000000003cb48cdc9c9070086a6103605000000").unwrap();
    let zlib_hello = hex_decode("789ccb48cdc9c90700062c0215").unwrap();
    let expected = Bytes::from_string("hello");
    assert_eq!(gzip_decompress(&gzip_hello).unwrap(), expected);
    assert_eq!(zlib_decompress(&zlib_hello).unwrap(), expected);
}

#[test]
fn malformed_compression_inputs_return_none() {
    assert!(gzip_decompress(&Bytes::from_string("garbage")).is_none());
    assert!(gzip_decompress(&Bytes::new(0)).is_none());
    assert!(zlib_decompress(&Bytes::from_string("garbage")).is_none());
    assert!(zlib_decompress(&Bytes::new(0)).is_none());
    assert!(zstd_decompress(&Bytes::from_string("x")).is_none());
    assert!(zstd_supported());
    let zstd = zstd_compress(&Bytes::from_string("x")).unwrap();
    assert!(zstd_is_zstd(&zstd));
    assert_eq!(zstd_decompress(&zstd).unwrap(), Bytes::from_string("x"));
    assert!(zip_supported());
}

#[test]
fn archive_magic_and_single_entry_layouts_are_deterministic() {
    let payload = Bytes::from_string("archive payload");
    let zip = zip_archive_single("hello.txt", &payload);
    let tar = tar_archive_single("hello.txt", &payload);
    assert!(zip_is_zip(&zip));
    assert!(tar_is_tar(&tar));
    assert_eq!(
        zip.len(),
        30 + "hello.txt".len() + payload.len() + 46 + "hello.txt".len() + 22
    );
    assert_eq!(tar.len(), 512 + 512 + 1024);
    assert!(!zip_is_zip(&tar));
    assert!(!tar_is_tar(&zip));
}

#[test]
fn durations_saturate_and_reject_negative_construction() {
    assert!(Duration::zero().is_zero());
    assert_eq!(Duration::from_ns(-1).as_ns(), 0);
    assert_eq!(Duration::from_ms(-5).as_ms(), 0);
    assert_eq!(Duration::from_secs(2).as_ms(), 2000);
    let total = Duration::from_secs(2).add(&Duration::from_ms(500));
    assert_eq!(total.as_ms(), 2500);
    let difference = total.saturating_sub(&Duration::from_secs(3));
    assert!(difference.is_zero());
    let difference = Duration::from_secs(3).saturating_sub(&Duration::from_secs(1));
    assert_eq!(difference.as_secs(), 2);
}

#[test]
fn calendar_round_trips_dates_and_offsets() {
    assert!(is_leap_year(2024));
    assert!(is_leap_year(2000));
    assert!(!is_leap_year(1900));
    assert!(!is_leap_year(2023));
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2023, 2), 28);
    assert_eq!(days_in_month(2024, 4), 30);
    assert_eq!(days_in_month(2024, 0), 0);

    for (days, expected) in [
        (
            0,
            Date {
                year: 1970,
                month: 1,
                day: 1,
            },
        ),
        (
            -1,
            Date {
                year: 1969,
                month: 12,
                day: 31,
            },
        ),
        (
            10_957,
            Date {
                year: 2000,
                month: 1,
                day: 1,
            },
        ),
        (
            19_782,
            Date {
                year: 2024,
                month: 2,
                day: 29,
            },
        ),
    ] {
        let date = date_from_days(days);
        assert_eq!(date, expected, "days={days}");
        assert_eq!(days_from_date(&date), days, "date={date:?}");
    }

    let utc = datetime_from_epoch(0, 0);
    assert_eq!(
        utc.date,
        Date {
            year: 1970,
            month: 1,
            day: 1
        }
    );
    assert_eq!(
        utc.time,
        Time {
            hour: 0,
            minute: 0,
            second: 0,
            nanos: 0
        }
    );
    assert_eq!(epoch_from_datetime(&utc), 0);

    let plus = datetime_from_epoch(0, 3600);
    assert_eq!(plus.time.hour, 1);
    assert_eq!(plus.date.day, 1);
    let minus = datetime_from_epoch(0, -3600);
    assert_eq!(minus.date.day, 31);
    assert_eq!(minus.time.hour, 23);
    assert_eq!(epoch_from_datetime(&minus), 0);

    let value = DateTime {
        date: Date {
            year: 2024,
            month: 2,
            day: 29,
        },
        time: Time {
            hour: 23,
            minute: 59,
            second: 58,
            nanos: 0,
        },
        offset_secs: 3600,
    };
    let epoch = epoch_from_datetime(&value);
    assert_eq!(
        epoch_from_datetime(&datetime_from_epoch(epoch, 3600)),
        epoch
    );
}

#[test]
fn formatting_day_of_week_and_timezones_are_stable() {
    assert_eq!(day_of_week(0), 4);
    assert_eq!(day_of_week(86_400), 5);
    assert_eq!(day_of_week(-86_400), 3);
    assert_eq!(
        format_epoch(0, 0, "%Y-%m-%d %H:%M:%S"),
        "1970-01-01 00:00:00"
    );
    assert_eq!(format_epoch(0, 0, "100%%"), "100%");
    assert_eq!(format_epoch(0, 0, "%Q"), "%Q");
    assert_eq!(format_epoch(0, 0, "%Y"), "1970");
    assert_eq!(timezone_utc().offset_secs, 0);
    assert_eq!(timezone_from_hours(2).offset_secs, 7200);
    assert_eq!(timezone_from_hours(-5).offset_secs, -18_000);
}

#[test]
fn measure_ns_returns_the_closure_value_and_elapsed_time() {
    let (value, elapsed) = measure_ns(|| 42);
    assert_eq!(value, 42);
    assert!(elapsed >= 0);
}

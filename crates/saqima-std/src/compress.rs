//! Compression and archive helpers mirroring the compiled `compress` module.
//!
//! Gzip and Zlib use standard DEFLATE (via `flate2`), so streams interoperate
//! with other tools. Zstd uses the system libzstd backend.

use crate::encoding::Bytes;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::Compression;
use std::io::{Read, Write};

pub fn crc32(value: &Bytes) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in value.as_slice() {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub fn adler32(value: &Bytes) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in value.as_slice() {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

pub fn gzip_compress(value: &Bytes) -> Bytes {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(value.as_slice())
        .expect("gzip encoder accepts memory writes");
    Bytes::from_slice(&encoder.finish().expect("gzip encoder finishes"))
}

pub fn gzip_decompress(value: &Bytes) -> Option<Bytes> {
    if !gzip_is_gzip(value) {
        return None;
    }
    let mut decoder = GzDecoder::new(value.as_slice());
    let mut output = Vec::new();
    decoder.read_to_end(&mut output).ok()?;
    Some(Bytes::from_slice(&output))
}

pub fn gzip_is_gzip(value: &Bytes) -> bool {
    value.get(0) == Some(0x1F) && value.get(1) == Some(0x8B)
}

pub fn zlib_compress(value: &Bytes) -> Bytes {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(value.as_slice())
        .expect("zlib encoder accepts memory writes");
    Bytes::from_slice(&encoder.finish().expect("zlib encoder finishes"))
}

pub fn zlib_decompress(value: &Bytes) -> Option<Bytes> {
    if value.len() < 6 {
        return None;
    }
    let cmf = value.get(0)?;
    let flg = value.get(1)?;
    if cmf & 0x0F != 8 || ((u16::from(cmf) << 8) + u16::from(flg)) % 31 != 0 {
        return None;
    }
    let mut decoder = ZlibDecoder::new(value.as_slice());
    let mut output = Vec::new();
    decoder.read_to_end(&mut output).ok()?;
    Some(Bytes::from_slice(&output))
}

const ZSTD_CONTENTSIZE_UNKNOWN: u64 = u64::MAX - 1;
const ZSTD_CONTENTSIZE_ERROR: u64 = u64::MAX;

#[link(name = "zstd")]
extern "C" {
    fn ZSTD_compressBound(src_size: usize) -> usize;
    fn ZSTD_compress(
        destination: *mut std::ffi::c_void,
        destination_capacity: usize,
        source: *const std::ffi::c_void,
        source_size: usize,
        level: i32,
    ) -> usize;
    fn ZSTD_decompress(
        destination: *mut std::ffi::c_void,
        destination_capacity: usize,
        source: *const std::ffi::c_void,
        source_size: usize,
    ) -> usize;
    fn ZSTD_isError(code: usize) -> u32;
    fn ZSTD_getFrameContentSize(source: *const std::ffi::c_void, source_size: usize) -> u64;
}

/// Zstandard support through the system libzstd backend.
pub fn zstd_supported() -> bool {
    true
}

pub fn zstd_is_zstd(value: &Bytes) -> bool {
    value.as_slice().starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
}

/// Compress bytes with Zstandard (level 3).
pub fn zstd_compress(value: &Bytes) -> Option<Bytes> {
    let bound = unsafe { ZSTD_compressBound(value.len()) };
    let mut output = vec![0u8; bound.max(1)];
    let written = unsafe {
        ZSTD_compress(
            output.as_mut_ptr().cast(),
            output.len(),
            value.as_slice().as_ptr().cast(),
            value.len(),
            3,
        )
    };
    if unsafe { ZSTD_isError(written) } != 0 {
        return None;
    }
    output.truncate(written);
    Some(Bytes::from_slice(&output))
}

/// Decompress a Zstandard frame produced by a single-shot encoder.
pub fn zstd_decompress(value: &Bytes) -> Option<Bytes> {
    let size = unsafe { ZSTD_getFrameContentSize(value.as_slice().as_ptr().cast(), value.len()) };
    if size == ZSTD_CONTENTSIZE_UNKNOWN
        || size == ZSTD_CONTENTSIZE_ERROR
        || size > usize::MAX as u64
    {
        return None;
    }
    let mut output = vec![0u8; size as usize];
    let written = unsafe {
        ZSTD_decompress(
            output.as_mut_ptr().cast(),
            output.len(),
            value.as_slice().as_ptr().cast(),
            value.len(),
        )
    };
    if unsafe { ZSTD_isError(written) } != 0 || written != output.len() {
        return None;
    }
    Some(Bytes::from_slice(&output))
}

pub fn zip_supported() -> bool {
    true
}

pub fn zip_is_zip(value: &Bytes) -> bool {
    value.as_slice().starts_with(b"PK\x03\x04")
}

/// Build a single-entry ZIP archive using the stored method.
pub fn zip_archive_single(name: &str, data: &Bytes) -> Bytes {
    let filename = name.as_bytes();
    let crc = crc32(data);
    let mut output = Bytes::new(30 + 46 + filename.len() * 2 + data.len() + 22 + 16);
    // Local file header.
    output.extend(&0x0403_4B50u32.to_le_bytes());
    output.extend(&20u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&crc.to_le_bytes());
    output.extend(&(data.len() as u32).to_le_bytes());
    output.extend(&(data.len() as u32).to_le_bytes());
    output.extend(&(filename.len() as u16).to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(filename);
    output.extend(data.as_slice());
    let local_size = 30 + filename.len() + data.len();
    // Central directory.
    output.extend(&0x0201_4B50u32.to_le_bytes());
    output.extend(&20u16.to_le_bytes());
    output.extend(&20u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&crc.to_le_bytes());
    output.extend(&(data.len() as u32).to_le_bytes());
    output.extend(&(data.len() as u32).to_le_bytes());
    output.extend(&(filename.len() as u16).to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u32.to_le_bytes());
    output.extend(&0u32.to_le_bytes());
    output.extend(filename);
    let directory_size = 46 + filename.len();
    // End of central directory.
    output.extend(&0x0605_4B50u32.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&1u16.to_le_bytes());
    output.extend(&1u16.to_le_bytes());
    output.extend(&(directory_size as u32).to_le_bytes());
    output.extend(&(local_size as u32).to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output
}

fn tar_octal(output: &mut [u8], offset: usize, value: u64, digits: usize) {
    for index in 0..digits {
        let shift = 3 * (digits - index - 1);
        output[offset + index] = b'0' + ((value >> shift) & 7) as u8;
    }
}

pub fn tar_archive_single(name: &str, data: &Bytes) -> Bytes {
    let mut header = [0u8; 512];
    let name_bytes = name.as_bytes();
    let name_len = name_bytes.len().min(100);
    header[..name_len].copy_from_slice(&name_bytes[..name_len]);
    tar_octal(&mut header, 100, 0o644, 8);
    tar_octal(&mut header, 108, 0, 8);
    tar_octal(&mut header, 116, 0, 8);
    tar_octal(&mut header, 124, data.len() as u64, 12);
    tar_octal(&mut header, 136, 0, 12);
    header[156] = b'0';
    header[257..262].copy_from_slice(b"ustar");
    header[263..265].copy_from_slice(b"00");
    let checksum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
    tar_octal(&mut header, 148, checksum, 6);
    header[154] = 0;
    header[155] = b' ';
    let padding = (512 - data.len() % 512) % 512;
    let mut output = Bytes::new(1024 + data.len() + padding);
    output.extend(&header);
    output.extend(data.as_slice());
    output.extend(&vec![0u8; padding + 1024]);
    output
}

pub fn tar_is_tar(value: &Bytes) -> bool {
    value.len() >= 262 && &value.as_slice()[257..262] == b"ustar"
}

/// Build a single-entry ZIP archive with raw-DEFLATE compression.
pub fn zip_archive_single_compressed(name: &str, data: &Bytes) -> Bytes {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data.as_slice())
        .expect("deflate encoder accepts memory writes");
    let compressed = encoder.finish().expect("deflate encoder finishes");
    let filename = name.as_bytes();
    let crc = crc32(data);
    let mut output = Bytes::new(30 + 46 + filename.len() * 2 + compressed.len() + 22 + 16);
    // Local file header, compression method 8 (raw DEFLATE).
    output.extend(&0x0403_4B50u32.to_le_bytes());
    output.extend(&20u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&8u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&crc.to_le_bytes());
    output.extend(&(compressed.len() as u32).to_le_bytes());
    output.extend(&(data.len() as u32).to_le_bytes());
    output.extend(&(filename.len() as u16).to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(filename);
    output.extend(&compressed);
    let local_size = 30 + filename.len() + compressed.len();
    // Central directory.
    output.extend(&0x0201_4B50u32.to_le_bytes());
    output.extend(&20u16.to_le_bytes());
    output.extend(&20u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&8u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&crc.to_le_bytes());
    output.extend(&(compressed.len() as u32).to_le_bytes());
    output.extend(&(data.len() as u32).to_le_bytes());
    output.extend(&(filename.len() as u16).to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u32.to_le_bytes());
    output.extend(&0u32.to_le_bytes());
    output.extend(filename);
    let directory_size = 46 + filename.len();
    // End of central directory.
    output.extend(&0x0605_4B50u32.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output.extend(&1u16.to_le_bytes());
    output.extend(&1u16.to_le_bytes());
    output.extend(&(directory_size as u32).to_le_bytes());
    output.extend(&(local_size as u32).to_le_bytes());
    output.extend(&0u16.to_le_bytes());
    output
}

fn read_u16_le(value: &Bytes, offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes([
        value.get(offset)?,
        value.get(offset + 1)?,
    ]))
}

fn read_u32_le(value: &Bytes, offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        value.get(offset)?,
        value.get(offset + 1)?,
        value.get(offset + 2)?,
        value.get(offset + 3)?,
    ]))
}

fn tar_read_octal(value: &Bytes, offset: usize, digits: usize) -> Option<u64> {
    let mut result = 0u64;
    let mut started = false;
    for index in 0..digits {
        let byte = value.get(offset + index)?;
        if (b'0'..=b'7').contains(&byte) {
            result = result
                .saturating_mul(8)
                .saturating_add(u64::from(byte - b'0'));
            started = true;
        } else if byte == 0 || byte == b' ' {
            if started {
                break;
            }
        } else {
            return None;
        }
    }
    Some(if started { result } else { 0 })
}

fn tar_header_offset(raw: &Bytes, target: usize) -> Option<usize> {
    let mut offset = 0usize;
    let mut index = 0usize;
    while offset + 512 <= raw.len() {
        if raw.get(offset)? == 0 {
            return None;
        }
        if index == target {
            return Some(offset);
        }
        let size = tar_read_octal(raw, offset + 124, 12)?;
        let padded = size.checked_add(511)? / 512 * 512;
        offset = offset.checked_add(512)?.checked_add(padded as usize)?;
        index += 1;
    }
    None
}

fn c_string(value: &Bytes, offset: usize, limit: usize) -> String {
    let mut bytes = Vec::new();
    for index in 0..limit {
        match value.get(offset + index) {
            Some(0) | None => break,
            Some(byte) => bytes.push(byte),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A read-only ustar archive view.
#[derive(Debug, Clone)]
pub struct TarArchive {
    raw: Bytes,
    count: usize,
}

/// Parse a ustar archive. Returns `None` for non-TAR data.
pub fn tar_open(value: &Bytes) -> Option<TarArchive> {
    if !tar_is_tar(value) {
        return None;
    }
    let raw = value.clone();
    let mut count = 0usize;
    while tar_header_offset(&raw, count).is_some() {
        count += 1;
    }
    Some(TarArchive { raw, count })
}

impl TarArchive {
    pub fn entry_count(&self) -> usize {
        self.count
    }

    pub fn entry_name(&self, index: usize) -> Option<String> {
        let offset = tar_header_offset(&self.raw, index)?;
        Some(c_string(&self.raw, offset, 100))
    }

    pub fn entry_size(&self, index: usize) -> Option<usize> {
        let offset = tar_header_offset(&self.raw, index)?;
        Some(tar_read_octal(&self.raw, offset + 124, 12)? as usize)
    }

    pub fn entry_data(&self, index: usize) -> Option<Bytes> {
        let offset = tar_header_offset(&self.raw, index)?;
        let size = tar_read_octal(&self.raw, offset + 124, 12)? as usize;
        let start = offset + 512;
        let data = self.raw.as_slice().get(start..start + size)?;
        Some(Bytes::from_slice(data))
    }
}

/// A read-only ZIP archive view.
#[derive(Debug, Clone)]
pub struct ZipArchive {
    raw: Bytes,
    eocd: usize,
    count: usize,
}

fn zip_eocd_offset(raw: &Bytes) -> Option<usize> {
    if raw.len() < 22 {
        return None;
    }
    let minimum = raw.len().saturating_sub(65_557);
    let mut offset = raw.len() - 22;
    loop {
        if read_u32_le(raw, offset) == Some(0x0605_4B50) {
            return Some(offset);
        }
        if offset == minimum {
            return None;
        }
        offset -= 1;
    }
}

fn zip_central_offset(raw: &Bytes, eocd: usize, target: usize) -> Option<usize> {
    let directory = read_u32_le(raw, eocd + 16)? as usize;
    let mut cursor = directory;
    for _ in 0..target {
        if read_u32_le(raw, cursor)? != 0x0201_4B50 {
            return None;
        }
        let name_length = read_u16_le(raw, cursor + 28)? as usize;
        let extra_length = read_u16_le(raw, cursor + 30)? as usize;
        let comment_length = read_u16_le(raw, cursor + 32)? as usize;
        cursor = cursor
            .checked_add(46)?
            .checked_add(name_length)?
            .checked_add(extra_length)?
            .checked_add(comment_length)?;
    }
    if read_u32_le(raw, cursor)? != 0x0201_4B50 {
        return None;
    }
    Some(cursor)
}

/// Parse a ZIP archive, including stored and raw-DEFLATE entries.
pub fn zip_open(value: &Bytes) -> Option<ZipArchive> {
    if !zip_is_zip(value) {
        return None;
    }
    let raw = value.clone();
    let eocd = zip_eocd_offset(&raw)?;
    let count = read_u16_le(&raw, eocd + 10)? as usize;
    Some(ZipArchive { raw, eocd, count })
}

impl ZipArchive {
    pub fn entry_count(&self) -> usize {
        self.count
    }

    pub fn entry_name(&self, index: usize) -> Option<String> {
        let entry = zip_central_offset(&self.raw, self.eocd, index)?;
        let name_length = read_u16_le(&self.raw, entry + 28)? as usize;
        Some(c_string(&self.raw, entry + 46, name_length))
    }

    pub fn entry_is_deflated(&self, index: usize) -> bool {
        zip_central_offset(&self.raw, self.eocd, index)
            .and_then(|entry| read_u16_le(&self.raw, entry + 10))
            == Some(8)
    }

    pub fn entry_data(&self, index: usize) -> Option<Bytes> {
        let entry = zip_central_offset(&self.raw, self.eocd, index)?;
        let method = read_u16_le(&self.raw, entry + 10)?;
        let expected_crc = read_u32_le(&self.raw, entry + 16)?;
        let compressed_size = read_u32_le(&self.raw, entry + 20)? as usize;
        let uncompressed_size = read_u32_le(&self.raw, entry + 24)? as usize;
        let local = read_u32_le(&self.raw, entry + 42)? as usize;
        if read_u32_le(&self.raw, local)? != 0x0403_4B50 {
            return None;
        }
        let name_length = read_u16_le(&self.raw, local + 26)? as usize;
        let extra_length = read_u16_le(&self.raw, local + 28)? as usize;
        let data_offset = local
            .checked_add(30)?
            .checked_add(name_length)?
            .checked_add(extra_length)?;
        let compressed = self
            .raw
            .as_slice()
            .get(data_offset..data_offset.checked_add(compressed_size)?)?;
        let output = match method {
            0 => compressed.to_vec(),
            8 => {
                let mut decoder = DeflateDecoder::new(compressed);
                let mut output = Vec::new();
                decoder.read_to_end(&mut output).ok()?;
                output
            }
            _ => return None,
        };
        if output.len() != uncompressed_size || crc32(&Bytes::from_slice(&output)) != expected_crc {
            return None;
        }
        Some(Bytes::from_slice(&output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tar_and_zip_archives_expose_entries() {
        let data = Bytes::from_string("archive entry payload");
        let tar = tar_archive_single("hello.txt", &data);
        let tar_archive = tar_open(&tar).unwrap();
        assert_eq!(tar_archive.entry_count(), 1);
        assert_eq!(tar_archive.entry_name(0).as_deref(), Some("hello.txt"));
        assert_eq!(tar_archive.entry_size(0), Some(data.len()));
        assert_eq!(tar_archive.entry_data(0).unwrap(), data);
        assert!(tar_open(&data).is_none());

        for zip in [
            zip_archive_single("hello.txt", &data),
            zip_archive_single_compressed("hello.txt", &data),
        ] {
            let zip_archive = zip_open(&zip).unwrap();
            assert_eq!(zip_archive.entry_count(), 1);
            assert_eq!(zip_archive.entry_name(0).as_deref(), Some("hello.txt"));
            assert_eq!(zip_archive.entry_data(0).unwrap(), data);
            assert!(zip_open(&data).is_none());
        }
        let compressed_zip = zip_archive_single_compressed("hello.txt", &data);
        assert!(zip_open(&compressed_zip).unwrap().entry_is_deflated(0));
    }

    #[test]
    fn gzip_and_zlib_round_trip() {
        let raw = Bytes::from_string("hello compression hello compression");
        let gzip = gzip_compress(&raw);
        let zlib = zlib_compress(&raw);
        assert!(gzip_is_gzip(&gzip));
        assert_eq!(gzip_decompress(&gzip).unwrap(), raw);
        assert_eq!(zlib_decompress(&zlib).unwrap(), raw);
        assert!(crc32(&raw) != 0);
        assert!(adler32(&raw) != 0);
        assert!(zstd_supported());
        assert!(zip_supported());
        assert!(!zstd_is_zstd(&raw));
        assert!(!zip_is_zip(&raw));

        let zstd_input = Bytes::from_string(&"abcdefghijklmnop".repeat(64));
        let zstd = zstd_compress(&zstd_input).unwrap();
        assert!(zstd_is_zstd(&zstd));
        assert_eq!(zstd_decompress(&zstd).unwrap(), zstd_input);

        let tar = tar_archive_single("hello.txt", &raw);
        assert!(tar_is_tar(&tar));
        assert_eq!(tar.len(), 512 + 512 + 1024);

        let zip = zip_archive_single("hello.txt", &raw);
        assert!(zip_is_zip(&zip));
        assert_eq!(
            zip.len(),
            30 + "hello.txt".len() + raw.len() + 46 + "hello.txt".len() + 22
        );
    }
}

//! Compression and archive helpers mirroring the compiled `compress` module.
//!
//! Gzip and Zlib use DEFLATE stored blocks. Zstd and ZIP are reported as
//! unsupported rather than silently stubbed.

use crate::encoding::Bytes;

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

fn push_u32_le(value: &mut Bytes, number: u32) {
    value.extend(&number.to_le_bytes());
}

fn push_u32_be(value: &mut Bytes, number: u32) {
    value.extend(&number.to_be_bytes());
}

fn deflate_stored(value: &Bytes, output: &mut Bytes) {
    if value.is_empty() {
        output.extend(&[1, 0, 0, 255, 255]);
        return;
    }
    for (index, chunk) in value.as_slice().chunks(65_535).enumerate() {
        let last = (index + 1) * 65_535 >= value.len();
        let length = chunk.len() as u16;
        output.push(u8::from(last));
        output.extend(&length.to_le_bytes());
        output.extend(&(!length).to_le_bytes());
        output.extend(chunk);
    }
}

fn inflate_stored(value: &Bytes, mut offset: usize, output: &mut Bytes) -> Option<()> {
    loop {
        let header = value.get(offset)?;
        let last = header & 1 != 0;
        if (header >> 1) & 3 != 0 {
            return None;
        }
        offset += 1;
        let length = u16::from_le_bytes([value.get(offset)?, value.get(offset + 1)?]);
        let complement = u16::from_le_bytes([value.get(offset + 2)?, value.get(offset + 3)?]);
        offset += 4;
        if length != !complement {
            return None;
        }
        let end = offset + usize::from(length);
        let data = value.as_slice().get(offset..end)?;
        output.extend(data);
        offset = end;
        if last {
            return Some(());
        }
    }
}

pub fn gzip_compress(value: &Bytes) -> Bytes {
    let mut output = Bytes::new(value.len() + 32);
    output.extend(&[0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255]);
    deflate_stored(value, &mut output);
    push_u32_le(&mut output, crc32(value));
    push_u32_le(&mut output, value.len() as u32);
    output
}

pub fn gzip_decompress(value: &Bytes) -> Option<Bytes> {
    if value.len() < 10 || value.get(0) != Some(0x1F) || value.get(1) != Some(0x8B) {
        return None;
    }
    let mut output = Bytes::new(value.len() * 2 + 16);
    inflate_stored(value, 10, &mut output)?;
    Some(output)
}

pub fn gzip_is_gzip(value: &Bytes) -> bool {
    value.get(0) == Some(0x1F) && value.get(1) == Some(0x8B)
}

pub fn zlib_compress(value: &Bytes) -> Bytes {
    let mut output = Bytes::new(value.len() + 24);
    output.extend(&[0x78, 0x01]);
    deflate_stored(value, &mut output);
    push_u32_be(&mut output, adler32(value));
    output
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
    let mut output = Bytes::new(value.len() * 2 + 16);
    inflate_stored(value, 2, &mut output)?;
    Some(output)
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

#[cfg(test)]
mod tests {
    use super::*;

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

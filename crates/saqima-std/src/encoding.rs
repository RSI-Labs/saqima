//! Encoding and serialization helpers mirroring the compiled `encoding`
//! module.

/// A growable byte buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bytes {
    data: Vec<u8>,
}

impl Bytes {
    pub fn new(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    pub fn from_string(value: &str) -> Self {
        Self {
            data: value.as_bytes().to_vec(),
        }
    }

    pub fn from_slice(value: &[u8]) -> Self {
        Self {
            data: value.to_vec(),
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn capacity(&self) -> usize {
        self.data.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn clear(&mut self) {
        self.data.clear();
    }

    pub fn reserve(&mut self, capacity: usize) {
        self.data.reserve(capacity);
    }

    pub fn resize(&mut self, length: usize, value: u8) {
        self.data.resize(length, value);
    }

    pub fn get(&self, index: usize) -> Option<u8> {
        self.data.get(index).copied()
    }

    pub fn set(&mut self, index: usize, value: u8) -> bool {
        match self.data.get_mut(index) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    pub fn push(&mut self, value: u8) {
        self.data.push(value);
    }

    pub fn extend(&mut self, values: &[u8]) {
        self.data.extend_from_slice(values);
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.data).ok()
    }

    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }
}

fn base64_digit(value: u8) -> char {
    match value {
        0..=25 => (b'A' + value) as char,
        26..=51 => (b'a' + value - 26) as char,
        52..=61 => (b'0' + value - 52) as char,
        62 => '+',
        _ => '/',
    }
}

fn base64_value(value: u8) -> Option<u8> {
    Some(match value {
        b'A'..=b'Z' => value - b'A',
        b'a'..=b'z' => value - b'a' + 26,
        b'0'..=b'9' => value - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

pub fn base64_encode(value: &Bytes) -> String {
    let mut output = String::with_capacity((value.len() * 4).div_ceil(3));
    for chunk in value.as_slice().chunks(3) {
        let first = chunk[0];
        let second = *chunk.get(1).unwrap_or(&0);
        let third = *chunk.get(2).unwrap_or(&0);
        output.push(base64_digit(first >> 2));
        output.push(base64_digit(((first & 0x03) << 4) | (second >> 4)));
        if chunk.len() > 1 {
            output.push(base64_digit(((second & 0x0F) << 2) | (third >> 6)));
        } else {
            output.push('=');
        }
        if chunk.len() > 2 {
            output.push(base64_digit(third & 0x3F));
        } else {
            output.push('=');
        }
    }
    output
}

pub fn base64_decode(value: &str) -> Option<Bytes> {
    let mut output = Bytes::new(value.len() * 3 / 4 + 3);
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    for byte in value.bytes() {
        if byte == b'=' {
            break;
        }
        let digit = base64_value(byte)?;
        accumulator = (accumulator << 6) | u32::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    Some(output)
}

pub fn hex_encode(value: &Bytes) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(value.len() * 2);
    for byte in value.as_slice() {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0F) as usize] as char);
    }
    output
}

pub fn hex_decode(value: &str) -> Option<Bytes> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    let mut output = Bytes::new(value.len() / 2);
    for pair in value.as_bytes().chunks(2) {
        let high = (pair[0] as char).to_digit(16)? as u8;
        let low = (pair[1] as char).to_digit(16)? as u8;
        output.push((high << 4) | low);
    }
    Some(output)
}

pub fn bytes_push_u16_le(value: &mut Bytes, number: u16) {
    value.extend(&number.to_le_bytes());
}

pub fn bytes_push_u16_be(value: &mut Bytes, number: u16) {
    value.extend(&number.to_be_bytes());
}

pub fn bytes_push_u32_le(value: &mut Bytes, number: u32) {
    value.extend(&number.to_le_bytes());
}

pub fn bytes_push_u32_be(value: &mut Bytes, number: u32) {
    value.extend(&number.to_be_bytes());
}

pub fn bytes_read_u16_le(value: &Bytes, offset: usize) -> Option<u16> {
    let bytes = value.as_slice().get(offset..offset + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

pub fn bytes_read_u16_be(value: &Bytes, offset: usize) -> Option<u16> {
    let bytes = value.as_slice().get(offset..offset + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

pub fn json_escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 8);
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            other => output.push(other),
        }
    }
    output
}

pub fn json_string(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

pub fn json_is_valid(value: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(value).is_ok()
}

pub fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn xml_element(name: &str, content: &str) -> String {
    format!("<{0}>{1}</{0}>", name, xml_escape(content))
}

pub fn xml_attribute(name: &str, value: &str) -> String {
    format!("{}=\"{}\"", name, xml_escape(value))
}

pub fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

pub fn csv_row(fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| csv_escape(field))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn csv_parse_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '"' {
            if quoted && characters.peek() == Some(&'"') {
                field.push('"');
                characters.next();
            } else {
                quoted = !quoted;
            }
        } else if character == ',' && !quoted {
            fields.push(std::mem::take(&mut field));
        } else {
            field.push(character);
        }
    }
    fields.push(field);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_hex_and_binary_round_trip() {
        let raw = Bytes::from_string("hello");
        assert_eq!(base64_encode(&raw), "aGVsbG8=");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), raw);
        assert_eq!(hex_encode(&raw), "68656c6c6f");
        assert_eq!(hex_decode("68656c6c6f").unwrap(), raw);
        assert!(base64_decode("***").is_none());
        assert!(hex_decode("xyz").is_none());

        let mut binary = Bytes::new(8);
        bytes_push_u16_le(&mut binary, 0x1234);
        bytes_push_u16_be(&mut binary, 0x5678);
        assert_eq!(bytes_read_u16_le(&binary, 0), Some(0x1234));
        assert_eq!(bytes_read_u16_be(&binary, 2), Some(0x5678));
    }

    #[test]
    fn json_xml_and_csv_helpers_work() {
        assert_eq!(json_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
        assert_eq!(json_string("hi"), "\"hi\"");
        assert!(json_is_valid("{\"a\":[1,true,null,\"x\"]}"));
        assert!(!json_is_valid("{\"a\":}"));
        assert_eq!(xml_element("name", "a&b<c"), "<name>a&amp;b&lt;c</name>");
        assert_eq!(xml_attribute("id", "a\"b"), "id=\"a&quot;b\"");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        let fields = vec!["one".to_string(), "two,three".to_string()];
        let row = csv_row(&fields);
        assert_eq!(csv_parse_row(&row), fields);
    }
}

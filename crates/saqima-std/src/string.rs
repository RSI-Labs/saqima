//! String, UTF-8 and formatting helpers mirroring the compiled `string`
//! module.

/// Concatenate two strings.
pub fn text_concat(left: &str, right: &str) -> String {
    let mut result = String::with_capacity(left.len() + right.len());
    result.push_str(left);
    result.push_str(right);
    result
}

/// Byte slice `[start, end)` with UTF-8 boundary checks.
pub fn text_slice(value: &str, start: usize, end: usize) -> Option<&str> {
    if start > end || end > value.len() {
        return None;
    }
    if !value.is_char_boundary(start) || !value.is_char_boundary(end) {
        return None;
    }
    Some(&value[start..end])
}

pub fn text_len(value: &str) -> usize {
    value.len()
}

pub fn text_char_count(value: &str) -> usize {
    value.chars().count()
}

pub fn text_is_utf8(value: &str) -> bool {
    std::str::from_utf8(value.as_bytes()).is_ok()
}

pub fn text_byte_at(value: &str, index: usize) -> Option<u8> {
    value.as_bytes().get(index).copied()
}

pub fn text_find(haystack: &str, needle: &str) -> Option<usize> {
    haystack.find(needle)
}

pub fn text_contains(haystack: &str, needle: &str) -> bool {
    haystack.contains(needle)
}

pub fn text_starts_with(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
}

pub fn text_starts_with_view(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
}

pub fn text_ends_with(value: &str, suffix: &str) -> bool {
    value.ends_with(suffix)
}

pub fn text_trim(value: &str) -> &str {
    value.trim()
}

pub fn text_upper(value: &str) -> String {
    value.to_uppercase()
}

pub fn text_lower(value: &str) -> String {
    value.to_lowercase()
}

pub fn text_repeat(value: &str, count: usize) -> String {
    value.repeat(count)
}

pub fn text_replace(value: &str, from: &str, to: &str) -> String {
    value.replace(from, to)
}

pub fn text_from_i32(value: i32) -> String {
    value.to_string()
}

pub fn text_from_i64(value: i64) -> String {
    value.to_string()
}

pub fn text_from_f64(value: f64) -> String {
    value.to_string()
}

pub fn text_from_bool(value: bool) -> String {
    value.to_string()
}

pub fn text_parse_i32(value: &str) -> Option<i32> {
    value.parse().ok()
}

pub fn text_parse_f64(value: &str) -> Option<f64> {
    value.parse().ok()
}

pub fn text_parse_bool(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub fn text_is_empty(value: &str) -> bool {
    value.is_empty()
}

pub fn text_is_ascii(value: &str) -> bool {
    value.is_ascii()
}

pub fn text_equals_ci(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

pub fn text_last_find(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    haystack.rfind(needle)
}

pub fn text_count(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    haystack.match_indices(needle).count()
}

pub fn text_trim_start(value: &str) -> &str {
    value.trim_start_matches(|character: char| character.is_ascii_whitespace())
}

pub fn text_trim_end(value: &str) -> &str {
    value.trim_end_matches(|character: char| character.is_ascii_whitespace())
}

pub fn text_pad_start(value: &str, width: usize, pad: &str) -> String {
    if value.len() >= width || pad.is_empty() {
        return value.to_string();
    }
    let missing = width - value.len();
    let mut prefix = String::new();
    while prefix.len() < missing {
        prefix.push_str(pad);
    }
    prefix.truncate(missing);
    prefix.push_str(value);
    prefix
}

pub fn text_pad_end(value: &str, width: usize, pad: &str) -> String {
    if value.len() >= width || pad.is_empty() {
        return value.to_string();
    }
    let missing = width - value.len();
    let mut output = value.to_string();
    while output.len() < width {
        output.push_str(pad);
    }
    output.truncate(output.len().min(value.len() + missing));
    output
}

pub fn text_codepoint_at(value: &str, index: usize) -> Option<u32> {
    value
        .get(index..)
        .and_then(|rest| rest.chars().next())
        .map(|character| character as u32)
}

pub fn text_next_char_index(value: &str, index: usize) -> Option<usize> {
    value
        .get(index..)
        .and_then(|rest| rest.chars().next())
        .map(|character| index + character.len_utf8())
}

pub fn text_from_codepoint(value: u32) -> Option<String> {
    char::from_u32(value).map(|character| character.to_string())
}

/// An owning string with borrowed inspection methods.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Text {
    pub value: String,
}

impl Text {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
    }

    pub fn from_i32(value: i32) -> Self {
        Self::new(value.to_string())
    }

    pub fn from_i64(value: i64) -> Self {
        Self::new(value.to_string())
    }

    pub fn len(&self) -> usize {
        self.value.len()
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn char_count(&self) -> usize {
        self.value.chars().count()
    }

    pub fn is_utf8(&self) -> bool {
        true
    }

    pub fn byte_at(&self, index: usize) -> Option<u8> {
        self.value.as_bytes().get(index).copied()
    }

    pub fn find(&self, needle: &str) -> Option<usize> {
        self.value.find(needle)
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.value.contains(needle)
    }

    pub fn starts_with(&self, prefix: &str) -> bool {
        self.value.starts_with(prefix)
    }

    pub fn ends_with(&self, suffix: &str) -> bool {
        self.value.ends_with(suffix)
    }

    pub fn slice(&self, start: usize, end: usize) -> Option<Text> {
        text_slice(&self.value, start, end).map(Text::new)
    }

    pub fn concat(&self, other: &Text) -> Text {
        Text::new(format!("{}{}", self.value, other.value))
    }

    pub fn trim(&self) -> Text {
        Text::new(self.value.trim())
    }

    pub fn upper(&self) -> Text {
        Text::new(self.value.to_uppercase())
    }

    pub fn lower(&self) -> Text {
        Text::new(self.value.to_lowercase())
    }

    pub fn repeat(&self, count: usize) -> Text {
        Text::new(self.value.repeat(count))
    }

    pub fn replace(&self, from: &str, to: &str) -> Text {
        Text::new(self.value.replace(from, to))
    }

    pub fn parse_i32(&self) -> Option<i32> {
        self.value.parse().ok()
    }

    /// Consume the wrapper and return its owned string.
    pub fn into_string(self) -> String {
        self.value
    }
}

/// An owning string plus a byte range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StringView {
    value: String,
    start: usize,
    end: usize,
}

impl StringView {
    pub fn new(value: impl Into<String>, start: usize, end: usize) -> Self {
        Self {
            value: value.into(),
            start,
            end,
        }
    }

    pub fn start(&self) -> usize {
        self.start
    }

    pub fn end(&self) -> usize {
        self.end
    }

    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn to_text(&self) -> Option<Text> {
        text_slice(&self.value, self.start, self.end).map(Text::new)
    }

    pub fn subview(&self, start: usize, end: usize) -> Self {
        Self {
            value: self.value.clone(),
            start: self.start + start,
            end: self.start + end,
        }
    }

    pub fn into_string(self) -> Option<String> {
        text_slice(&self.value, self.start, self.end).map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_round_trip_and_slice_safely() {
        let joined = text_concat("hello ", "world");
        assert_eq!(text_upper(&joined), "HELLO WORLD");
        assert_eq!(text_lower("ABC"), "abc");
        assert_eq!(text_slice("abcdef", 1, 4), Some("bcd"));
        assert_eq!(text_slice("é", 1, 2), None);
        assert_eq!(text_trim("  hi  "), "hi");
        assert_eq!(text_repeat("ab", 3), "ababab");
        assert_eq!(text_replace("a-b-c", "-", "_"), "a_b_c");
        assert_eq!(text_from_i32(42), "42");
        assert_eq!(text_from_i64(9_000_000_000), "9000000000");
        assert_eq!(text_parse_i32("123"), Some(123));
        assert_eq!(text_parse_i32("12x"), None);
        assert_eq!(text_char_count("héllo"), 5);
        assert!(text_is_utf8("héllo"));
    }

    #[test]
    fn text_and_views_own_their_storage() {
        let text = Text::new("Hello");
        assert_eq!(text.len(), 5);
        assert!(text.contains("ell"));
        assert!(text.starts_with("He"));
        assert!(text.ends_with("lo"));
        assert_eq!(text.slice(1, 4).unwrap().value, "ell");
        let bang = Text::new("!");
        assert_eq!(text.concat(&bang).value, "Hello!");
        assert_eq!(text.upper().value, "HELLO");

        let view = StringView::new("abcdef", 1, 4);
        assert_eq!(view.len(), 3);
        assert_eq!(view.to_text().unwrap().value, "bcd");
    }
}

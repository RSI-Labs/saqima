//! Core algebraic types.
//!
//! Rust programs use the standard `Option`/`Result`; the helper functions
//! mirror the compiled Saqima `core` module's by-value style.

pub use std::boxed::Box;
pub use std::option::Option;
pub use std::result::Result;

/// Whether `value` is `Some`.
pub fn option_is_some<T>(value: &Option<T>) -> bool {
    value.is_some()
}

/// Whether `value` is `None`.
pub fn option_is_none<T>(value: &Option<T>) -> bool {
    value.is_none()
}

/// Return the contained value or `fallback`.
pub fn option_unwrap_or<T>(value: Option<T>, fallback: T) -> T {
    value.unwrap_or(fallback)
}

/// Whether `value` is `Ok`.
pub fn result_is_ok<T, E>(value: &Result<T, E>) -> bool {
    value.is_ok()
}

/// Whether `value` is `Err`.
pub fn result_is_err<T, E>(value: &Result<T, E>) -> bool {
    value.is_err()
}

/// Return the success value or `fallback`.
pub fn result_unwrap_or<T, E>(value: Result<T, E>, fallback: T) -> T {
    value.unwrap_or(fallback)
}

/// Convert a `Result<T, E>` to `Option<T>`.
pub fn result_ok<T, E>(value: Result<T, E>) -> Option<T> {
    value.ok()
}

/// Convert a `Result<T, E>` to `Option<E>`.
pub fn result_err<T, E>(value: Result<T, E>) -> Option<E> {
    value.err()
}

/// Identity function.
pub fn identity<T>(value: T) -> T {
    value
}

pub fn min_i32(left: i32, right: i32) -> i32 {
    left.min(right)
}

pub fn max_i32(left: i32, right: i32) -> i32 {
    left.max(right)
}

pub fn clamp_i32(value: i32, low: i32, high: i32) -> i32 {
    value.clamp(low, high)
}

pub fn i32_to_i64(value: i32) -> i64 {
    i64::from(value)
}

pub fn i64_to_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub fn i32_to_f64(value: i32) -> f64 {
    f64::from(value)
}

pub fn f64_to_i32(value: f64) -> i32 {
    if value > f64::from(i32::MAX) {
        i32::MAX
    } else if value < f64::from(i32::MIN) {
        i32::MIN
    } else {
        value as i32
    }
}

pub fn bool_to_i32(value: bool) -> i32 {
    i32::from(value)
}

pub fn i32_to_bool(value: i32) -> bool {
    value != 0
}

/// Stable, human-readable name for a core error code.
pub fn error_message(code: i32) -> &'static str {
    match code {
        1 => "invalid argument",
        2 => "not found",
        3 => "permission denied",
        4 => "out of memory",
        5 => "unsupported",
        6 => "already exists",
        7 => "would block",
        8 => "cancelled",
        _ => "unknown error",
    }
}

/// An error carrying a numeric code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
}

impl Error {
    pub fn new(code: i32) -> Self {
        Self { code }
    }

    pub fn message(&self) -> &'static str {
        error_message(self.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_and_results_preserve_values() {
        let some: Option<i32> = Option::Some(42);
        let none: Option<i32> = Option::None;
        assert!(option_is_some(&some));
        assert!(option_is_none(&none));
        assert!(!option_is_some(&none));
        assert_eq!(option_unwrap_or(some, 0), 42);
        assert_eq!(option_unwrap_or(none, 7), 7);

        let good: Result<i32, &str> = Result::Ok(9);
        let bad: Result<i32, &str> = Result::Err("bad");
        assert!(result_is_ok(&good));
        assert!(result_is_err(&bad));
        assert!(!result_is_ok(&bad));
        assert_eq!(result_unwrap_or(good, 0), 9);
        assert_eq!(result_unwrap_or(bad, 7), 7);
    }

    #[test]
    fn conversions_keep_the_expected_side() {
        let good: Result<i32, &str> = Result::Ok(5);
        let bad: Result<i32, &str> = Result::Err("no");
        assert_eq!(result_ok(good), Some(5));
        assert_eq!(result_ok(bad), None);
        assert_eq!(result_err(good), None);
        assert_eq!(result_err(bad), Some("no"));
    }
}

#[cfg(test)]
mod box_tests {
    use super::Box;

    enum List {
        Cons(i32, Box<List>),
        Nil,
    }

    impl List {
        fn build(n: i32) -> Self {
            if n == 0 {
                Self::Nil
            } else {
                Self::Cons(n, Box::new(Self::build(n - 1)))
            }
        }

        fn sum(&self) -> i32 {
            match self {
                Self::Cons(head, tail) => head + tail.sum(),
                Self::Nil => 0,
            }
        }

        fn length(&self) -> i32 {
            match self {
                Self::Cons(_, tail) => 1 + tail.length(),
                Self::Nil => 0,
            }
        }
    }

    #[test]
    fn recursive_boxed_lists_sum_and_measure() {
        let list = List::build(4);
        assert_eq!(list.sum(), 10);
        assert_eq!(list.length(), 4);
        let nested: Box<Box<i32>> = Box::new(Box::new(42));
        assert_eq!(**nested, 42);
    }
}

pub fn swap_i32(left: &mut i32, right: &mut i32) {
    std::mem::swap(left, right);
}

pub fn ptr_is_null(ptr: u64) -> bool {
    ptr == 0
}

pub fn ptr_add(ptr: u64, offset: i32) -> u64 {
    if offset >= 0 {
        ptr + offset as u64
    } else {
        ptr - (-offset) as u64
    }
}

pub fn ok(value: i32) -> Result<i32, Error> {
    Ok(value)
}

pub fn err(code: i32) -> Result<i32, Error> {
    Err(Error::new(code))
}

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

//! Iterators and adapters mirroring the compiled `iter` module.

/// A half-open or inclusive integer range.
#[derive(Debug, Clone)]
pub struct Range {
    cursor: i32,
    end: i32,
    inclusive: bool,
    step: i32,
}

/// Create a half-open range.
pub fn range(start: i32, end: i32) -> Range {
    Range {
        cursor: start,
        end,
        inclusive: false,
        step: 1,
    }
}

/// Create an inclusive range.
pub fn range_inclusive(start: i32, end: i32) -> Range {
    Range {
        cursor: start,
        end,
        inclusive: true,
        step: 1,
    }
}

impl Range {
    pub fn step_by(mut self, step: i32) -> Self {
        self.step = step.max(1);
        self
    }

    pub fn len(&self) -> usize {
        if self.step <= 0 {
            return 0;
        }
        let mut count = 0usize;
        let mut cursor = self.cursor;
        if self.inclusive {
            while cursor <= self.end {
                count += 1;
                cursor = cursor.saturating_add(self.step);
            }
        } else {
            while cursor < self.end {
                count += 1;
                cursor = cursor.saturating_add(self.step);
            }
        }
        count
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Iterator for Range {
    type Item = i32;

    fn next(&mut self) -> Option<i32> {
        if self.inclusive {
            if self.cursor > self.end {
                return None;
            }
        } else if self.cursor >= self.end {
            return None;
        }
        let value = self.cursor;
        self.cursor = self.cursor.saturating_add(self.step);
        Some(value)
    }
}

/// Map every element through `f`.
pub fn map_values<'a, T, U>(
    values: &'a [T],
    f: impl FnMut(&T) -> U + 'a,
) -> impl Iterator<Item = U> + 'a {
    values.iter().map(f)
}

/// Keep elements accepted by `f`.
pub fn filter_values<'a, T>(
    values: &'a [T],
    mut f: impl FnMut(&T) -> bool + 'a,
) -> impl Iterator<Item = &'a T> + 'a {
    values.iter().filter(move |value| f(value))
}

/// Fold an `i32` slice from left to right.
pub fn fold_i32(values: &[i32], initial: i32, f: impl FnMut(i32, i32) -> i32) -> i32 {
    values.iter().copied().fold(initial, f)
}

/// Sum an `i32` slice.
pub fn sum_i32(values: &[i32]) -> i32 {
    values.iter().sum()
}

/// Count elements accepted by `predicate`.
pub fn count_if<T>(values: &[T], mut predicate: impl FnMut(&T) -> bool) -> usize {
    values.iter().filter(|value| predicate(value)).count()
}

/// Whether any element satisfies `predicate`.
pub fn any<T>(values: &[T], predicate: impl FnMut(&T) -> bool) -> bool {
    values.iter().any(predicate)
}

/// Whether every element satisfies `predicate`.
pub fn all<T>(values: &[T], predicate: impl FnMut(&T) -> bool) -> bool {
    values.iter().all(predicate)
}

/// Return the first element satisfying `predicate`.
pub fn find<T>(values: &[T], mut predicate: impl FnMut(&T) -> bool) -> Option<&T> {
    values.iter().find(|value| predicate(value))
}

/// Pair each element with its index.
pub fn enumerate<T>(values: &[T]) -> impl Iterator<Item = (usize, &T)> {
    values.iter().enumerate()
}

/// Zip two slices until the shorter one ends.
pub fn zip<'a, T, U>(left: &'a [T], right: &'a [U]) -> impl Iterator<Item = (&'a T, &'a U)> {
    left.iter().zip(right.iter())
}

/// Take at most `count` elements.
pub fn take<T>(values: &[T], count: usize) -> impl Iterator<Item = &T> {
    values.iter().take(count)
}

/// Skip the first `count` elements.
pub fn skip<T>(values: &[T], count: usize) -> impl Iterator<Item = &T> {
    values.iter().skip(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_adapters_match_the_compiled_module() {
        assert_eq!(range(0, 5).sum::<i32>(), 10);
        assert_eq!(range_inclusive(1, 4).sum::<i32>(), 10);
        assert_eq!(
            range(0, 10).step_by(3).collect::<Vec<_>>(),
            vec![0, 3, 6, 9]
        );
        assert_eq!(range(0, 5).len(), 5);
        assert!(range(5, 5).is_empty());

        let values = [1, 2, 3, 4];
        assert_eq!(map_values(&values, |value| value * 2).sum::<i32>(), 20);
        assert_eq!(
            filter_values(&values, |value| *value % 2 == 0)
                .copied()
                .sum::<i32>(),
            6
        );
        assert_eq!(fold_i32(&values, 10, |left, right| left + right), 20);
        assert_eq!(sum_i32(&values), 10);
        assert_eq!(count_if(&values, |value| value % 2 == 0), 2);
        assert!(any(&values, |value| *value == 3));
        assert!(all(&values, |value| *value > 0));
        assert_eq!(find(&values, |value| *value == 2), Some(&2));
        assert_eq!(enumerate(&values).count(), 4);
        assert_eq!(zip(&values, &values).count(), 4);
        assert_eq!(take(&values, 2).count(), 2);
        assert_eq!(skip(&values, 2).count(), 2);
    }
}

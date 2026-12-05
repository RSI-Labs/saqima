//! Functional contract tests for core values, collections, iterators and text.

use saqima_std::collections::{
    BTreeMapI32, BTreeSetI32, BitSet, HashSetI32, I32Array, I32Deque, I32Heap, I32Queue, I32Stack,
    I32Vec, LruCacheI32, Queue, RingBufferI32,
};
use saqima_std::core::{
    clamp_i32, error_message, f64_to_i32, i32_to_bool, i32_to_f64, i32_to_i64, i64_to_i32, max_i32,
    min_i32, option_is_none, option_is_some, option_unwrap_or, result_err, result_is_err,
    result_is_ok, result_ok, result_unwrap_or, Error,
};
use saqima_std::iter::{
    all, any, count_if, enumerate, filter_values, find, fold_i32, map_values, range,
    range_inclusive, skip, sum_i32, take, zip,
};
use saqima_std::math::{
    abs_f64, binomial_i32, clamp, complex, div_floor, euler_phi, exp_f64, factorial_i32,
    fibonacci_i32, gcd, gcd_i64, hypot_f64, integer_sqrt_i64, is_power_of_two, is_prime,
    is_prime_i64, lcm, lcm_i64, ln_f64, matrix2, max_f64, min_f64, mod_floor, mod_pow_i32, pow_i32,
    rational, round_f64, sign_i32, sqrt_f64, sqrt_i32, stats_new, trunc_f64, Random,
};
use saqima_std::string::{
    text_char_count, text_codepoint_at, text_concat, text_contains, text_count, text_ends_with,
    text_equals_ci, text_find, text_from_codepoint, text_from_i32, text_is_ascii, text_is_empty,
    text_is_utf8, text_last_find, text_len, text_lower, text_next_char_index, text_pad_end,
    text_pad_start, text_parse_bool, text_parse_f64, text_parse_i32, text_repeat, text_replace,
    text_slice, text_starts_with, text_starts_with_view, text_trim, text_trim_end, text_trim_start,
    text_upper, StringView, Text,
};

#[test]
fn core_options_and_results_cover_some_none_ok_err() {
    let some = Some(42);
    let none: Option<i32> = None;
    assert!(option_is_some(&some));
    assert!(option_is_none(&none));
    assert!(!option_is_some(&none));
    assert_eq!(option_unwrap_or(some, 0), 42);
    assert_eq!(option_unwrap_or(none, 7), 7);

    let good: Result<i32, &str> = Ok(9);
    let bad: Result<i32, &str> = Err("bad");
    assert!(result_is_ok(&good));
    assert!(result_is_err(&bad));
    assert_eq!(result_unwrap_or(good, 0), 9);
    assert_eq!(result_unwrap_or(bad, 7), 7);
    assert_eq!(result_ok::<_, &str>(Ok(3)), Some(3));
    assert_eq!(result_err::<i32, _>(Err(4)), Some(4));
}

#[test]
fn core_numeric_conversions_are_bounded_and_predictable() {
    assert_eq!(min_i32(-4, 9), -4);
    assert_eq!(max_i32(-4, 9), 9);
    assert_eq!(clamp_i32(12, 0, 10), 10);
    assert_eq!(clamp_i32(-2, 0, 10), 0);
    assert_eq!(i32_to_i64(i32::MIN), i64::from(i32::MIN));
    assert_eq!(i64_to_i32(i64::MAX), i32::MAX);
    assert_eq!(i64_to_i32(i64::MIN), i32::MIN);
    assert_eq!(i32_to_f64(19), 19.0);
    assert_eq!(f64_to_i32(f64::INFINITY), i32::MAX);
    assert_eq!(f64_to_i32(f64::NEG_INFINITY), i32::MIN);
    assert_eq!(f64_to_i32(3.9), 3);
    assert!(!i32_to_bool(0));
    assert!(i32_to_bool(-1));
}

#[test]
fn core_error_codes_have_stable_messages() {
    assert_eq!(error_message(1), "invalid argument");
    assert_eq!(error_message(2), "not found");
    assert_eq!(error_message(5), "unsupported");
    assert_eq!(error_message(999), "unknown error");
    assert_eq!(Error::new(3).message(), "permission denied");
}

#[test]
fn i32_vector_and_queue_handle_empty_and_capacity_boundaries() {
    let mut vector = I32Vec::new();
    assert!(vector.is_empty());
    assert_eq!(vector.pop(), None);
    assert_eq!(vector.get(0), None);
    assert!(!vector.set(0, 1));
    for value in 0..64 {
        vector.push(value);
    }
    assert!(vector.capacity() >= 64);
    assert_eq!(vector.len(), 64);
    assert_eq!(vector.get(63), Some(63));
    assert!(vector.set(63, 777));
    assert_eq!(vector.pop(), Some(777));
    vector.clear();
    assert!(vector.is_empty());

    let mut queue = I32Queue::new();
    assert_eq!(queue.pop(), None);
    for value in 0..32 {
        queue.push(value);
    }
    assert_eq!(queue.front(), Some(0));
    for expected in 0..32 {
        assert_eq!(queue.pop(), Some(expected));
    }
    assert_eq!(queue.pop(), None);
}

#[test]
fn bounded_array_stack_deque_and_heap_keep_their_contracts() {
    let mut array = I32Array::with_capacity(2);
    assert!(array.push(10));
    assert!(array.push(20));
    assert!(!array.push(30));
    assert!(array.is_full());
    assert!(array.set(1, 21));
    assert!(!array.set(2, 22));
    assert_eq!(array.pop(), Some(21));
    assert_eq!(array.len(), 1);

    let mut stack = I32Stack::new();
    assert_eq!(stack.peek(), None);
    stack.push(4);
    stack.push(5);
    assert_eq!(stack.peek(), Some(5));
    assert_eq!(stack.pop(), Some(5));
    assert_eq!(stack.pop(), Some(4));
    assert_eq!(stack.pop(), None);

    let mut deque = I32Deque::new();
    deque.push_back(2);
    deque.push_front(1);
    deque.push_back(3);
    assert_eq!(deque.front(), Some(1));
    assert_eq!(deque.back(), Some(3));
    assert_eq!(deque.get(1), Some(2));
    assert_eq!(deque.pop_front(), Some(1));
    assert_eq!(deque.pop_back(), Some(3));
    assert_eq!(deque.pop_back(), Some(2));

    let mut heap = I32Heap::new();
    for value in [3, 9, 1, 7, 5] {
        heap.push(value);
    }
    assert_eq!(heap.peek(), Some(9));
    assert_eq!(heap.pop(), Some(9));
    assert_eq!(heap.pop(), Some(7));
    assert_eq!(heap.len(), 3);
}

#[test]
fn hash_set_rejects_duplicates_and_tracks_removals() {
    let mut set = HashSetI32::new();
    assert!(set.insert(7));
    assert!(!set.insert(7));
    assert!(set.contains(7));
    assert!(set.remove(7));
    assert!(!set.remove(7));
    assert!(!set.contains(7));
    assert!(set.is_empty());
}

#[test]
fn generic_vec_and_queue_preserve_non_copy_values() {
    let mut values: Queue<String> = Queue::new();
    values.push("alpha".to_string());
    values.push("beta".to_string());
    values.push("gamma".to_string());
    assert_eq!(values.len(), 3);
    assert_eq!(values.front().map(String::as_str), Some("alpha"));
    assert_eq!(values.try_pop().as_deref(), Some("alpha"));
    assert_eq!(values.try_pop().as_deref(), Some("beta"));
    assert_eq!(values.try_pop().as_deref(), Some("gamma"));
    assert!(values.try_pop().is_none());

    let mut vector: saqima_std::collections::Vec<String> = saqima_std::collections::Vec::new();
    vector.push("one".into());
    vector.push("two".into());
    vector.get_mut(0).unwrap().push('!');
    assert_eq!(vector.get(0).map(String::as_str), Some("one!"));
    assert_eq!(vector.pop().as_deref(), Some("two"));
    assert_eq!(vector.iter().count(), 1);
}

#[test]
fn queue_compaction_keeps_memory_growth_bounded() {
    let mut queue = Queue::new();
    for value in 0..100 {
        queue.push(value);
    }
    let mut expected = 0;
    while let Some(value) = queue.try_pop() {
        assert_eq!(value, expected);
        expected += 1;
    }
    assert_eq!(expected, 100);
    assert!(queue.backing_len() <= 100);
    assert!(queue.is_empty());

    let mut bounded = Queue::of(1);
    for value in 2..100 {
        bounded.push(value);
        assert_eq!(bounded.try_pop(), Some(value - 1));
    }
    assert!(bounded.backing_len() <= 4, "{}", bounded.backing_len());
}

#[test]
fn ranges_handle_empty_inclusive_and_step_cases() {
    assert_eq!(range(0, 5).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
    assert_eq!(range_inclusive(1, 4).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
    assert!(range(5, 0).is_empty());
    assert!(range_inclusive(0, -1).is_empty());
    assert_eq!(
        range(0, 10).step_by(3).collect::<Vec<_>>(),
        vec![0, 3, 6, 9]
    );
    assert_eq!(
        range(0, 5).step_by(0).collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 4]
    );
}

#[test]
fn iterator_adapters_match_expected_values_and_short_circuit() {
    let values = [1, 2, 3, 4];
    assert_eq!(map_values(&values, |value| value * 2).sum::<i32>(), 20);
    assert_eq!(
        filter_values(&values, |value| *value % 2 == 0)
            .copied()
            .collect::<Vec<_>>(),
        vec![2, 4]
    );
    assert_eq!(fold_i32(&values, 10, |left, right| left + right), 20);
    assert_eq!(sum_i32(&values), 10);
    assert_eq!(count_if(&values, |value| *value > 1), 3);
    assert!(any(&values, |value| *value == 3));
    assert!(!any(&values, |value| *value == 9));
    assert!(all(&values, |value| *value > 0));
    assert!(!all(&values, |value| *value < 4));
    assert_eq!(find(&values, |value| *value == 2), Some(&2));
    assert_eq!(find(&values, |value| *value == 9), None);
    assert_eq!(enumerate(&values).last().map(|(i, _)| i), Some(3));
    assert_eq!(zip(&values, &[9, 8]).count(), 2);
    assert_eq!(take(&values, 2).copied().collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(skip(&values, 2).copied().collect::<Vec<_>>(), vec![3, 4]);
}

#[test]
fn math_integer_functions_cover_zero_negative_and_overflow() {
    assert_eq!(gcd(54, 24), 6);
    assert_eq!(gcd(0, 7), 7);
    assert_eq!(gcd(0, 0), 0);
    assert_eq!(lcm(21, 6), Some(42));
    assert_eq!(lcm(0, 7), Some(0));
    assert_eq!(lcm(u64::MAX, 2), None);
    for prime in [2, 3, 5, 97, 7919] {
        assert!(is_prime(prime), "{prime}");
    }
    for composite in [0, 1, 4, 9, 91, 1001] {
        assert!(!is_prime(composite), "{composite}");
    }
    assert_eq!(pow_i32(2, 10), 1024);
    assert_eq!(factorial_i32(0), 1);
    assert_eq!(factorial_i32(5), 120);
    assert_eq!(fibonacci_i32(0), 0);
    assert_eq!(fibonacci_i32(10), 55);
    assert!(is_power_of_two(1));
    assert!(is_power_of_two(1024));
    assert!(!is_power_of_two(0));
    assert!(!is_power_of_two(6));
    assert_eq!(sqrt_i32(-1), 0);
    assert_eq!(sqrt_i32(144), 12);
    assert_eq!(sign_i32(-9), -1);
    assert_eq!(sign_i32(0), 0);
    assert_eq!(sign_i32(9), 1);
}

#[test]
fn math_floor_and_float_helpers_handle_negative_values() {
    assert_eq!(div_floor(-1, 2), -1);
    assert_eq!(mod_floor(-1, 2), 1);
    assert_eq!(div_floor(7, 2), 3);
    assert_eq!(mod_floor(7, 2), 1);
    assert_eq!(div_floor(7, 0), 0);
    assert_eq!(mod_floor(7, 0), 0);
    assert_eq!(clamp(15, 0, 10), 10);
    assert_eq!(clamp(-3, 0, 10), 0);
    assert!(sqrt_f64(144.0) == 12.0);
    assert!(abs_f64(-3.5) == 3.5);
}

#[test]
fn deterministic_random_and_complex_arithmetic_are_stable() {
    let mut first = Random::new(42);
    let mut second = Random::new(42);
    for _ in 0..20 {
        assert_eq!(first.next_u64(), second.next_u64());
    }
    let mut random = Random::new(7);
    for _ in 0..100 {
        let value = random.next_below(10);
        assert!((0..10).contains(&value));
        let ranged = random.next_range(-3, 4);
        assert!((-3..4).contains(&ranged));
    }
    assert_eq!(random.next_below(0), 0);
    assert_eq!(random.next_range(5, 5), 5);

    let left = complex(1.0, 2.0);
    let right = complex(3.0, -1.0);
    let sum = left.add(&right);
    assert_eq!((sum.re, sum.im), (4.0, 1.0));
    let difference = left.sub(&right);
    assert_eq!((difference.re, difference.im), (-2.0, 3.0));
    let product = left.mul(&right);
    assert_eq!((product.re, product.im), (5.0, 5.0));
    assert!((complex(3.0, 4.0).abs() - 5.0).abs() < f64::EPSILON);
    assert_eq!(left.conjugate().im, -2.0);
}

#[test]
fn string_byte_and_code_point_indices_are_not_conflated() {
    assert_eq!(text_len("héllo"), 6);
    assert_eq!(text_char_count("héllo"), 5);
    assert!(text_is_utf8("héllo"));
    assert_eq!(text_slice("héllo", 0, 1), Some("h"));
    assert_eq!(text_slice("héllo", 1, 3), Some("é"));
    assert_eq!(text_slice("héllo", 0, 2), None);
    assert_eq!(text_slice("abc", 3, 2), None);
    assert_eq!(text_slice("abc", 0, 99), None);
}

#[test]
fn text_search_case_and_formatting_round_trip() {
    assert_eq!(text_concat("hello ", "world"), "hello world");
    assert!(text_contains("saqima", "qim"));
    assert!(text_starts_with("saqima", "saq"));
    assert!(text_ends_with("saqima", "ima"));
    assert_eq!(text_find("saqima", "qim"), Some(2));
    assert_eq!(text_trim(" \t value \n"), "value");
    assert_eq!(text_upper("héllo"), "HÉLLO");
    assert_eq!(text_lower("HÉLLO"), "héllo");
    assert_eq!(text_repeat("ab", 3), "ababab");
    assert_eq!(text_replace("a-b-c", "-", "_"), "a_b_c");
    assert_eq!(text_from_i32(-42), "-42");
    assert_eq!(text_parse_i32("123"), Some(123));
    assert_eq!(text_parse_i32("-123"), Some(-123));
    assert_eq!(text_parse_i32("12x"), None);
    assert_eq!(text_parse_i32(""), None);
    assert!(text_starts_with_view("app", "ap"));
}

#[test]
fn owning_text_and_string_views_expose_safe_ranges() {
    let text = Text::new("Hello");
    assert_eq!(text.len(), 5);
    assert_eq!(text.char_count(), 5);
    assert!(text.is_utf8());
    assert_eq!(text.byte_at(0), Some(b'H'));
    assert_eq!(text.byte_at(99), None);
    assert!(text.contains("ell"));
    assert_eq!(text.slice(1, 4).unwrap().into_string(), "ell");
    assert!(text.slice(0, 2).is_some());
    assert_eq!(text.upper().value, "HELLO");
    assert_eq!(Text::from_i32(42).value, "42");

    let view = StringView::new("abcdef", 1, 4);
    assert_eq!(view.start(), 1);
    assert_eq!(view.end(), 4);
    assert_eq!(view.len(), 3);
    assert_eq!(view.into_string().as_deref(), Some("bcd"));
    let subview = StringView::new("abcdef", 1, 4).subview(0, 2);
    assert_eq!(subview.into_string().as_deref(), Some("bc"));
    let single = StringView::new("abcdef", 1, 4).subview(1, 2);
    assert_eq!(single.into_string().as_deref(), Some("c"));
    assert!(StringView::new("abc", 1, 99).into_string().is_none());
}

#[test]
fn bitset_ring_lru_and_sorted_containers_keep_their_contracts() {
    let mut bits = BitSet::new();
    assert!(bits.insert(3));
    assert!(bits.insert(70));
    assert!(!bits.insert(3));
    assert!(bits.contains(3));
    assert!(bits.contains(70));
    assert!(!bits.contains(4));
    assert_eq!(bits.count(), 2);
    assert_eq!(bits.len(), 71);
    assert!(bits.remove(3));
    assert!(!bits.contains(3));
    assert!(!bits.remove(3));
    assert!(!bits.toggle(70));
    assert!(!bits.contains(70));
    bits.clear();
    assert!(bits.is_empty());

    let mut ring = RingBufferI32::new(3);
    assert!(ring.push(1));
    assert!(ring.push(2));
    assert!(ring.push(3));
    assert!(ring.is_full());
    assert!(!ring.push(4));
    assert_eq!(ring.peek(), 1);
    assert_eq!(ring.pop(), 1);
    assert_eq!(ring.pop(), 2);
    assert!(ring.push(4));
    assert_eq!(ring.pop(), 3);
    assert_eq!(ring.pop(), 4);
    assert!(ring.is_empty());

    let mut lru = LruCacheI32::new(2);
    lru.put(1, 10);
    lru.put(2, 20);
    assert_eq!(lru.get(1), Some(10));
    lru.put(3, 30);
    assert!(lru.contains(1));
    assert!(!lru.contains(2));
    assert_eq!(lru.get(3), Some(30));
    assert_eq!(lru.len(), 2);
    assert_eq!(lru.remove(1), Some(10));
    assert!(!lru.contains(1));

    let mut tree = BTreeMapI32::new();
    assert!(tree.insert(5, 50));
    assert!(tree.insert(1, 10));
    assert!(tree.insert(3, 30));
    assert!(!tree.insert(3, 33));
    assert_eq!(tree.get(3), Some(33));
    assert_eq!(tree.first_key(), Some(1));
    assert_eq!(tree.last_key(), Some(5));
    assert_eq!(tree.key_at(0), Some(1));
    assert_eq!(tree.value_at(2), Some(50));
    assert_eq!(tree.remove(3), Some(33));
    assert_eq!(tree.len(), 2);

    let mut sorted = BTreeSetI32::new();
    assert!(sorted.insert(5));
    assert!(sorted.insert(1));
    assert!(sorted.insert(3));
    assert_eq!(sorted.first(), Some(1));
    assert_eq!(sorted.last(), Some(5));
    assert_eq!(sorted.value_at(1), Some(3));
    assert!(sorted.remove(3));
    assert_eq!(sorted.len(), 2);
}

#[test]
fn extended_text_helpers_parse_pad_search_and_encode_utf8() {
    assert_eq!(text_parse_f64("3.5"), Some(3.5));
    assert_eq!(text_parse_f64("nope"), None);
    assert_eq!(text_parse_bool("TRUE"), Some(true));
    assert_eq!(text_parse_bool("false"), Some(false));
    assert_eq!(text_parse_bool("yes"), None);
    assert!(text_is_empty(""));
    assert!(!text_is_empty("x"));
    assert!(text_is_ascii("hello"));
    assert!(!text_is_ascii("héllo"));
    assert!(text_equals_ci("HeLLo", "hello"));
    assert_eq!(text_last_find("abcabc", "abc"), Some(3));
    assert_eq!(text_last_find("abc", "z"), None);
    assert_eq!(text_count("aaaa", "aa"), 2);
    assert_eq!(text_trim_start("  x "), "x ");
    assert_eq!(text_trim_end("  x "), "  x");
    assert_eq!(text_pad_start("7", 3, "0"), "007");
    assert_eq!(text_pad_end("7", 3, "0"), "700");
    assert_eq!(text_codepoint_at("é", 0), Some(233));
    assert_eq!(text_next_char_index("é", 0), Some(2));
    assert_eq!(text_from_codepoint(233).as_deref(), Some("é"));
    assert_eq!(text_from_codepoint(0x110000), None);
}

#[test]
fn extended_math_helpers_cover_number_theory_stats_rational_and_matrix() {
    assert_eq!(gcd_i64(-24, 18), 6);
    assert_eq!(lcm_i64(4, 6), 12);
    assert_eq!(mod_pow_i32(2, 10, 1000), 24);
    assert_eq!(integer_sqrt_i64(80), 8);
    assert!(is_prime_i64(97));
    assert!(!is_prime_i64(91));
    assert_eq!(euler_phi(36), 12);
    assert_eq!(binomial_i32(5, 2), 10);
    let mut stats = stats_new();
    for value in [1.0, 2.0, 3.0, 4.0] {
        stats.add(value);
    }
    assert_eq!(stats.count(), 4);
    assert_eq!(stats.mean(), 2.5);
    assert_eq!(stats.min(), 1.0);
    assert_eq!(stats.max(), 4.0);
    assert!(stats.variance() > 1.24 && stats.variance() < 1.26);

    let a = rational(1, 2);
    let b = rational(1, 3);
    assert_eq!(a.add(&b), rational(5, 6));
    assert_eq!(a.mul(&b), rational(1, 6));
    assert!(rational(2, 1).is_integer());

    let m = matrix2(1.0, 2.0, 3.0, 4.0);
    let inv = m.inverse().unwrap();
    let id = m.mul(&inv);
    assert!((id.a - 1.0).abs() < 1e-9);
    assert!((id.d - 1.0).abs() < 1e-9);

    assert_eq!(min_f64(1.0, 2.0), 1.0);
    assert_eq!(max_f64(1.0, 2.0), 2.0);
    assert_eq!(round_f64(2.6), 3.0);
    assert_eq!(trunc_f64(-2.6), -2.0);
    assert!(exp_f64(1.0) > 2.71);
    assert!(ln_f64(std::f64::consts::E) > 0.99);
    assert!((hypot_f64(3.0, 4.0) - 5.0).abs() < 1e-9);
}

//! Real `std.math` module (replaces the former facade-only surface).

/// Greatest common divisor for unsigned integers.
pub fn gcd(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

/// Least common multiple, or `None` on overflow.
pub fn lcm(left: u64, right: u64) -> Option<u64> {
    if left == 0 || right == 0 {
        return Some(0);
    }
    let divisor = gcd(left, right);
    left.checked_div(divisor)?.checked_mul(right)
}

pub fn is_prime(value: u64) -> bool {
    if value < 2 {
        return false;
    }
    if value.is_multiple_of(2) {
        return value == 2;
    }
    let mut divisor = 3u64;
    while divisor.saturating_mul(divisor) <= value {
        if value.is_multiple_of(divisor) {
            return false;
        }
        divisor += 2;
    }
    true
}

pub fn clamp<T: PartialOrd>(value: T, low: T, high: T) -> T {
    if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcd_lcm_primes_and_clamp_are_real() {
        assert_eq!(gcd(54, 24), 6);
        assert_eq!(gcd(0, 7), 7);
        assert_eq!(lcm(21, 6), Some(42));
        assert!(lcm(u64::MAX, 2).is_none());
        assert!(is_prime(2));
        assert!(is_prime(97));
        assert!(!is_prime(1));
        assert!(!is_prime(91));
        assert_eq!(clamp(15, 0, 10), 10);
        assert_eq!(clamp(-3, 0, 10), 0);
        assert_eq!(clamp(5, 0, 10), 5);
    }
}

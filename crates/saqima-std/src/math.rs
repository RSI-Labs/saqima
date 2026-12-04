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

pub fn pow_i32(base: i32, exponent: u32) -> i32 {
    base.wrapping_pow(exponent)
}

pub fn sign_i32(value: i32) -> i32 {
    value.signum()
}

pub fn sqrt_i32(value: i32) -> i32 {
    if value <= 0 {
        0
    } else {
        (value as f64).sqrt() as i32
    }
}

pub fn factorial_i32(value: i32) -> i32 {
    (1..=value.max(1)).fold(1, i32::wrapping_mul)
}

pub fn fibonacci_i32(index: i32) -> i32 {
    let mut previous = 0i32;
    let mut current = 1i32;
    for _ in 0..index.max(0) {
        let next = previous.wrapping_add(current);
        previous = current;
        current = next;
    }
    previous
}

pub fn is_power_of_two(value: i32) -> bool {
    value > 0 && (value & (value - 1)) == 0
}

pub fn div_floor(value: i32, divisor: i32) -> i32 {
    if divisor == 0 {
        0
    } else {
        value.div_euclid(divisor)
    }
}

pub fn mod_floor(value: i32, divisor: i32) -> i32 {
    if divisor == 0 {
        0
    } else {
        value.rem_euclid(divisor)
    }
}

pub fn sqrt_f64(value: f64) -> f64 {
    value.sqrt()
}

pub fn sin_f64(value: f64) -> f64 {
    value.sin()
}

pub fn cos_f64(value: f64) -> f64 {
    value.cos()
}

pub fn tan_f64(value: f64) -> f64 {
    value.tan()
}

pub fn floor_f64(value: f64) -> f64 {
    value.floor()
}

pub fn ceil_f64(value: f64) -> f64 {
    value.ceil()
}

pub fn abs_f64(value: f64) -> f64 {
    value.abs()
}

pub fn pow_f64(base: f64, exponent: f64) -> f64 {
    base.powf(exponent)
}

/// A deterministic 64-bit linear congruential generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Random {
    state: u64,
}

impl Random {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.state
    }

    pub fn next_i32(&mut self) -> i32 {
        ((self.next_u64() >> 33) as i32) & 0x7FFF_FFFF
    }

    pub fn next_below(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            0
        } else {
            self.next_i32() % bound
        }
    }

    pub fn next_range(&mut self, low: i32, high: i32) -> i32 {
        if high <= low {
            low
        } else {
            low + self.next_below(high - low)
        }
    }

    pub fn next_bool(&mut self) -> bool {
        self.next_u64() & 1 == 0
    }

    pub fn reseed(&mut self, seed: u64) {
        self.state = if seed == 0 { 1 } else { seed };
    }
}

/// A complex number with `f64` components.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

pub fn complex(re: f64, im: f64) -> Complex {
    Complex { re, im }
}

impl Complex {
    pub fn add(&self, other: &Complex) -> Complex {
        Complex {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }

    pub fn sub(&self, other: &Complex) -> Complex {
        Complex {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }

    pub fn mul(&self, other: &Complex) -> Complex {
        Complex {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }

    pub fn scale(&self, factor: f64) -> Complex {
        Complex {
            re: self.re * factor,
            im: self.im * factor,
        }
    }

    pub fn abs(&self) -> f64 {
        self.re.hypot(self.im)
    }

    pub fn conjugate(&self) -> Complex {
        Complex {
            re: self.re,
            im: -self.im,
        }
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

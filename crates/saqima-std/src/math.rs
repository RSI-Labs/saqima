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

pub fn exp_f64(value: f64) -> f64 {
    value.exp()
}
pub fn ln_f64(value: f64) -> f64 {
    value.ln()
}
pub fn log10_f64(value: f64) -> f64 {
    value.log10()
}
pub fn asin_f64(value: f64) -> f64 {
    value.asin()
}
pub fn acos_f64(value: f64) -> f64 {
    value.acos()
}
pub fn atan_f64(value: f64) -> f64 {
    value.atan()
}
pub fn atan2_f64(y: f64, x: f64) -> f64 {
    y.atan2(x)
}
pub fn hypot_f64(x: f64, y: f64) -> f64 {
    x.hypot(y)
}
pub fn round_f64(value: f64) -> f64 {
    value.round()
}
pub fn trunc_f64(value: f64) -> f64 {
    value.trunc()
}
pub fn min_f64(left: f64, right: f64) -> f64 {
    left.min(right)
}
pub fn max_f64(left: f64, right: f64) -> f64 {
    left.max(right)
}

pub fn gcd_i64(mut left: i64, mut right: i64) -> i64 {
    left = left.abs();
    right = right.abs();
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

pub fn lcm_i64(left: i64, right: i64) -> i64 {
    if left == 0 || right == 0 {
        return 0;
    }
    let divisor = gcd_i64(left, right);
    let product = (left / divisor) * right;
    product.abs()
}

pub fn mod_pow_i32(base: i32, exponent: i32, modulus: i32) -> i32 {
    if modulus <= 0 {
        return 0;
    }
    let mut result: i64 = 1 % (modulus as i64);
    let mut factor = ((base % modulus) as i64 + modulus as i64) % (modulus as i64);
    let mut power = exponent;
    let modulus_i64 = modulus as i64;
    while power > 0 {
        if power % 2 == 1 {
            result = (result * factor) % modulus_i64;
        }
        factor = (factor * factor) % modulus_i64;
        power /= 2;
    }
    result as i32
}

pub fn integer_sqrt_i64(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    let mut low: i64 = 0;
    let mut high: i64 = value.min(3_037_000_499);
    while low <= high {
        let middle = low + (high - low) / 2;
        let square = middle * middle;
        if square == value {
            return middle;
        }
        if square < value {
            low = middle + 1;
        } else {
            high = middle - 1;
        }
    }
    high
}

pub fn is_prime_i64(value: i64) -> bool {
    if value < 2 {
        return false;
    }
    if value == 2 || value == 3 {
        return true;
    }
    if value % 2 == 0 {
        return false;
    }
    let mut divisor: i64 = 3;
    while divisor * divisor <= value {
        if value % divisor == 0 {
            return false;
        }
        divisor += 2;
    }
    true
}

pub fn euler_phi(mut value: i32) -> i32 {
    if value <= 0 {
        return 0;
    }
    let mut result = value;
    let mut factor = 2;
    while factor * factor <= value {
        if value % factor == 0 {
            while value % factor == 0 {
                value /= factor;
            }
            result -= result / factor;
        }
        factor += 1;
    }
    if value > 1 {
        result -= result / value;
    }
    result
}

pub fn binomial_i32(n: i32, k: i32) -> i32 {
    if n < 0 || k < 0 || k > n {
        return 0;
    }
    let smaller = k.min(n - k);
    let mut result: i64 = 1;
    for index in 1..=smaller {
        result = result * ((n - smaller + index) as i64) / (index as i64);
    }
    result as i32
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    count: i32,
    sum: f64,
    sum_squares: f64,
    minimum: f64,
    maximum: f64,
}

pub fn stats_new() -> Stats {
    Stats::default()
}

impl Stats {
    pub fn add(&mut self, value: f64) {
        if self.count == 0 {
            self.minimum = value;
            self.maximum = value;
        } else {
            if value < self.minimum {
                self.minimum = value;
            }
            if value > self.maximum {
                self.maximum = value;
            }
        }
        self.count += 1;
        self.sum += value;
        self.sum_squares += value * value;
    }
    pub fn count(&self) -> i32 {
        self.count
    }
    pub fn sum(&self) -> f64 {
        self.sum
    }
    pub fn mean(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum / self.count as f64
        }
    }
    pub fn variance(&self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let mean = self.mean();
        let spread = self.sum_squares / (self.count as f64) - mean * mean;
        if spread < 0.0 {
            0.0
        } else {
            spread
        }
    }
    pub fn stddev(&self) -> f64 {
        self.variance().sqrt()
    }
    pub fn min(&self) -> f64 {
        self.minimum
    }
    pub fn max(&self) -> f64 {
        self.maximum
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rational {
    pub numerator: i64,
    pub denominator: i64,
}

pub fn rational(mut numerator: i64, mut denominator: i64) -> Rational {
    if denominator == 0 {
        return Rational {
            numerator,
            denominator: 1,
        };
    }
    if denominator < 0 {
        numerator = -numerator;
        denominator = -denominator;
    }
    let divisor = gcd_i64(numerator, denominator);
    Rational {
        numerator: numerator / divisor,
        denominator: denominator / divisor,
    }
}

impl Rational {
    pub fn add(&self, other: &Rational) -> Rational {
        rational(
            self.numerator * other.denominator + other.numerator * self.denominator,
            self.denominator * other.denominator,
        )
    }
    pub fn sub(&self, other: &Rational) -> Rational {
        rational(
            self.numerator * other.denominator - other.numerator * self.denominator,
            self.denominator * other.denominator,
        )
    }
    pub fn mul(&self, other: &Rational) -> Rational {
        rational(
            self.numerator * other.numerator,
            self.denominator * other.denominator,
        )
    }
    pub fn div(&self, other: &Rational) -> Rational {
        rational(
            self.numerator * other.denominator,
            self.denominator * other.numerator,
        )
    }
    pub fn to_f64(&self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
    pub fn is_integer(&self) -> bool {
        self.denominator == 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix2 {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
}

pub fn matrix2(a: f64, b: f64, c: f64, d: f64) -> Matrix2 {
    Matrix2 { a, b, c, d }
}

impl Matrix2 {
    pub fn add(&self, other: &Matrix2) -> Matrix2 {
        Matrix2 {
            a: self.a + other.a,
            b: self.b + other.b,
            c: self.c + other.c,
            d: self.d + other.d,
        }
    }
    pub fn mul(&self, other: &Matrix2) -> Matrix2 {
        Matrix2 {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
        }
    }
    pub fn determinant(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }
    pub fn transpose(&self) -> Matrix2 {
        Matrix2 {
            a: self.a,
            b: self.c,
            c: self.b,
            d: self.d,
        }
    }
    pub fn inverse(&self) -> Option<Matrix2> {
        let det = self.determinant();
        if det == 0.0 {
            return None;
        }
        Some(Matrix2 {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
        })
    }
}

pub fn random_new(seed: u64) -> Random {
    Random::new(seed)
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

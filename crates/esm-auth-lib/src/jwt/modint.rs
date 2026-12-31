//! Arithmetic modulo the odd primes of the NIST curves, in Montgomery form.
//!
//! It only handles public values (public keys and signatures), so it needn't run in constant time.

/// Enough for the 521 bits of P-521.
const LIMBS: usize = 9;

pub(super) type Limbs = [u64; LIMBS];

pub(super) const ZERO: Limbs = [0; LIMBS];
pub(super) const ONE: Limbs = [1, 0, 0, 0, 0, 0, 0, 0, 0];

/// The big-endian number `bytes`; `None` if it doesn't fit.
pub(super) fn from_be_bytes(bytes: &[u8]) -> Option<Limbs> {
    let mut out = ZERO;
    for (i, &b) in bytes.iter().rev().enumerate() {
        if b == 0 {
            continue;
        }
        *out.get_mut(i / 8)? |= u64::from(b) << (8 * (i % 8));
    }
    Some(out)
}

pub(super) fn from_hex(hex: &str) -> Limbs {
    let mut out = ZERO;
    for (i, c) in hex.chars().rev().enumerate() {
        out[i / 16] |= u64::from(c.to_digit(16).unwrap_or(0)) << (4 * (i % 16));
    }
    out
}

pub(super) fn less(a: &Limbs, b: &Limbs) -> bool {
    a.iter().rev().lt(b.iter().rev())
}

pub(super) fn bit(a: &Limbs, i: usize) -> bool {
    a[i / 64] >> (i % 64) & 1 == 1
}

/// Returns `a + b` and the carry.
fn add(a: &Limbs, b: &Limbs) -> (Limbs, bool) {
    let mut out = ZERO;
    let mut carry = false;
    for i in 0..LIMBS {
        let (s, c1) = a[i].overflowing_add(b[i]);
        let (s, c2) = s.overflowing_add(u64::from(carry));
        out[i] = s;
        carry = c1 | c2;
    }
    (out, carry)
}

/// Returns `a - b` and the borrow.
pub(super) fn sub(a: &Limbs, b: &Limbs) -> (Limbs, bool) {
    let mut out = ZERO;
    let mut borrow = false;
    for i in 0..LIMBS {
        let (d, b1) = a[i].overflowing_sub(b[i]);
        let (d, b2) = d.overflowing_sub(u64::from(borrow));
        out[i] = d;
        borrow = b1 | b2;
    }
    (out, borrow)
}

/// The field of integers modulo an odd prime below `2^576`. Its elements are in Montgomery form.
pub(super) struct Field {
    pub modulus: Limbs,
    /// `-modulus^-1 mod 2^64`
    inverse: u64,
    /// `2^1152 mod modulus`
    r_squared: Limbs,
    pub one: Limbs,
}

impl Field {
    pub fn new(modulus: Limbs) -> Self {
        // Every round of Newton's iteration doubles the number of correct bits.
        let mut inverse = 1u64;
        for _ in 0..6 {
            inverse = inverse.wrapping_mul(2u64.wrapping_sub(modulus[0].wrapping_mul(inverse)));
        }
        let mut field = Field { modulus, inverse: inverse.wrapping_neg(), r_squared: ZERO, one: ZERO };
        let mut r = ONE;
        for _ in 0..2 * 64 * LIMBS {
            r = field.add(&r, &r);
        }
        field.r_squared = r;
        field.one = field.encode(&ONE);
        field
    }

    pub fn add(&self, a: &Limbs, b: &Limbs) -> Limbs {
        let (sum, carry) = add(a, b);
        let (reduced, borrow) = sub(&sum, &self.modulus);
        if carry || !borrow { reduced } else { sum }
    }

    pub fn sub(&self, a: &Limbs, b: &Limbs) -> Limbs {
        let (diff, borrow) = sub(a, b);
        if borrow { add(&diff, &self.modulus).0 } else { diff }
    }

    /// `a * b / 2^576`
    pub fn mul(&self, a: &Limbs, b: &Limbs) -> Limbs {
        let mut t = [0u64; LIMBS + 2];
        for &ai in a {
            let mut carry = 0u128;
            for j in 0..LIMBS {
                let v = u128::from(ai) * u128::from(b[j]) + u128::from(t[j]) + carry;
                t[j] = v as u64;
                carry = v >> 64;
            }
            let v = u128::from(t[LIMBS]) + carry;
            t[LIMBS] = v as u64;
            t[LIMBS + 1] = (v >> 64) as u64;

            let m = t[0].wrapping_mul(self.inverse);
            let mut carry = (u128::from(m) * u128::from(self.modulus[0]) + u128::from(t[0])) >> 64;
            for j in 1..LIMBS {
                let v = u128::from(m) * u128::from(self.modulus[j]) + u128::from(t[j]) + carry;
                t[j - 1] = v as u64;
                carry = v >> 64;
            }
            let v = u128::from(t[LIMBS]) + carry;
            t[LIMBS - 1] = v as u64;
            t[LIMBS] = t[LIMBS + 1] + (v >> 64) as u64;
        }
        let mut out = ZERO;
        out.copy_from_slice(&t[..LIMBS]);
        let (reduced, borrow) = sub(&out, &self.modulus);
        if t[LIMBS] != 0 || !borrow { reduced } else { out }
    }

    pub fn square(&self, a: &Limbs) -> Limbs {
        self.mul(a, a)
    }

    /// Converts a number below the modulus to Montgomery form.
    pub fn encode(&self, a: &Limbs) -> Limbs {
        self.mul(a, &self.r_squared)
    }

    pub fn decode(&self, a: &Limbs) -> Limbs {
        self.mul(a, &ONE)
    }

    /// `a^-1`, as the modulus is a prime; 0 for 0.
    pub fn invert(&self, a: &Limbs) -> Limbs {
        let (exponent, _) = sub(&self.modulus, &[2, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut out = self.one;
        for i in (0..64 * LIMBS).rev() {
            out = self.square(&out);
            if bit(&exponent, i) {
                out = self.mul(&out, a);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_laws() {
        let p = from_hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let field = Field::new(p);
        let values = [
            "0",
            "1",
            "2",
            "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
            "ffffffff00000001000000000000000000000000fffffffffffffffffffffffe",
        ];
        for a in values.map(from_hex) {
            let m = field.encode(&a);
            assert_eq!(field.decode(&m), a);
            assert_eq!(field.sub(&field.add(&m, &m), &m), m);
            if a != ZERO {
                assert_eq!(field.mul(&m, &field.invert(&m)), field.one);
            }
            assert_eq!(field.add(&m, &field.sub(&ZERO, &m)), ZERO);
        }
        assert_eq!(from_be_bytes(&[0; 100]), Some(ZERO));
        assert_eq!(from_be_bytes(&[1; 100]), None);
        assert_eq!(from_be_bytes(&[1, 0]), Some([256, 0, 0, 0, 0, 0, 0, 0, 0]));
    }
}

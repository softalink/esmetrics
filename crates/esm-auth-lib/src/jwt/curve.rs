//! The NIST curves: checking public keys, and verification of P-521 signatures, which `ring` lacks.
use std::sync::LazyLock;

use super::modint::{Field, Limbs, ZERO, bit, from_be_bytes, from_hex, less, sub};

/// A curve `y^2 = x^3 - 3x + b`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// Known only for its error message.
    P224,
    P256,
    P384,
    P521,
}

struct Params {
    /// The field of the coordinates.
    p: Field,
    b: Limbs,
}

static P256: LazyLock<Params> = LazyLock::new(|| {
    Params::new(
        "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
        "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    )
});
static P384: LazyLock<Params> = LazyLock::new(|| {
    Params::new(
        "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
        "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    )
});
static P521: LazyLock<Params> = LazyLock::new(|| {
    Params::new(
        "1ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "51953eb9618e1c9a1f929a21a0b68540eea2da725b99b315f3b8b489918ef109e156193951ec7e937b1652c0bd3bb1bf073573df883d2c34f1ef451fd46b503f00",
    )
});

/// The order of the group of P-521.
static P521_ORDER: LazyLock<Field> = LazyLock::new(|| {
    Field::new(from_hex(
        "1fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffa51868783bf2f966b7fcc0148f709a5d03bb5c9b8899c47aebb6fb71e91386409",
    ))
});
const P521_GX: &str = "c6858e06b70404e9cd9e3ecb662395b4429c648139053fb521f828af606b4d3dbaa14b5e77efe75928fe1dc127a2ffa8de3348b3c1856a429bf97e7e31c2e5bd66";
const P521_GY: &str = "11839296a789a3bc0045c8a5fb42c7d1bd998f54449579b446817afbd17273e662c97ee72995ef42640c550b9013fad0761353c7086a272c24088be94769fd16650";

/// A point in Jacobian coordinates: `(x/z^2, y/z^3)`, or infinity if `z` is 0.
#[derive(Clone, Copy)]
struct Point {
    x: Limbs,
    y: Limbs,
    z: Limbs,
}

const INFINITY: Point = Point { x: ZERO, y: ZERO, z: ZERO };

impl Params {
    fn new(p: &str, b: &str) -> Self {
        let p = Field::new(from_hex(p));
        let b = p.encode(&from_hex(b));
        Params { p, b }
    }

    fn contains(&self, x: &Limbs, y: &Limbs) -> bool {
        let f = &self.p;
        if !less(x, &f.modulus) || !less(y, &f.modulus) {
            return false;
        }
        let (x, y) = (f.encode(x), f.encode(y));
        let x3 = f.mul(&f.square(&x), &x);
        let three_x = f.add(&f.add(&x, &x), &x);
        f.square(&y) == f.add(&f.sub(&x3, &three_x), &self.b)
    }

    fn affine(&self, x: &Limbs, y: &Limbs) -> Point {
        Point { x: self.p.encode(x), y: self.p.encode(y), z: self.p.one }
    }

    /// The formulas `dbl-2001-b` for curves with `a = -3`.
    fn double(&self, a: &Point) -> Point {
        let f = &self.p;
        let delta = f.square(&a.z);
        let gamma = f.square(&a.y);
        let beta = f.mul(&a.x, &gamma);
        let t = f.mul(&f.sub(&a.x, &delta), &f.add(&a.x, &delta));
        let alpha = f.add(&f.add(&t, &t), &t);
        let beta2 = f.add(&beta, &beta);
        let beta4 = f.add(&beta2, &beta2);
        let x = f.sub(&f.square(&alpha), &f.add(&beta4, &beta4));
        let z = f.sub(&f.sub(&f.square(&f.add(&a.y, &a.z)), &gamma), &delta);
        let gamma2 = f.square(&f.add(&gamma, &gamma));
        let y = f.sub(&f.mul(&alpha, &f.sub(&beta4, &x)), &f.add(&gamma2, &gamma2));
        Point { x, y, z }
    }

    fn add(&self, a: &Point, b: &Point) -> Point {
        if a.z == ZERO {
            return *b;
        }
        if b.z == ZERO {
            return *a;
        }
        let f = &self.p;
        let (az2, bz2) = (f.square(&a.z), f.square(&b.z));
        let (u1, u2) = (f.mul(&a.x, &bz2), f.mul(&b.x, &az2));
        let s1 = f.mul(&a.y, &f.mul(&b.z, &bz2));
        let s2 = f.mul(&b.y, &f.mul(&a.z, &az2));
        let (h, r) = (f.sub(&u2, &u1), f.sub(&s2, &s1));
        if h == ZERO {
            return if r == ZERO { self.double(a) } else { INFINITY };
        }
        let h2 = f.square(&h);
        let h3 = f.mul(&h2, &h);
        let v = f.mul(&u1, &h2);
        let x = f.sub(&f.sub(&f.square(&r), &h3), &f.add(&v, &v));
        let y = f.sub(&f.mul(&r, &f.sub(&v, &x)), &f.mul(&s1, &h3));
        let z = f.mul(&h, &f.mul(&a.z, &b.z));
        Point { x, y, z }
    }
}

impl Curve {
    /// The length of a coordinate in bytes.
    pub fn coordinate_len(self) -> usize {
        match self {
            Curve::P224 => 28,
            Curve::P256 => 32,
            Curve::P384 => 48,
            Curve::P521 => 66,
        }
    }

    /// Whether the point with the big-endian coordinates `x` and `y` is on the curve.
    pub fn contains(self, x: &[u8], y: &[u8]) -> bool {
        let params = match self {
            Curve::P224 => return false,
            Curve::P256 => &P256,
            Curve::P384 => &P384,
            Curve::P521 => &P521,
        };
        let (Some(x), Some(y)) = (from_be_bytes(x), from_be_bytes(y)) else { return false };
        params.contains(&x, &y)
    }
}

/// Verifies the P-521 signature `(r, s)` of a SHA-512 `digest`, as in section 6.4.2 of FIPS 186-5.
/// The point `(x, y)` must be on the curve.
pub fn verify_p521(x: &[u8], y: &[u8], digest: &[u8; 64], r: &[u8], s: &[u8]) -> bool {
    let numbers = (from_be_bytes(x), from_be_bytes(y), from_be_bytes(digest), from_be_bytes(r), from_be_bytes(s));
    // The digest is shorter than the order, so it is neither truncated nor reduced.
    let (Some(x), Some(y), Some(e), Some(r), Some(s)) = numbers else { return false };
    let curve = &*P521;
    let order = &*P521_ORDER;
    let in_range = |v: &Limbs| *v != ZERO && less(v, &order.modulus);
    if !in_range(&r) || !in_range(&s) || !curve.contains(&x, &y) {
        return false;
    }
    // `w` is in Montgomery form, and multiplying it with a plain number gives a plain one.
    let w = order.invert(&order.encode(&s));
    let (u1, u2) = (order.mul(&e, &w), order.mul(&r, &w));

    let g = curve.affine(&from_hex(P521_GX), &from_hex(P521_GY));
    let q = curve.affine(&x, &y);
    let sum = curve.add(&g, &q);
    let mut point = INFINITY;
    for i in (0..521).rev() {
        point = curve.double(&point);
        match (bit(&u1, i), bit(&u2, i)) {
            (true, true) => point = curve.add(&point, &sum),
            (true, false) => point = curve.add(&point, &g),
            (false, true) => point = curve.add(&point, &q),
            (false, false) => {}
        }
    }
    if point.z == ZERO {
        return false;
    }
    let z_inverse = curve.p.invert(&point.z);
    let v = curve.p.decode(&curve.p.mul(&point.x, &curve.p.square(&z_inverse)));
    // The coordinate is below twice the order.
    let v = if less(&v, &order.modulus) { v } else { sub(&v, &order.modulus).0 };
    v == r
}

#[cfg(test)]
mod tests {
    use sha2::Digest;

    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    /// The vectors were made with Go's `crypto/ecdsa`: `x y message r s result`. They include keys
    /// whose points are the generator, its double and their negatives.
    #[test]
    fn agrees_with_go() {
        for line in include_str!("testdata/p521_go_vectors.txt").lines() {
            let f: Vec<_> = line.split(' ').collect();
            let (x, y, digest) = (bytes(f[0]), bytes(f[1]), sha2::Sha512::digest(f[2]).into());
            assert_eq!(verify_p521(&x, &y, &digest, &bytes(f[3]), &bytes(f[4])).to_string(), f[5], "{line}");
        }
    }

    #[test]
    fn rejects_points_off_the_curve() {
        for curve in [Curve::P224, Curve::P256, Curve::P384, Curve::P521] {
            assert!(!curve.contains(&[], &[]));
            assert!(!curve.contains(&[255; 66], &[255; 66]));
            assert!(!curve.contains(&[255; 200], &[1]));
        }
    }
}

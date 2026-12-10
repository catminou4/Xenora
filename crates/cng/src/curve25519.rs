// SPDX-License-Identifier: GPL-3.0-or-later
//! RFC 7748 X25519 Montgomery ladder. Variable-time integer arithmetic.
use crate::{
    Error, Result,
    bigint::{BigNat, Modulus},
};

/// Decode the scalar and u-coordinate, including RFC 7748 noncanonical inputs.
pub fn x25519(private: &[u8], public: &[u8]) -> Result<Vec<u8>> {
    let mut scalar: [u8; 32] = private.try_into().map_err(|_| Error::InvalidKey)?;
    let mut u: [u8; 32] = public.try_into().map_err(|_| Error::InvalidKey)?;
    scalar[0] &= 248;
    scalar[31] &= 127;
    scalar[31] |= 64;
    u[31] &= 127;
    u.reverse();
    let mut prime = [0xff; 32];
    prime[0] = 0x7f;
    prime[31] = 0xed;
    let field = Modulus::new(BigNat::from_be(&prime));
    let x1 = BigNat::from_be(&u).rem(field.modulus());
    let one = BigNat::from_u64(1);
    let zero = BigNat::from_u64(0);
    let (mut x2, mut z2, mut x3, mut z3) = (one.clone(), zero, x1.clone(), one);
    let a24 = BigNat::from_u64(121665);
    let mut swap = false;
    for t in (0..255).rev() {
        let bit = scalar[t / 8] >> (t % 8) & 1 != 0;
        if swap ^ bit {
            std::mem::swap(&mut x2, &mut x3);
            std::mem::swap(&mut z2, &mut z3);
        }
        swap = bit;
        let a = field.add(&x2, &z2);
        let aa = field.mul(&a, &a);
        let b = field.sub(&x2, &z2);
        let bb = field.mul(&b, &b);
        let e = field.sub(&aa, &bb);
        let c = field.add(&x3, &z3);
        let d = field.sub(&x3, &z3);
        let da = field.mul(&d, &a);
        let cb = field.mul(&c, &b);
        let sum = field.add(&da, &cb);
        let difference = field.sub(&da, &cb);
        x3 = field.mul(&sum, &sum);
        z3 = field.mul(&x1, &field.mul(&difference, &difference));
        x2 = field.mul(&aa, &bb);
        z2 = field.mul(&e, &field.add(&aa, &field.mul(&a24, &e)));
    }
    if swap {
        std::mem::swap(&mut x2, &mut x3);
        std::mem::swap(&mut z2, &mut z3);
    }
    if z2.is_zero() {
        return Err(Error::InvalidKey);
    }
    let result = field.mul(&x2, &field.inv(&z2));
    if result.is_zero() {
        return Err(Error::InvalidKey);
    }
    let mut bytes = result.to_be_padded(32).ok_or(Error::InvalidKey)?;
    bytes.reverse();
    Ok(bytes)
}

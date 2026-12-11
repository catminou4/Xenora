//! Unsigned arithmetic for the bounded public-key research profiles.
use std::cmp::Ordering;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BigNat(Vec<u32>);

impl Ord for BigNat {
    fn cmp(&self, rhs: &Self) -> Ordering {
        self.0
            .len()
            .cmp(&rhs.0.len())
            .then_with(|| self.0.iter().rev().cmp(rhs.0.iter().rev()))
    }
}
impl PartialOrd for BigNat {
    fn partial_cmp(&self, rhs: &Self) -> Option<Ordering> {
        Some(self.cmp(rhs))
    }
}

impl BigNat {
    fn new(mut words: Vec<u32>) -> Self {
        while words.last() == Some(&0) {
            words.pop();
        }
        Self(words)
    }
    pub fn from_u64(value: u64) -> Self {
        Self::new(vec![value as u32, (value >> 32) as u32])
    }
    pub fn from_be(bytes: &[u8]) -> Self {
        Self::new(
            bytes
                .rchunks(4)
                .map(|chunk| chunk.iter().fold(0u32, |w, b| (w << 8) | u32::from(*b)))
                .collect(),
        )
    }
    pub fn to_be(&self) -> Vec<u8> {
        let mut result: Vec<u8> = self.0.iter().rev().flat_map(|w| w.to_be_bytes()).collect();
        result.drain(..result.iter().take_while(|b| **b == 0).count());
        result
    }
    pub fn to_be_padded(&self, len: usize) -> Option<Vec<u8>> {
        let bytes = self.to_be();
        let mut output = vec![0; len.checked_sub(bytes.len())?];
        output.extend(bytes);
        Some(output)
    }
    pub fn bits(&self) -> usize {
        self.0.last().map_or(0, |w| {
            32 * (self.0.len() - 1) + 32 - w.leading_zeros() as usize
        })
    }
    pub fn bit(&self, index: usize) -> bool {
        self.0
            .get(index / 32)
            .is_some_and(|w| w & (1 << (index % 32)) != 0)
    }
    pub fn is_zero(&self) -> bool {
        self.0.is_empty()
    }
    fn word(&self, i: usize) -> u32 {
        self.0.get(i).copied().unwrap_or(0)
    }
    pub fn add(&self, rhs: &Self) -> Self {
        let mut result = Vec::new();
        let mut carry = 0u64;
        for i in 0..self.0.len().max(rhs.0.len()) {
            let v = u64::from(self.word(i)) + u64::from(rhs.word(i)) + carry;
            result.push(v as u32);
            carry = v >> 32;
        }
        result.push(carry as u32);
        Self::new(result)
    }
    pub fn sub(&self, rhs: &Self) -> Self {
        assert!(self >= rhs);
        let mut result = Vec::new();
        let mut borrow = 0i64;
        for i in 0..self.0.len() {
            let v = i64::from(self.word(i)) - i64::from(rhs.word(i)) - borrow;
            result.push(v as u32);
            borrow = i64::from(v < 0);
        }
        Self::new(result)
    }
    pub fn mul(&self, rhs: &Self) -> Self {
        let mut result = vec![0u32; self.0.len() + rhs.0.len()];
        for (i, &a) in self.0.iter().enumerate() {
            let mut carry = 0;
            for (j, &b) in rhs.0.iter().enumerate() {
                let v = u64::from(a) * u64::from(b) + u64::from(result[i + j]) + carry;
                result[i + j] = v as u32;
                carry = v >> 32;
            }
            result[i + rhs.0.len()] = carry as u32;
        }
        Self::new(result)
    }
    pub fn div_rem(&self, rhs: &Self) -> (Self, Self) {
        assert!(!rhs.is_zero());
        let mut rem = Self::default();
        let mut quotient = vec![0; self.bits().div_ceil(32)];
        for i in (0..self.bits()).rev() {
            rem = rem.add(&rem);
            if self.bit(i) {
                rem = rem.add(&Self::from_u64(1));
            }
            if &rem >= rhs {
                rem = rem.sub(rhs);
                quotient[i / 32] |= 1 << (i % 32);
            }
        }
        (Self::new(quotient), rem)
    }
    pub fn rem(&self, rhs: &Self) -> Self {
        self.div_rem(rhs).1
    }
    pub fn rem_word(&self, rhs: u32) -> u32 {
        self.0
            .iter()
            .rev()
            .fold(0u64, |r, &w| ((r << 32) | u64::from(w)) % u64::from(rhs)) as u32
    }
}

/// Montgomery arithmetic over odd moduli. Values crossing the public API are ordinary integers.
pub struct Modulus {
    n: BigNat,
    inverse: u32,
    r2: BigNat,
}
impl Modulus {
    pub fn new(n: BigNat) -> Self {
        assert!(n.bit(0) && n.bits() > 1);
        let mut inverse = 1u32;
        for _ in 0..5 {
            inverse = inverse.wrapping_mul(2u32.wrapping_sub(n.word(0).wrapping_mul(inverse)));
        }
        let inverse = inverse.wrapping_neg();
        let mut words = vec![0; n.0.len() * 2 + 1];
        *words.last_mut().unwrap() = 1;
        let r2 = BigNat::new(words).rem(&n);
        Self { n, inverse, r2 }
    }
    pub fn modulus(&self) -> &BigNat {
        &self.n
    }
    pub fn add(&self, a: &BigNat, b: &BigNat) -> BigNat {
        let result = a.add(b);
        if result >= self.n {
            result.sub(&self.n)
        } else {
            result
        }
    }
    pub fn sub(&self, a: &BigNat, b: &BigNat) -> BigNat {
        if a >= b {
            a.sub(b)
        } else {
            self.n.sub(&b.sub(a))
        }
    }
    fn mont(&self, a: &BigNat, b: &BigNat) -> BigNat {
        let k = self.n.0.len();
        let mut t = a.mul(b).0;
        t.resize(2 * k + 2, 0);
        for i in 0..k {
            let m = t[i].wrapping_mul(self.inverse);
            let mut carry = 0;
            for j in 0..k {
                let v = u64::from(m) * u64::from(self.n.word(j)) + u64::from(t[i + j]) + carry;
                t[i + j] = v as u32;
                carry = v >> 32;
            }
            let mut j = i + k;
            while carry != 0 {
                let v = u64::from(t[j]) + carry;
                t[j] = v as u32;
                carry = v >> 32;
                j += 1;
            }
        }
        let result = BigNat::new(t[k..].to_vec());
        if result >= self.n {
            result.sub(&self.n)
        } else {
            result
        }
    }
    pub fn mul(&self, a: &BigNat, b: &BigNat) -> BigNat {
        self.mont(&self.mont(a, &self.r2), b)
    }
    pub fn pow(&self, a: &BigNat, e: &BigNat) -> BigNat {
        let a = self.mont(a, &self.r2);
        let one = BigNat::from_u64(1);
        let mut result = self.mont(&one, &self.r2);
        for i in (0..e.bits()).rev() {
            result = self.mont(&result, &result);
            if e.bit(i) {
                result = self.mont(&result, &a);
            }
        }
        self.mont(&result, &one)
    }
    pub fn inv(&self, a: &BigNat) -> BigNat {
        self.pow(a, &self.n.sub(&BigNat::from_u64(2)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic_against_native() {
        let m = Modulus::new(BigNat::from_u64(4_294_967_291));
        for a in [0, 1, 42, 65535, 4_294_967_290] {
            for b in [0, 1, 2, 82345, 4_294_967_290] {
                let x = BigNat::from_u64(a);
                let y = BigNat::from_u64(b);
                assert_eq!(m.mul(&x, &y), BigNat::from_u64((a * b) % 4_294_967_291));
            }
        }
    }
}

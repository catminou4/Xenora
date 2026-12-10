//! RFC 8017 encodings and RSA primitives for bounded research keys.
//! Arithmetic is variable-time.
use crate::{
    Error, Hash, Result,
    bigint::{BigNat, Modulus},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RsaPrivate {
    pub d: Vec<u8>,
    pub p: Vec<u8>,
    pub q: Vec<u8>,
    pub dp: Vec<u8>,
    pub dq: Vec<u8>,
    pub iq: Vec<u8>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RsaKey {
    pub n: Vec<u8>,
    pub e: Vec<u8>,
    pub private: Option<RsaPrivate>,
}

fn nat(v: &[u8]) -> BigNat {
    BigNat::from_be(v)
}
fn one() -> BigNat {
    BigNat::from_u64(1)
}

fn gcd(mut a: BigNat, mut b: BigNat) -> BigNat {
    while !b.is_zero() {
        let r = a.rem(&b);
        a = b;
        b = r;
    }
    a
}
fn inverse(a: &BigNat, m: &BigNat) -> Result<BigNat> {
    let (mut r, mut s) = (m.clone(), a.rem(m));
    let (mut x, mut y) = (BigNat::default(), one());
    while !s.is_zero() {
        let (q, t) = r.div_rem(&s);
        let z = q.mul(&y).rem(m);
        let next = if x >= z { x.sub(&z) } else { m.sub(&z.sub(&x)) };
        (r, s) = (s, t);
        (x, y) = (y, next);
    }
    if r == one() {
        Ok(x)
    } else {
        Err(Error::InvalidKey)
    }
}

fn probable_prime(n: &BigNat) -> bool {
    if n.bits() < 2 || !n.bit(0) {
        return false;
    }
    for p in (3..1000u32).step_by(2) {
        if !(3..p)
            .step_by(2)
            .take_while(|q| q * q <= p)
            .any(|q| p % q == 0)
            && n.rem_word(p) == 0
        {
            return n == &BigNat::from_u64(u64::from(p));
        }
    }
    let n_minus_one = n.sub(&one());
    let two = BigNat::from_u64(2);
    let mut part = n_minus_one.clone();
    let mut s = 0;
    while !part.bit(0) {
        part = part.div_rem(&two).0;
        s += 1;
    }
    let m = Modulus::new(n.clone());
    for w in [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53] {
        let a = BigNat::from_u64(w);
        if a >= n_minus_one {
            continue;
        }
        let mut x = m.pow(&a, &part);
        if x == one() || x == n_minus_one {
            continue;
        }
        let mut accepted = false;
        for _ in 1..s {
            x = m.mul(&x, &x);
            if x == n_minus_one {
                accepted = true;
                break;
            }
        }
        if !accepted {
            return false;
        }
    }
    true
}
fn generate_prime(
    bits: usize,
    entropy: &mut impl FnMut(&mut [u8]) -> Result<()>,
) -> Result<BigNat> {
    let mut bytes = vec![0; bits / 8];
    for _ in 0..16384 {
        entropy(&mut bytes)?;
        bytes[0] |= 0xc0;
        *bytes.last_mut().unwrap() |= 1;
        let n = nat(&bytes);
        if n.rem_word(65537) != 1 && probable_prime(&n) {
            return Ok(n);
        }
    }
    Err(Error::Entropy)
}

impl RsaKey {
    pub fn from_primes(e: &[u8], p: &[u8], q: &[u8]) -> Result<Self> {
        if e.len() > 4 || p.len() > 192 || q.len() > 192 {
            return Err(Error::InvalidKey);
        }
        let (p, q, e) = (nat(p), nat(q), nat(e));
        if p.bits() < 512
            || p.bits() > 1536
            || q.bits() != p.bits()
            || p == q
            || !p.bit(0)
            || !q.bit(0)
            || !probable_prime(&p)
            || !probable_prime(&q)
        {
            return Err(Error::InvalidKey);
        }
        let pm = p.sub(&one());
        let qm = q.sub(&one());
        let l = pm.div_rem(&gcd(pm.clone(), qm.clone())).0.mul(&qm);
        let d = inverse(&e, &l)?;
        let key = Self {
            n: p.mul(&q).to_be(),
            e: e.to_be(),
            private: Some(RsaPrivate {
                d: d.to_be(),
                p: p.to_be(),
                q: q.to_be(),
                dp: d.rem(&pm).to_be(),
                dq: d.rem(&qm).to_be(),
                iq: inverse(&q, &p)?.to_be(),
            }),
        };
        key.validate()?;
        Ok(key)
    }
    pub fn generate(
        bits: usize,
        entropy: &mut impl FnMut(&mut [u8]) -> Result<()>,
    ) -> Result<Self> {
        if !matches!(bits, 2048 | 3072) {
            return Err(Error::Unsupported);
        }
        let p = generate_prime(bits / 2, entropy)?;
        let q = generate_prime(bits / 2, entropy)?;
        Self::from_primes(&[1, 0, 1], &p.to_be(), &q.to_be())
    }
    pub fn validate(&self) -> Result<()> {
        if self.n.len() > 384
            || self.e.len() > 4
            || self.n.first() == Some(&0)
            || self.e.first() == Some(&0)
        {
            return Err(Error::InvalidKey);
        }
        let (n, e) = (nat(&self.n), nat(&self.e));
        if !matches!(n.bits(), 2048 | 3072)
            || !n.bit(0)
            || e < BigNat::from_u64(65537)
            || !e.bit(0)
            || e >= n
        {
            return Err(Error::InvalidKey);
        }
        if let Some(k) = &self.private {
            if [&k.d, &k.p, &k.q, &k.dp, &k.dq, &k.iq]
                .iter()
                .any(|v| v.len() > 384 || v.is_empty())
            {
                return Err(Error::InvalidKey);
            }
            let (p, q, d, dp, dq, iq) = (
                nat(&k.p),
                nat(&k.q),
                nat(&k.d),
                nat(&k.dp),
                nat(&k.dq),
                nat(&k.iq),
            );
            if !p.bit(0)
                || !q.bit(0)
                || p.bits() != n.bits() / 2
                || q.bits() != n.bits() / 2
                || p == q
                || p.mul(&q) != n
            {
                return Err(Error::InvalidKey);
            }
            let pm = p.sub(&one());
            let qm = q.sub(&one());
            let ed = e.mul(&d);
            if d >= n
                || d.is_zero()
                || dp != d.rem(&pm)
                || dq != d.rem(&qm)
                || iq >= p
                || ed.rem(&pm) != one()
                || ed.rem(&qm) != one()
                || q.mul(&iq).rem(&p) != one()
            {
                return Err(Error::InvalidKey);
            }
        }
        Ok(())
    }
    /// Validate expensive primality conditions at the key import boundary.
    pub fn validate_import(&self) -> Result<()> {
        self.validate()?;
        if let Some(private) = &self.private
            && (!probable_prime(&nat(&private.p)) || !probable_prime(&nat(&private.q)))
        {
            return Err(Error::InvalidKey);
        }
        Ok(())
    }
    fn primitive(&self, input: &[u8], private: bool) -> Result<Vec<u8>> {
        self.validate()?;
        if input.len() != self.n.len() {
            return Err(Error::InvalidInput);
        }
        let (n, x) = (nat(&self.n), nat(input));
        if x >= n {
            return Err(Error::InvalidInput);
        }
        let out = if private {
            let k = self.private.as_ref().ok_or(Error::InvalidKey)?;
            let (p, q) = (nat(&k.p), nat(&k.q));
            let pm = Modulus::new(p.clone());
            let qm = Modulus::new(q.clone());
            let a = pm.pow(&x.rem(&p), &nat(&k.dp));
            let b = qm.pow(&x.rem(&q), &nat(&k.dq));
            let h = pm.mul(&pm.sub(&a, &b.rem(&p)), &nat(&k.iq));
            let result = b.add(&q.mul(&h));
            if Modulus::new(n.clone()).pow(&result, &nat(&self.e)) != x {
                return Err(Error::InvalidKey);
            }
            result
        } else {
            Modulus::new(n.clone()).pow(&x, &nat(&self.e))
        };
        out.to_be_padded(n.bits() / 8).ok_or(Error::InvalidKey)
    }
    fn pkcs1_block(&self, hash: Hash, digest: &[u8]) -> Result<Vec<u8>> {
        let prefix: &[u8] = match hash {
            Hash::Sha1 => &[
                0x30, 0x21, 0x30, 9, 6, 5, 0x2b, 0x0e, 3, 2, 0x1a, 5, 0, 4, 0x14,
            ],
            Hash::Sha256 => &[
                0x30, 0x31, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1, 5, 0, 4, 0x20,
            ],
            Hash::Sha384 => &[
                0x30, 0x41, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2, 5, 0, 4, 0x30,
            ],
            Hash::Sha512 => &[
                0x30, 0x51, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3, 5, 0, 4, 0x40,
            ],
        };
        self.validate()?;
        if digest.len() != hash.len() {
            return Err(Error::InvalidInput);
        }
        let pad = self
            .n
            .len()
            .checked_sub(3 + digest.len() + prefix.len())
            .filter(|n| *n >= 8)
            .ok_or(Error::InvalidInput)?;
        let mut block = vec![0, 1];
        block.extend(vec![0xff; pad]);
        block.push(0);
        block.extend(prefix);
        block.extend(digest);
        Ok(block)
    }
    pub fn sign_pkcs1(&self, hash: Hash, digest: &[u8]) -> Result<Vec<u8>> {
        self.primitive(&self.pkcs1_block(hash, digest)?, true)
    }
    pub fn verify_pkcs1(&self, hash: Hash, digest: &[u8], signature: &[u8]) -> Result<()> {
        let expected = self.pkcs1_block(hash, digest)?;
        if self
            .primitive(signature, false)
            .is_ok_and(|b| equal(&b, &expected))
        {
            Ok(())
        } else {
            Err(Error::InvalidSignature)
        }
    }
    pub fn sign_pss(&self, hash: Hash, digest: &[u8], salt: &[u8]) -> Result<Vec<u8>> {
        self.validate()?;
        let em = self.pss_block(hash, digest, salt)?;
        self.primitive(&em, true)
    }
    fn pss_block(&self, hash: Hash, digest: &[u8], salt: &[u8]) -> Result<Vec<u8>> {
        let h = hash.len();
        if digest.len() != h || salt.len() > self.n.len().saturating_sub(h + 2) {
            return Err(Error::InvalidInput);
        }
        let mut message = vec![0; 8];
        message.extend(digest);
        message.extend(salt);
        let hashed = hash.digest(&message);
        let mut db = vec![0; self.n.len() - h - salt.len() - 2];
        db.push(1);
        db.extend(salt);
        xor(&mut db, &mgf(hash, &hashed, self.n.len() - h - 1));
        db[0] &= 0x7f;
        db.extend(hashed);
        db.push(0xbc);
        Ok(db)
    }
    pub fn verify_pss(
        &self,
        hash: Hash,
        digest: &[u8],
        signature: &[u8],
        salt_len: usize,
    ) -> Result<()> {
        self.validate()?;
        let h = hash.len();
        if digest.len() != h || salt_len > self.n.len().saturating_sub(h + 2) {
            return Err(Error::InvalidInput);
        }
        let em = self
            .primitive(signature, false)
            .map_err(|_| Error::InvalidSignature)?;
        let split = em.len() - h - 1;
        if em[0] & 0x80 != 0 || em[em.len() - 1] != 0xbc {
            return Err(Error::InvalidSignature);
        }
        let mut db = em[..split].to_vec();
        xor(&mut db, &mgf(hash, &em[split..split + h], split));
        db[0] &= 0x7f;
        let expected = self.pss_block(hash, digest, &db[split - salt_len..])?;
        if equal(&em, &expected) {
            Ok(())
        } else {
            Err(Error::InvalidSignature)
        }
    }
    pub fn encrypt_pkcs1(
        &self,
        message: &[u8],
        entropy: &mut impl FnMut(&mut [u8]) -> Result<()>,
    ) -> Result<Vec<u8>> {
        self.validate()?;
        let pad = self
            .n
            .len()
            .checked_sub(message.len())
            .and_then(|x| x.checked_sub(3))
            .filter(|x| *x >= 8)
            .ok_or(Error::InvalidInput)?;
        let mut block = vec![0; pad + 2];
        block[1] = 2;
        entropy(&mut block[2..])?;
        for byte in &mut block[2..] {
            for _ in 0..256 {
                if *byte != 0 {
                    break;
                }
                entropy(std::slice::from_mut(byte))?;
            }
            if *byte == 0 {
                return Err(Error::Entropy);
            }
        }
        block.push(0);
        block.extend(message);
        self.primitive(&block, false)
    }
    pub fn decrypt_pkcs1(&self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let block = self
            .primitive(ciphertext, true)
            .map_err(|_| Error::InvalidPadding)?;
        // Scan the complete encoded block before evaluating the padding.
        // The arithmetic and this scan do not provide a constant-time guarantee.
        let mut split = 0;
        let mut found = false;
        for (i, byte) in block.iter().enumerate().skip(2) {
            let separator = *byte == 0;
            if separator & !found {
                split = i;
            }
            found |= separator;
        }
        let invalid = (block[0] != 0) | (block[1] != 2) | !found | (split < 10);
        if invalid {
            return Err(Error::InvalidPadding);
        }
        Ok(block[split + 1..].to_vec())
    }
    pub fn encrypt_oaep(
        &self,
        hash: Hash,
        message: &[u8],
        label: &[u8],
        seed: &[u8],
    ) -> Result<Vec<u8>> {
        self.validate()?;
        let h = hash.len();
        if seed.len() != h || message.len() > self.n.len().saturating_sub(2 * h + 2) {
            return Err(Error::InvalidInput);
        }
        let len = self.n.len() - h - 1;
        let mut db = hash.digest(label);
        db.resize(len - message.len() - 1, 0);
        db.push(1);
        db.extend(message);
        xor(&mut db, &mgf(hash, seed, len));
        let mut masked_seed = seed.to_vec();
        xor(&mut masked_seed, &mgf(hash, &db, h));
        let mut em = vec![0];
        em.extend(masked_seed);
        em.extend(db);
        self.primitive(&em, false)
    }
    pub fn decrypt_oaep(&self, hash: Hash, ciphertext: &[u8], label: &[u8]) -> Result<Vec<u8>> {
        let em = self
            .primitive(ciphertext, true)
            .map_err(|_| Error::InvalidPadding)?;
        let h = hash.len();
        let mut seed = em[1..1 + h].to_vec();
        let mut db = em[1 + h..].to_vec();
        xor(&mut seed, &mgf(hash, &db, h));
        let len = db.len();
        xor(&mut db, &mgf(hash, &seed, len));
        let mut split = h;
        let mut found = false;
        let mut delimiter = 0;
        for (i, byte) in db.iter().enumerate().skip(h) {
            let nonzero = *byte != 0;
            if nonzero & !found {
                split = i;
                delimiter = *byte;
            }
            found |= nonzero;
        }
        let label_matches = equal(&db[..h], &hash.digest(label));
        let invalid = (em[0] != 0) | !label_matches | !found | (delimiter != 1);
        if invalid {
            return Err(Error::InvalidPadding);
        }
        Ok(db[split + 1..].to_vec())
    }
}
fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}
fn xor(dst: &mut [u8], src: &[u8]) {
    for (a, b) in dst.iter_mut().zip(src) {
        *a ^= b;
    }
}
fn mgf(hash: Hash, seed: &[u8], length: usize) -> Vec<u8> {
    let mut output = Vec::new();
    let mut input = seed.to_vec();
    input.extend([0; 4]);
    for counter in 0..length.div_ceil(hash.len()) {
        input[seed.len()..].copy_from_slice(&(counter as u32).to_be_bytes());
        output.extend(hash.digest(&input));
    }
    output.truncate(length);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Algorithm, Key,
        blobs::{export_blob, import_blob},
        pkcs8::{export_pkcs8, export_spki, import_pkcs8, import_spki},
    };
    // Independently generated deterministic synthetic key and known answers using Python
    // integers and hashlib.sha256. Prime candidates used SHA256(tag||counter||index) blocks.
    // The tags were "xenora-cng synthetic p" and "xenora-cng synthetic q".
    const P: &str = "ec42db6653a92d2a6cffbd43aaafc125c5dfdbb3083da35b2fe8c87535e9863ed7ceab1bfb8f6c881b957c2f0fe242990861bc20d54f91dbb8e7b439569cddea1325541e7da70d95bb9dfef7e687187734579501d5269e8fa06d869de434e8e30f5e150cb0a0ad554587ba4df3827b9deac362246fac4ef808d7ba24ec299c97";
    const Q: &str = "d9ba87fd8e41fc45529de4e2c20c8fe233c9335544049d85884457a93d46b33de396bbf2ebbc4856973f5578aa0476e3efac81c0d21243ed87909664417305b489d2943f8de0668af51e8e7c7bb6da8ef85c3125572c3148f636d22dc3e019e0ff2ef538149df74f32cf794e85458d03c8d7e747bc905e094c158c1f6b6654a5";
    const SIG: &str = "1a8442067ffd2b149373eb80502461bed9ed0378274e815c2e9df6cc0f3e59a353ad7b100bc7db27666962861e981d767e028cd2eb7baaf37acd9d34c14500eaa6889e1e52d18e9693235990cd64ecaf1379c94552cd06217063d70e3273b317b5fc1282388f8e9fffdee9c3500d084949af207ca3b4a14161c5a108631fa779d98dca9f9cbe9e1f921ecf77f2a7a56df8ffd7ead5cb68a78f78bbcc9610dc99d566a6affbb322f306b2550e53c14591907166329aa0b308499d70ea42d472651950843df5cd7a5276a54447e60e31071e834f7a7ef1967eed479dcea573d657933f38f2636f62a889d32556e59936d0d0549d23120f12914fe4a308c0e4c671";
    const PSS: &str = "a772d30435956ba5cc4acbd9e437ff0f86ccdf359981986679ab6b051b41a078f6ca87285db1d001146ba7ed4450d1946302255332a5e44a0892325d5401daa6ed62857fd46ab17feda512346ebf6aeca940066f2d082543615f9dae25718823b18a5dd555fc793a91baa55508c9847774e35d6b7b2d22b9dc13e608050265701f3a702f2f2ab1b1f2ae16df25fcd82ebe0c68cf1624a9a82b85b7160f8bd988942ab4c86fc707653cb9d6192e18856b9189358470ab02e6421897222d10f5f80d6471782c840920778e4d1a606d72f83070c07d1cc07bc0ebf892bf70b0486bef615c225a53a2f9f4d5f0f35469029718f829edfb7ed196e0157c70f717c1a0";
    const OAEP: &str = "2acc3c382abf1d1fe81f3c812c25cd5daf4ba0c82325e22ae830a4540edc710056cb6af3b929f0c06ec4fa9e81ca0d12c1ab94618a2d24ea74b9b37306c5198fe291a15862587193567c4aea7790a0ec7a76e8a6189faf61ea2b52f94be5fb76abfa5401b585067c334614d9df35c9327a3fe7d2e36acdeef5c5ef0d085eadbd1cfd7c3f532de8dbc71dc03ccbe16efe8e6b557c1ea29c3d21aef4f1c38d676dba5e057fd9332c0d669d4de6b5908b2fd10be8f31246e95a6fddba0c3596c401e9e748360307b9ca5e14ed6351dcf52c1cf1d45d7636c0edea72b13b39d907d795fd7dcc02f0b79c0f035fd0227fad4b6836474c2da8c0a46a0121438bf279b9";
    fn bytes(value: &str) -> Vec<u8> {
        value
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
            .collect()
    }
    #[test]
    fn rsa_known_answers_and_key_formats() {
        // Feed the deterministic oracle primes through the normal candidate generation path.
        let mut candidates = [bytes(P), bytes(Q)].into_iter();
        let key = RsaKey::generate(2048, &mut |output| {
            let candidate = candidates.next().ok_or(Error::Entropy)?;
            output.copy_from_slice(&candidate);
            Ok(())
        })
        .unwrap();
        let message = b"synthetic RSA fixture";
        let digest = Hash::Sha256.digest(message);
        let salt: Vec<u8> = (0..32).collect();
        let sig = key.sign_pkcs1(Hash::Sha256, &digest).unwrap();
        assert_eq!(sig, bytes(SIG));
        let mut altered = sig.clone();
        altered[0] ^= 1;
        assert_eq!(
            key.verify_pkcs1(Hash::Sha256, &digest, &altered),
            Err(Error::InvalidSignature)
        );
        assert_eq!(key.verify_pkcs1(Hash::Sha256, &digest, &sig), Ok(()));
        let pss = key.sign_pss(Hash::Sha256, &digest, &salt).unwrap();
        assert_eq!(pss, bytes(PSS));
        assert_eq!(key.verify_pss(Hash::Sha256, &digest, &pss, 32), Ok(()));
        let oaep = key
            .encrypt_oaep(Hash::Sha256, message, b"fixture", &salt)
            .unwrap();
        assert_eq!(oaep, bytes(OAEP));
        assert_eq!(
            key.decrypt_oaep(Hash::Sha256, &oaep, b"fixture").unwrap(),
            message
        );
        assert_eq!(
            key.decrypt_oaep(Hash::Sha256, &oaep, b"wrong"),
            Err(Error::InvalidPadding)
        );
        for index in [0, oaep.len() / 2, oaep.len() - 1] {
            let mut corrupted = oaep.clone();
            corrupted[index] ^= 1;
            assert_eq!(
                key.decrypt_oaep(Hash::Sha256, &corrupted, b"fixture"),
                Err(Error::InvalidPadding)
            );
        }
        for len in [0, 1, oaep.len() - 1] {
            assert_eq!(
                key.decrypt_oaep(Hash::Sha256, &oaep[..len], b"fixture"),
                Err(Error::InvalidPadding)
            );
        }
        let ct = key
            .encrypt_pkcs1(message, &mut |output| {
                output.fill(42);
                Ok(())
            })
            .unwrap();
        assert_eq!(key.decrypt_pkcs1(&ct).unwrap(), message);
        let key = Key::Rsa(key);
        let private = export_pkcs8(&key).unwrap();
        for size in [0, 1, 2, 32, private.len() - 1] {
            assert!(import_pkcs8(&private[..size]).is_err());
        }
        assert_eq!(
            export_pkcs8(&import_pkcs8(&private).unwrap()).unwrap(),
            private
        );
        let public = export_spki(&key).unwrap();
        assert_eq!(export_spki(&import_spki(&public).unwrap()).unwrap(), public);
        for name in ["RSAPUBLICBLOB", "RSAPRIVATEBLOB", "RSAFULLPRIVATEBLOB"] {
            let blob = export_blob(name, Algorithm::Rsa, &key).unwrap();
            let (algorithm, imported) = import_blob(name, &blob).unwrap();
            assert_eq!(algorithm, Algorithm::Rsa);
            assert_eq!(export_blob(name, algorithm, &imported).unwrap(), blob);
            let mut trailing = blob;
            trailing.push(0);
            assert!(import_blob(name, &trailing).is_err());
        }
    }
    // Original independent Python integer-oracle fixture. Candidate construction is
    // SHA256(tag || counter:u32be || index:u8), six blocks per factor, high two
    // bits and low bit forced. Tags "xenora RSA3072 p" and "xenora RSA3072 q".
    // RFC 8017 blocks were independently constructed and Python pow calculated
    // their modular transforms using d = pow(65537, -1, lcm(p-1,q-1)).
    const P3072: &str = concat!(
        "f169b761989f27b27564501d1eefbf549b043a051e9f5a737f8ea53ec0115656f99c8a06e2737c5cc739498f15c322ba",
        "6cec655d414ffd97f8dd2e34abf75fcf526e1ed7f88b84fe330e98f2639ac0d347ce74f27be9735c01260f68fbfa5c12",
        "061f97915d36c4b7ccdc1851237d7623d4cd05e838beb7dc87d3398481b33bef2e8c387790b3ae1225ce527930d15323",
        "dd7dcf490f55fdc039aeae1e202c13398acf568c77f3ba63b07c02b8c53197dd3bb1084d1e96dacd93d2d1c1c25d03bb",
    );
    const Q3072: &str = concat!(
        "e44953167883c95cb474dbc955f5d99d7a34c58fbcf5bfcf19cfa4fef00adbadbc216fc79c59580faa34a63186e6aad3",
        "54bc9dfaae5bf9b4da41afd1a00e6519026a9a59cf2601d17ea7df423acc836a19fa15631800728c74affa96db5e3fd7",
        "ad7bef6dd859b01c140aacadd3e90cc4b13186ba02c21af731f9ffb47301208769be9e68ce78f28e80e5746bb851676d",
        "9ffdcd12956f355ed8a8821d0a144bfb921f1f8deafb50778bdc109bbc21482adc423cba619315b601ace7dab715a95f",
    );
    const SHA1_PKCS1: &str = concat!(
        "b0c1218aff269324c8446f97acba5eec4cc33af107a70df2b994ce48c2b6b23b201ee70a41fa23d092ea8de72df252df",
        "dcee7e8ae6eaab2d80b0ae9264888a6f9f5f6b2450959671748c5c823ac9ea3e0deb84f0f99af75f244aa98ac7130a75",
        "096bc3ee25a11685e9e6535414f2a8cf9ee8e3abc4ea1a5d39ccce5f65d5ae9900d9dde0f5213a281b18a781282bb60f",
        "3455852457ce11abd5c21a841a76685de6d5b4c2b3281fdbf55594372c2a451bea27a6fb4dbfd8c41f486ef39bacc93c",
        "a62672455d62da664667c0b3e683c50107fd16ff87d992f76b2c623b8bf7d7952c5df602d11cad90efa0bdf63359506a",
        "e88992ffdef06a514f611cd66dbc4c656b2fed809dc2f1b9c7e4c376ceef51fb4f26fe5cd1c9079d6ee71a901742dce5",
        "a91d0d3dcc622120e69269f90775e033ba84f0c5bdb59b9fee2dad7113b74f1957145bc5e4b08d8dc9faa22bf137e9cd",
        "32449162d4798202b132434b5ed72a6694810b3d4252a4cbf249df06000df19483ff4342242eb4bfe6577ee17371609f",
    );
    const SHA1_PSS: &str = concat!(
        "6e07883f2e67e29fda7378acb5de2f8ee7c3c26e223653b18e157deab22af57da4ec03b704726975143425e20aa4db8d",
        "b2a50917fd0d68769a460f95930f9bf98cf31126c62bd95fdaf36b4dd5a10acfbf3e02c869048ac7bd4105db8cca15ae",
        "0f4ee0287d06abb3d16ab2562ba28fefa5facdf0d47f057c75b44e0e8ff84b0c02a87bf1e6d298f95196f8cc3fc20ff4",
        "1b59a4251bdfb2f7b07f4613effde679e178da7931a1c2dffb13ef105bfbe5cbf075aa443ec82539c1041c3bc5d139cf",
        "6f40e646976efbe3bebe62c8f7a3c6a73080e23cdc89dddecace3af1c32f71ca3d732429b380e8bc0eda9a4ee7a72782",
        "52200e92bfef2960ee7e895d55077daffaa1d76c6ff6eaffe8e5cf6279590a09870140a35eb68039d879cfbd13ac48de",
        "0790d08750706f36252913c3725f4c0ec3438e6d0381aad2debc7a640a95613a452f438b0905459fa19983d958322ee2",
        "8c93cf659155847f9df7a4d03753d956ff74169074c09e5c7a69a8f88e7a5399e7ddf143c720b5a8725eab924b87b043",
    );
    const SHA1_OAEP: &str = concat!(
        "d50f2cf13f3549baaf33f6713a86221b0381c795655a1c0d76cefe6226f8eb623e38e692980ddde4f92c3e27d7331ffc",
        "014ae90718d5dd747a6c3cf7373514a3976132fee2d6a60d1a2a9e76a34b5bc6eb3e7fe2b7c601c5a51a272be9ee145f",
        "66d9647d614e5da597273a0101e4490da108e1d16b88f062c6b285117b5adf1f32a64baf1f743b723bfa046ad5ccb012",
        "29a678d660afe42230234a83b2ef8a6f02f462857a9a90565a4ad0c3c4fee92274d028c687e89123f090940963a8d2d6",
        "5580622d5d6dbb8781e86418a0e4a3dc18c95290f2e4f0d3d22218d4ad45d0702cd2f06dbd9aa9dae930fb02542ddadc",
        "8ee63aab3f235c039513e162303a565961307e3450dd94054c218d02d330eb4f0cacc56865dc2abd5ee53382990aa98f",
        "f318f95e128006297b286fcdf2756908f5fbbf7c0656d4829a60048423ad2f52b8b9db6c23e168b0ddcd27304f0fb6ea",
        "7f8a18dc2e5e117bcfe17f026e10ee1865d42df6d1d7439e2c7fffb1431d0e894abaa8903721f20e9e89b7e07e5e865a",
    );
    const SHA384_PKCS1: &str = concat!(
        "695fa1a3e30b2d5b3119fff542f107ed6dffbdfcf88c90ae7a96164a2d03274b17283f4dd127cf8ca575c896cfdb48bd",
        "f77c4167b8945cafe4c0a141ef34791f7bb5f096deda5e918b362111b8d3b48b186802b0266533309252907a3f4c6e71",
        "8ec3409b5a32907fd269294ed3e2969faa136e8d11de6cf278523fda46f9129a89eabaa711207415828ca3860328749a",
        "577383c76f27b06e44d81557391ee1c66ff730615c3fc42bcf2475414d132f09c9404ade1fe18936cb848ca27c0b600d",
        "d6f04ac05741e104d871f4793d27a57d6502dfc48cb63f290af28b2d719ace532d36d8427b22a2ff14f65578d85613be",
        "3b6ad95f0e6c0f0ad848efa40f71ed9a914bbc445ec8f1f5fcc592fb8904aafa2978b31ace6c6072ceb1553cadace762",
        "44c32d7adaf029ca707d802432830218fb412320131c9933cca2950351b5c1a2d12adc6310cd708b6bfd9d6735296124",
        "8adaef659ce0a2070d29555a347ea2f8b7ebfbcafb14aa5031178cdd3962ba7dae367a23838a36be4cbb25d7ccf7afe1",
    );
    const SHA384_PSS: &str = concat!(
        "7b5dd8e8549bc77912b5b808428ca483ff966a6a26954546c70641280b18ce45eba156f6d1f94af41df56fa900072b7c",
        "64416473950836010f17f6dd7c33662c7bda6d4ab675d2c68ea8cd73d0394e43733e20a3bcb859bd36a48d7498962dd7",
        "6a94fb67f8be3b5e303c5069020a6f0c4c4b4e5d22f25fdd5474977954bcd672574b9f673ef1f3d3efe2f5946ab1f871",
        "1eb20572b0e592176d4e41fdb0f7175f9e0052fbb33839e7cfae1b574bde11b20a20c1da2d2d553db1619c4343bec613",
        "8542e834684e5a532cdcab5e3263e56958b4cc2dce25127e7ad057b8c66c3874c00551148a06a05ab1ebacaf4f3822fd",
        "64db2af4e46134a3e8872dee2bde7cf49c63f04a5fad0dfa1a60cc3a35eca41a4c2564fba1cbfb3143b665c081cd204d",
        "48f419bad4b12e496da177e62cefe226034fe7a79f2cebf15535b0dcb962819dbe8da06e8b1dd64e395bd067d7597249",
        "2b7267ed4383f2fcd68a7d2e42a6dffc3583d791bfcf09fd9985a02c1b665f420ae9eace63df18079ff3b2800fac9b9b",
    );
    const SHA384_OAEP: &str = concat!(
        "482aecebfd4fee06d7990088bc04269eed1ee76d7ae516d52d33c1cbf122056750707fa38858149014ade9dad51d1adc",
        "5ceefd64d5e027ee8e4e17e572defb2460e1f35466f544da0c8f3501ad2046ab5f3293437850439680dfd38912834ba2",
        "c3dffd29f72aa8afcb2255cd1b2e5bb1bf8d7ef8d5123974690483e559b73200047b4e6a2b4d78831150e4e8b939e0c4",
        "160c176387a1683589a2cd91ffafda51c3ec220ff3850ec8fb2b1ee2297fbaab00657d5a3613a530ffb620b6bcbfd361",
        "39230bb56b3c86405926d5ce8919698d6779aed57e775b2ad0394a772ae6b03a748106764c188b455dffef9475f2d250",
        "c76eb18220b5546a8ce3ca5de0dfec54283c1a4a119b87fb093f9f7afacb583c9b1018f3896b2c8f0b89a2e14f082040",
        "6aba38662b6b577b178f939581f6830e07dfa74ed6c88fafbef954daaf92f4d60046e28e484708caa2cc2672eac40b57",
        "17c7751cdf6d0b3bae5493e81f0ec31bff5fc83919404036ed9a11b497692291af16874f583309b64892e29859b273be",
    );
    const SHA512_PKCS1: &str = concat!(
        "6e7f2c524573cb3fb529e565c80b38ad9907a91e4172b973806bf6e3513b03c2ee61d32ca9ed951395fa96877705999e",
        "c9e234d04c13ff44636cd49563d369f89b804e5745646dd5186109e60faa857f4d191338541f4bb698a78ad611e6df20",
        "47f1cbaba2c09c7e8b7fdcf4b86e09e398aaff1c0f331229ad46f01f4be6402eb8c4946b4ec3274ed6918440afd96db8",
        "ff76549d77c744efac8587dc7efa77150c584cc9cf735263b7727c5293588e595aacd096f4b9e6c9d55d8de032f67577",
        "3fcd42de46a04e2e2513de5a415bd5d8412b4334578e4df86057de2014081c390491d2d2b01b5b7d8a3d73593e4cb88b",
        "97d39bde2b89c7cef52fa7fbe0f376c0c5b67622a7afcac7db5ba82ff256295f703dabd92476b1d7cebb7b9d1964f7a6",
        "c834ae8f1aab19fde13fc34de9cbc05282da08adc7fddce8d53b4adbedddfab54ab65ce8a635fa79b5798a76c4dcc533",
        "7a7555648d08e0a988a5c36b25bb2b17340a4a7db006ac7e53bdd608c9046b43855095e19e1e716cf4e3d8261328c799",
    );
    const SHA512_PSS: &str = concat!(
        "0a6bf350da87b18f0de65787e0ee161441c43242d53d8c9e3c88ef397aa6a50d579db20f4c61a8facad2c34408016744",
        "677ac835233f6729ab2af7fd42d51a6692f47fe3c21f7f5fffe174bcebbd2f859c946cca4a364b41ebddedfb9e287246",
        "f56c76f5dcec8f8b0749b3d6a8cbae5deaf64bb6c8f56f9dfdc93ee000c8511b6901174128d290771c34a9029e80bf77",
        "4c7f49564c2eb4af1367381c35b8e8ecf463597bf014fdfe17e1bfe6c8160c7de0422c29fa3e5526984c811b65dbfcf1",
        "78d56aed77aee7f69c436b74885bce0663251c6338b3ebd6be39cacdb8d841113b1b4705d57cde6b43522b51056029c9",
        "be6f8a2c816c8a91f7ec3f02f2e34ab09ceb6371768055c8505ec5988ab96f44b71f25a7163ec12dac36342fdc23b63a",
        "a9cdfd3de2b5edcd98813bce24f08f731f18b7d355e40e886eb3fc18c80ed2f99f101be3c612c6790380f29682eb6d36",
        "b937ff7d068b82573a140b32e575b77aaf36d16d8691e2dec35b5af5e0f968e1ab884b699de26822d634c25c2d28170a",
    );
    const SHA512_OAEP: &str = concat!(
        "1314fc41c92565bd0783b88b0025d0e96e5ec4258a1fb76e38088259e532267e467288c0476b210b8ed4fd04c5abb9b3",
        "9fe58a2705319a31f46c8be76be197b482079270dce7d83046f51192a4668eb140eb1f523ce2d9002049ea60a9bcb94c",
        "f68ac6583ccb6d59571117f40e6e22897c271da0c58de66e7086cb3f3d4421de1da388cf7cf546f0a2e4ad385b3094da",
        "a11174d4e04446a6f6e2bad1bedf09bce0282e9c4a7f051071024d9058350e8d7badddaa4176b6ee1748f21c59e9939b",
        "b33e70f279a3b574130cb06fddbfc9e11b91289f8e19c0aba7019d01bb5358db9a8d8a5b38b2a802bc51068d71c7e05b",
        "b7e7b43529b5d83ca36c2d58cec1485a7c4a94cd4aea4dfdb98ae37c4f7fcf7d2c4c1749e2ef0e3353a8c797605794d0",
        "e4606c37b2df6f0af106e48e11a0d093e85b6882a722900316e4cd2c85a3805828fc9265c435f23fb91da9db64cea181",
        "f6178addb8de6f00b9c6b502bf48012bba3b1939a062e882ee551317127667b3e5842cee64743e950fbf515f49290d15",
    );

    #[test]
    fn rsa3072_multihash_known_answers() {
        let mut candidates = [bytes(P3072), bytes(Q3072)].into_iter();
        let key = RsaKey::generate(3072, &mut |output| {
            let candidate = candidates.next().ok_or(Error::Entropy)?;
            output.copy_from_slice(&candidate);
            Ok(())
        })
        .unwrap();
        assert_eq!(key.n.len(), 384);
        let message = b"synthetic RSA-3072 multiple-hash fixture";
        let label = b"xenora test label";
        for (hash, expected_pkcs1, expected_pss, expected_oaep) in [
            (Hash::Sha1, SHA1_PKCS1, SHA1_PSS, SHA1_OAEP),
            (Hash::Sha384, SHA384_PKCS1, SHA384_PSS, SHA384_OAEP),
            (Hash::Sha512, SHA512_PKCS1, SHA512_PSS, SHA512_OAEP),
        ] {
            let digest = hash.digest(message);
            let salt: Vec<u8> = (0..hash.len() as u8).collect();
            let pkcs1 = key.sign_pkcs1(hash, &digest).unwrap();
            assert_eq!(pkcs1, bytes(expected_pkcs1));
            key.verify_pkcs1(hash, &digest, &pkcs1).unwrap();
            let pss = key.sign_pss(hash, &digest, &salt).unwrap();
            assert_eq!(pss, bytes(expected_pss));
            key.verify_pss(hash, &digest, &pss, salt.len()).unwrap();
            assert_eq!(
                key.verify_pss(hash, &digest, &pss, salt.len() - 1),
                Err(Error::InvalidSignature)
            );
            let oaep = key.encrypt_oaep(hash, message, label, &salt).unwrap();
            assert_eq!(oaep, bytes(expected_oaep));
            assert_eq!(key.decrypt_oaep(hash, &oaep, label).unwrap(), message);
            assert_eq!(
                key.decrypt_oaep(hash, &oaep, b"other label"),
                Err(Error::InvalidPadding)
            );
        }
    }
}

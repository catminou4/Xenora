// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded, original public-specification CNG primitives for synthetic local research.
//! The asymmetric arithmetic is variable-time and does not constitute a production KSP.
#![forbid(unsafe_code)]

pub mod aes;
pub mod bigint;
pub mod blobs;
pub mod chacha;
pub mod curve25519;
mod des;
pub mod ecc;
pub mod ed25519;
pub mod hash;
pub mod kdf;
pub mod pkcs12;
pub mod pkcs8;
pub mod rsa;
pub use ecc::{Curve, EcKey};
pub use hash::Hash;
pub use rsa::{RsaKey, RsaPrivate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidInput,
    InvalidKey,
    InvalidSignature,
    InvalidEncoding,
    InvalidPadding,
    AuthenticationFailed,
    Unsupported,
    Limit,
    Entropy,
    State,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// The admitted provider identifiers, including separate signing and agreement roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Rsa,
    EcdsaP256,
    EcdsaP384,
    EcdhP256,
    EcdhP384,
    X25519,
    Hkdf,
    CounterKdf,
    ConcatKdf,
}

impl Algorithm {
    pub const ALL: [Self; 9] = [
        Self::Rsa,
        Self::EcdsaP256,
        Self::EcdsaP384,
        Self::EcdhP256,
        Self::EcdhP384,
        Self::X25519,
        Self::Hkdf,
        Self::CounterKdf,
        Self::ConcatKdf,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|algorithm| algorithm.name() == name)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Rsa => "RSA",
            Self::EcdsaP256 => "ECDSA_P256",
            Self::EcdsaP384 => "ECDSA_P384",
            Self::EcdhP256 => "ECDH_P256",
            Self::EcdhP384 => "ECDH_P384",
            Self::X25519 => "X25519",
            Self::Hkdf => "HKDF",
            Self::CounterKdf => "SP800_108_CTR_HMAC",
            Self::ConcatKdf => "SP800_56A_CONCAT",
        }
    }

    pub const fn curve(self) -> Option<Curve> {
        match self {
            Self::EcdsaP256 | Self::EcdhP256 => Some(Curve::P256),
            Self::EcdsaP384 | Self::EcdhP384 => Some(Curve::P384),
            Self::X25519 => Some(Curve::X25519),
            _ => None,
        }
    }

    pub const fn allows_signing(self) -> bool {
        matches!(self, Self::Rsa | Self::EcdsaP256 | Self::EcdsaP384)
    }

    pub const fn allows_agreement(self) -> bool {
        matches!(self, Self::EcdhP256 | Self::EcdhP384 | Self::X25519)
    }

    pub const fn default_bits(self) -> u32 {
        match self {
            Self::Rsa => 2048,
            Self::EcdsaP256 | Self::EcdhP256 | Self::X25519 => 256,
            Self::EcdsaP384 | Self::EcdhP384 => 384,
            _ => 0,
        }
    }

    pub const fn valid_bits(self, bits: u32) -> bool {
        if matches!(self, Self::Rsa) {
            matches!(bits, 2048 | 3072)
        } else {
            self.default_bits() != 0 && bits == self.default_bits()
        }
    }
}

#[derive(Clone)]
pub enum Key {
    Rsa(RsaKey),
    Ec(EcKey),
}

impl Key {
    pub fn algorithm(&self) -> Algorithm {
        match self {
            Self::Rsa(_) => Algorithm::Rsa,
            Self::Ec(ec) => match ec.curve {
                Curve::P256 => Algorithm::EcdsaP256,
                Curve::P384 => Algorithm::EcdsaP384,
                Curve::X25519 => Algorithm::X25519,
            },
        }
    }

    pub fn compatible(&self, algorithm: Algorithm) -> bool {
        match self {
            Self::Rsa(_) => algorithm == Algorithm::Rsa,
            Self::Ec(key) => algorithm.curve() == Some(key.curve),
        }
    }

    pub fn bits(&self) -> u32 {
        match self {
            Self::Rsa(key) => (key.n.len() * 8) as u32,
            Self::Ec(_) => self.algorithm().default_bits(),
        }
    }

    pub fn has_private(&self) -> bool {
        match self {
            Self::Rsa(key) => key.private.is_some(),
            Self::Ec(key) => key.private.is_some(),
        }
    }

    pub fn public_only(&self) -> Self {
        let mut key = self.clone();
        match &mut key {
            Self::Rsa(rsa) => rsa.private = None,
            Self::Ec(ec) => ec.private = None,
        }
        key
    }

    pub fn generate(
        algorithm: Algorithm,
        bits: u32,
        entropy: &mut impl FnMut(&mut [u8]) -> Result<()>,
    ) -> Result<Self> {
        if !algorithm.valid_bits(bits) {
            return Err(Error::InvalidInput);
        }
        match algorithm {
            Algorithm::Rsa => RsaKey::generate(bits as usize, entropy).map(Self::Rsa),
            other => {
                EcKey::generate(other.curve().ok_or(Error::Unsupported)?, entropy).map(Self::Ec)
            }
        }
    }
}

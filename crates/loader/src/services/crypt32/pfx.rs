// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic certificate stores and password-authenticated PFX integration.
use super::*;
use crate::runtime::ServiceContext;
use xenora_cng::{
    Algorithm, Key as CngKey,
    ecc::Curve,
    pkcs8,
    pkcs12::{self, Attributes, Bag},
};
use xenora_tls::pk::{self, HashAlgorithm, PublicKey, SignatureAlgorithm};

const MAX_PFX: usize = 4 * 1024 * 1024;
const CRYPT_EXPORTABLE: u32 = 1;
const PKCS12_ALLOW_OVERWRITE_KEY: u32 = 0x4000;
const PKCS12_NO_PERSIST_KEY: u32 = 0x8000;
const PKCS12_ALWAYS_CNG_KSP: u32 = 0x200;
const PKCS12_PREFER_CNG_KSP: u32 = 0x100;
const CERT_NCRYPT_KEY_SPEC: u32 = u32::MAX;
const EXPORT_PRIVATE_KEYS: u32 = 4;
const NTE_BAD_KEYSET: u32 = 0x8009_0016;
const NTE_BAD_PUBLIC_KEY: u32 = 0x8009_0015;
const NTE_PERM: u32 = 0x8009_0010;
const DECRYPT: u32 = 1;
const SIGN: u32 = 2;
const CRYPT_ACQUIRE_COMPARE_KEY_FLAG: u32 = 4;
const CRYPT_ACQUIRE_NCRYPT_MASK: u32 = 0x0007_0000;

#[derive(Clone)]
pub(super) struct Association {
    key: CngKey,
    exportable: bool,
    attrs: Attributes,
    name: Option<String>,
    usage: u32,
}

impl Association {
    fn current_key(&self, state: &ServicesState, usage: u32) -> Result<CngKey, u32> {
        if self.usage & usage != usage {
            return Err(NTE_PERM);
        }
        let Some(name) = &self.name else {
            return Ok(self.key.clone());
        };
        let handle = super::super::ncrypt::open_named(state, name)?;
        let result = super::super::ncrypt::key_material_for_usage(state, handle, usage);
        super::super::ncrypt::release_handle(state, handle)?;
        let key = result?;
        if !same_public_key(&self.key, &key) {
            return Err(NTE_BAD_KEYSET);
        }
        Ok(key)
    }

    fn export_key(&self, state: &ServicesState) -> Result<CngKey, u32> {
        if !self.exportable {
            return Err(0x8009_000b);
        }
        let Some(name) = &self.name else {
            return Ok(self.key.clone());
        };
        let handle = super::super::ncrypt::open_named(state, name)?;
        let result = super::super::ncrypt::exportable_key_material(state, handle);
        super::super::ncrypt::release_handle(state, handle)?;
        let key = result?;
        if !same_public_key(&self.key, &key) {
            return Err(NTE_BAD_KEYSET);
        }
        Ok(key)
    }

    pub(super) fn signing_key(&self, state: &ServicesState) -> Result<SigningKey, u32> {
        let material = self.current_key(state, SIGN)?;
        let signing_key = match &material {
            CngKey::Rsa(key) => Some(SigningKey::Rsa {
                modulus: key.n.clone(),
                private_exponent: key.private.as_ref().ok_or(NTE_BAD_KEYSET)?.d.clone(),
            }),
            CngKey::Ec(key) if key.curve == Curve::P256 => Some(SigningKey::P256(
                key.private
                    .as_ref()
                    .ok_or(NTE_BAD_KEYSET)?
                    .as_slice()
                    .try_into()
                    .map_err(|_| NTE_BAD_KEYSET)?,
            )),
            CngKey::Ec(key) if key.curve == Curve::P384 => Some(SigningKey::P384(
                key.private
                    .as_ref()
                    .ok_or(NTE_BAD_KEYSET)?
                    .as_slice()
                    .try_into()
                    .map_err(|_| NTE_BAD_KEYSET)?,
            )),
            _ => None,
        };
        signing_key.ok_or(NTE_BAD_KEYSET)
    }
}

fn error(e: xenora_cng::Error) -> u32 {
    match e {
        xenora_cng::Error::AuthenticationFailed => 86,
        xenora_cng::Error::Unsupported => ERROR_NOT_SUPPORTED,
        xenora_cng::Error::Limit => ERROR_NOT_ENOUGH_MEMORY,
        _ => ERROR_INVALID_DATA,
    }
}

fn password(memory: &GuestMemory, ptr: u64) -> Option<String> {
    if ptr == 0 {
        Some(String::new())
    } else {
        chain::read_text(memory, ptr, true, 513)
    }
}

fn pfx_blob(memory: &GuestMemory, ptr: u64) -> Option<Vec<u8>> {
    let len = memory.read_u32(ptr).ok()? as usize;
    if len == 0 || len > MAX_PFX {
        return None;
    }
    let address = memory.read_u64(ptr.checked_add(8)?).ok()?;
    read_guest_soft(memory, address, len)
}

pub(crate) fn pfx_is_pfx_blob(
    context: &mut ServiceContext<'_>,
    blob: u64,
) -> Result<bool, ExitReason> {
    Ok(pfx_blob(context.memory, blob).is_some_and(|bytes| pkcs12::is_pfx(&bytes)))
}

pub(crate) fn pfx_verify_password(
    context: &mut ServiceContext<'_>,
    blob: u64,
    pwd: u64,
    flags: u32,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if flags != 0 {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let (Some(bytes), Some(pwd)) = (
        pfx_blob(context.memory, blob),
        password(context.memory, pwd),
    ) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    match pkcs12::verify_password(&bytes, &pwd) {
        Ok(()) => Ok(true),
        Err(e) => fail(error(e)),
    }
}

fn certificate_key_matches(cert: &Certificate, key: &CngKey) -> bool {
    match (&cert.public_key, key) {
        (PublicKey::Rsa { modulus, exponent }, CngKey::Rsa(key)) => {
            *modulus == key.n && *exponent == key.e && key.private.is_some()
        }
        (PublicKey::P256(public), CngKey::Ec(key)) => {
            key.curve == Curve::P256 && public.as_slice() == key.public && key.private.is_some()
        }
        (PublicKey::P384(public), CngKey::Ec(key)) => {
            key.curve == Curve::P384 && public.as_slice() == key.public && key.private.is_some()
        }
        _ => false,
    }
}

// RFC 5280 KeyUsage bit numbering, as decoded by xenora_tls.
fn certificate_usage(cert: &Certificate, key: &CngKey) -> u32 {
    let supported = if matches!(key, CngKey::Rsa(_)) {
        DECRYPT | SIGN
    } else {
        SIGN
    };
    let Some(usage) = cert.key_usage else {
        return supported;
    };
    let mut allowed = 0;
    // digitalSignature, nonRepudiation, keyCertSign, cRLSign.
    if usage & ((1 << 0) | (1 << 1) | (1 << 5) | (1 << 6)) != 0 {
        allowed |= SIGN;
    }
    // keyEncipherment, dataEncipherment.
    if usage & ((1 << 2) | (1 << 3)) != 0 {
        allowed |= DECRYPT;
    }
    allowed & supported
}

fn same_public_key(first: &CngKey, second: &CngKey) -> bool {
    match (pkcs8::export_spki(first), pkcs8::export_spki(second)) {
        (Ok(first), Ok(second)) => first == second,
        _ => false,
    }
}

pub(crate) fn pfx_import_cert_store(
    context: &mut ServiceContext<'_>,
    blob: u64,
    pwd: u64,
    flags: u32,
) -> Result<u64, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, 0);
    let accepted = CRYPT_EXPORTABLE
        | PKCS12_NO_PERSIST_KEY
        | PKCS12_ALWAYS_CNG_KSP
        | PKCS12_PREFER_CNG_KSP
        | PKCS12_ALLOW_OVERWRITE_KEY;
    if flags & !accepted != 0 {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let (Some(bytes), Some(pwd)) = (
        pfx_blob(context.memory, blob),
        password(context.memory, pwd),
    ) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let bags = match pkcs12::import(&bytes, &pwd) {
        Ok(bags) => bags,
        Err(e) => return fail(error(e)),
    };
    let mut certs = Vec::new();
    let mut keys = Vec::new();
    for bag in &bags {
        match bag {
            Bag::Certificate { der, attributes } => {
                let Ok(cert) = Certificate::parse(der) else {
                    return fail(ERROR_INVALID_DATA);
                };
                if der.len() > MAX_CERT_BYTES
                    || certs
                        .iter()
                        .any(|(old, _): &(Certificate, Attributes)| old.der == *der)
                {
                    return fail(ERROR_INVALID_DATA);
                }
                certs.push((cert, attributes.clone()));
            }
            Bag::PrivateKey {
                pkcs8: bytes,
                attributes,
            } => {
                let key = match pkcs8::import_pkcs8(bytes) {
                    Ok(key) => key,
                    Err(e) => return fail(error(e)),
                };
                keys.push((key, attributes.clone()));
            }
        }
    }
    let mut associations = BTreeMap::new();
    for (key, attrs) in keys {
        let mut matches = certs.iter().filter(|(cert, cert_attrs)| {
            certificate_key_matches(cert, &key)
                && (attrs.local_key_id.is_none()
                    || cert_attrs.local_key_id.is_none()
                    || attrs.local_key_id == cert_attrs.local_key_id)
        });
        let Some((cert, cert_attrs)) = matches.next() else {
            return fail(ERROR_INVALID_DATA);
        };
        if matches.next().is_some() || associations.contains_key(&cert.der) {
            return fail(ERROR_INVALID_DATA);
        }
        let mut attrs = attrs;
        if attrs.friendly_name.is_none() {
            attrs.friendly_name = cert_attrs.friendly_name.clone();
        }
        if attrs.local_key_id.is_none() {
            attrs.local_key_id = cert_attrs.local_key_id.clone();
        }
        associations.insert(
            cert.der.clone(),
            Association {
                usage: certificate_usage(cert, &key),
                key,
                attrs,
                exportable: flags & CRYPT_EXPORTABLE != 0,
                name: None,
            },
        );
    }
    // Limit persistent imports to one key so a failed archive cannot leave a partial import.
    if associations.len() > 1 && flags & PKCS12_NO_PERSIST_KEY == 0 {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let mut crypt = context.state.crypt32.lock().expect("crypt32 state");
    if crypt.stores.len() >= MAX_CERT_STORES {
        return fail(ERROR_NOT_ENOUGH_MEMORY);
    }
    if flags & PKCS12_NO_PERSIST_KEY == 0 {
        for (der, assoc) in &mut associations {
            let mut name = String::from("pfx-");
            use std::fmt::Write;
            for byte in &Sha256::digest(der)[..20] {
                write!(name, "{byte:02x}").expect("String write");
            }
            let handle = match super::super::ncrypt::import_named_with_usage(
                context.state,
                &name,
                assoc.key.clone(),
                assoc.exportable,
                flags & PKCS12_ALLOW_OVERWRITE_KEY != 0,
                assoc.usage,
            ) {
                Ok(handle) => handle,
                Err(e) => return fail(e),
            };
            if let Err(e) = super::super::ncrypt::release_handle(context.state, handle) {
                return fail(e);
            }
            assoc.name = Some(name);
        }
    }
    let pfx_attributes = certs
        .iter()
        .map(|(cert, attrs)| (cert.der.clone(), attrs.clone()))
        .collect();
    let store = crypt.next_store;
    crypt.next_store += 1;
    crypt.stores.insert(
        store,
        CertStore {
            encoding: X509_ASN_ENCODING,
            certs: certs.into_iter().map(|(cert, _)| cert.der).collect(),
            root: false,
            disallowed: false,
            pfx_keys: associations,
            pfx_attributes,
        },
    );
    Ok(store)
}

pub(crate) fn pfx_export_cert_store_ex(
    context: &mut ServiceContext<'_>,
    store: u64,
    blob: u64,
    pwd: u64,
    reserved: u64,
    flags: u32,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if reserved != 0 || flags & !7 != 0 || blob == 0 || context.memory.check_write(blob, 4).is_err()
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some(pwd) = password(context.memory, pwd) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let Some(output) = blob
        .checked_add(8)
        .and_then(|address| context.memory.read_u64(address).ok())
    else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let capacity = context.memory.read_u32(blob).unwrap_or(0) as usize;
    let mut bags = Vec::new();
    {
        let crypt = context.state.crypt32.lock().expect("crypt32 state");
        let Some(store) = crypt.stores.get(&store) else {
            return fail(ERROR_INVALID_PARAMETER);
        };
        for der in &store.certs {
            let association = store.pfx_keys.get(der);
            let attrs = association
                .map(|a| a.attrs.clone())
                .or_else(|| store.pfx_attributes.get(der).cloned())
                .unwrap_or_default();
            bags.push(Bag::Certificate {
                der: der.clone(),
                attributes: attrs.clone(),
            });
            if flags & EXPORT_PRIVATE_KEYS != 0 {
                match association {
                    Some(a) => match a.export_key(context.state) {
                        Ok(key) => {
                            let pkcs8 = match pkcs8::export_pkcs8(&key) {
                                Ok(value) => value,
                                Err(e) => return fail(error(e)),
                            };
                            bags.push(Bag::PrivateKey {
                                pkcs8,
                                attributes: attrs,
                            });
                        }
                        Err(e) if flags & 2 != 0 => return fail(e),
                        Err(_) => {}
                    },
                    None if flags & 1 != 0 => return fail(NTE_BAD_KEYSET),
                    _ => {}
                }
            }
        }
    }
    let encoded = match pkcs12::export(&bags, &pwd, &mut |bytes| {
        fill_random(bytes).map_err(|_| xenora_cng::Error::Entropy)
    }) {
        Ok(encoded) => encoded,
        Err(e) => return fail(error(e)),
    };
    context
        .memory
        .write_u32(blob, encoded.len() as u32)
        .map_err(ExitReason::MemoryFault)?;
    if output != 0 {
        if capacity < encoded.len() {
            return fail(ERROR_MORE_DATA);
        }
        if context.memory.check_write(output, encoded.len()).is_err() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        context
            .memory
            .write_bytes(output, &encoded)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

pub(crate) fn pfx_export_cert_store(
    context: &mut ServiceContext<'_>,
    store: u64,
    blob: u64,
    pwd: u64,
    flags: u32,
) -> Result<bool, ExitReason> {
    pfx_export_cert_store_ex(context, store, blob, pwd, 0, flags)
}

pub(crate) fn crypt_acquire_certificate_private_key(
    context: &mut ServiceContext<'_>,
    cert: u64,
    flags: u32,
    reserved: u64,
    key_out: u64,
    spec_out: u64,
    free_out: u64,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if free_out == 0 || context.memory.check_write(free_out, 4).is_err() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    context
        .memory
        .write_u32(free_out, 0)
        .map_err(ExitReason::MemoryFault)?;
    // Silent, compare-key, and NCRYPT selection flags; no caller cache is used.
    if reserved != 0
        || flags & !(0x40 | CRYPT_ACQUIRE_COMPARE_KEY_FLAG | CRYPT_ACQUIRE_NCRYPT_MASK) != 0
        || key_out == 0
        || spec_out == 0
        || context.memory.check_write(key_out, 8).is_err()
        || context.memory.check_write(spec_out, 4).is_err()
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    if flags & CRYPT_ACQUIRE_NCRYPT_MASK == 0 {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let association = {
        let crypt = context.state.crypt32.lock().expect("crypt32 state");
        crypt
            .contexts
            .get(&cert)
            .and_then(|cert| cert.pfx_key.clone())
    };
    let Some(association) = association else {
        return fail(NTE_BAD_KEYSET);
    };
    let handle = match match &association.name {
        Some(name) => super::super::ncrypt::open_named(context.state, name),
        None => super::super::ncrypt::import_ephemeral_with_usage(
            context.state,
            association.key.clone(),
            association.exportable,
            association.usage,
        ),
    } {
        Ok(h) => h,
        Err(e) => return fail(e),
    };
    if association.name.is_some() {
        let actual = super::super::ncrypt::key_material(context.state, handle);
        let identical = actual.is_ok_and(|key| same_public_key(&key, &association.key));
        if !identical {
            let _ = super::super::ncrypt::release_handle(context.state, handle);
            return fail(if flags & CRYPT_ACQUIRE_COMPARE_KEY_FLAG != 0 {
                NTE_BAD_PUBLIC_KEY
            } else {
                NTE_BAD_KEYSET
            });
        }
    }
    context
        .memory
        .write_u64(key_out, handle)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(spec_out, CERT_NCRYPT_KEY_SPEC)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(free_out, 1)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

pub(crate) fn crypt_find_certificate_key_prov_info(
    context: &mut ServiceContext<'_>,
    cert: u64,
    flags: u32,
    reserved: u64,
) -> Result<bool, ExitReason> {
    if reserved != 0 || flags != 0 {
        return context.state.fail(context.teb, ERROR_NOT_SUPPORTED, false);
    }
    let association = {
        let crypt = context.state.crypt32.lock().expect("crypt32 state");
        let Some(entry) = crypt.contexts.get(&cert) else {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        };
        entry.pfx_key.clone()
    };
    let Some(association) = association.filter(|a| a.name.is_some()) else {
        return context.state.fail(context.teb, NTE_BAD_KEYSET, false);
    };
    match association.current_key(context.state, 0) {
        Ok(_) => Ok(true),
        Err(e) => context.state.fail(context.teb, e, false),
    }
}

pub(crate) fn crypt_import_public_key_info_ex2(
    context: &mut ServiceContext<'_>,
    encoding: u32,
    info: u64,
    flags: u32,
    aux: u64,
    out: u64,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if encoding & X509_ASN_ENCODING == 0
        || flags != 0
        || aux != 0
        || info == 0
        || out == 0
        || context.memory.check_write(out, 8).is_err()
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let read_u32 = |offset| {
        info.checked_add(offset)
            .and_then(|ptr| context.memory.read_u32(ptr).ok())
    };
    let read_u64 = |offset| {
        info.checked_add(offset)
            .and_then(|ptr| context.memory.read_u64(ptr).ok())
    };
    let (Some(oid), Some(params_len), Some(params), Some(key_len), Some(key), Some(unused)) = (
        read_u64(0),
        read_u32(8),
        read_u64(16),
        read_u32(24),
        read_u64(32),
        read_u32(40),
    ) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if params_len > 128 || key_len > 1024 || key_len == 0 || unused != 0 {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some(oid) = chain::read_text(context.memory, oid, false, 64) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let oid = match oid.as_str() {
        "1.2.840.113549.1.1.1" => &[42, 134, 72, 134, 247, 13, 1, 1, 1][..],
        "1.2.840.10045.2.1" => &[42, 134, 72, 206, 61, 2, 1][..],
        "1.3.101.110" => &[43, 101, 110][..],
        _ => return fail(ERROR_NOT_SUPPORTED),
    };
    let (Some(params), Some(key)) = (
        read_guest_soft(context.memory, params, params_len as usize),
        read_guest_soft(context.memory, key, key_len as usize),
    ) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let mut bitstring = vec![0];
    bitstring.extend(key);
    let spki = pkcs12::sequence(&[
        pkcs12::sequence(&[pkcs12::tlv(6, oid), params]),
        pkcs12::tlv(3, &bitstring),
    ]);
    let key = match pkcs8::import_spki(&spki) {
        Ok(key) => key,
        Err(e) => return fail(error(e)),
    };
    let alg = match &key {
        CngKey::Rsa(_) => Algorithm::Rsa,
        CngKey::Ec(key) => match key.curve {
            Curve::P256 => Algorithm::EcdsaP256,
            Curve::P384 => Algorithm::EcdsaP384,
            Curve::X25519 => Algorithm::X25519,
        },
    };
    let handle = match super::super::advapi::bcrypt_import_public_key(context.state, key, alg) {
        Ok(handle) => handle,
        Err(e) => return fail(e),
    };
    context
        .memory
        .write_u64(out, handle)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

fn signed_data(
    cert: &Certificate,
    signing_key: &SigningKey,
    bytes: &[u8],
    detached: bool,
    include_cert: bool,
) -> xenora_tls::Result<Vec<u8>> {
    use pkcs12::{integer, sequence, tlv, unsigned_integer};
    let digest_alg = sequence(&[tlv(6, &[96, 134, 72, 1, 101, 3, 4, 2, 1]), tlv(5, &[])]);
    let oid_data = tlv(6, &[42, 134, 72, 134, 247, 13, 1, 7, 1]);
    let (signature_algorithm, oid, params) = match signing_key {
        SigningKey::Rsa { .. } => (
            SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256),
            &[42, 134, 72, 134, 247, 13, 1, 1, 1][..],
            tlv(5, &[]),
        ),
        SigningKey::P256(_) | SigningKey::P384(_) => (
            SignatureAlgorithm::Ecdsa(HashAlgorithm::Sha256),
            &[42, 134, 72, 206, 61, 4, 3, 2][..],
            vec![],
        ),
        // PKCS #7 signing in this profile is SHA-256 with RSA or ECDSA only.
        SigningKey::Ed25519(_) => return Err(xenora_tls::Error::Unsupported),
    };
    let signature = pk::sign(signing_key, signature_algorithm, bytes)?;
    pk::verify(&cert.public_key, signature_algorithm, bytes, &signature)?;
    let signer = sequence(&[
        integer(1),
        sequence(&[cert.issuer.clone(), unsigned_integer(&cert.serial)]),
        digest_alg.clone(),
        sequence(&[tlv(6, oid), params]),
        tlv(4, &signature),
    ]);
    let content = sequence(&[
        oid_data,
        if detached {
            vec![]
        } else {
            tlv(0xa0, &tlv(4, bytes))
        },
    ]);
    let signed = sequence(&[
        integer(1),
        tlv(0x31, &digest_alg),
        content,
        if include_cert {
            tlv(0xa0, &cert.der)
        } else {
            vec![]
        },
        tlv(0x31, &signer),
    ]);
    Ok(sequence(&[
        tlv(6, &[42, 134, 72, 134, 247, 13, 1, 7, 2]),
        tlv(0xa0, &signed),
    ]))
}

pub(crate) fn crypt_sign_message(
    context: &mut ServiceContext<'_>,
    para: u64,
    detached: bool,
    count: u32,
    data: u64,
    lengths: u64,
    out: u64,
    out_len: u64,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if count == 0 || count > 64 || out_len == 0 || context.memory.check_write(out_len, 4).is_err() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let read_u32 = |offset| {
        para.checked_add(offset)
            .and_then(|ptr| context.memory.read_u32(ptr).ok())
    };
    let read_u64 = |offset| {
        para.checked_add(offset)
            .and_then(|ptr| context.memory.read_u64(ptr).ok())
    };
    let (Some(size), Some(encoding), Some(signer), Some(hash_oid)) =
        (read_u32(0), read_u32(4), read_u64(8), read_u64(16))
    else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if !matches!(size, 120 | 152)
        || encoding & PKCS_7_ASN_ENCODING == 0
        || read_u32(24) != Some(0)
        || read_u64(40) != Some(0)
        || ![64, 80, 96, 112, 116]
            .into_iter()
            .all(|offset| read_u32(offset) == Some(0))
        || (size == 152
            && (![120, 144]
                .into_iter()
                .all(|offset| read_u64(offset) == Some(0))
                || read_u32(128) != Some(0)))
    {
        return fail(ERROR_NOT_SUPPORTED);
    }
    if chain::read_text(context.memory, hash_oid, false, 64).as_deref()
        != Some("2.16.840.1.101.3.4.2.1")
    {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let include_cert = match read_u32(48) {
        Some(0) => false,
        Some(1)
            if read_u64(56).and_then(|ptr| context.memory.read_u64(ptr).ok()) == Some(signer) =>
        {
            true
        }
        _ => return fail(ERROR_NOT_SUPPORTED),
    };
    let mut bytes = Vec::new();
    for i in 0..u64::from(count) {
        let (Some(ptr), Some(len)) = (
            data.checked_add(8 * i)
                .and_then(|p| context.memory.read_u64(p).ok()),
            lengths
                .checked_add(4 * i)
                .and_then(|p| context.memory.read_u32(p).ok()),
        ) else {
            return fail(ERROR_INVALID_PARAMETER);
        };
        if len as usize > MAX_PFX - bytes.len() {
            return fail(ERROR_NOT_ENOUGH_MEMORY);
        }
        let Some(chunk) = read_guest_soft(context.memory, ptr, len as usize) else {
            return fail(ERROR_INVALID_PARAMETER);
        };
        bytes.extend(chunk);
    }
    let (cert, key) = {
        let crypt = context.state.crypt32.lock().expect("crypt32 state");
        let Some(entry) = crypt.contexts.get(&signer) else {
            return fail(ERROR_INVALID_PARAMETER);
        };
        let Ok(cert) = Certificate::parse(&entry.der) else {
            return fail(ERROR_INVALID_DATA);
        };
        let key = if let Some(association) = &entry.pfx_key {
            match association.signing_key(context.state) {
                Ok(key) => key,
                Err(e) => return fail(e),
            }
        } else {
            let Some(key) = entry.signing_key.clone() else {
                return fail(NTE_BAD_KEYSET);
            };
            key
        };
        (cert, key)
    };
    let encoded = match signed_data(&cert, &key, &bytes, detached, include_cert) {
        Ok(bytes) => bytes,
        Err(_) => return fail(ERROR_INVALID_DATA),
    };
    let capacity = context.memory.read_u32(out_len).unwrap_or(0) as usize;
    context
        .memory
        .write_u32(out_len, encoded.len() as u32)
        .map_err(ExitReason::MemoryFault)?;
    if out != 0 {
        if capacity < encoded.len() {
            return fail(ERROR_MORE_DATA);
        }
        if context.memory.check_write(out, encoded.len()).is_err() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        context
            .memory
            .write_bytes(out, &encoded)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

pub(crate) fn crypt_export_public_key_info_from_bcrypt_key_handle(
    context: &mut ServiceContext<'_>,
    handle: u64,
    encoding: u32,
    requested_oid: u64,
    flags: u32,
    aux: u64,
    out: u64,
    out_len: u64,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if encoding & X509_ASN_ENCODING == 0
        || flags != 0
        || aux != 0
        || out_len == 0
        || context.memory.check_write(out_len, 4).is_err()
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let (_, key) = match super::super::advapi::bcrypt_key_material(context.state, handle) {
        Ok(value) => value,
        Err(e) => return fail(e),
    };
    let oid = match &key {
        CngKey::Rsa(_) => "1.2.840.113549.1.1.1",
        CngKey::Ec(key) => match key.curve {
            Curve::P256 | Curve::P384 => "1.2.840.10045.2.1",
            Curve::X25519 => "1.3.101.110",
        },
    };
    if requested_oid != 0
        && chain::read_text(context.memory, requested_oid, false, 64).as_deref() != Some(oid)
    {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let spki = match pkcs8::export_spki(&key) {
        Ok(value) => value,
        Err(e) => return fail(error(e)),
    };
    // The public key info contains an ANSI OID, DER parameters, and a
    // separate bit string payload in one caller-provided buffer.
    let parse = || -> xenora_cng::Result<(&[u8], &[u8])> {
        let mut outer = pkcs12::Der::new(&spki);
        let mut sequence = outer.sequence()?;
        outer.finish()?;
        let mut algorithm = sequence.sequence()?;
        algorithm.read(6)?;
        let params = if let Some(tag) = algorithm.peek() {
            algorithm.encoded(tag)?
        } else {
            &[]
        };
        algorithm.finish()?;
        let bitstring = sequence.read(3)?;
        sequence.finish()?;
        let (unused, bits) = bitstring
            .split_first()
            .ok_or(xenora_cng::Error::InvalidEncoding)?;
        if *unused != 0 {
            return Err(xenora_cng::Error::InvalidEncoding);
        }
        Ok((params, bits))
    };
    let (params, bits) = match parse() {
        Ok(value) => value,
        Err(e) => return fail(error(e)),
    };
    let oid_offset = 48usize;
    let params_offset = (oid_offset + oid.len() + 1).next_multiple_of(8);
    let bits_offset = (params_offset + params.len()).next_multiple_of(8);
    let size = bits_offset + bits.len();
    let capacity = context.memory.read_u32(out_len).unwrap_or(0) as usize;
    context
        .memory
        .write_u32(out_len, size as u32)
        .map_err(ExitReason::MemoryFault)?;
    if out == 0 {
        return Ok(true);
    }
    if capacity < size {
        return fail(ERROR_MORE_DATA);
    }
    if context.memory.check_write(out, size).is_err() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let mut output = vec![0u8; size];
    output[..8].copy_from_slice(&(out + oid_offset as u64).to_le_bytes());
    output[8..12].copy_from_slice(&(params.len() as u32).to_le_bytes());
    if !params.is_empty() {
        output[16..24].copy_from_slice(&(out + params_offset as u64).to_le_bytes());
    }
    output[24..28].copy_from_slice(&(bits.len() as u32).to_le_bytes());
    output[32..40].copy_from_slice(&(out + bits_offset as u64).to_le_bytes());
    output[oid_offset..oid_offset + oid.len()].copy_from_slice(oid.as_bytes());
    output[params_offset..params_offset + params.len()].copy_from_slice(params);
    output[bits_offset..].copy_from_slice(bits);
    context
        .memory
        .write_bytes(out, &output)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

const CMS_DATA: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 7, 1];
const CMS_ENVELOPED: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 7, 3];
const CMS_RSA: &[u8] = &[42, 134, 72, 134, 247, 13, 1, 1, 1];
const CMS_AES256: &[u8] = &[96, 134, 72, 1, 101, 3, 4, 1, 42];

fn enveloped_data(cert: &Certificate, bytes: &[u8]) -> xenora_cng::Result<Vec<u8>> {
    use pkcs12::{integer, sequence, tlv, unsigned_integer};
    let PublicKey::Rsa { modulus, exponent } = &cert.public_key else {
        return Err(xenora_cng::Error::Unsupported);
    };
    let rsa = xenora_cng::RsaKey {
        n: modulus.clone(),
        e: exponent.clone(),
        private: None,
    };
    let mut key = [0; 32];
    let mut iv = [0; 16];
    let mut random = |data: &mut [u8]| fill_random(data).map_err(|_| xenora_cng::Error::Entropy);
    random(&mut key)?;
    random(&mut iv)?;
    let result = (|| {
        let wrapped = rsa.encrypt_pkcs1(&key, &mut random)?;
        let ciphertext = xenora_cng::aes::encrypt_cbc(&key, &iv, bytes)?;
        let identity = sequence(&[cert.issuer.clone(), unsigned_integer(&cert.serial)]);
        let recipient = sequence(&[
            integer(0),
            identity,
            sequence(&[tlv(6, CMS_RSA), tlv(5, &[])]),
            tlv(4, &wrapped),
        ]);
        let encrypted = sequence(&[
            tlv(6, CMS_DATA),
            sequence(&[tlv(6, CMS_AES256), tlv(4, &iv)]),
            tlv(0x80, &ciphertext),
        ]);
        let message = sequence(&[integer(0), tlv(0x31, &recipient), encrypted]);
        Ok(sequence(&[tlv(6, CMS_ENVELOPED), tlv(0xa0, &message)]))
    })();
    key.fill(0);
    result
}

struct Enveloped<'a> {
    issuer: &'a [u8],
    serial: &'a [u8],
    wrapped: &'a [u8],
    iv: &'a [u8; 16],
    ciphertext: &'a [u8],
}

fn parse_enveloped(input: &[u8]) -> xenora_cng::Result<Enveloped<'_>> {
    use pkcs12::Der;
    use xenora_cng::Error;
    let mut outer = Der::new(input);
    let mut info = outer.sequence()?;
    outer.finish()?;
    if info.read(6)? != CMS_ENVELOPED {
        return Err(Error::Unsupported);
    }
    let mut wrapper = Der::new(info.read(0xa0)?);
    info.finish()?;
    let mut message = wrapper.sequence()?;
    wrapper.finish()?;
    if message.integer()? != 0 {
        return Err(Error::Unsupported);
    }
    let mut recipients = Der::new(message.read(0x31)?);
    let mut recipient = recipients.sequence()?;
    recipients.finish()?;
    if recipient.integer()? != 0 {
        return Err(Error::Unsupported);
    }
    let mut identity = recipient.sequence()?;
    let issuer = identity.encoded(0x30)?;
    let serial = identity.read(2)?;
    if serial.is_empty()
        || serial[0] & 128 != 0
        || (serial.len() > 1 && serial[0] == 0 && serial[1] & 128 == 0)
    {
        return Err(Error::InvalidEncoding);
    }
    let serial = if serial.len() > 1 && serial[0] == 0 {
        &serial[1..]
    } else {
        serial
    };
    identity.finish()?;
    let mut key_alg = recipient.sequence()?;
    if key_alg.read(6)? != CMS_RSA {
        return Err(Error::Unsupported);
    }
    if !key_alg.empty() && !key_alg.read(5)?.is_empty() {
        return Err(Error::InvalidEncoding);
    }
    key_alg.finish()?;
    let wrapped = recipient.read(4)?;
    recipient.finish()?;
    let mut encrypted = message.sequence()?;
    message.finish()?;
    if encrypted.read(6)? != CMS_DATA {
        return Err(Error::Unsupported);
    }
    let mut cipher = encrypted.sequence()?;
    if cipher.read(6)? != CMS_AES256 {
        return Err(Error::Unsupported);
    }
    let iv = cipher
        .read(4)?
        .try_into()
        .map_err(|_| Error::InvalidEncoding)?;
    cipher.finish()?;
    let ciphertext = encrypted.read(0x80)?;
    encrypted.finish()?;
    Ok(Enveloped {
        issuer,
        serial,
        wrapped,
        iv,
        ciphertext,
    })
}

pub(crate) fn crypt_encrypt_message(
    context: &mut ServiceContext<'_>,
    para: u64,
    count: u32,
    recipients: u64,
    data: u64,
    len: u32,
    out: u64,
    out_len: u64,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if count != 1
        || len as usize > MAX_PFX
        || out_len == 0
        || context.memory.check_write(out_len, 4).is_err()
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let read_u32 = |offset| {
        para.checked_add(offset)
            .and_then(|ptr| context.memory.read_u32(ptr).ok())
    };
    let read_u64 = |offset| {
        para.checked_add(offset)
            .and_then(|ptr| context.memory.read_u64(ptr).ok())
    };
    if read_u32(0) != Some(56)
        || !read_u32(4).is_some_and(|e| e & PKCS_7_ASN_ENCODING != 0)
        || ![8, 40]
            .into_iter()
            .all(|offset| read_u64(offset) == Some(0))
        || ![24, 48, 52]
            .into_iter()
            .all(|offset| read_u32(offset) == Some(0))
    {
        return fail(ERROR_NOT_SUPPORTED);
    }
    if read_u64(16)
        .and_then(|ptr| chain::read_text(context.memory, ptr, false, 64))
        .as_deref()
        != Some("2.16.840.1.101.3.4.1.42")
    {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let Ok(recipient) = context.memory.read_u64(recipients) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let Some(bytes) = read_guest_soft(context.memory, data, len as usize) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let cert = {
        let crypt = context.state.crypt32.lock().expect("crypt32 state");
        let Some(entry) = crypt.contexts.get(&recipient) else {
            return fail(ERROR_INVALID_PARAMETER);
        };
        let Ok(cert) = Certificate::parse(&entry.der) else {
            return fail(ERROR_INVALID_DATA);
        };
        cert
    };
    let encoded = match enveloped_data(&cert, &bytes) {
        Ok(value) => value,
        Err(e) => return fail(error(e)),
    };
    if encoded.len() > MAX_PFX {
        return fail(ERROR_NOT_ENOUGH_MEMORY);
    }
    let capacity = context.memory.read_u32(out_len).unwrap_or(0) as usize;
    context
        .memory
        .write_u32(out_len, encoded.len() as u32)
        .map_err(ExitReason::MemoryFault)?;
    if out != 0 {
        if capacity < encoded.len() {
            return fail(ERROR_MORE_DATA);
        }
        if context.memory.check_write(out, encoded.len()).is_err() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        context
            .memory
            .write_bytes(out, &encoded)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

pub(crate) fn crypt_decrypt_message(
    context: &mut ServiceContext<'_>,
    para: u64,
    data: u64,
    len: u32,
    out: u64,
    out_len: u64,
    cert_out: u64,
) -> Result<bool, ExitReason> {
    let fail = |e| context.state.fail(context.teb, e, false);
    if cert_out != 0 {
        if context.memory.check_write(cert_out, 8).is_err() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        context
            .memory
            .write_u64(cert_out, 0)
            .map_err(ExitReason::MemoryFault)?;
    }
    if len as usize > MAX_PFX
        || len == 0
        || (out_len == 0 && out != 0)
        || (out_len != 0 && context.memory.check_write(out_len, 4).is_err())
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let read_u32 = |offset| {
        para.checked_add(offset)
            .and_then(|ptr| context.memory.read_u32(ptr).ok())
    };
    let read_u64 = |offset| {
        para.checked_add(offset)
            .and_then(|ptr| context.memory.read_u64(ptr).ok())
    };
    let (Some(size), Some(encoding), Some(count), Some(stores)) =
        (read_u32(0), read_u32(4), read_u32(8), read_u64(16))
    else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if !matches!(size, 24 | 32)
        || encoding & PKCS_7_ASN_ENCODING == 0
        || count == 0
        || count > 64
        || (size == 32 && read_u32(24) != Some(0))
    {
        return fail(ERROR_NOT_SUPPORTED);
    }
    let Some(bytes) = read_guest_soft(context.memory, data, len as usize) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let encrypted = match parse_enveloped(&bytes) {
        Ok(value) => value,
        Err(e) => return fail(error(e)),
    };
    let (certificate, association, store, cert_index) = {
        let crypt = context.state.crypt32.lock().expect("crypt32 state");
        let mut matched = None;
        for index in 0..u64::from(count) {
            let Some(handle) = stores
                .checked_add(8 * index)
                .and_then(|ptr| context.memory.read_u64(ptr).ok())
            else {
                return fail(ERROR_INVALID_PARAMETER);
            };
            let Some(store) = crypt.stores.get(&handle) else {
                return fail(ERROR_INVALID_PARAMETER);
            };
            for (cert_index, der) in store.certs.iter().enumerate() {
                let Some(association) = store.pfx_keys.get(der) else {
                    continue;
                };
                let Ok(cert) = Certificate::parse(der) else {
                    continue;
                };
                if cert.issuer == encrypted.issuer && cert.serial == encrypted.serial {
                    if matched.is_some() {
                        return fail(ERROR_INVALID_DATA);
                    }
                    matched = Some((cert, association.clone(), handle, cert_index));
                }
            }
        }
        let Some(pair) = matched else {
            return fail(NTE_BAD_KEYSET);
        };
        pair
    };
    let key = match association.current_key(context.state, DECRYPT) {
        Ok(key) => key,
        Err(e) => return fail(e),
    };
    let CngKey::Rsa(key) = key else {
        return fail(ERROR_NOT_SUPPORTED);
    };
    let mut secret = match key.decrypt_pkcs1(encrypted.wrapped) {
        Ok(key) => key,
        Err(_) => return fail(ERROR_INVALID_DATA),
    };
    if secret.len() != 32 {
        secret.fill(0);
        return fail(ERROR_INVALID_DATA);
    }
    let plaintext = xenora_cng::aes::decrypt_cbc(&secret, encrypted.iv, encrypted.ciphertext);
    secret.fill(0);
    let mut plaintext = match plaintext {
        Ok(value) => value,
        Err(_) => return fail(ERROR_INVALID_DATA),
    };
    let capacity = context.memory.read_u32(out_len).unwrap_or(0) as usize;
    if out_len != 0 {
        context
            .memory
            .write_u32(out_len, plaintext.len() as u32)
            .map_err(ExitReason::MemoryFault)?;
    }
    let result = (|| {
        if out != 0 {
            if capacity < plaintext.len() {
                return fail(ERROR_MORE_DATA);
            }
            if context.memory.check_write(out, plaintext.len()).is_err() {
                return fail(ERROR_INVALID_PARAMETER);
            }
        }
        if cert_out != 0 {
            let cert = {
                let mut crypt = context.state.crypt32.lock().expect("crypt32 state");
                create_context(
                    context.state,
                    context.memory,
                    &mut crypt,
                    store,
                    cert_index,
                    X509_ASN_ENCODING,
                    &certificate.der,
                )?
            };
            if cert == 0 {
                return fail(ERROR_NOT_ENOUGH_MEMORY);
            }
            context
                .memory
                .write_u64(cert_out, cert)
                .map_err(ExitReason::MemoryFault)?;
        }
        if out != 0 {
            context
                .memory
                .write_bytes(out, &plaintext)
                .map_err(ExitReason::MemoryFault)?;
        }
        Ok(true)
    })();
    plaintext.fill(0);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_policy_and_signed_data_certificate_inclusion() {
        let cert =
            Certificate::parse(include_bytes!("../../../../../fixtures/pki/server.der")).unwrap();
        let scalar = include_bytes!("../../../../../fixtures/pki/server-p256.key");
        let key = CngKey::Ec(xenora_cng::EcKey::from_private(Curve::P256, scalar).unwrap());
        assert_eq!(certificate_usage(&cert, &key), SIGN);
        let mut restricted = cert.clone();
        restricted.key_usage = Some(1 << 4);
        assert_eq!(certificate_usage(&restricted, &key), 0);
        let signing = SigningKey::P256(*scalar);
        for include_cert in [false, true] {
            let bytes = signed_data(&cert, &signing, b"fixture", false, include_cert).unwrap();
            let mut outer = pkcs12::Der::new(&bytes);
            let mut info = outer.sequence().unwrap();
            info.read(6).unwrap();
            let mut wrapper = pkcs12::Der::new(info.read(0xa0).unwrap());
            let mut signed = wrapper.sequence().unwrap();
            signed.integer().unwrap();
            signed.read(0x31).unwrap();
            signed.sequence().unwrap();
            assert_eq!(signed.peek() == Some(0xa0), include_cert);
            if include_cert {
                assert_eq!(signed.read(0xa0).unwrap(), cert.der);
            }
            signed.read(0x31).unwrap();
            signed.finish().unwrap();
        }
    }

    #[test]
    fn cms_enveloped_data_openssl_interop() {
        let cert = Certificate::parse(include_bytes!("../../../../../fixtures/pki/server-rsa.der"))
            .unwrap();
        let bags = pkcs12::import(
            include_bytes!("../../../../cng/tests/fixtures/pfx-modern.p12"),
            "xenora",
        )
        .unwrap();
        let Bag::PrivateKey { pkcs8, .. } = &bags[1] else {
            panic!("missing RSA private key")
        };
        let CngKey::Rsa(key) = pkcs8::import_pkcs8(pkcs8).unwrap() else {
            panic!("expected RSA")
        };
        let plaintext = include_bytes!("../../../../../fixtures/pki/message.bin");
        let generated = enveloped_data(&cert, plaintext).unwrap();
        let independent = include_bytes!("../../../../cng/tests/fixtures/enveloped.der");
        for bytes in [independent.as_slice(), generated.as_slice()] {
            let envelope = parse_enveloped(bytes).unwrap();
            assert_eq!(cert.issuer, envelope.issuer);
            assert_eq!(cert.serial, envelope.serial);
            let secret = key.decrypt_pkcs1(envelope.wrapped).unwrap();
            assert_eq!(secret.len(), 32);
            assert_eq!(
                xenora_cng::aes::decrypt_cbc(&secret, envelope.iv, envelope.ciphertext).unwrap(),
                plaintext
            );
        }
        let mut damaged = independent.to_vec();
        damaged[0] = 0;
        assert!(parse_enveloped(&damaged).is_err());
    }
}

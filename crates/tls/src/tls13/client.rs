// SPDX-License-Identifier: GPL-3.0-or-later
//! The client handshake of RFC 8446 section 4.
use super::codec::{self, Reader, extension, find, put8, put16};
use super::{
    ClientConfig, Core, GROUP_SECP256R1, GROUP_X25519, Identity, SIGNATURE_SCHEMES, Session, Stage,
    Suite, certificate_body, parse_certificate_body, public_share, schedule, shared_secret,
    sign_transcript, verify_signature,
};
use crate::x509::{self, Certificate, Purpose};
use crate::{Error, Result};

#[derive(Clone)]
pub(super) struct Client {
    pub(super) server_name: String,
    roots: Vec<Certificate>,
    now: i64,
    pub(super) random: [u8; 32],
    pub(super) session_id: Vec<u8>,
    pub(super) x25519: [u8; 32],
    pub(super) p256: [u8; 32],
    pub(super) suites: Vec<Suite>,
    pub(super) groups: Vec<u16>,
    /// The group of the key share currently offered.
    pub(super) share: u16,
    pub(super) alpn: Vec<Vec<u8>>,
    offer_tls12: bool,
    identity: Option<Identity>,
    /// The ticket offered in the current ClientHello.
    pub(super) offered: Option<Session>,
    cookie: Option<Vec<u8>>,
    /// Extension types of the last ClientHello; a peer may answer only these.
    pub(super) sent: Vec<u16>,
    /// The signature schemes of a CertificateRequest.
    requested: Option<Vec<u16>>,
    /// Always set; only the RFC 8448 replay clears it, as that trace's
    /// certificate has no subject alternative name.
    pub(super) check_name: bool,
    pub(super) received: Option<Session>,
}

impl Client {
    pub fn new(config: ClientConfig) -> Result<Self> {
        let address = config.server_name.parse::<std::net::IpAddr>().is_ok();
        if !address && !codec::valid_dns_name(&config.server_name) {
            return Err(Error::InvalidInput);
        }
        if config.roots.len() > 64 || config.suites.len() > Suite::ALL.len() {
            return Err(Error::Limit);
        }
        let share = *config.groups.first().ok_or(Error::InvalidInput)?;
        if config.suites.is_empty()
            || config
                .groups
                .iter()
                .any(|group| ![GROUP_X25519, GROUP_SECP256R1].contains(group))
        {
            return Err(Error::InvalidInput);
        }
        codec::encode_protocol_names(&config.alpn)?;
        if let Some(identity) = &config.identity {
            identity.check()?;
        }
        // A ticket is offered only while the chain it was issued under is
        // still acceptable for this name.
        let offered = config.session.filter(|session| {
            session.server_name == config.server_name
                && session.usable_at(config.now)
                && config
                    .suites
                    .iter()
                    .any(|s| s.hash() == session.suite.hash())
                && session
                    .peer_chain
                    .split_first()
                    .is_some_and(|(leaf, rest)| {
                        x509::verify_chain(
                            leaf,
                            rest,
                            &config.roots,
                            config.now,
                            Purpose::ServerAuth,
                            Some(&config.server_name),
                        )
                        .is_ok()
                    })
        });
        let mut digest = b"xenora legacy session id".to_vec();
        digest.extend_from_slice(&config.random);
        Ok(Self {
            server_name: config.server_name,
            roots: config.roots,
            now: config.now,
            random: config.random,
            session_id: crate::pk::HashAlgorithm::Sha256.digest(&digest),
            x25519: config.x25519,
            p256: config.p256,
            suites: config.suites,
            groups: config.groups,
            share,
            alpn: config.alpn,
            offer_tls12: config.offer_tls12,
            identity: config.identity,
            offered,
            cookie: None,
            sent: Vec::new(),
            requested: None,
            check_name: true,
            received: None,
        })
    }

    fn uses_sni(&self) -> bool {
        self.server_name.parse::<std::net::IpAddr>().is_err()
    }

    /// Encode the ClientHello, computing the PSK binder over `transcript`.
    fn hello(&mut self, transcript: &[u8]) -> Result<Vec<u8>> {
        let mut body = vec![3, 3];
        body.extend_from_slice(&self.random);
        put8(&mut body, &self.session_id)?;
        let mut suites: Vec<u8> = self
            .suites
            .iter()
            .flat_map(|suite| suite.id().to_be_bytes())
            .collect();
        if self.offer_tls12 {
            // The two ECDHE AES-128-GCM suites, then the renegotiation SCSV.
            suites.extend_from_slice(&[0xc0, 0x2b, 0xc0, 0x2f, 0x00, 0xff]);
        }
        put16(&mut body, &suites)?;
        body.extend_from_slice(&[1, 0]);

        let mut list: Vec<(u16, Vec<u8>)> = Vec::new();
        if self.uses_sni() {
            let mut host = vec![0];
            put16(&mut host, self.server_name.as_bytes())?;
            let mut names = Vec::new();
            put16(&mut names, &host)?;
            list.push((codec::EXT_SERVER_NAME, names));
        }
        if self.offer_tls12 {
            list.push((codec::EXT_SUPPORTED_VERSIONS, vec![4, 3, 4, 3, 3]));
            list.push((codec::EXT_EC_POINT_FORMATS, vec![1, 0]));
        } else {
            list.push((codec::EXT_SUPPORTED_VERSIONS, vec![2, 3, 4]));
        }
        let words = |values: &[u16]| -> Result<Vec<u8>> {
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
            let mut out = Vec::new();
            put16(&mut out, &bytes)?;
            Ok(out)
        };
        list.push((codec::EXT_SUPPORTED_GROUPS, words(&self.groups)?));
        list.push((codec::EXT_SIGNATURE_ALGORITHMS, words(&SIGNATURE_SCHEMES)?));
        let mut entry = self.share.to_be_bytes().to_vec();
        put16(
            &mut entry,
            &public_share(self.share, &self.x25519, &self.p256)?,
        )?;
        let mut shares = Vec::new();
        put16(&mut shares, &entry)?;
        list.push((codec::EXT_KEY_SHARE, shares));
        // psk_dhe_ke only: resumption always repeats the key exchange.
        list.push((codec::EXT_PSK_KEY_EXCHANGE_MODES, vec![1, 1]));
        if !self.alpn.is_empty() {
            list.push((codec::EXT_ALPN, codec::encode_protocol_names(&self.alpn)?));
        }
        if let Some(cookie) = &self.cookie {
            let mut data = Vec::new();
            put16(&mut data, cookie)?;
            list.push((codec::EXT_COOKIE, data));
        }
        let mut binder_length = 0;
        if let Some(session) = &self.offered {
            binder_length = session.suite.hash().digest(&[]).len();
            let mut identity = Vec::new();
            put16(&mut identity, &session.ticket)?;
            identity.extend_from_slice(&session.obfuscated_age(self.now).to_be_bytes());
            let mut data = Vec::new();
            put16(&mut data, &identity)?;
            let mut binders = Vec::new();
            put8(&mut binders, &vec![0; binder_length])?;
            put16(&mut data, &binders)?;
            // pre_shared_key must be the last extension.
            list.push((codec::EXT_PRE_SHARED_KEY, data));
        }
        self.sent = list.iter().map(|(kind, _)| *kind).collect();
        let mut extensions = Vec::new();
        for (kind, data) in &list {
            extension(&mut extensions, *kind, data)?;
        }
        put16(&mut body, &extensions)?;

        if let Some(session) = &self.offered {
            let hash = session.suite.hash();
            // The binders list (length, entry length, entry) ends the message.
            let mut message = codec::message(codec::CLIENT_HELLO, &body)?;
            let truncated = message.len() - binder_length - 3;
            let mut covered = transcript.to_vec();
            covered.extend_from_slice(&message[..truncated]);
            let binder = schedule::binder(hash, &session.psk, &covered)?;
            message.truncate(message.len() - binder_length);
            message.extend(binder);
            body = message.split_off(4);
        }
        Ok(body)
    }

    pub fn send_hello(&mut self, core: &mut Core, out: &mut Vec<u8>) -> Result<()> {
        core.server_name = self.uses_sni().then(|| self.server_name.clone());
        let body = self.hello(&core.transcript)?;
        core.send(codec::CLIENT_HELLO, &body, out)
    }

    pub fn handle(&mut self, core: &mut Core, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let body = &message[4..];
        match (core.stage, message[0]) {
            (Stage::ServerHello, codec::SERVER_HELLO) => self.server_hello(core, message, out),
            (Stage::EncryptedExtensions, codec::ENCRYPTED_EXTENSIONS) => {
                self.encrypted_extensions(core, body)?;
                core.append(message)
            }
            (Stage::CertificateOrRequest, codec::CERTIFICATE_REQUEST) => {
                self.certificate_request(body)?;
                core.stage = Stage::Certificate;
                core.append(message)
            }
            (Stage::CertificateOrRequest | Stage::Certificate, codec::CERTIFICATE) => {
                self.certificate(core, body)?;
                core.stage = Stage::CertificateVerify;
                core.append(message)
            }
            (Stage::CertificateVerify, codec::CERTIFICATE_VERIFY) => {
                let leaf = core.peer_chain.first().ok_or(Error::InvalidState)?;
                verify_signature(
                    true,
                    body,
                    leaf,
                    &SIGNATURE_SCHEMES[..6],
                    core.hash()?,
                    &core.transcript,
                )?;
                core.stage = Stage::Finished;
                core.append(message)
            }
            (Stage::Finished, codec::FINISHED) => self.finished(core, message, out),
            _ => Err(Error::InvalidState),
        }
    }

    fn server_hello(&mut self, core: &mut Core, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let mut reader = Reader(&message[4..]);
        let version = reader.u16()?;
        let random = reader.take(32)?;
        let session_id = reader.vec8()?;
        let suite = reader.u16()?;
        let compression = reader.byte()?;
        let extensions = if reader.is_empty() {
            Vec::new()
        } else {
            codec::extensions(reader.vec16()?)?
        };
        reader.end()?;
        let selected = find(&extensions, codec::EXT_SUPPORTED_VERSIONS);
        if selected != Some(&[3, 4]) {
            if selected.is_none()
                && (random[24..] == codec::DOWNGRADE_TLS12
                    || random[24..] == codec::DOWNGRADE_TLS11)
            {
                return Err(Error::Downgrade);
            }
            return Err(Error::Unsupported);
        }
        if version != 0x0303 || session_id != self.session_id || compression != 0 {
            return Err(Error::IllegalParameter);
        }
        let suite = Suite::from_id(suite)
            .filter(|suite| self.suites.contains(suite))
            .ok_or(Error::IllegalParameter)?;
        if core.retried && core.suite != Some(suite) {
            return Err(Error::IllegalParameter);
        }
        core.suite = Some(suite);
        if random == codec::RETRY_RANDOM {
            return self.retry(core, message, &extensions, out);
        }
        if extensions.iter().any(|(kind, _)| {
            ![
                codec::EXT_SUPPORTED_VERSIONS,
                codec::EXT_KEY_SHARE,
                codec::EXT_PRE_SHARED_KEY,
            ]
            .contains(kind)
        }) {
            return Err(Error::IllegalParameter);
        }
        let mut share =
            Reader(find(&extensions, codec::EXT_KEY_SHARE).ok_or(Error::IllegalParameter)?);
        let group = share.u16()?;
        let peer = share.vec16()?;
        share.end()?;
        if group != self.share {
            return Err(Error::IllegalParameter);
        }
        let shared = shared_secret(group, &self.x25519, &self.p256, peer)?;
        core.group = Some(group);
        let psk = match find(&extensions, codec::EXT_PRE_SHARED_KEY) {
            Some(data) => {
                let session = self.offered.as_ref().ok_or(Error::IllegalParameter)?;
                if data != [0, 0] || session.suite.hash() != suite.hash() {
                    return Err(Error::IllegalParameter);
                }
                core.resumed = true;
                core.peer_chain = session.peer_chain.clone();
                Some(session.psk.clone())
            }
            None => None,
        };
        core.append(message)?;
        core.start_schedule(psk.as_deref())?;
        core.advance(Some(&shared))?;
        core.client_handshake = core.derive("c hs traffic")?;
        core.server_handshake = core.derive("s hs traffic")?;
        core.require_boundary()?;
        core.read = Some(core.protection(core.server_handshake.clone())?);
        core.stage = Stage::EncryptedExtensions;
        Ok(())
    }

    fn retry(
        &mut self,
        core: &mut Core,
        message: &[u8],
        extensions: &[(u16, &[u8])],
        out: &mut Vec<u8>,
    ) -> Result<()> {
        if core.retried {
            return Err(Error::InvalidState);
        }
        core.require_boundary()?;
        if extensions.iter().any(|(kind, _)| {
            ![
                codec::EXT_SUPPORTED_VERSIONS,
                codec::EXT_KEY_SHARE,
                codec::EXT_COOKIE,
            ]
            .contains(kind)
        }) {
            return Err(Error::IllegalParameter);
        }
        let group = match find(extensions, codec::EXT_KEY_SHARE) {
            Some(data) => {
                let mut reader = Reader(data);
                let group = reader.u16()?;
                reader.end()?;
                // It must name an offered group whose share was not sent.
                if group == self.share || !self.groups.contains(&group) {
                    return Err(Error::IllegalParameter);
                }
                Some(group)
            }
            None => None,
        };
        if let Some(data) = find(extensions, codec::EXT_COOKIE) {
            let mut reader = Reader(data);
            let cookie = reader.vec16()?;
            reader.end()?;
            if cookie.is_empty() {
                return Err(Error::InvalidRecord);
            }
            self.cookie = Some(cookie.to_vec());
        } else if group.is_none() {
            // A retry that changes nothing is refused.
            return Err(Error::IllegalParameter);
        }
        if let Some(group) = group {
            self.share = group;
        }
        core.retried = true;
        core.collapse_transcript()?;
        core.append(message)?;
        let hash = core.hash()?;
        self.offered = self
            .offered
            .take()
            .filter(|session| session.suite.hash() == hash);
        core.send_ccs(out);
        let body = self.hello(&core.transcript)?;
        core.send(codec::CLIENT_HELLO, &body, out)
    }

    fn encrypted_extensions(&mut self, core: &mut Core, body: &[u8]) -> Result<()> {
        let mut reader = Reader(body);
        let extensions = codec::extensions(reader.vec16()?)?;
        reader.end()?;
        for (kind, data) in &extensions {
            if !self.sent.contains(kind)
                || [
                    codec::EXT_KEY_SHARE,
                    codec::EXT_PRE_SHARED_KEY,
                    codec::EXT_SUPPORTED_VERSIONS,
                    codec::EXT_SIGNATURE_ALGORITHMS,
                    codec::EXT_PSK_KEY_EXCHANGE_MODES,
                ]
                .contains(kind)
            {
                return Err(Error::IllegalParameter);
            }
            match *kind {
                codec::EXT_SERVER_NAME if !data.is_empty() => {
                    return Err(Error::InvalidRecord);
                }
                codec::EXT_ALPN => {
                    let names = codec::protocol_names(data)?;
                    if names.len() != 1 || !self.alpn.contains(&names[0]) {
                        return Err(Error::NoApplicationProtocol);
                    }
                    core.alpn = Some(names[0].clone());
                }
                _ => {}
            }
        }
        core.stage = if core.resumed {
            Stage::Finished
        } else {
            Stage::CertificateOrRequest
        };
        Ok(())
    }

    fn certificate_request(&mut self, body: &[u8]) -> Result<()> {
        let mut reader = Reader(body);
        if !reader.vec8()?.is_empty() {
            return Err(Error::IllegalParameter);
        }
        let extensions = codec::extensions(reader.vec16()?)?;
        reader.end()?;
        let schemes =
            find(&extensions, codec::EXT_SIGNATURE_ALGORITHMS).ok_or(Error::IllegalParameter)?;
        self.requested = Some(codec::u16_list(schemes)?);
        Ok(())
    }

    fn certificate(&mut self, core: &mut Core, body: &[u8]) -> Result<()> {
        let certificates = parse_certificate_body(body)?;
        let (leaf, intermediates) = certificates.split_first().ok_or(Error::InvalidRecord)?;
        core.peer_chain = x509::verify_chain(
            leaf,
            intermediates,
            &self.roots,
            self.now,
            Purpose::ServerAuth,
            self.check_name.then_some(self.server_name.as_str()),
        )?;
        Ok(())
    }

    fn finished(&mut self, core: &mut Core, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let secret = core.server_handshake.clone();
        core.check_finished(&message[4..], &secret)?;
        core.append(message)?;
        core.require_boundary()?;
        core.peer_finished = true;
        core.advance(None)?;
        let client_application = core.derive("c ap traffic")?;
        let server_application = core.derive("s ap traffic")?;
        core.read = Some(core.protection(server_application)?);

        core.send_ccs(out);
        core.write = Some(core.protection(core.client_handshake.clone())?);
        if let Some(schemes) = self.requested.take() {
            // Without a usable identity an empty Certificate is sent and the
            // server decides whether that is acceptable.
            let identity = self.identity.as_ref().filter(|identity| {
                let public = &identity.certificates[0].public_key;
                schemes.iter().any(|s| super::scheme_fits(*s, public))
            });
            let chain = identity.map_or(&[][..], |identity| &identity.certificates);
            core.send(codec::CERTIFICATE, &certificate_body(chain)?, out)?;
            if let Some(identity) = identity {
                let body =
                    sign_transcript(false, identity, &schemes, core.hash()?, &core.transcript)?;
                core.send(codec::CERTIFICATE_VERIFY, &body, out)?;
            }
        }
        let secret = core.client_handshake.clone();
        let verify = schedule::finished_mac(core.hash()?, &secret, &core.transcript)?;
        core.send(codec::FINISHED, &verify, out)?;
        core.write = Some(core.protection(client_application)?);
        core.resumption = core.derive("res master")?;
        core.stage = Stage::Connected;
        Ok(())
    }

    pub fn new_session(&mut self, core: &Core, body: &[u8]) -> Result<()> {
        let mut reader = Reader(body);
        let lifetime = reader.u32()?;
        let age_add = reader.u32()?;
        let nonce = reader.vec8()?;
        let ticket = reader.vec16()?;
        codec::extensions(reader.vec16()?)?;
        reader.end()?;
        if ticket.is_empty() {
            return Err(Error::InvalidRecord);
        }
        if lifetime > super::ticket::MAX_LIFETIME {
            return Err(Error::IllegalParameter);
        }
        if lifetime == 0 {
            return Ok(());
        }
        let hash = core.hash()?;
        let psk = super::hkdf_expand_label(
            hash,
            &core.resumption,
            "resumption",
            nonce,
            hash.digest(&[]).len(),
        )?;
        self.received = Some(Session {
            server_name: self.server_name.clone(),
            suite: core.suite.ok_or(Error::InvalidState)?,
            psk,
            ticket: ticket.to_vec(),
            age_add,
            lifetime,
            received_at: self.now,
            peer_chain: core.peer_chain.clone(),
        });
        Ok(())
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
//! The server handshake of RFC 8446 section 4.
use super::codec::{self, Reader, extension, find, put8, put16};
use super::ticket;
use super::{
    Core, GROUP_SECP256R1, GROUP_X25519, SIGNATURE_SCHEMES, ServerConfig, Stage, Suite,
    certificate_body, parse_certificate_body, public_share, schedule, shared_secret,
    sign_transcript, verify_signature,
};
use crate::x509::{self, Purpose};
use crate::{Error, Result};

const TICKET_LIFETIME: u32 = 7200;

#[derive(Clone)]
pub(super) struct Server {
    config: ServerConfig,
    /// The parts of the first ClientHello that a second one may not change.
    first: Option<Vec<u8>>,
    /// Whether the client can use tickets (psk_dhe_ke).
    tickets: bool,
    client_application: Vec<u8>,
}

struct Hello<'a> {
    random: &'a [u8],
    session_id: &'a [u8],
    suites: Vec<u16>,
    extensions: Vec<(u16, &'a [u8])>,
}

impl<'a> Hello<'a> {
    fn parse(body: &'a [u8]) -> Result<Self> {
        let mut reader = Reader(body);
        if reader.u16()? != 0x0303 {
            return Err(Error::Unsupported);
        }
        let random = reader.take(32)?;
        let session_id = reader.vec8()?;
        if session_id.len() > 32 {
            return Err(Error::InvalidRecord);
        }
        let suites = codec::words(reader.vec16()?)?;
        let compression = reader.vec8()?;
        let extensions = if reader.is_empty() {
            Vec::new()
        } else {
            codec::extensions(reader.vec16()?)?
        };
        reader.end()?;
        let versions =
            find(&extensions, codec::EXT_SUPPORTED_VERSIONS).ok_or(Error::Unsupported)?;
        let mut list = Reader(versions);
        let versions = codec::words(list.vec8()?)?;
        list.end()?;
        if !versions.contains(&0x0304) {
            return Err(Error::Unsupported);
        }
        if compression != [0] {
            return Err(Error::IllegalParameter);
        }
        if extensions
            .iter()
            .position(|(kind, _)| *kind == codec::EXT_PRE_SHARED_KEY)
            .is_some_and(|at| at + 1 != extensions.len())
        {
            return Err(Error::IllegalParameter);
        }
        Ok(Self {
            random,
            session_id,
            suites,
            extensions,
        })
    }

    /// Everything a ClientHello may not change after a HelloRetryRequest.
    fn fixed(&self) -> Vec<u8> {
        let mut fixed = self.random.to_vec();
        fixed.extend_from_slice(self.session_id);
        fixed.extend(self.suites.iter().flat_map(|suite| suite.to_be_bytes()));
        for (kind, data) in &self.extensions {
            if ![
                codec::EXT_KEY_SHARE,
                codec::EXT_PRE_SHARED_KEY,
                codec::EXT_EARLY_DATA,
                codec::EXT_COOKIE,
                codec::EXT_PADDING,
            ]
            .contains(kind)
            {
                fixed.extend_from_slice(&kind.to_be_bytes());
                fixed.extend_from_slice(&(data.len() as u16).to_be_bytes());
                fixed.extend_from_slice(data);
            }
        }
        fixed
    }
}

fn parse_server_name(data: &[u8]) -> Result<String> {
    let mut outer = Reader(data);
    let mut names = Reader(outer.vec16()?);
    outer.end()?;
    if names.byte()? != 0 {
        return Err(Error::IllegalParameter);
    }
    let name = std::str::from_utf8(names.vec16()?).map_err(|_| Error::IllegalParameter)?;
    names.end()?;
    if !codec::valid_dns_name(name) || name.parse::<std::net::IpAddr>().is_ok() {
        return Err(Error::IllegalParameter);
    }
    Ok(name.to_ascii_lowercase())
}

fn parse_shares<'a>(data: &'a [u8], groups: &[u16]) -> Result<Vec<(u16, &'a [u8])>> {
    let mut outer = Reader(data);
    let mut list = Reader(outer.vec16()?);
    outer.end()?;
    let mut shares: Vec<(u16, &[u8])> = Vec::new();
    while !list.is_empty() {
        let group = list.u16()?;
        let key = list.vec16()?;
        if !groups.contains(&group) || shares.iter().any(|(seen, _)| *seen == group) {
            return Err(Error::IllegalParameter);
        }
        if key.is_empty() || shares.len() >= 8 {
            return Err(Error::InvalidRecord);
        }
        shares.push((group, key));
    }
    Ok(shares)
}

/// A resumption accepted from a ticket.
struct Resumption {
    state: ticket::State,
    index: u16,
}

impl Server {
    pub fn new(config: ServerConfig) -> Result<Self> {
        config.identity.check()?;
        if config.suites.is_empty()
            || config.groups.is_empty()
            || config
                .groups
                .iter()
                .any(|group| ![GROUP_X25519, GROUP_SECP256R1].contains(group))
        {
            return Err(Error::InvalidInput);
        }
        if config
            .client_auth
            .as_ref()
            .is_some_and(|auth| auth.roots.len() > 64)
        {
            return Err(Error::Limit);
        }
        codec::encode_protocol_names(&config.alpn)?;
        Ok(Self {
            config,
            first: None,
            tickets: false,
            client_application: Vec::new(),
        })
    }

    pub fn handle(&mut self, core: &mut Core, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let body = &message[4..];
        match (core.stage, message[0]) {
            (Stage::ClientHello, codec::CLIENT_HELLO) => self.client_hello(core, message, out),
            (Stage::ClientCertificate, codec::CERTIFICATE) => {
                self.client_certificate(core, body)?;
                core.append(message)
            }
            (Stage::ClientCertificateVerify, codec::CERTIFICATE_VERIFY) => {
                let leaf = core.peer_chain.first().ok_or(Error::InvalidState)?;
                verify_signature(
                    false,
                    body,
                    leaf,
                    &SIGNATURE_SCHEMES[..6],
                    core.hash()?,
                    &core.transcript,
                )?;
                core.stage = Stage::ClientFinished;
                core.append(message)
            }
            (Stage::ClientFinished, codec::FINISHED) => self.finished(core, message, out),
            _ => Err(Error::InvalidState),
        }
    }

    fn select_alpn(&self, extensions: &[(u16, &[u8])]) -> Result<Option<Vec<u8>>> {
        let Some(data) = find(extensions, codec::EXT_ALPN) else {
            return Ok(None);
        };
        let offered = codec::protocol_names(data)?;
        if self.config.alpn.is_empty() {
            return Ok(None);
        }
        self.config
            .alpn
            .iter()
            .find(|name| offered.contains(name))
            .map(|name| Some(name.clone()))
            .ok_or(Error::NoApplicationProtocol)
    }

    /// The first acceptable ticket whose binder verifies.
    fn resumption(
        &self,
        core: &mut Core,
        hello: &Hello<'_>,
        message: &[u8],
        suite: Suite,
        server_name: Option<&str>,
    ) -> Result<Option<Resumption>> {
        let Some(data) = find(&hello.extensions, codec::EXT_PRE_SHARED_KEY) else {
            return Ok(None);
        };
        let mut reader = Reader(data);
        let mut identities = Reader(reader.vec16()?);
        let binder_list = reader.vec16()?;
        reader.end()?;
        let mut binders = Reader(binder_list);
        let modes = find(&hello.extensions, codec::EXT_PSK_KEY_EXCHANGE_MODES)
            .ok_or(Error::IllegalParameter)?;
        let mut modes_reader = Reader(modes);
        let dhe = modes_reader.vec8()?.contains(&1);
        modes_reader.end()?;
        let mut accepted = None;
        let mut index = 0u16;
        while !identities.is_empty() {
            if index >= 8 {
                return Err(Error::Limit);
            }
            let identity = identities.vec16()?;
            identities.u32()?;
            let binder = binders.vec8()?;
            if accepted.is_none()
                && dhe
                && let Some(key) = &self.config.ticket_key
                && let Some(state) = ticket::State::open(key, identity)
                && self.acceptable(&state, suite, server_name)
            {
                accepted = Some((Resumption { state, index }, binder));
            }
            index += 1;
        }
        // Every identity has exactly one binder.
        binders.end()?;
        if index == 0 {
            return Err(Error::InvalidRecord);
        }
        let Some((resumption, binder)) = accepted else {
            return Ok(None);
        };
        let hash = suite.hash();
        let truncated = message.len() - binder_list.len() - 2;
        let mut covered = core.transcript.clone();
        covered.extend_from_slice(&message[..truncated]);
        let expected = schedule::binder(hash, &resumption.state.psk, &covered)?;
        if !schedule::equal(&expected, binder) {
            core.alert = Some(51);
            return Err(Error::BadDigest);
        }
        Ok(Some(resumption))
    }

    fn acceptable(&self, state: &ticket::State, suite: Suite, server_name: Option<&str>) -> bool {
        let age = self.config.now.saturating_sub(state.issued_at);
        if age < 0
            || age >= i64::from(state.lifetime)
            || state.suite.hash() != suite.hash()
            || state.server_name.as_deref() != server_name
        {
            return false;
        }
        match &self.config.client_auth {
            // The client identity bound to the ticket must still verify.
            Some(auth) => match state.client_chain.split_first() {
                Some((leaf, rest)) => x509::verify_chain(
                    leaf,
                    rest,
                    &auth.roots,
                    self.config.now,
                    Purpose::ClientAuth,
                    None,
                )
                .is_ok(),
                None => !auth.required,
            },
            None => true,
        }
    }

    fn client_hello(&mut self, core: &mut Core, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        core.require_boundary()?;
        let hello = Hello::parse(&message[4..])?;
        if let Some(first) = &self.first
            && *first != hello.fixed()
        {
            return Err(Error::IllegalParameter);
        }
        let offers: Vec<Suite> = self
            .config
            .suites
            .iter()
            .copied()
            .filter(|suite| hello.suites.contains(&suite.id()))
            .collect();
        let suite = *offers.first().ok_or(Error::Unsupported)?;
        if core.retried && core.suite != Some(suite) {
            return Err(Error::IllegalParameter);
        }
        let server_name = find(&hello.extensions, codec::EXT_SERVER_NAME)
            .map(parse_server_name)
            .transpose()?;
        let groups = codec::u16_list(
            find(&hello.extensions, codec::EXT_SUPPORTED_GROUPS).ok_or(Error::IllegalParameter)?,
        )?;
        let shares = parse_shares(
            find(&hello.extensions, codec::EXT_KEY_SHARE).ok_or(Error::IllegalParameter)?,
            &groups,
        )?;
        let alpn = self.select_alpn(&hello.extensions)?;
        let common: Vec<u16> = self
            .config
            .groups
            .iter()
            .copied()
            .filter(|group| groups.contains(group))
            .collect();
        let share = common
            .iter()
            .find_map(|group| shares.iter().find(|(offered, _)| offered == group).copied());
        core.suite = Some(suite);
        core.server_name = server_name.clone();
        core.alpn = alpn;
        core.compatibility = !hello.session_id.is_empty();

        let Some((group, peer)) = share else {
            let group = *common.first().ok_or(Error::Unsupported)?;
            if core.retried {
                return Err(Error::IllegalParameter);
            }
            self.first = Some(hello.fixed());
            core.group = Some(group);
            core.append(message)?;
            return self.retry(core, hello.session_id, group, out);
        };
        if core.retried && (core.group != Some(group) || shares.len() != 1) {
            return Err(Error::IllegalParameter);
        }
        core.group = Some(group);
        let modes = find(&hello.extensions, codec::EXT_PSK_KEY_EXCHANGE_MODES);
        self.tickets = modes.is_some_and(|data| data.get(1..).is_some_and(|m| m.contains(&1)));
        let resumption = self.resumption(core, &hello, message, suite, server_name.as_deref())?;
        core.append(message)?;

        // ServerHello.
        let public = public_share(group, &self.config.x25519, &self.config.p256)?;
        let shared = shared_secret(group, &self.config.x25519, &self.config.p256, peer)?;
        let mut extensions = Vec::new();
        let mut entry = group.to_be_bytes().to_vec();
        put16(&mut entry, &public)?;
        extension(&mut extensions, codec::EXT_KEY_SHARE, &entry)?;
        if let Some(resumption) = &resumption {
            extension(
                &mut extensions,
                codec::EXT_PRE_SHARED_KEY,
                &resumption.index.to_be_bytes(),
            )?;
        }
        extension(&mut extensions, codec::EXT_SUPPORTED_VERSIONS, &[3, 4])?;
        let mut body = vec![3, 3];
        body.extend_from_slice(&self.config.random);
        put8(&mut body, hello.session_id)?;
        body.extend_from_slice(&suite.id().to_be_bytes());
        body.push(0);
        put16(&mut body, &extensions)?;
        core.send(codec::SERVER_HELLO, &body, out)?;
        core.send_ccs(out);

        let psk = resumption.as_ref().map(|r| r.state.psk.clone());
        core.start_schedule(psk.as_deref())?;
        core.advance(Some(&shared))?;
        core.client_handshake = core.derive("c hs traffic")?;
        core.server_handshake = core.derive("s hs traffic")?;
        core.read = Some(core.protection(core.client_handshake.clone())?);
        core.write = Some(core.protection(core.server_handshake.clone())?);

        let mut encrypted = Vec::new();
        if server_name.is_some() && resumption.is_none() {
            extension(&mut encrypted, codec::EXT_SERVER_NAME, &[])?;
        }
        if let Some(alpn) = &core.alpn {
            let names = codec::encode_protocol_names(std::slice::from_ref(alpn))?;
            extension(&mut encrypted, codec::EXT_ALPN, &names)?;
        }
        let mut body = Vec::new();
        put16(&mut body, &encrypted)?;
        core.send(codec::ENCRYPTED_EXTENSIONS, &body, out)?;

        let mut request = false;
        match resumption {
            Some(resumption) => {
                core.resumed = true;
                core.peer_chain = resumption.state.client_chain;
            }
            None => {
                if self.config.client_auth.is_some() {
                    request = true;
                    let schemes: Vec<u8> = SIGNATURE_SCHEMES
                        .iter()
                        .flat_map(|scheme| scheme.to_be_bytes())
                        .collect();
                    let mut list = Vec::new();
                    put16(&mut list, &schemes)?;
                    let mut extensions = Vec::new();
                    extension(&mut extensions, codec::EXT_SIGNATURE_ALGORITHMS, &list)?;
                    let mut body = vec![0];
                    put16(&mut body, &extensions)?;
                    core.send(codec::CERTIFICATE_REQUEST, &body, out)?;
                }
                let schemes = codec::u16_list(
                    find(&hello.extensions, codec::EXT_SIGNATURE_ALGORITHMS)
                        .ok_or(Error::IllegalParameter)?,
                )?;
                core.send(
                    codec::CERTIFICATE,
                    &certificate_body(&self.config.identity.certificates)?,
                    out,
                )?;
                let body = sign_transcript(
                    true,
                    &self.config.identity,
                    &schemes,
                    core.hash()?,
                    &core.transcript,
                )?;
                core.send(codec::CERTIFICATE_VERIFY, &body, out)?;
            }
        }
        let secret = core.server_handshake.clone();
        let verify = schedule::finished_mac(core.hash()?, &secret, &core.transcript)?;
        core.send(codec::FINISHED, &verify, out)?;

        core.advance(None)?;
        self.client_application = core.derive("c ap traffic")?;
        let server_application = core.derive("s ap traffic")?;
        core.write = Some(core.protection(server_application)?);
        core.stage = if request {
            Stage::ClientCertificate
        } else {
            Stage::ClientFinished
        };
        Ok(())
    }

    fn retry(
        &mut self,
        core: &mut Core,
        session_id: &[u8],
        group: u16,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        core.collapse_transcript()?;
        let mut extensions = Vec::new();
        extension(&mut extensions, codec::EXT_KEY_SHARE, &group.to_be_bytes())?;
        extension(&mut extensions, codec::EXT_SUPPORTED_VERSIONS, &[3, 4])?;
        let mut body = vec![3, 3];
        body.extend_from_slice(&codec::RETRY_RANDOM);
        put8(&mut body, session_id)?;
        body.extend_from_slice(&core.suite.ok_or(Error::InvalidState)?.id().to_be_bytes());
        body.push(0);
        put16(&mut body, &extensions)?;
        core.retried = true;
        core.send(codec::SERVER_HELLO, &body, out)?;
        core.send_ccs(out);
        Ok(())
    }

    fn client_certificate(&mut self, core: &mut Core, body: &[u8]) -> Result<()> {
        let auth = self
            .config
            .client_auth
            .as_ref()
            .ok_or(Error::InvalidState)?;
        let certificates = parse_certificate_body(body)?;
        let Some((leaf, intermediates)) = certificates.split_first() else {
            if auth.required {
                return Err(Error::CertificateRequired);
            }
            core.stage = Stage::ClientFinished;
            return Ok(());
        };
        core.peer_chain = x509::verify_chain(
            leaf,
            intermediates,
            &auth.roots,
            self.config.now,
            Purpose::ClientAuth,
            None,
        )?;
        core.stage = Stage::ClientCertificateVerify;
        Ok(())
    }

    fn finished(&mut self, core: &mut Core, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let secret = core.client_handshake.clone();
        core.check_finished(&message[4..], &secret)?;
        core.append(message)?;
        core.require_boundary()?;
        core.peer_finished = true;
        core.read = Some(core.protection(std::mem::take(&mut self.client_application))?);
        core.resumption = core.derive("res master")?;
        core.stage = Stage::Connected;
        if self.tickets {
            self.send_ticket(core, out)?;
        }
        Ok(())
    }

    fn send_ticket(&mut self, core: &mut Core, out: &mut Vec<u8>) -> Result<()> {
        let Some(key) = self.config.ticket_key else {
            return Ok(());
        };
        let hash = core.hash()?;
        let ticket_nonce = [0u8];
        let psk = super::hkdf_expand_label(
            hash,
            &core.resumption,
            "resumption",
            &ticket_nonce,
            hash.digest(&[]).len(),
        )?;
        // The server random is fresh for every connection, so the sealing
        // nonce does not repeat under the ticket key.
        let mut nonce = [0; 24];
        nonce.copy_from_slice(&self.config.random[..24]);
        let state = ticket::State {
            suite: core.suite.ok_or(Error::InvalidState)?,
            issued_at: self.config.now,
            lifetime: TICKET_LIFETIME,
            server_name: core.server_name.clone(),
            psk,
            client_chain: core.peer_chain.clone(),
        };
        let sealed = match state.seal(&key, &nonce) {
            Ok(sealed) => sealed,
            // A client chain too large for a ticket just disables resumption.
            Err(Error::Limit) => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut seed = b"xenora ticket age".to_vec();
        seed.extend_from_slice(&nonce);
        let age_add = hash.hmac(&key, &[&seed]);
        let mut body = TICKET_LIFETIME.to_be_bytes().to_vec();
        body.extend_from_slice(&age_add[..4]);
        put8(&mut body, &ticket_nonce)?;
        put16(&mut body, &sealed)?;
        put16(&mut body, &[])?;
        core.send(codec::NEW_SESSION_TICKET, &body, out)
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest exercising Schannel TLS 1.3: mutual
// authentication with Ed25519 certificates over X25519 and ChaCha20-Poly1305,
// ALPN, session tickets, KeyUpdate and downgrade protection.
typedef unsigned int DWORD;
typedef unsigned long long U64;
typedef unsigned short WCHAR;
typedef unsigned short WORD;
typedef unsigned char BYTE;
typedef int BOOL;
typedef unsigned long long SIZE;
#define API __declspec(dllimport)
#define NULL ((void *)0)
#define BYTES(x) ((DWORD)sizeof(x))

typedef struct CERT_CONTEXT {
    DWORD encoding;
    BYTE *der;
    DWORD len;
    void *info;
    U64 store;
} CERT_CONTEXT;
typedef struct { U64 lower, upper; } SEC_HANDLE;
typedef struct { DWORD len, kind; void *ptr; } BUFFER;
typedef struct { DWORD version, count; BUFFER *buffers; } DESC;
typedef struct {
    DWORD version, cert_count;
    CERT_CONTEXT **certs;
    U64 root;
    DWORD mapper_count;
    void *mappers;
    DWORD alg_count;
    void *algs;
    DWORD protocols, min_cipher, max_cipher, session_lifetime, flags, format;
} SCHANNEL_CRED;
typedef struct { WORD len, capacity; const WCHAR *text; } UNICODE_STRING;
typedef struct {
    int usage;
    UNICODE_STRING algorithm;
    DWORD mode_count;
    void *modes;
    DWORD min_bits, max_bits;
} CRYPTO_SETTINGS;
typedef struct {
    DWORD alpn_count;
    void *alpn;
    DWORD disabled_protocols, disabled_count;
    CRYPTO_SETTINGS *disabled;
    DWORD flags;
} TLS_PARAMETERS;
typedef struct {
    DWORD version, format, cert_count;
    CERT_CONTEXT **certs;
    U64 root;
    DWORD mapper_count;
    void *mappers;
    DWORD session_lifetime, flags, parameter_count;
    TLS_PARAMETERS *parameters;
} SCH_CREDENTIALS;
typedef struct { DWORD header, trailer, maximum, buffers, block; } STREAM_SIZES;
typedef struct { DWORD protocol, cipher, cipher_bits, hash, hash_bits, exchange, exchange_bits; } CONNECTION_INFO;
typedef struct { DWORD status, extension; BYTE size; BYTE id[255]; } APPLICATION_PROTOCOL;
typedef struct { DWORD flags, id_len; BYTE id[32]; } SESSION_INFO;
typedef struct {
    DWORD capabilities;
    WORD version, rpc_id;
    DWORD max_token;
    const WCHAR *name, *comment;
} PACKAGE_INFO;
typedef struct { PACKAGE_INFO *package; DWORD state; } NEGOTIATION_INFO;

_Static_assert(sizeof(SCHANNEL_CRED) == 80, "SCHANNEL_CRED ABI");
_Static_assert(sizeof(SCH_CREDENTIALS) == 72, "SCH_CREDENTIALS ABI");
_Static_assert(sizeof(TLS_PARAMETERS) == 40, "TLS_PARAMETERS ABI");
_Static_assert(sizeof(CRYPTO_SETTINGS) == 48, "CRYPTO_SETTINGS ABI");
_Static_assert(sizeof(APPLICATION_PROTOCOL) == 264, "SecPkgContext_ApplicationProtocol ABI");
_Static_assert(sizeof(SESSION_INFO) == 40, "SecPkgContext_SessionInfo ABI");
_Static_assert(sizeof(CONNECTION_INFO) == 28, "SecPkgContext_ConnectionInfo ABI");
_Static_assert(sizeof(PACKAGE_INFO) == 32, "SecPkgInfoW ABI");
_Static_assert(sizeof(NEGOTIATION_INFO) == 16, "SecPkgContext_NegotiationInfo ABI");

API void ExitProcess(DWORD);
API U64 CertOpenStore(U64,DWORD,U64,DWORD,const void *);
API BOOL CertAddEncodedCertificateToStore(U64,DWORD,const BYTE *,DWORD,DWORD,CERT_CONTEXT **);
API BOOL CertFreeCertificateContext(CERT_CONTEXT *);
API DWORD XenoraAttachTlsPrivateKey(CERT_CONTEXT *,DWORD,const BYTE *,DWORD);
API DWORD AcquireCredentialsHandleW(const WCHAR *,const WCHAR *,DWORD,void *,void *,void *,void *,SEC_HANDLE *,U64 *);
API DWORD InitializeSecurityContextW(SEC_HANDLE *,SEC_HANDLE *,const WCHAR *,DWORD,DWORD,DWORD,DESC *,DWORD,SEC_HANDLE *,DESC *,DWORD *,U64 *);
API DWORD AcceptSecurityContext(SEC_HANDLE *,SEC_HANDLE *,DESC *,DWORD,DWORD,SEC_HANDLE *,DESC *,DWORD *,U64 *);
API DWORD QueryContextAttributesW(SEC_HANDLE *,DWORD,void *);
API DWORD EncryptMessage(SEC_HANDLE *,DWORD,DESC *,DWORD);
API DWORD DecryptMessage(SEC_HANDLE *,DESC *,DWORD,DWORD *);
API DWORD ApplyControlToken(SEC_HANDLE *,DESC *);
API DWORD DeleteSecurityContext(SEC_HANDLE *);
API DWORD FreeCredentialsHandle(SEC_HANDLE *);
API DWORD FreeContextBuffer(void *);

#include "vectors.h"

#define OK 0u
#define CONTINUE 0x00090312u
#define CONTEXT_EXPIRED 0x00090317u
#define RENEGOTIATE 0x00090321u
#define UNSUPPORTED 0x80090302u
#define INVALID_TOKEN 0x80090308u
#define NO_CREDENTIALS 0x8009030eu
#define CONTEXT_EXPIRED_ERROR 0x80090317u
#define WRONG_PRINCIPAL 0x80090322u
#define UNTRUSTED_ROOT 0x80090325u
#define ILLEGAL_MESSAGE 0x80090326u
#define DECRYPT_FAILURE 0x80090330u
#define PROTOCOL_MISMATCH 0x80090367u
#define EMPTY 0u
#define DATA 1u
#define TOKEN 2u
#define EXTRA 5u
#define TRAILER 6u
#define HEADER 7u
#define APPLICATION_PROTOCOLS 18u
#define INBOUND 1u
#define OUTBOUND 2u
#define MUTUAL_AUTH 2u
#define AUTO_VALIDATION 0x20u
#define DISABLE_RECONNECTS 0x80u
#define CHECK(test,code) do { if (!(test)) ExitProcess(code); } while (0)

static void *byte_copy(void *dst, const void *src, SIZE n) {
    volatile BYTE *d = dst;
    const volatile BYTE *s = src;
    for (SIZE i = 0; i < n; ++i) d[i] = s[i];
    return dst;
}
void *memcpy(void *d, const void *s, SIZE n) { return byte_copy(d, s, n); }
void *memset(void *dst, int value, SIZE n) {
    volatile BYTE *d = dst;
    for (SIZE i = 0; i < n; ++i) d[i] = (BYTE)value;
    return dst;
}
static int equal(const void *a, const void *b, DWORD n) {
    const volatile BYTE *x = a, *y = b;
    for (DWORD i = 0; i < n; ++i) if (x[i] != y[i]) return 0;
    return 1;
}
static BUFFER buffer(DWORD kind, void *ptr, DWORD len) {
    BUFFER b;
    b.len = len;
    b.kind = kind;
    b.ptr = ptr;
    return b;
}

typedef struct { BYTE bytes[6144]; DWORD len; } MESSAGE;
static MESSAGE to_server, to_client, record, saved;

// SEC_APPLICATION_PROTOCOLS holding one ALPN list.
static const BYTE client_alpn[] = {
    18, 0, 0, 0, 2, 0, 0, 0, 12, 0,
    2, 'h', '2', 8, 'h', 't', 't', 'p', '/', '1', '.', '1'};
static const BYTE server_alpn[] = {
    15, 0, 0, 0, 2, 0, 0, 0, 9, 0, 8, 'h', 't', 't', 'p', '/', '1', '.', '1'};
static const BYTE mismatched_alpn[] = {9, 0, 0, 0, 2, 0, 0, 0, 3, 0, 2, 'h', '2'};

typedef struct { const BYTE *bytes; DWORD len; } ALPN;
static const ALPN offered = {client_alpn, sizeof(client_alpn)};
static const ALPN served = {server_alpn, sizeof(server_alpn)};
static const ALPN mismatched = {mismatched_alpn, sizeof(mismatched_alpn)};
static const ALPN none = {NULL, 0};

// One InitializeSecurityContext call. `cred` starts a context; otherwise
// `context` continues, with `input` unless the call only emits a token.
static DWORD client(SEC_HANDLE *cred, SEC_HANDLE *context, const WCHAR *name,
                    MESSAGE *input, ALPN alpn, MESSAGE *output) {
    BUFFER in[2];
    DESC in_desc = {0, 0, in};
    if (cred && alpn.len) {
        in[0] = buffer(APPLICATION_PROTOCOLS, (void *)alpn.bytes, alpn.len);
        in_desc.count = 1;
    } else if (input) {
        in[0] = buffer(TOKEN, input->bytes, input->len);
        in[1] = buffer(EMPTY, NULL, 0);
        in_desc.count = 2;
    }
    BUFFER out = buffer(TOKEN, output->bytes, sizeof(output->bytes));
    DESC out_desc = {0, 1, &out};
    DWORD attributes = 0;
    DWORD result = InitializeSecurityContextW(
        cred, cred ? NULL : context, name, 0, 0, 0,
        in_desc.count ? &in_desc : NULL, 0, context, &out_desc, &attributes, NULL);
    output->len = (result == OK || result == CONTINUE) ? out.len : 0;
    if (result == OK || result == CONTINUE) CHECK((attributes & 0x8010) == 0x8010, 900);
    return result;
}

static DWORD server(SEC_HANDLE *cred, SEC_HANDLE *context, MESSAGE *input,
                    ALPN alpn, DWORD requirements, MESSAGE *output) {
    BUFFER in[3];
    DESC in_desc = {0, 0, in};
    if (input) {
        in[0] = buffer(TOKEN, input->bytes, input->len);
        in[1] = buffer(EMPTY, NULL, 0);
        in_desc.count = 2;
        if (alpn.len) {
            in[2] = buffer(APPLICATION_PROTOCOLS, (void *)alpn.bytes, alpn.len);
            in_desc.count = 3;
        }
    }
    BUFFER out = buffer(TOKEN, output->bytes, sizeof(output->bytes));
    DESC out_desc = {0, 1, &out};
    DWORD attributes = 0;
    DWORD result = AcceptSecurityContext(
        cred, cred ? NULL : context, in_desc.count ? &in_desc : NULL, requirements,
        0, context, &out_desc, &attributes, NULL);
    output->len = (result == OK || result == CONTINUE) ? out.len : 0;
    if (result == OK || result == CONTINUE)
        CHECK((attributes & 0x10010) == 0x10010 && (attributes & MUTUAL_AUTH) == requirements, 901);
    return result;
}

static DWORD encrypt(SEC_HANDLE *context, DWORD header, DWORD trailer,
                     const void *plain, DWORD len, MESSAGE *out) {
    memcpy(out->bytes + header, plain, len);
    BUFFER b[4] = {buffer(HEADER, out->bytes, header),
                   buffer(DATA, out->bytes + header, len),
                   buffer(TRAILER, out->bytes + header + len, trailer),
                   buffer(EMPTY, NULL, 0)};
    DESC desc = {0, 4, b};
    DWORD result = EncryptMessage(context, 0, &desc, 0);
    out->len = result == OK ? b[0].len + b[1].len + b[2].len : 0;
    return result;
}

static DWORD decrypt(SEC_HANDLE *context, MESSAGE *message, const void *plain,
                     DWORD len, DWORD code) {
    BUFFER b[4] = {buffer(DATA, message->bytes, message->len), buffer(EMPTY, NULL, 0),
                   buffer(EMPTY, NULL, 0), buffer(EMPTY, NULL, 0)};
    DESC desc = {0, 4, b};
    DWORD result = DecryptMessage(context, &desc, 0, NULL);
    if (result == OK) {
        CHECK(b[1].kind == DATA && b[1].len == len && equal(b[1].ptr, plain, len), code);
    } else if (result == RENEGOTIATE) {
        // The whole record is returned for the handshake function.
        CHECK(b[0].kind == TOKEN && b[0].ptr == message->bytes && b[0].len == message->len, code);
        CHECK(b[3].kind == EXTRA && b[3].ptr == message->bytes && b[3].len == message->len, code);
    }
    return result;
}

// One application record from `from` to `to` under TLS 1.3.
static void deliver(SEC_HANDLE *from, SEC_HANDLE *to, const char *text, DWORD len, DWORD code) {
    CHECK(encrypt(from, 5, 17, text, len, &record) == OK && record.len == len + 22, code);
    CHECK(decrypt(to, &record, text, len, code + 1) == OK, code + 2);
}

static DWORD control(SEC_HANDLE *context, DWORD value) {
    BUFFER b = buffer(TOKEN, &value, 4);
    DESC desc = {0, 1, &b};
    return ApplyControlToken(context, &desc);
}

static CERT_CONTEXT *add(U64 store, const BYTE *der, DWORD len, DWORD code) {
    CERT_CONTEXT *cert = NULL;
    CHECK(CertAddEncodedCertificateToStore(store, 1, der, len, 4, &cert) && cert, code);
    return cert;
}

static DWORD acquire_status(DWORD usage, void *data, SEC_HANDLE *handle) {
    return AcquireCredentialsHandleW(NULL, L"Schannel", usage, NULL, data, NULL, NULL, handle, NULL);
}

// SCH_CREDENTIALS (version 5) with one disabled cipher.
static DWORD modern_status(DWORD usage, CERT_CONTEXT *cert, U64 root, DWORD flags,
                           const WCHAR *disabled, DWORD disabled_bytes, SEC_HANDLE *handle) {
    CRYPTO_SETTINGS cipher;
    memset(&cipher, 0, sizeof(cipher));
    cipher.usage = 2;
    cipher.algorithm.len = (WORD)disabled_bytes;
    cipher.algorithm.capacity = (WORD)disabled_bytes;
    cipher.algorithm.text = disabled;
    TLS_PARAMETERS parameters;
    memset(&parameters, 0, sizeof(parameters));
    parameters.disabled_count = 1;
    parameters.disabled = &cipher;
    SCH_CREDENTIALS credentials;
    memset(&credentials, 0, sizeof(credentials));
    credentials.version = 5;
    CERT_CONTEXT *certs[1] = {cert};
    credentials.cert_count = cert ? 1 : 0;
    credentials.certs = cert ? certs : NULL;
    credentials.root = root;
    credentials.flags = flags;
    credentials.parameter_count = 1;
    credentials.parameters = &parameters;
    return acquire_status(usage, &credentials, handle);
}

// Disabling AES leaves only TLS_CHACHA20_POLY1305_SHA256.
static SEC_HANDLE modern(DWORD usage, CERT_CONTEXT *cert, U64 root, DWORD flags, DWORD code) {
    SEC_HANDLE handle = {0, 0};
    CHECK(modern_status(usage, cert, root, flags, L"AES", 6, &handle) == OK, code);
    return handle;
}

static SEC_HANDLE legacy(DWORD usage, CERT_CONTEXT *cert, U64 root, DWORD protocols, DWORD code) {
    SCHANNEL_CRED credentials;
    memset(&credentials, 0, sizeof(credentials));
    credentials.version = 4;
    CERT_CONTEXT *certs[1] = {cert};
    credentials.cert_count = cert ? 1 : 0;
    credentials.certs = cert ? certs : NULL;
    credentials.root = root;
    credentials.protocols = protocols;
    SEC_HANDLE handle = {0, 0};
    CHECK(acquire_status(usage, &credentials, &handle) == OK, code);
    return handle;
}

// A TLS 1.3 handshake up to, not including, the client's view of the ticket.
// The final server token is left in `to_client`.
static void handshake(SEC_HANDLE *cc, SEC_HANDLE *sc, SEC_HANDLE *c, SEC_HANDLE *s, DWORD code) {
    CHECK(client(cc, c, L"xenora.local", NULL, offered, &to_server) == CONTINUE, code);
    CHECK(server(sc, s, &to_server, served, MUTUAL_AUTH, &to_client) == CONTINUE, code + 1);
    CHECK(client(NULL, c, L"xenora.local", &to_client, none, &to_server) == OK, code + 2);
    CHECK(to_server.len > 0, code + 3);
    CHECK(server(NULL, s, &to_server, none, MUTUAL_AUTH, &to_client) == OK, code + 4);
}

static void take_ticket(SEC_HANDLE *c, DWORD code) {
    CHECK(to_client.len > 22, code);
    CHECK(decrypt(c, &to_client, NULL, 0, code + 1) == RENEGOTIATE, code + 2);
    // Nothing else is allowed until the handshake function sees the record.
    CHECK(encrypt(c, 5, 17, "x", 1, &record) == CONTEXT_EXPIRED_ERROR, code + 3);
    CHECK(client(NULL, c, L"xenora.local", &to_client, none, &to_server) == OK, code + 4);
    CHECK(to_server.len == 0, code + 5);
}

static void inspect(SEC_HANDLE *context, DWORD protocol, const BYTE *peer, DWORD peer_len,
                    DWORD resumed, SESSION_INFO *session, DWORD code) {
    STREAM_SIZES sizes;
    CHECK(QueryContextAttributesW(context, 4, &sizes) == OK, code);
    CHECK(sizes.header == 5 && sizes.trailer == 17 && sizes.maximum == 16384 &&
          sizes.buffers == 4 && sizes.block == 1, code + 1);
    CONNECTION_INFO info;
    CHECK(QueryContextAttributesW(context, 0x5a, &info) == OK, code + 2);
    // ChaCha20-Poly1305 has no ALG_ID; X25519 is a 255-bit exchange.
    CHECK(info.protocol == protocol && info.cipher == 0 && info.cipher_bits == 256 &&
          info.hash == 0x800c && info.hash_bits == 256 && info.exchange == 0xae06 &&
          info.exchange_bits == 255, code + 3);
    APPLICATION_PROTOCOL alpn;
    CHECK(QueryContextAttributesW(context, 35, &alpn) == OK, code + 4);
    CHECK(alpn.status == 1 && alpn.extension == 2 && alpn.size == 8 &&
          equal(alpn.id, "http/1.1", 8), code + 5);
    CHECK(QueryContextAttributesW(context, 0x5d, session) == OK, code + 6);
    CHECK(session->flags == resumed && session->id_len == 32, code + 7);
    CERT_CONTEXT *certificate = NULL;
    CHECK(QueryContextAttributesW(context, 0x53, &certificate) == OK && certificate, code + 8);
    CHECK(certificate->len == peer_len && equal(certificate->der, peer, peer_len), code + 9);
    CHECK(CertFreeCertificateContext(certificate), code + 10);
    NEGOTIATION_INFO negotiation;
    CHECK(QueryContextAttributesW(context, 12, &negotiation) == OK, code + 11);
    CHECK(negotiation.state == 0 && negotiation.package && negotiation.package->version == 1 &&
          negotiation.package->name[0] == 'M', code + 12);
    CHECK(FreeContextBuffer(negotiation.package) == OK, code + 13);
}

// `from` requests new keys and `to` answers.
static void key_update(SEC_HANDLE *c, SEC_HANDLE *s, int client_starts, DWORD code) {
    if (client_starts) {
        CHECK(control(c, 0) == OK, code);
        CHECK(client(NULL, c, L"xenora.local", NULL, none, &to_server) == OK, code + 1);
        CHECK(to_server.len == 27, code + 2);
        CHECK(decrypt(s, &to_server, NULL, 0, code + 3) == RENEGOTIATE, code + 4);
        CHECK(server(NULL, s, &to_server, none, 0, &to_client) == OK, code + 5);
        CHECK(to_client.len == 27, code + 6);
        CHECK(decrypt(c, &to_client, NULL, 0, code + 7) == RENEGOTIATE, code + 8);
        CHECK(client(NULL, c, L"xenora.local", &to_client, none, &to_server) == OK, code + 9);
        CHECK(to_server.len == 0, code + 10);
    } else {
        CHECK(control(s, 0) == OK, code);
        CHECK(server(NULL, s, NULL, none, 0, &to_client) == OK, code + 1);
        CHECK(to_client.len == 27, code + 2);
        CHECK(decrypt(c, &to_client, NULL, 0, code + 3) == RENEGOTIATE, code + 4);
        CHECK(client(NULL, c, L"xenora.local", &to_client, none, &to_server) == OK, code + 5);
        CHECK(to_server.len == 27, code + 6);
        CHECK(decrypt(s, &to_server, NULL, 0, code + 7) == RENEGOTIATE, code + 8);
        CHECK(server(NULL, s, &to_server, none, 0, &to_client) == OK, code + 9);
        CHECK(to_client.len == 0, code + 10);
    }
}

static void release(SEC_HANDLE *c, SEC_HANDLE *s, DWORD code) {
    CHECK(DeleteSecurityContext(c) == OK && DeleteSecurityContext(s) == OK, code);
}

static void mutual_tls13(U64 store, U64 root, U64 empty_root) {
    CERT_CONTEXT *server_cert = add(store, ed25519_server_der, BYTES(ed25519_server_der), 1);
    CERT_CONTEXT *client_cert = add(store, ed25519_client_der, BYTES(ed25519_client_der), 2);
    CHECK(XenoraAttachTlsPrivateKey(server_cert, 4, ed25519_server_key, 32) == OK, 3);
    CHECK(XenoraAttachTlsPrivateKey(client_cert, 4, ed25519_client_key, 32) == OK, 4);

    SEC_HANDLE sc = modern(INBOUND, server_cert, root, 0, 5);
    SEC_HANDLE cc = modern(OUTBOUND, client_cert, root, AUTO_VALIDATION, 6);
    SEC_HANDLE rejected;
    CHECK(modern_status(OUTBOUND, NULL, root, 0, L"RC4", 6, &rejected) == INVALID_TOKEN, 7);

    SEC_HANDLE c, s;
    handshake(&cc, &sc, &c, &s, 100);
    take_ticket(&c, 110);
    SESSION_INFO first_client, first_server, second_client, second_server;
    inspect(&c, 0x2000, ed25519_server_der, BYTES(ed25519_server_der), 0, &first_client, 120);
    inspect(&s, 0x1000, ed25519_client_der, BYTES(ed25519_client_der), 0, &first_server, 140);
    deliver(&c, &s, "client hello world", 18, 160);
    deliver(&s, &c, "server reply", 12, 163);

    key_update(&c, &s, 1, 170);
    deliver(&c, &s, "after client update", 19, 190);
    deliver(&s, &c, "peer rekeyed too", 16, 193);
    key_update(&c, &s, 0, 200);
    deliver(&s, &c, "after server update", 19, 220);
    deliver(&c, &s, "still in step", 13, 223);

    // close_notify through ApplyControlToken.
    CHECK(control(&c, 1) == OK, 230);
    CHECK(client(NULL, &c, L"xenora.local", NULL, none, &to_server) == OK, 231);
    CHECK(decrypt(&s, &to_server, NULL, 0, 232) == CONTEXT_EXPIRED, 233);
    release(&c, &s, 234);

    // The ticket resumes the session and keeps both identities.
    handshake(&cc, &sc, &c, &s, 240);
    take_ticket(&c, 250);
    inspect(&c, 0x2000, ed25519_server_der, BYTES(ed25519_server_der), 1, &second_client, 260);
    inspect(&s, 0x1000, ed25519_client_der, BYTES(ed25519_client_der), 1, &second_server, 280);
    CHECK(equal(first_client.id, second_client.id, 32), 300);
    CHECK(encrypt(&c, 5, 17, "once", 4, &record) == OK, 301);
    memcpy(&saved, &record, sizeof(record));
    CHECK(decrypt(&s, &record, "once", 4, 302) == OK, 303);
    CHECK(decrypt(&s, &saved, "once", 4, 304) == DECRYPT_FAILURE, 305);
    release(&c, &s, 306);

    // A server that must authenticate its client refuses one without a
    // certificate.
    SEC_HANDLE anonymous = modern(OUTBOUND, NULL, root, 0, 310);
    CHECK(client(&anonymous, &c, L"xenora.local", NULL, offered, &to_server) == CONTINUE, 311);
    CHECK(server(&sc, &s, &to_server, served, MUTUAL_AUTH, &to_client) == CONTINUE, 312);
    CHECK(client(NULL, &c, L"xenora.local", &to_client, none, &to_server) == OK, 313);
    CHECK(server(NULL, &s, &to_server, none, MUTUAL_AUTH, &to_client) == NO_CREDENTIALS, 314);
    release(&c, &s, 315);

    // No common application protocol.
    CHECK(client(&anonymous, &c, L"xenora.local", NULL, mismatched, &to_server) == CONTINUE, 320);
    CHECK(server(&sc, &s, &to_server, served, MUTUAL_AUTH, &to_client) == PROTOCOL_MISMATCH, 321);
    CHECK(DeleteSecurityContext(&c) == OK, 322);

    // The server name and the trust anchor are both enforced.
    CHECK(client(&anonymous, &c, L"wrong.local", NULL, offered, &to_server) == CONTINUE, 330);
    CHECK(server(&sc, &s, &to_server, served, MUTUAL_AUTH, &to_client) == CONTINUE, 331);
    CHECK(client(NULL, &c, L"wrong.local", &to_client, none, &to_server) == WRONG_PRINCIPAL, 332);
    release(&c, &s, 333);
    SEC_HANDLE stranger = modern(OUTBOUND, NULL, empty_root, 0, 340);
    CHECK(client(&stranger, &c, L"xenora.local", NULL, offered, &to_server) == CONTINUE, 341);
    CHECK(server(&sc, &s, &to_server, served, MUTUAL_AUTH, &to_client) == CONTINUE, 342);
    CHECK(client(NULL, &c, L"xenora.local", &to_client, none, &to_server) == UNTRUSTED_ROOT, 343);
    release(&c, &s, 344);

    // SCH_CRED_DISABLE_RECONNECTS: no ticket follows the handshake.
    SEC_HANDLE single = modern(INBOUND, server_cert, root, DISABLE_RECONNECTS, 350);
    handshake(&cc, &single, &c, &s, 351);
    CHECK(to_client.len == 0, 356);
    release(&c, &s, 357);

    CHECK(FreeCredentialsHandle(&cc) == OK && FreeCredentialsHandle(&sc) == OK, 360);
    CHECK(FreeCredentialsHandle(&anonymous) == OK && FreeCredentialsHandle(&stranger) == OK &&
          FreeCredentialsHandle(&single) == OK, 361);
    CHECK(CertFreeCertificateContext(server_cert) && CertFreeCertificateContext(client_cert), 362);
}

// An attacker hides supported_versions so that a TLS 1.3 server answers with
// TLS 1.2. Returns 0 when the ClientHello has no such extension.
static int strip_supported_versions(MESSAGE *hello) {
    static const BYTE extension[] = {0, 0x2b, 0, 5, 4, 3, 4, 3, 3};
    for (DWORD i = 0; i + sizeof(extension) <= hello->len; ++i) {
        if (equal(hello->bytes + i, extension, sizeof(extension))) {
            hello->bytes[i] = 0x7a;
            hello->bytes[i + 1] = 0x7a;
            return 1;
        }
    }
    return 0;
}

static void downgrade(U64 store, U64 root) {
    add(store, intermediate_der, BYTES(intermediate_der), 400);
    CERT_CONTEXT *cert = add(store, server_der, BYTES(server_der), 401);
    CHECK(XenoraAttachTlsPrivateKey(cert, 1, server_p256_key, 32) == OK, 402);
    SEC_HANDLE both_server = legacy(INBOUND, cert, 0, 0x400 | 0x1000, 403);
    SEC_HANDLE old_server = legacy(INBOUND, cert, 0, 0x400, 404);
    SEC_HANDLE both_client = legacy(OUTBOUND, NULL, root, 0x800 | 0x2000, 405);
    SEC_HANDLE c, s;

    CHECK(client(&both_client, &c, L"xenora.local", NULL, none, &to_server) == CONTINUE, 410);
    CHECK(strip_supported_versions(&to_server), 411);
    CHECK(server(&both_server, &s, &to_server, none, 0, &to_client) == CONTINUE, 412);
    CHECK(client(NULL, &c, L"xenora.local", &to_client, none, &to_server) == ILLEGAL_MESSAGE, 413);
    release(&c, &s, 414);

    // A server that only has TLS 1.2 is not a downgrade.
    CHECK(client(&both_client, &c, L"xenora.local", NULL, none, &to_server) == CONTINUE, 420);
    CHECK(server(&old_server, &s, &to_server, none, 0, &to_client) == CONTINUE, 421);
    CHECK(client(NULL, &c, L"xenora.local", &to_client, none, &to_server) == CONTINUE, 422);
    CHECK(server(NULL, &s, &to_server, none, 0, &to_client) == OK, 423);
    CHECK(client(NULL, &c, L"xenora.local", &to_client, none, &to_server) == OK, 424);
    CONNECTION_INFO info;
    CHECK(QueryContextAttributesW(&c, 0x5a, &info) == OK && info.protocol == 0x800 &&
          info.cipher == 0x660e, 425);
    STREAM_SIZES sizes;
    CHECK(QueryContextAttributesW(&c, 4, &sizes) == OK && sizes.header == 13 &&
          sizes.trailer == 16, 426);
    CHECK(encrypt(&c, 13, 16, "tls12", 5, &record) == OK, 427);
    CHECK(decrypt(&s, &record, "tls12", 5, 428) == OK, 429);
    // KeyUpdate does not exist in TLS 1.2.
    CHECK(control(&c, 0) == UNSUPPORTED, 430);
    release(&c, &s, 431);

    CHECK(FreeCredentialsHandle(&both_server) == OK && FreeCredentialsHandle(&old_server) == OK &&
          FreeCredentialsHandle(&both_client) == OK, 440);
}

void entry(void) {
    U64 store = CertOpenStore(2, 1, 0, 0, NULL);
    U64 root = CertOpenStore(2, 1, 0, 0, NULL);
    U64 empty_root = CertOpenStore(2, 1, 0, 0, NULL);
    U64 p256_root = CertOpenStore(2, 1, 0, 0, NULL);
    CHECK(store && root && empty_root && p256_root, 500);
    add(root, ed25519_root_der, BYTES(ed25519_root_der), 501);
    add(p256_root, root_der, BYTES(root_der), 502);
    mutual_tls13(store, root, empty_root);
    downgrade(store, p256_root);
    ExitProcess(0);
}

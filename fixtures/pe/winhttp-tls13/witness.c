// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest exercising WinHTTP over TLS 1.3: chunked
// gzip with trailers, connection reuse, Basic authentication, cookies,
// 100-continue, ticket resumption, a fragmented WebSocket and downgrade
// protection, synchronously and with WINHTTP_FLAG_ASYNC. Failed assertions
// exit with their line number.
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef unsigned short wchar;
typedef void (*callback)(u64, u64, u32, void *, u32);
#define API __declspec(dllimport)
#define CHECK(test) do { if (!(test)) ExitProcess(__LINE__); } while (0)

API __declspec(noreturn) void ExitProcess(u32);
API const char *GetCommandLineA(void);
API u32 GetLastError(void);
API u64 LocalFree(void *);
API u64 CertOpenStore(u64, u32, u64, u32, const void *);
API int CertCloseStore(u64, u32);
API int CertAddEncodedCertificateToStore(u64, u32, const u8 *, u32, u32, void *);
API u64 WinHttpOpen(const wchar *, u32, const wchar *, const wchar *, u32);
API u64 WinHttpConnect(u64, const wchar *, u16, u32);
API u64 WinHttpOpenRequest(u64, const wchar *, const wchar *, const wchar *, const wchar *,
                           const wchar *const *, u32);
API callback WinHttpSetStatusCallback(u64, callback, u32, u64);
API int WinHttpSetOption(u64, u32, const void *, u32);
API int WinHttpQueryOption(u64, u32, void *, u32 *);
API int WinHttpSendRequest(u64, const wchar *, u32, const void *, u32, u32, u64);
API int WinHttpReceiveResponse(u64, void *);
API int WinHttpQueryHeaders(u64, u32, const wchar *, void *, u32 *, u32 *);
API int WinHttpReadData(u64, void *, u32, u32 *);
API int WinHttpQueryAuthSchemes(u64, u32 *, u32 *, u32 *);
API int WinHttpSetCredentials(u64, u32, u32, const wchar *, const wchar *, void *);
API int WinHttpCloseHandle(u64);
API u64 WinHttpWebSocketCompleteUpgrade(u64, u64);
API u32 WinHttpWebSocketSend(u64, u32, const void *, u32);
API u32 WinHttpWebSocketReceive(u64, void *, u32, u32 *, u32 *);
API u32 WinHttpWebSocketClose(u64, u16, const void *, u32);
API u32 WinHttpWebSocketQueryCloseStatus(u64, u16 *, void *, u32, u32 *);

#include "root.h"

// Public winhttp.h values and WINHTTP_CERTIFICATE_INFO Win64 layout.
enum {
    ASYNC = 0x10000000, SECURE = 0x00800000,
    CERTIFICATE = 32, KEY_BITNESS = 36, PROTOCOLS = 84, UPGRADE = 114,
    DECOMPRESSION = 118, PROTOCOL_TLS1_3 = 0x2000,
    QUERY_STATUS_NUMBER = 0x20000013, QUERY_CUSTOM = 65535, QUERY_TRAILERS = 0x02000000,
    AUTH_BASIC = 1, AUTH_TARGET_SERVER = 0,
    BINARY_MESSAGE = 0, UTF8_MESSAGE = 2, UTF8_FRAGMENT = 3,
    SECURE_FAILURE = 0x10000, HEADERS_AVAILABLE = 0x20000,
    READ_COMPLETE = 0x80000, WRITE_COMPLETE = 0x100000,
    REQUEST_ERROR = 0x200000, SEND_COMPLETE = 0x400000,
    CLOSE_COMPLETE = 0x2000000
};
struct certificate_info {
    u64 expiry, start;
    wchar *subject, *issuer, *protocol, *signature, *encryption;
    u32 key_size;
};

static u32 latest_status, latest_length, latest_value, latest_kind, secure_status, async_error;
static u8 received[64];

static void on_status(u64 handle, u64 context, u32 status, void *information, u32 length) {
    (void)handle;
    (void)context;
    latest_status = status;
    latest_length = length;
    if (status == SECURE_FAILURE) {
        CHECK(information && length == 4);
        secure_status = *(u32 *)information;
    }
    if (status == REQUEST_ERROR) {
        CHECK(information && length >= 16);
        async_error = ((u32 *)information)[2];
    }
    if ((status == READ_COMPLETE || status == WRITE_COMPLETE) && information && length == 8) {
        latest_value = ((u32 *)information)[0];
        latest_kind = ((u32 *)information)[1];
    }
}

static u16 argument(int index) {
    const char *cursor = GetCommandLineA();
    while (index--) {
        while (*cursor && *cursor != ' ') ++cursor;
        CHECK(*cursor == ' ');
        ++cursor;
    }
    unsigned value = 0;
    while (*cursor >= '0' && *cursor <= '9') {
        value = value * 10 + (unsigned)(*cursor++ - '0');
        CHECK(value <= 65535);
    }
    CHECK(value && (!*cursor || *cursor == ' '));
    return (u16)value;
}

static int equal(const void *a, const char *b, u32 n) {
    for (u32 i = 0; i < n; ++i)
        if (((const u8 *)a)[i] != (u8)b[i]) return 0;
    return 1;
}

static int contains(const wchar *text, const wchar *wanted) {
    if (!text) return 0;
    for (; *text; ++text) {
        const wchar *a = text, *b = wanted;
        while (*b && *a == *b) { ++a; ++b; }
        if (!*b) return 1;
    }
    return 0;
}

static u64 session(int is_async) {
    u64 s = WinHttpOpen(L"Xenora TLS 1.3 witness", 1, 0, 0, is_async ? ASYNC : 0);
    CHECK(s);
    u32 decompression = 3;
    CHECK(WinHttpSetOption(s, DECOMPRESSION, &decompression, 4));
    if (is_async) CHECK(WinHttpSetStatusCallback(s, on_status, 0xffffffff, 0) != (callback)-1);
    return s;
}

static u64 open_request(u64 c, const wchar *verb, const wchar *path) {
    u64 r = WinHttpOpenRequest(c, verb, path, 0, 0, 0, SECURE);
    CHECK(r);
    return r;
}

static void receive_response(u64 r, int is_async) {
    CHECK(WinHttpReceiveResponse(r, 0));
    if (is_async) CHECK(latest_status == HEADERS_AVAILABLE);
}

static void send_request(u64 r, const wchar *headers, const char *body, u32 length, int is_async) {
    CHECK(WinHttpSendRequest(r, headers, headers ? 0xffffffff : 0, body, length, length, 1));
    if (is_async) CHECK(latest_status == SEND_COMPLETE);
    receive_response(r, is_async);
}

static u32 status_code(u64 r) {
    u32 status = 0, size = 4;
    CHECK(WinHttpQueryHeaders(r, QUERY_STATUS_NUMBER, 0, &status, &size, 0) && size == 4);
    return status;
}

static u32 read_body(u64 r, int is_async) {
    u32 total = 0;
    for (;;) {
        u32 n = 0;
        CHECK(total + 7 <= sizeof(received));
        CHECK(WinHttpReadData(r, received + total, 7, is_async ? 0 : &n));
        if (is_async) {
            CHECK(latest_status == READ_COMPLETE);
            n = latest_length;
        }
        if (!n) return total;
        total += n;
    }
}

static void certificate(u64 r) {
    u32 size = 4, bitness = 0;
    CHECK(WinHttpQueryOption(r, KEY_BITNESS, &bitness, &size) && bitness == 256);
    struct certificate_info info;
    size = sizeof(info);
    CHECK(WinHttpQueryOption(r, CERTIFICATE, &info, &size) && size == sizeof(info));
    CHECK(contains(info.subject, L"Xenora test ed25519 server"));
    CHECK(contains(info.issuer, L"Xenora test ed25519 root"));
    CHECK(info.key_size == 32);
    CHECK(LocalFree(info.subject) == 0 && LocalFree(info.issuer) == 0);
}

// The server updates its keys in the middle of this response.
static void chunked(u64 c, int is_async) {
    u64 r = open_request(c, L"GET", L"/chunked");
    send_request(r, 0, 0, 0, is_async);
    CHECK(status_code(r) == 200);
    certificate(r);
    CHECK(read_body(r, is_async) == 20 && equal(received, "hello, hello, hello\n", 20));
    wchar trailer[8];
    u32 size = sizeof(trailer);
    CHECK(WinHttpQueryHeaders(r, QUERY_CUSTOM | QUERY_TRAILERS, L"X-Checksum", trailer, &size, 0));
    CHECK(size == 4 && trailer[0] == 'o' && trailer[1] == 'k' && !trailer[2]);
    CHECK(WinHttpCloseHandle(r));
}

static void authenticated(u64 c, int is_async) {
    u64 r = open_request(c, L"GET", L"/private");
    send_request(r, 0, 0, 0, is_async);
    CHECK(status_code(r) == 401);
    u32 supported = 0, first = 0, target = 7;
    CHECK(WinHttpQueryAuthSchemes(r, &supported, &first, &target));
    CHECK(supported == AUTH_BASIC && first == AUTH_BASIC && target == AUTH_TARGET_SERVER);
    CHECK(WinHttpSetCredentials(r, AUTH_TARGET_SERVER, AUTH_BASIC, L"user", L"pa ss", 0));
    send_request(r, 0, 0, 0, is_async);
    CHECK(status_code(r) == 200);
    CHECK(read_body(r, is_async) == 2 && equal(received, "ok", 2));
    CHECK(WinHttpCloseHandle(r));
}

static void expect_continue(u64 c, int is_async) {
    u64 r = open_request(c, L"PUT", L"/continue");
    send_request(r, L"Expect: 100-continue\r\n", "body", 4, is_async);
    CHECK(status_code(r) == 200);
    CHECK(read_body(r, is_async) == 4 && equal(received, "done", 4));
    CHECK(WinHttpCloseHandle(r));
}

static void send_text(u64 ws, u32 kind, const char *text, u32 length, int is_async) {
    CHECK(WinHttpWebSocketSend(ws, kind, text, length) == 0);
    if (is_async) CHECK(latest_status == WRITE_COMPLETE && latest_value == length);
}

static void websocket(u64 c, int is_async) {
    u64 r = open_request(c, L"GET", L"/socket");
    CHECK(WinHttpSetOption(r, UPGRADE, 0, 0));
    send_request(r, 0, 0, 0, is_async);
    CHECK(status_code(r) == 101);
    u64 ws = WinHttpWebSocketCompleteUpgrade(r, 1);
    CHECK(ws);
    CHECK(WinHttpCloseHandle(r));
    send_text(ws, UTF8_FRAGMENT, "fr", 2, is_async);
    send_text(ws, UTF8_FRAGMENT, "ag", 2, is_async);
    // A message cannot change its type between fragments.
    CHECK(WinHttpWebSocketSend(ws, BINARY_MESSAGE, "x", 1) == 87);
    send_text(ws, UTF8_MESSAGE, "ment", 4, is_async);
    u32 total = 0, kind = UTF8_FRAGMENT;
    while (kind == UTF8_FRAGMENT) {
        u32 n = 0;
        CHECK(WinHttpWebSocketReceive(ws, received + total, 32 - total, is_async ? 0 : &n,
                                      is_async ? 0 : &kind) == 0);
        if (is_async) {
            CHECK(latest_status == READ_COMPLETE && latest_length == 8);
            n = latest_value;
            kind = latest_kind;
        }
        total += n;
        CHECK(total < 32);
    }
    CHECK(kind == UTF8_MESSAGE && total == 5 && equal(received, "Hello", 5));
    // The close reason must be UTF-8.
    CHECK(WinHttpWebSocketClose(ws, 1000, "\xff", 1) == 87);
    CHECK(WinHttpWebSocketClose(ws, 1000, "bye", 3) == 0);
    if (is_async) CHECK(latest_status == CLOSE_COMPLETE);
    u16 status = 0;
    u32 length = 0;
    CHECK(WinHttpWebSocketQueryCloseStatus(ws, &status, received, sizeof(received), &length) == 0);
    CHECK(status == 1000 && length == 2 && equal(received, "ok", 2));
    CHECK(WinHttpCloseHandle(ws));
}

// The peer answers with TLS 1.2 and the RFC 8446 downgrade sentinel.
static void downgrade(u16 port, int is_async) {
    u64 s = session(is_async), c = WinHttpConnect(s, L"127.0.0.1", port, 0);
    CHECK(c);
    u64 r = open_request(c, L"GET", L"/downgrade");
    secure_status = async_error = 0;
    int ok = WinHttpSendRequest(r, 0, 0, 0, 0, 0, 1);
    if (is_async) {
        CHECK(ok && secure_status && async_error == 12175 && latest_status == REQUEST_ERROR);
    } else CHECK(!ok && GetLastError() == 12175);
    CHECK(WinHttpCloseHandle(r) && WinHttpCloseHandle(c) && WinHttpCloseHandle(s));
}

void entry(void) {
    u64 root = CertOpenStore(10, 1, 0, 0x10000, L"ROOT");
    CHECK(root && CertAddEncodedCertificateToStore(root, 1, root_der, sizeof(root_der), 4, 0));
    CHECK(CertCloseStore(root, 0));
    for (int is_async = 0; is_async <= 1; ++is_async) {
        u64 s = session(is_async);
        u32 protocols = PROTOCOL_TLS1_3;
        CHECK(WinHttpSetOption(s, PROTOCOLS, &protocols, 4));
        u64 c = WinHttpConnect(s, L"127.0.0.1", argument(1), 0);
        CHECK(c);
        chunked(c, is_async);
        authenticated(c, is_async);
        expect_continue(c, is_async);
        websocket(c, is_async);
        CHECK(WinHttpCloseHandle(c) && WinHttpCloseHandle(s));
        downgrade(argument(2), is_async);
    }
    ExitProcess(0);
}

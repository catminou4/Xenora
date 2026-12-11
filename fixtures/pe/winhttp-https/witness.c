// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest. Failed assertions exit with their line number.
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
API u32 WaitForMultipleObjects(u32, const u64 *, int, u32);
API u32 WaitForSingleObject(u64, u32);
API u64 CreateThread(void *, u64, u32 (*)(void *), void *, u32, u32 *);
API void Sleep(u32);
API int CloseHandle(u64);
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
API int WinHttpWriteData(u64, const void *, u32, u32 *);
API int WinHttpReceiveResponse(u64, void *);
API int WinHttpReadData(u64, void *, u32, u32 *);
API int WinHttpCloseHandle(u64);
API u64 WinHttpWebSocketCompleteUpgrade(u64, u64);
API u32 WinHttpWebSocketSend(u64, u32, const void *, u32);
API u32 WinHttpWebSocketReceive(u64, void *, u32, u32 *, u32 *);
API u32 WinHttpWebSocketShutdown(u64, u16, const void *, u32);
API u32 WinHttpWebSocketClose(u64, u16, const void *, u32);

struct address { u16 family; u16 port; u8 ip[4]; u8 zero[8]; };
struct pollfd { u64 fd; short events; short revents; };
struct netevents { u32 mask; int errors[10]; };
API int WSAStartup(u16, void *);
API int WSACleanup(void);
API u64 socket(int, int, int);
API int bind(u64, const struct address *, int);
API int listen(u64, int);
API int connect(u64, const struct address *, int);
API u64 accept(u64, void *, void *);
API int getsockname(u64, struct address *, int *);
API int send(u64, const void *, int, int);
API int recv(u64, void *, int, int);
API int closesocket(u64);
API int ioctlsocket(u64, u32, u32 *);
API int WSAGetLastError(void);
API u64 WSACreateEvent(void);
API int WSACloseEvent(u64);
API int WSAEventSelect(u64, u64, u32);
API int WSAEnumNetworkEvents(u64, u64, struct netevents *);
API u32 WSAWaitForMultipleEvents(u32, const u64 *, int, u32, int);
API int WSAPoll(struct pollfd *, u32, int);

#include "root.h"

// Public winhttp.h values and WINHTTP_CERTIFICATE_INFO Win64 layout.
enum {
    ASYNC = 0x10000000, SECURE = 0x00800000,
    SECURITY_FLAGS = 31, CERTIFICATE = 32, KEY_BITNESS = 36,
    PROTOCOLS = 84, REDIRECT_POLICY = 88, UPGRADE = 114,
    SECURE_FAILURE = 0x10000, HEADERS_AVAILABLE = 0x20000,
    READ_COMPLETE = 0x80000, WRITE_COMPLETE = 0x100000,
    REQUEST_ERROR = 0x200000, SEND_COMPLETE = 0x400000,
    CLOSE_COMPLETE = 0x2000000, SHUTDOWN_COMPLETE = 0x4000000,
    FD_READ = 1, FD_WRITE = 2, FD_ACCEPT = 8, FD_CONNECT = 16, FD_CLOSE = 32,
    POLLRDNORM = 0x100, POLLWRNORM = 0x10, POLLHUP = 2, POLLNVAL = 4
};
struct certificate_info {
    u64 expiry, start;
    wchar *subject, *issuer, *protocol, *signature, *encryption;
    u32 key_size;
};

static u32 latest_status, latest_length, latest_value, latest_kind, secure_status, async_error;
static u8 received[32];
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
    if (status == READ_COMPLETE || status == WRITE_COMPLETE) {
        if (information && length == 4 && status == WRITE_COMPLETE)
            latest_value = *(u32 *)information;
        if (information && length == 8) {
            latest_value = ((u32 *)information)[0];
            latest_kind = ((u32 *)information)[1];
        }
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

static int equal(const u8 *a, const char *b, u32 n) {
    for (u32 i = 0; i < n; ++i)
        if (a[i] != (u8)b[i]) return 0;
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
    u64 s = WinHttpOpen(L"Xenora HTTPS witness", 1, 0, 0, is_async ? ASYNC : 0);
    CHECK(s);
    u32 protocols = 0xa8, size = 4, policy = 0;
    CHECK(!WinHttpSetOption(s, PROTOCOLS, &protocols, 4) && GetLastError() == 50);
    protocols = 0x800;
    CHECK(WinHttpSetOption(s, PROTOCOLS, &protocols, 4));
    CHECK(WinHttpQueryOption(s, PROTOCOLS, &protocols, &size) && protocols == 0x800 && size == 4);
    size = 4;
    CHECK(WinHttpQueryOption(s, REDIRECT_POLICY, &policy, &size) && policy == 1 && size == 4);
    if (is_async) CHECK(WinHttpSetStatusCallback(s, on_status, 0xffffffff, 0) != (callback)-1);
    return s;
}

static u64 open_request(u64 c, const wchar *verb, const wchar *path) {
    u64 r = WinHttpOpenRequest(c, verb, path, 0, 0, 0, SECURE);
    CHECK(r);
    return r;
}

static void certificate(u64 r, int rsa) {
    u32 flags = 0, size = 4, bitness = 0;
    CHECK(WinHttpQueryOption(r, SECURITY_FLAGS, &flags, &size));
    CHECK((flags & 0x20000001) == 0x20000001);
    size = 4;
    CHECK(WinHttpQueryOption(r, KEY_BITNESS, &bitness, &size) && bitness == 128);
    struct certificate_info info;
    size = 0;
    CHECK(!WinHttpQueryOption(r, CERTIFICATE, 0, &size) && GetLastError() == 122 && size == sizeof(info));
    size = sizeof(info);
    CHECK(WinHttpQueryOption(r, CERTIFICATE, &info, &size));
    CHECK(size == sizeof(info));
    // UTC dates fixed by fixtures/pki/generate.py.
    CHECK(info.start == 133485408000000000ull && info.expiry == 136956960000000000ull);
    CHECK(contains(info.subject, rsa ? L"Xenora test RSA server" : L"Xenora test TLS server"));
    CHECK(contains(info.issuer, L"Xenora test intermediate"));
    CHECK(LocalFree(info.subject) == 0 && LocalFree(info.issuer) == 0);
    CHECK(!info.protocol && !info.signature && !info.encryption && info.key_size == 16);
}

static void request_response(u64 c, int is_async) {
    u64 r = open_request(c, is_async ? L"POST" : L"GET", L"/body");
    if (is_async) {
        CHECK(WinHttpSendRequest(r, L"X-Witness: TLS\r\n", 0xffffffff, "hello", 5, 11, 1));
        CHECK(latest_status == SEND_COMPLETE);
        CHECK(WinHttpWriteData(r, " world", 6, 0));
        CHECK(latest_status == WRITE_COMPLETE && latest_value == 6);
    } else CHECK(WinHttpSendRequest(r, L"X-Witness: TLS\r\n", 0xffffffff, 0, 0, 0, 1));
    CHECK(WinHttpReceiveResponse(r, 0));
    if (is_async) CHECK(latest_status == HEADERS_AVAILABLE);
    certificate(r, is_async);
    u32 total = 0;
    while (total < 11) {
        u32 n = 0;
        CHECK(WinHttpReadData(r, received + total, 3, is_async ? 0 : &n));
        if (is_async) {
            CHECK(latest_status == READ_COMPLETE);
            n = latest_length;
        }
        CHECK(n > 0 && n <= 3 && total + n <= 11);
        total += n;
    }
    CHECK(equal(received, "hello world", 11));
    CHECK(WinHttpCloseHandle(r));
}

static void websocket(u64 c, int is_async) {
    u64 r = open_request(c, L"GET", L"/socket");
    CHECK(WinHttpSetOption(r, UPGRADE, 0, 0));
    CHECK(WinHttpSendRequest(r, 0, 0, 0, 0, 0, 1));
    if (is_async) CHECK(latest_status == SEND_COMPLETE);
    CHECK(WinHttpReceiveResponse(r, 0));
    if (is_async) CHECK(latest_status == HEADERS_AVAILABLE);
    u64 ws = WinHttpWebSocketCompleteUpgrade(r, 1);
    CHECK(ws);
    CHECK(WinHttpCloseHandle(r));
    CHECK(WinHttpWebSocketSend(ws, 2, "ping", 4) == 0);
    if (is_async) CHECK(latest_status == WRITE_COMPLETE && latest_value == 4);
    u32 n = 0, kind = 0;
    CHECK(WinHttpWebSocketReceive(ws, received, sizeof(received), is_async ? 0 : &n, is_async ? 0 : &kind) == 0);
    if (is_async) {
        CHECK(latest_status == READ_COMPLETE && latest_length == 8);
        n = latest_value;
        kind = latest_kind;
    }
    CHECK(n == 4 && kind == 2 && equal(received, "pong", 4));
    CHECK(WinHttpWebSocketShutdown(ws, 1000, 0, 0) == 0);
    if (is_async) CHECK(latest_status == SHUTDOWN_COMPLETE);
    CHECK(WinHttpWebSocketClose(ws, 1000, 0, 0) == 0);
    if (is_async) CHECK(latest_status == CLOSE_COMPLETE);
    CHECK(WinHttpCloseHandle(ws));
}

static void failed(u16 port, u32 flag, int is_async) {
    u64 s = session(is_async), c = WinHttpConnect(s, L"127.0.0.1", port, 0);
    CHECK(c);
    u64 r = open_request(c, L"GET", L"/reject");
    // This TLS engine has no selective validation override API. The requested
    // WinHTTP ignore semantics are unsupported and must leave strict policy in force.
    u32 ignore = flag == 8 ? 0x100 : (flag == 16 ? 0x1000 : 0x2000);
    CHECK(!WinHttpSetOption(r, SECURITY_FLAGS, &ignore, 4) && GetLastError() == 50);
    secure_status = async_error = 0;
    int ok = WinHttpSendRequest(r, 0, 0, 0, 0, 0, 1);
    if (is_async) {
        CHECK(ok && secure_status == flag && async_error == 12175 && latest_status == REQUEST_ERROR);
    } else CHECK(!ok && GetLastError() == 12175);
    CHECK(WinHttpCloseHandle(r) && WinHttpCloseHandle(c) && WinHttpCloseHandle(s));
}

static u32 delayed_send(void *arg) {
    Sleep(5);
    CHECK(send((u64)arg, "abc", 3, 0) == 3);
    return 0;
}

static void winsock(void) {
    u8 wsadata[408];
    CHECK(WSAStartup(0x202, wsadata) == 0);
    u64 listener = socket(2, 1, 6), client = socket(2, 1, 6);
    CHECK(listener != (u64)-1 && client != (u64)-1);
    struct address address = {2, 0, {127, 0, 0, 1}, {0}};
    CHECK(bind(listener, &address, sizeof(address)) == 0 && listen(listener, 1) == 0);
    int length = sizeof(address);
    CHECK(getsockname(listener, &address, &length) == 0 && address.port != 0);
    u64 events[3];
    events[0] = WSACreateEvent();
    events[1] = WSACreateEvent();
    events[2] = WSACreateEvent();
    CHECK(events[0] && events[1] && events[2]);
    CHECK(WSAEventSelect(listener, events[0], FD_ACCEPT) == 0);
    CHECK(WSAEventSelect(client, events[1], FD_CONNECT | FD_WRITE) == 0);
    CHECK(connect(client, &address, sizeof(address)) == 0);
    CHECK(WaitForMultipleObjects(2, events, 1, 0) == 0);
    struct netevents found;
    for (int i = 0; i < 10; ++i) found.errors[i] = 0x12345678;
    CHECK(WSAEnumNetworkEvents(listener, events[0], &found) == 0);
    CHECK(found.mask == FD_ACCEPT && found.errors[3] == 0);
    for (int i = 0; i < 10; ++i) if (i != 3) CHECK(found.errors[i] == 0x12345678);
    CHECK(WSAEnumNetworkEvents(client, events[1], &found) == 0);
    CHECK(found.mask == (FD_CONNECT | FD_WRITE) && found.errors[4] == 0 && found.errors[1] == 0);
    CHECK(WSAWaitForMultipleEvents(2, events, 0, 0, 0) == 258);
    u64 peer = accept(listener, 0, 0);
    CHECK(peer != (u64)-1);
    u32 value = 1;
    CHECK(ioctlsocket(peer, 0x8004667e, &value) == 0);
    CHECK(recv(peer, received, sizeof(received), 0) == -1 && WSAGetLastError() == 10035);
    CHECK(WSAEventSelect(peer, events[2], FD_READ | FD_CLOSE) == 0);
    struct pollfd p = {peer, POLLRDNORM | POLLWRNORM, 0};
    CHECK(WSAPoll(&p, 1, 0) == 1 && p.revents == POLLWRNORM);
    p.events = POLLRDNORM;
    CHECK(WSAPoll(&p, 1, 5) == 0 && p.revents == 0);
    CHECK(ioctlsocket(peer, 0x4004667f, &value) == 0 && value == 0);
    CHECK(WSAPoll(&p, 0, 0) == -1 && WSAGetLastError() == 10022);
    u64 sender = CreateThread(0, 0, delayed_send, (void *)client, 0, 0);
    CHECK(sender);
    CHECK(WSAPoll(&p, 1, -1) == 1 && p.revents == POLLRDNORM);
    CHECK(WaitForSingleObject(sender, 1000) == 0 && CloseHandle(sender));
    p.events = POLLRDNORM | POLLWRNORM;
    CHECK(WSAWaitForMultipleEvents(1, events + 2, 0, 0, 0) == 0);
    CHECK(WSAEnumNetworkEvents(peer, events[2], &found) == 0 && found.mask == FD_READ && found.errors[0] == 0);
    CHECK(ioctlsocket(peer, 0x4004667f, &value) == 0 && value == 3);
    CHECK(WSAPoll(&p, 1, 0) == 1 && p.revents == (POLLRDNORM | POLLWRNORM));
    CHECK(recv(peer, received, sizeof(received), 0) == 3 && equal(received, "abc", 3));
    p.events = POLLRDNORM;
    sender = CreateThread(0, 0, delayed_send, (void *)client, 0, 0);
    CHECK(sender);
    CHECK(WSAPoll(&p, 1, 1000) == 1 && p.revents == POLLRDNORM);
    CHECK(WaitForSingleObject(sender, 1000) == 0 && CloseHandle(sender));
    CHECK(WSAEnumNetworkEvents(peer, events[2], &found) == 0 && found.mask == FD_READ);
    CHECK(recv(peer, received, sizeof(received), 0) == 3 && equal(received, "abc", 3));
    value = 0;
    CHECK(ioctlsocket(peer, 0x8004667e, &value) == -1 && WSAGetLastError() == 10022);
    CHECK(WSAEventSelect(peer, 0, 0) == 0);
    CHECK(ioctlsocket(peer, 0x8004667e, &value) == 0);
    sender = CreateThread(0, 0, delayed_send, (void *)client, 0, 0);
    CHECK(sender);
    CHECK(recv(peer, received, sizeof(received), 0) == 3 && equal(received, "abc", 3));
    CHECK(WaitForSingleObject(sender, 1000) == 0 && CloseHandle(sender));
    CHECK(WSAEventSelect(peer, events[2], FD_READ | FD_CLOSE) == 0);
    CHECK(send(client, "end", 3, 0) == 3);
    CHECK(closesocket(client) == 0);
    // FD_CLOSE is deferred until the buffered data has been consumed.
    CHECK(WSAWaitForMultipleEvents(1, events + 2, 0, 0, 0) == 0);
    CHECK(WSAEnumNetworkEvents(peer, events[2], &found) == 0 && found.mask == FD_READ);
    CHECK(recv(peer, received, 1, 0) == 1 && equal(received, "e", 1));
    CHECK(WSAWaitForMultipleEvents(1, events + 2, 0, 0, 0) == 0);
    CHECK(WSAEnumNetworkEvents(peer, events[2], &found) == 0 && found.mask == FD_READ);
    CHECK(recv(peer, received, sizeof(received), 0) == 2 && equal(received, "nd", 2));
    CHECK(WSAWaitForMultipleEvents(1, events + 2, 0, 0, 0) == 0);
    CHECK(WSAEnumNetworkEvents(peer, events[2], &found) == 0 && found.mask == FD_CLOSE && found.errors[5] == 0);
    CHECK(WSAPoll(&p, 1, 0) == 1 && (p.revents & POLLHUP));
    CHECK(recv(peer, received, sizeof(received), 0) == 0);
    struct pollfd invalid[2] = {{peer, POLLWRNORM, 0}, {(u64)-1, POLLRDNORM, 0}};
    CHECK(WSAPoll(invalid, 2, 0) == 2 && (invalid[0].revents & POLLHUP) && invalid[1].revents == POLLNVAL);
    CHECK(WSAPoll(invalid + 1, 1, 0) == -1 && WSAGetLastError() == 10022);
    CHECK(closesocket(peer) == 0 && closesocket(listener) == 0);
    CHECK(WSACloseEvent(events[0]) && WSACloseEvent(events[1]) && WSACloseEvent(events[2]));
    CHECK(WSACleanup() == 0);
}

void entry(void) {
    if (argument(1) == 1) {
        winsock();
        ExitProcess(0);
    }
    u64 root = CertOpenStore(10, 1, 0, 0x10000, L"ROOT");
    CHECK(root && CertAddEncodedCertificateToStore(root, 1, root_der, sizeof(root_der), 4, 0));
    CHECK(CertCloseStore(root, 0));
    for (int is_async = 0; is_async <= 1; ++is_async) {
        u64 s = session(is_async), c = WinHttpConnect(s, L"127.0.0.1", argument(2), 0);
        CHECK(c);
        request_response(c, is_async);
        websocket(c, is_async);
        CHECK(WinHttpCloseHandle(c) && WinHttpCloseHandle(s));
        failed(argument(3), 8, is_async);
        failed(argument(4), 32, is_async);
        failed(argument(5), 16, is_async);
    }
    u64 s = session(0), c = WinHttpConnect(s, L"127.0.0.1", argument(2), 0);
    CHECK(c);
    u64 r = open_request(c, L"GET", L"/redirect-valid");
    CHECK(WinHttpSendRequest(r, 0, 0, 0, 0, 0, 1));
    CHECK(WinHttpReceiveResponse(r, 0));
    certificate(r, 1);
    u32 n = 0;
    CHECK(WinHttpReadData(r, received, sizeof(received), &n) && n == 2 && equal(received, "ok", 2));
    CHECK(WinHttpCloseHandle(r));
    r = open_request(c, L"GET", L"/redirect-invalid");
    CHECK(WinHttpSendRequest(r, 0, 0, 0, 0, 0, 1));
    CHECK(!WinHttpReceiveResponse(r, 0) && GetLastError() == 12175);
    CHECK(WinHttpCloseHandle(r));
    r = open_request(c, L"GET", L"/downgrade");
    CHECK(WinHttpSendRequest(r, 0, 0, 0, 0, 0, 1));
    CHECK(!WinHttpReceiveResponse(r, 0) && GetLastError() == 12156);
    CHECK(WinHttpCloseHandle(r) && WinHttpCloseHandle(c) && WinHttpCloseHandle(s));
    ExitProcess(0);
}

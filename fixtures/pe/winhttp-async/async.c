// SPDX-License-Identifier: GPL-3.0-or-later

// Original freestanding AMD64 guest for asynchronous WinHTTP completions.
// It is driven from its status callback against a scripted loopback server in
// crates/loader/tests/runtime_winhttp_callbacks.rs. A failed check exits with
// its source line.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned short wchar;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef void (*status_callback)(u64 handle, u64 context, u32 status, void *information, u32 length);

#define IMPORT __declspec(dllimport)
#define CHECK(condition) do { if (!(condition)) ExitProcess(__LINE__); } while (0)

IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT const char *GetCommandLineA(void);
IMPORT u32 GetLastError(void);
IMPORT int WinHttpCheckPlatform(void);
IMPORT u64 WinHttpOpen(const wchar *, u32, const wchar *, const wchar *, u32);
IMPORT u64 WinHttpConnect(u64, const wchar *, u16, u32);
IMPORT u64 WinHttpOpenRequest(u64, const wchar *, const wchar *, const wchar *, const wchar *,
                              const wchar *const *, u32);
IMPORT status_callback WinHttpSetStatusCallback(u64, status_callback, u32, u64);
IMPORT int WinHttpSetOption(u64, u32, const void *, u32);
IMPORT int WinHttpSetTimeouts(u64, int, int, int, int);
IMPORT int WinHttpSendRequest(u64, const wchar *, u32, const void *, u32, u32, u64);
IMPORT int WinHttpWriteData(u64, const void *, u32, u32 *);
IMPORT int WinHttpReceiveResponse(u64, void *);
IMPORT int WinHttpQueryHeaders(u64, u32, const wchar *, void *, u32 *, u32 *);
IMPORT int WinHttpQueryDataAvailable(u64, u32 *);
IMPORT int WinHttpReadData(u64, void *, u32, u32 *);
IMPORT int WinHttpCloseHandle(u64);
IMPORT u64 WinHttpWebSocketCompleteUpgrade(u64, u64);
IMPORT u32 WinHttpWebSocketSend(u64, u32, const void *, u32);
IMPORT u32 WinHttpWebSocketReceive(u64, void *, u32, u32 *, u32 *);
IMPORT u32 WinHttpWebSocketShutdown(u64, u16, const void *, u32);
IMPORT u32 WinHttpWebSocketClose(u64, u16, const void *, u32);
IMPORT u32 WinHttpWebSocketQueryCloseStatus(u64, u16 *, void *, u32, u32 *);

enum {
    NO_PROXY = 1,
    FLAG_ASYNC = 0x10000000,
    OPTION_CONTEXT_VALUE = 78,
    OPTION_UPGRADE_TO_WEB_SOCKET = 114,
    QUERY_STATUS_CODE_NUMBER = 19 | 0x20000000,

    HANDLE_CREATED = 0x400,
    HANDLE_CLOSING = 0x800,
    HEADERS_AVAILABLE = 0x20000,
    DATA_AVAILABLE = 0x40000,
    READ_COMPLETE = 0x80000,
    WRITE_COMPLETE = 0x100000,
    REQUEST_ERROR = 0x200000,
    SENDREQUEST_COMPLETE = 0x400000,
    CLOSE_COMPLETE = 0x2000000,
    SHUTDOWN_COMPLETE = 0x4000000,
    ALL_COMPLETIONS = 0x017E0000,

    ERROR_INVALID_HANDLE = 6,
    ERROR_INVALID_PARAMETER = 87,
    ERROR_INVALID_OPERATION = 4317,
    ERROR_OPERATION_CANCELLED = 12017,
    ERROR_INCORRECT_HANDLE_STATE = 12019,
    ERROR_CANNOT_CONNECT = 12029,
    ERROR_CONNECTION_ERROR = 12030,

    API_RECEIVE_RESPONSE = 1,
    API_QUERY_DATA_AVAILABLE = 2,
    API_READ_DATA = 3,
    API_SEND_REQUEST = 5,
    SOCKET_RECEIVE_OPERATION = 1,

    UTF8_MESSAGE = 2,
    CLOSE_BUFFER = 4,
    BODY_LENGTH = 3000,
    READ_LIMIT = 7,
    MAX_EVENTS = 2048,
};

static const u64 SESSION_CONTEXT = 0x1111111122222222ull;
static const u64 CONNECTION_CONTEXT = 0x3333333344444444ull;
static const u64 REQUEST_CONTEXT = 0x5555555566666666ull;
static const u64 SEND_CONTEXT = 0x7777777788888888ull;
static const u64 SOCKET_CONTEXT = 0x99999999aaaaaaaaull;

struct event {
    u32 status;
    u32 length;
    u64 handle;
    u64 context;
    void *information;
    u64 first;  // A DWORD, HINTERNET, dwResult or dwBytesTransferred.
    u32 second; // dwError or eBufferType.
    u32 third;  // WINHTTP_WEB_SOCKET_OPERATION.
    u64 stack;  // The address of a local in the callback frame.
};

static struct event events[MAX_EVENTS];
static u32 event_count;
static void (*react)(const struct event *);
static u8 body[BODY_LENGTH + 64];
static u32 received;
static u64 socket_handle;
static u8 socket_buffer[64];
static const char optional_body[] = "hello ";
static const char rest_body[] = "world";

static void on_status(u64 handle, u64 context, u32 status, void *information, u32 length) {
    volatile u8 marker = 0;
    CHECK(event_count < MAX_EVENTS);
    struct event *e = &events[event_count++];
    e->status = status;
    e->length = length;
    e->handle = handle;
    e->context = context;
    e->information = information;
    e->stack = (u64)&marker;
    if (status == HANDLE_CREATED || status == HANDLE_CLOSING) {
        CHECK(information && length == 8);
        e->first = *(const u64 *)information;
    } else if (status == DATA_AVAILABLE) {
        CHECK(information && length == 4);
        e->first = *(const u32 *)information;
    } else if (status == REQUEST_ERROR) {
        CHECK(information && (length == 16 || length == 24));
        e->first = *(const u64 *)information;
        e->second = *(const u32 *)((const u8 *)information + 8);
        if (length == 24)
            e->third = *(const u32 *)((const u8 *)information + 16);
    } else if (status == WRITE_COMPLETE && handle != socket_handle) {
        CHECK(information && length == 4);
        e->first = *(const u32 *)information;
    } else if ((status == WRITE_COMPLETE || status == READ_COMPLETE) && handle == socket_handle) {
        CHECK(information && length == 8);
        e->first = ((const u32 *)information)[0];
        e->second = ((const u32 *)information)[1];
    }
    if (react)
        react(e);
}

static u16 argument(int index) {
    const char *cursor = GetCommandLineA();
    while (index--) {
        while (*cursor && *cursor != ' ')
            ++cursor;
        CHECK(*cursor == ' ');
        ++cursor;
    }
    u32 value = 0;
    while (*cursor >= '0' && *cursor <= '9') {
        value = value * 10 + (u32)(*cursor++ - '0');
        CHECK(value <= 65535);
    }
    CHECK(value && (!*cursor || *cursor == ' '));
    return (u16)value;
}

static int same(const void *left, const void *right, u32 length) {
    const u8 *a = left, *b = right;
    for (u32 i = 0; i < length; ++i)
        if (a[i] != b[i])
            return 0;
    return 1;
}

static void set_context(u64 handle, u64 context) {
    CHECK(WinHttpSetOption(handle, OPTION_CONTEXT_VALUE, &context, sizeof(context)));
}

static void expect(u32 index, u32 status, u64 handle, u64 context) {
    CHECK(index < event_count);
    CHECK(events[index].status == status);
    CHECK(events[index].handle == handle);
    CHECK(events[index].context == context);
}

static u64 new_request(u64 connection, const wchar *verb, const wchar *path) {
    const u64 request = WinHttpOpenRequest(connection, verb, path, 0, 0, 0, 0);
    CHECK(request);
    return request;
}

static u32 status_code(u64 request) {
    u32 code = 0, size = sizeof(code);
    CHECK(WinHttpQueryHeaders(request, QUERY_STATUS_CODE_NUMBER, 0, &code, &size, 0));
    return code;
}

// POST with an initial and a later body part, then a read loop in 7-byte steps.
static void on_post(const struct event *e) {
    switch (e->status) {
    case SENDREQUEST_COMPLETE:
        CHECK(WinHttpWriteData(e->handle, rest_body, 5, 0));
        // The write has not been delivered, so the request takes no new call.
        CHECK(!WinHttpReceiveResponse(e->handle, 0));
        CHECK(GetLastError() == ERROR_INCORRECT_HANDLE_STATE);
        break;
    case WRITE_COMPLETE:
        CHECK(WinHttpReceiveResponse(e->handle, 0));
        break;
    case HEADERS_AVAILABLE:
        CHECK(status_code(e->handle) == 200);
        CHECK(WinHttpQueryDataAvailable(e->handle, 0));
        break;
    case DATA_AVAILABLE:
        if (e->first == 0) {
            const u32 before = event_count;
            CHECK(WinHttpCloseHandle(e->handle));
            // HANDLE_CLOSING arrived inside the close, and the handle is gone.
            CHECK(event_count == before + 1 && events[before].status == HANDLE_CLOSING);
            CHECK(!WinHttpReadData(e->handle, body, 1, 0));
            CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        } else {
            CHECK(received + READ_LIMIT <= sizeof(body));
            const u32 wanted = e->first < READ_LIMIT ? (u32)e->first : READ_LIMIT;
            CHECK(WinHttpReadData(e->handle, body + received, wanted, 0));
        }
        break;
    case READ_COMPLETE:
        CHECK(e->information == body + received);
        CHECK(e->length > 0 && e->length <= READ_LIMIT);
        received += e->length;
        CHECK(WinHttpQueryDataAvailable(e->handle, 0));
        break;
    case HANDLE_CREATED:
    case HANDLE_CLOSING:
        break;
    default:
        CHECK(0);
    }
}

static void post_scenario(u64 session, u64 connection) {
    event_count = 0;
    received = 0;
    react = on_post;
    const u64 request = new_request(connection, L"POST", L"/post");
    set_context(request, REQUEST_CONTEXT);
    CHECK(WinHttpSendRequest(request, 0, 0, optional_body, 6, 11, SEND_CONTEXT));

    // The whole exchange was driven from the callback before the call returned.
    expect(0, HANDLE_CREATED, connection, CONNECTION_CONTEXT);
    CHECK(events[0].first == request);
    expect(1, SENDREQUEST_COMPLETE, request, SEND_CONTEXT);
    CHECK(events[1].information == optional_body && events[1].length == 6);
    expect(2, WRITE_COMPLETE, request, SEND_CONTEXT);
    CHECK(events[2].first == 5);
    expect(3, HEADERS_AVAILABLE, request, SEND_CONTEXT);
    CHECK(events[3].information == 0 && events[3].length == 0);
    u32 index = 4, total = 0;
    for (;;) {
        expect(index, DATA_AVAILABLE, request, SEND_CONTEXT);
        const u64 available = events[index++].first;
        if (!available)
            break;
        expect(index, READ_COMPLETE, request, SEND_CONTEXT);
        CHECK(events[index].length <= available);
        total += events[index++].length;
    }
    expect(index, HANDLE_CLOSING, request, SEND_CONTEXT);
    CHECK(events[index].first == request);
    CHECK(event_count == index + 1);
    // Completions run one after another at the same depth; only the close
    // notification nests inside the callback that closed the handle.
    for (u32 i = 1; i < index; ++i)
        CHECK(events[i].stack == events[1].stack);
    CHECK(events[index].stack < events[1].stack);
    CHECK(index > 2 * (BODY_LENGTH / READ_LIMIT));
    CHECK(total == BODY_LENGTH && received == BODY_LENGTH);
    for (u32 i = 0; i < BODY_LENGTH; ++i)
        CHECK(body[i] == (u8)((i * 7 + 3) % 251));
    CHECK(!WinHttpCloseHandle(request) && GetLastError() == ERROR_INVALID_HANDLE);
    (void)session;
}

// The server closes without answering.
static void on_hangup(const struct event *e) {
    if (e->status == SENDREQUEST_COMPLETE) {
        CHECK(WinHttpReceiveResponse(e->handle, 0));
    } else if (e->status == REQUEST_ERROR) {
        CHECK(!WinHttpQueryDataAvailable(e->handle, 0));
        CHECK(GetLastError() == ERROR_INCORRECT_HANDLE_STATE);
    }
}

static void hangup_scenario(u64 connection) {
    react = 0;
    const u64 request = new_request(connection, L"GET", L"/hangup");
    set_context(request, REQUEST_CONTEXT);
    event_count = 0;
    react = on_hangup;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, 0));
    expect(0, SENDREQUEST_COMPLETE, request, REQUEST_CONTEXT);
    CHECK(events[0].information == 0 && events[0].length == 0);
    expect(1, REQUEST_ERROR, request, REQUEST_CONTEXT);
    CHECK(events[1].length == 16);
    CHECK(events[1].first == API_RECEIVE_RESPONSE);
    CHECK(events[1].second == ERROR_CONNECTION_ERROR);
    CHECK(event_count == 2);
    react = 0;
    CHECK(WinHttpCloseHandle(request));
    expect(2, HANDLE_CLOSING, request, REQUEST_CONTEXT);
}

// The server promises ten bytes and sends three.
static void on_short(const struct event *e) {
    switch (e->status) {
    case SENDREQUEST_COMPLETE:
        CHECK(WinHttpReceiveResponse(e->handle, 0));
        break;
    case HEADERS_AVAILABLE:
        CHECK(WinHttpQueryDataAvailable(e->handle, 0));
        break;
    case DATA_AVAILABLE:
        CHECK(e->first > 0 && e->first <= 3 - received);
        CHECK(WinHttpReadData(e->handle, body + received, 10, 0));
        break;
    case READ_COMPLETE:
        received += e->length;
        CHECK(WinHttpQueryDataAvailable(e->handle, 0));
        break;
    case REQUEST_ERROR:
        break;
    default:
        CHECK(0);
    }
}

static void short_scenario(u64 connection) {
    react = 0;
    const u64 request = new_request(connection, L"GET", L"/short");
    event_count = 0;
    received = 0;
    react = on_short;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, 0));
    CHECK(event_count >= 5);
    const struct event *last = &events[event_count - 1];
    CHECK(last->status == REQUEST_ERROR && last->handle == request && last->length == 16);
    CHECK(last->first == API_QUERY_DATA_AVAILABLE);
    CHECK(last->second == ERROR_CONNECTION_ERROR);
    CHECK(received == 3 && same(body, "abc", 3));
    // This request never received a context, so closing it is silent.
    const u32 before = event_count;
    react = 0;
    CHECK(WinHttpCloseHandle(request));
    CHECK(event_count == before);
}

// Closing a handle abandons the completion that has not been delivered.
static void on_cancel(const struct event *e) {
    if (e->status != SENDREQUEST_COMPLETE)
        return;
    CHECK(WinHttpReceiveResponse(e->handle, 0));
    CHECK(event_count == 1);
    CHECK(WinHttpCloseHandle(e->handle));
    CHECK(event_count == 3);
}

static void cancel_scenario(u64 connection) {
    react = 0;
    const u64 request = new_request(connection, L"GET", L"/cancel");
    set_context(request, REQUEST_CONTEXT);
    event_count = 0;
    react = on_cancel;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, 0));
    expect(0, SENDREQUEST_COMPLETE, request, REQUEST_CONTEXT);
    expect(1, REQUEST_ERROR, request, REQUEST_CONTEXT);
    CHECK(events[1].first == API_RECEIVE_RESPONSE);
    CHECK(events[1].second == ERROR_OPERATION_CANCELLED);
    expect(2, HANDLE_CLOSING, request, REQUEST_CONTEXT);
    CHECK(events[1].stack < events[0].stack && events[2].stack < events[0].stack);
    // Nothing follows HANDLE_CLOSING.
    CHECK(event_count == 3);
}

// Only the requested notification is delivered.
static void masked_scenario(u64 connection) {
    react = 0;
    const u64 request = new_request(connection, L"GET", L"/masked");
    set_context(request, REQUEST_CONTEXT);
    CHECK(WinHttpSetStatusCallback(request, on_status, DATA_AVAILABLE, 0) == on_status);
    event_count = 0;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, 0));
    CHECK(WinHttpReceiveResponse(request, 0));
    CHECK(event_count == 0);
    CHECK(WinHttpQueryDataAvailable(request, 0));
    CHECK(event_count == 1);
    expect(0, DATA_AVAILABLE, request, REQUEST_CONTEXT);
    CHECK(events[0].first == 6);
    CHECK(WinHttpReadData(request, body, sizeof(body), 0));
    CHECK(same(body, "masked", 6));
    CHECK(WinHttpCloseHandle(request));
    CHECK(event_count == 1);
}

// A synchronous session keeps returning results to the caller.
static void synchronous_scenario(u16 port) {
    react = 0;
    event_count = 0;
    const u64 session = WinHttpOpen(0, NO_PROXY, 0, 0, 0);
    CHECK(session);
    set_context(session, SESSION_CONTEXT);
    CHECK(WinHttpSetStatusCallback(session, on_status, 0xffffffffu, 0) == 0);
    const u64 connection = WinHttpConnect(session, L"127.0.0.1", port, 0);
    CHECK(connection);
    const u64 request = new_request(connection, L"POST", L"/sync");
    set_context(request, REQUEST_CONTEXT);
    u32 count = 99;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 3, 0));
    CHECK(!WinHttpWriteData(request, "abc", 3, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(WinHttpWriteData(request, "abc", 3, &count) && count == 3);
    CHECK(WinHttpReceiveResponse(request, 0));
    CHECK(!WinHttpQueryDataAvailable(request, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!WinHttpReadData(request, body, 4, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(WinHttpQueryDataAvailable(request, &count) && count == 4);
    CHECK(WinHttpReadData(request, body, 4, &count) && count == 4);
    CHECK(same(body, "sync", 4));
    CHECK(WinHttpCloseHandle(request));
    CHECK(WinHttpCloseHandle(connection));
    CHECK(WinHttpCloseHandle(session));
    // Two creations and the closes of the handles that had a context.
    CHECK(event_count == 4);
    CHECK(events[0].status == HANDLE_CREATED && events[1].status == HANDLE_CREATED);
    CHECK(events[2].status == HANDLE_CLOSING && events[2].handle == request);
    CHECK(events[3].status == HANDLE_CLOSING && events[3].handle == session);
}

static u64 upgrade_request(u64 connection, const wchar *path) {
    react = 0;
    const u64 request = new_request(connection, L"GET", path);
    set_context(request, REQUEST_CONTEXT);
    CHECK(WinHttpSetOption(request, OPTION_UPGRADE_TO_WEB_SOCKET, 0, 0));
    return request;
}

static u64 complete_upgrade(u64 request) {
    CHECK(status_code(request) == 101);
    socket_handle = WinHttpWebSocketCompleteUpgrade(request, SOCKET_CONTEXT);
    CHECK(socket_handle);
    CHECK(WinHttpCloseHandle(request));
    return socket_handle;
}

static u32 reads;

static void on_echo(const struct event *e) {
    switch (e->status) {
    case SENDREQUEST_COMPLETE:
        CHECK(WinHttpReceiveResponse(e->handle, 0));
        break;
    case HEADERS_AVAILABLE: {
        const u64 socket = complete_upgrade(e->handle);
        // One send and one receive may be outstanding; a second send may not.
        CHECK(WinHttpWebSocketSend(socket, UTF8_MESSAGE, "ping", 4) == 0);
        CHECK(WinHttpWebSocketReceive(socket, socket_buffer, sizeof(socket_buffer), 0, 0) == 0);
        CHECK(WinHttpWebSocketSend(socket, UTF8_MESSAGE, "x", 1) == ERROR_INVALID_OPERATION);
        break;
    }
    case READ_COMPLETE:
        if (reads++ == 0) {
            CHECK(e->first == 5 && e->second == UTF8_MESSAGE);
            CHECK(same(socket_buffer, "pong!", 5));
            CHECK(WinHttpWebSocketShutdown(e->handle, 1000, 0, 0) == 0);
        } else {
            u16 code = 0;
            u32 reason = 99;
            CHECK(e->first == 0 && e->second == CLOSE_BUFFER);
            CHECK(WinHttpWebSocketQueryCloseStatus(e->handle, &code, 0, 0, &reason) == 0);
            CHECK(code == 1000 && reason == 0);
            CHECK(WinHttpWebSocketClose(e->handle, 1000, 0, 0) == 0);
        }
        break;
    case SHUTDOWN_COMPLETE:
        CHECK(e->information == 0 && e->length == 0);
        CHECK(WinHttpWebSocketReceive(e->handle, socket_buffer, sizeof(socket_buffer), 0, 0) == 0);
        break;
    case CLOSE_COMPLETE:
        CHECK(e->information == 0 && e->length == 0);
        CHECK(WinHttpCloseHandle(e->handle));
        break;
    case WRITE_COMPLETE:
    case HANDLE_CREATED:
    case HANDLE_CLOSING:
        break;
    default:
        CHECK(0);
    }
}

static void echo_scenario(u64 connection) {
    const u64 request = upgrade_request(connection, L"/echo");
    event_count = 0;
    reads = 0;
    socket_handle = 0;
    react = on_echo;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, 0));
    const u64 socket = socket_handle;
    expect(0, SENDREQUEST_COMPLETE, request, REQUEST_CONTEXT);
    expect(1, HEADERS_AVAILABLE, request, REQUEST_CONTEXT);
    expect(2, HANDLE_CREATED, request, REQUEST_CONTEXT);
    CHECK(events[2].first == socket);
    expect(3, HANDLE_CLOSING, request, REQUEST_CONTEXT);
    expect(4, WRITE_COMPLETE, socket, SOCKET_CONTEXT);
    CHECK(events[4].first == 4 && events[4].second == UTF8_MESSAGE);
    expect(5, READ_COMPLETE, socket, SOCKET_CONTEXT);
    expect(6, SHUTDOWN_COMPLETE, socket, SOCKET_CONTEXT);
    expect(7, READ_COMPLETE, socket, SOCKET_CONTEXT);
    expect(8, CLOSE_COMPLETE, socket, SOCKET_CONTEXT);
    expect(9, HANDLE_CLOSING, socket, SOCKET_CONTEXT);
    CHECK(event_count == 10);
}

// The server drops the upgraded stream without a close frame.
static void on_drop(const struct event *e) {
    if (e->status == SENDREQUEST_COMPLETE) {
        CHECK(WinHttpReceiveResponse(e->handle, 0));
    } else if (e->status == HEADERS_AVAILABLE) {
        const u64 socket = complete_upgrade(e->handle);
        CHECK(WinHttpWebSocketReceive(socket, socket_buffer, sizeof(socket_buffer), 0, 0) == 0);
    } else if (e->status == REQUEST_ERROR) {
        // The channel is closed, so a further receive is refused at once.
        CHECK(WinHttpWebSocketReceive(e->handle, socket_buffer, sizeof(socket_buffer), 0, 0) ==
              ERROR_INVALID_OPERATION);
        CHECK(WinHttpCloseHandle(e->handle));
    }
}

static void drop_scenario(u64 connection) {
    const u64 request = upgrade_request(connection, L"/drop");
    event_count = 0;
    socket_handle = 0;
    react = on_drop;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, 0));
    expect(4, REQUEST_ERROR, socket_handle, SOCKET_CONTEXT);
    CHECK(events[4].length == 24);
    CHECK(events[4].first == API_READ_DATA);
    CHECK(events[4].second == ERROR_CONNECTION_ERROR);
    CHECK(events[4].third == SOCKET_RECEIVE_OPERATION);
    expect(5, HANDLE_CLOSING, socket_handle, SOCKET_CONTEXT);
    CHECK(event_count == 6);
}

// Nothing listens on this port.
static void on_refused(const struct event *e) {
    if (e->status == REQUEST_ERROR) {
        CHECK(!WinHttpReceiveResponse(e->handle, 0));
        CHECK(GetLastError() == ERROR_INCORRECT_HANDLE_STATE);
    }
}

static void refused_scenario(u64 session, u16 port) {
    react = 0;
    const u64 connection = WinHttpConnect(session, L"127.0.0.1", port, 0);
    CHECK(connection);
    const u64 request = new_request(connection, L"GET", L"/");
    set_context(request, REQUEST_CONTEXT);
    event_count = 0;
    react = on_refused;
    CHECK(WinHttpSendRequest(request, 0, 0, 0, 0, 0, SEND_CONTEXT));
    CHECK(event_count == 1);
    expect(0, REQUEST_ERROR, request, SEND_CONTEXT);
    CHECK(events[0].length == 16);
    CHECK(events[0].first == API_SEND_REQUEST);
    CHECK(events[0].second == ERROR_CANNOT_CONNECT);
    react = 0;
    CHECK(WinHttpCloseHandle(request));
    CHECK(WinHttpCloseHandle(connection));
}

void entry(void) {
    CHECK(WinHttpCheckPlatform());
    const u16 port = argument(1);
    const u16 refused_port = argument(2);

    const u64 session = WinHttpOpen(0, NO_PROXY, 0, 0, FLAG_ASYNC);
    CHECK(session);
    CHECK(WinHttpSetTimeouts(session, 0, 5000, 5000, 5000));
    set_context(session, SESSION_CONTEXT);
    CHECK(WinHttpSetStatusCallback(session, on_status, ALL_COMPLETIONS | HANDLE_CREATED |
                                   HANDLE_CLOSING | CLOSE_COMPLETE | SHUTDOWN_COMPLETE, 0) == 0);
    const u64 connection = WinHttpConnect(session, L"127.0.0.1", port, 0);
    CHECK(connection);
    expect(0, HANDLE_CREATED, session, SESSION_CONTEXT);
    CHECK(events[0].first == connection);
    set_context(connection, CONNECTION_CONTEXT);

    post_scenario(session, connection);
    hangup_scenario(connection);
    short_scenario(connection);
    cancel_scenario(connection);
    masked_scenario(connection);
    synchronous_scenario(port);
    echo_scenario(connection);
    drop_scenario(connection);
    refused_scenario(session, refused_port);

    react = 0;
    event_count = 0;
    CHECK(WinHttpCloseHandle(connection));
    CHECK(WinHttpCloseHandle(session));
    expect(0, HANDLE_CLOSING, connection, CONNECTION_CONTEXT);
    expect(1, HANDLE_CLOSING, session, SESSION_CONTEXT);
    CHECK(event_count == 2);
    ExitProcess(0);
}

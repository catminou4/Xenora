// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding cross-thread APC and overlapped named-pipe witness.

typedef unsigned int u32;
typedef unsigned long long u64;

#define IMPORT __declspec(dllimport)
#define WAIT_IO_COMPLETION 0xC0u
#define INFINITE 0xffffffffu
#define ERROR_IO_PENDING 997u
#define ERROR_OPERATION_ABORTED 995u
#define FILE_FLAG_OVERLAPPED 0x40000000u
#define PIPE_ACCESS_DUPLEX 3u
#define GENERIC_READ_WRITE 0xc0000000u
#define OPEN_EXISTING 3u

typedef struct _OVERLAPPED {
    u64 Internal;
    u64 InternalHigh;
    u32 Offset;
    u32 OffsetHigh;
    void *hEvent;
} OVERLAPPED;

IMPORT u32 GetLastError(void);
IMPORT void *GetCurrentThread(void);
IMPORT u32 QueueUserAPC(void (*)(u64), void *, u64);
IMPORT u32 SleepEx(u32, u32);
IMPORT void *CreateNamedPipeW(const void *, u32, u32, u32, u32, u32, u32, void *);
IMPORT void *CreateFileW(const void *, u32, u32, void *, u32, u32, void *);
IMPORT void *CreateThread(void *, u64, u32 (*)(void *), void *, u32, u32 *);
IMPORT u32 WaitForSingleObject(void *, u32);
IMPORT u32 GetExitCodeThread(void *, u32 *);
IMPORT u32 WriteFile(void *, const void *, u32, u32 *, OVERLAPPED *);
IMPORT u32 ReadFile(void *, void *, u32, u32 *, OVERLAPPED *);
IMPORT u32 ReadFileEx(void *, void *, u32, OVERLAPPED *, void (*)(u32, u32, OVERLAPPED *));
IMPORT u32 GetOverlappedResult(void *, OVERLAPPED *, u32 *, u32);
IMPORT u32 CancelIoEx(void *, OVERLAPPED *);
IMPORT u32 CloseHandle(void *);
IMPORT __declspec(noreturn) void ExitProcess(u32);

int _fltused;

static volatile u64 order[16];
static volatile u32 count;
static unsigned char pipe_bytes[8];
static volatile u32 completion_error = 0xffffffffu;
static volatile u32 completion_bytes = 0xffffffffu;
static volatile u64 completion_overlapped;

static void note(u64 value) {
    order[count] = value;
    count++;
}

static void fail(u32 status) {
    note(0xfa110000ull | status);
    ExitProcess(status);
}

static void apc_nested(u64 data) {
    note(data);
}

static void read_completion(u32 error, u32 bytes, OVERLAPPED *overlapped) {
    note(0x100);
    completion_error = error;
    completion_bytes = bytes;
    completion_overlapped = (u64)overlapped;
    if (QueueUserAPC(apc_nested, GetCurrentThread(), 0x200) != 1) {
        fail(30);
    }
}

static u32 writer(void *opaque) {
    void *client = opaque;
    const unsigned char text[3] = {'x', 'y', 'z'};
    u32 written = 0;
    if (WriteFile(client, text, 3, &written, 0) != 1 || written != 3) {
        return 0x41;
    }
    return 0;
}

static void zero_overlapped(OVERLAPPED *overlapped) {
    u64 *words = (u64 *)overlapped;
    for (u32 index = 0; index < 4; index++) {
        words[index] = 0;
    }
}

void entry(void) {
    static const unsigned short name[] = {
        '\\', '\\', '.', '\\', 'p', 'i', 'p', 'e', '\\',
        'x', 'e', 'n', 'o', 'r', 'a', '-', 'a', 'p', 'c', '-', 'o', 'l', '0', 0
    };
    void *server = CreateNamedPipeW(name, PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                                    0, 1, 32, 32, 0, 0);
    if (server == (void *)~0ull) {
        fail(1);
    }
    void *client = CreateFileW(name, GENERIC_READ_WRITE, 0, 0, OPEN_EXISTING, 0, 0);
    if (client == (void *)~0ull) {
        fail(2);
    }

    OVERLAPPED read_ol;
    zero_overlapped(&read_ol);
    if (ReadFileEx(server, pipe_bytes, 3, &read_ol, read_completion) != 1) {
        fail(3);
    }
    u32 thread_id = 0;
    void *thread = CreateThread(0, 0, writer, client, 0, &thread_id);
    if (thread == 0) {
        fail(4);
    }

    u32 wakes = 0;
    while (count < 2 && wakes < 32) {
        wakes++;
        (void)SleepEx(20, 1);
    }
    if (count != 2 || order[0] != 0x100 || order[1] != 0x200) {
        fail(5);
    }
    if (completion_error != 0 || completion_bytes != 3 ||
        completion_overlapped != (u64)&read_ol ||
        pipe_bytes[0] != 'x' || pipe_bytes[1] != 'y' || pipe_bytes[2] != 'z') {
        fail(6);
    }
    if (WaitForSingleObject(thread, INFINITE) != 0) {
        fail(7);
    }
    u32 thread_exit = 0xff;
    if (GetExitCodeThread(thread, &thread_exit) != 1 || thread_exit != 0) {
        fail(8);
    }

    OVERLAPPED cancel_ol;
    unsigned char scratch[4] = {0, 0, 0, 0};
    u32 transferred = 0;
    zero_overlapped(&cancel_ol);
    if (ReadFile(server, scratch, 4, &transferred, &cancel_ol) != 0 ||
        GetLastError() != ERROR_IO_PENDING) {
        fail(9);
    }
    if (CancelIoEx(server, &cancel_ol) != 1) {
        fail(10);
    }
    if (GetOverlappedResult(server, &cancel_ol, &transferred, 0) != 0 ||
        GetLastError() != ERROR_OPERATION_ABORTED || transferred != 0) {
        fail(11);
    }

    CloseHandle(thread);
    CloseHandle(client);
    CloseHandle(server);
    ExitProcess(0);
}

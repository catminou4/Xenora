// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding mailslot and transactional named-pipe SMP witness.

typedef unsigned int u32;
typedef unsigned long long u64;

#define IMPORT __declspec(dllimport)
#define INFINITE 0xffffffffu
#define WAIT_OBJECT_0 0u
#define CREATE_SUSPENDED 4u
#define GENERIC_WRITE 0x40000000u
#define GENERIC_READ_WRITE 0xc0000000u
#define FILE_SHARE_READ 1u
#define OPEN_EXISTING 3u
#define PIPE_ACCESS_DUPLEX 3u
#define PIPE_MESSAGE_MODE 6u
#define SLOT_MESSAGES 8u

IMPORT void *CreateMailslotA(const char *, u32, u32, void *);
IMPORT void *CreateFileA(const char *, u32, u32, void *, u32, u32, void *);
IMPORT void *CreateNamedPipeA(const char *, u32, u32, u32, u32, u32, u32, void *);
IMPORT u32 ConnectNamedPipe(void *, void *);
IMPORT u32 GetLastError(void);
IMPORT u32 CallNamedPipeA(const char *, const void *, u32, void *, u32, u32 *, u32);
IMPORT u32 ReadFile(void *, void *, u32, u32 *, void *);
IMPORT u32 WriteFile(void *, const void *, u32, u32 *, void *);
IMPORT void *CreateEventA(void *, u32, u32, const char *);
IMPORT u32 SetEvent(void *);
IMPORT void *CreateThread(void *, u64, u32 (*)(void *), void *, u32, u32 *);
IMPORT u32 ResumeThread(void *);
IMPORT u32 WaitForSingleObject(void *, u32);
IMPORT u32 GetExitCodeThread(void *, u32 *);
IMPORT u32 CloseHandle(void *);
IMPORT __declspec(noreturn) void ExitProcess(u32);

int _fltused;

typedef struct SLOT_READER {
    void *server;
    void *ready;
} SLOT_READER;

typedef struct SLOT_WRITER {
    void *client;
} SLOT_WRITER;

typedef struct PIPE_SERVER {
    void *server;
    unsigned char request[4];
} PIPE_SERVER;

static void fail(u32 status) {
    ExitProcess(status);
}

static u32 mailslot_reader(void *opaque) {
    SLOT_READER *reader = (SLOT_READER *)opaque;
    u32 count = 0;
    if (SetEvent(reader->ready) != 1) {
        return 0x30;
    }
    for (u32 index = 0; index < SLOT_MESSAGES; index++) {
        unsigned char message[2] = {0, 0};
        if (ReadFile(reader->server, message, 2, &count, 0) != 1 || count != 2 ||
            message[0] != 'm' || message[1] != (unsigned char)('0' + index)) {
            return 0x31;
        }
    }
    return 0;
}

static u32 mailslot_writer(void *opaque) {
    SLOT_WRITER *writer = (SLOT_WRITER *)opaque;
    u32 count = 0;
    for (u32 index = 0; index < SLOT_MESSAGES; index++) {
        unsigned char message[2] = {'m', (unsigned char)('0' + index)};
        if (WriteFile(writer->client, message, 2, &count, 0) != 1 || count != 2) {
            return 0x38;
        }
    }
    return 0;
}

static u32 pipe_server(void *opaque) {
    PIPE_SERVER *pipe = (PIPE_SERVER *)opaque;
    u32 count = 0;
    if (ConnectNamedPipe(pipe->server, 0) != 1 && GetLastError() != 535u) {
        return 0x3f;
    }
    if (ReadFile(pipe->server, pipe->request, 4, &count, 0) != 1 || count != 4 ||
        pipe->request[0] != 'p' || pipe->request[1] != 'i' ||
        pipe->request[2] != 'n' || pipe->request[3] != 'g') {
        return 0x40;
    }
    const unsigned char response[4] = {'p', 'o', 'n', 'g'};
    if (WriteFile(pipe->server, response, 4, &count, 0) != 1 || count != 4) {
        return 0x41;
    }
    return 0;
}

static void join_thread(void *thread, u32 base) {
    if (WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0) {
        fail(base);
    }
    u32 code = 0xff;
    if (GetExitCodeThread(thread, &code) != 1) {
        fail(base + 1);
    }
    if (code != 0) {
        fail(code);
    }
    CloseHandle(thread);
}

void entry(void) {
    static const char slot_name[] = "\\\\.\\mailslot\\xenora-ipc-slot";
    static const char pipe_name[] = "\\\\.\\pipe\\xenora-ipc-transact";

    void *slot_server = CreateMailslotA(slot_name, 4, 5000, 0);
    if (slot_server == (void *)~0ull) {
        fail(1);
    }
    void *slot_client = CreateFileA(slot_name, GENERIC_WRITE, FILE_SHARE_READ,
                                    0, OPEN_EXISTING, 0, 0);
    if (slot_client == (void *)~0ull) {
        fail(2);
    }
    SLOT_READER reader = {0};
    reader.server = slot_server;
    reader.ready = CreateEventA(0, 1, 0, 0);
    if (reader.ready == 0) {
        fail(3);
    }
    u32 reader_id = 0;
    void *reader_thread = CreateThread(0, 0, mailslot_reader, &reader,
                                       CREATE_SUSPENDED, &reader_id);
    if (reader_thread == 0 || ResumeThread(reader_thread) != 1) {
        fail(4);
    }
    if (WaitForSingleObject(reader.ready, INFINITE) != WAIT_OBJECT_0) {
        fail(5);
    }
    SLOT_WRITER writer = {0};
    writer.client = slot_client;
    u32 writer_id = 0;
    void *writer_thread = CreateThread(0, 0, mailslot_writer, &writer,
                                       CREATE_SUSPENDED, &writer_id);
    if (writer_thread == 0 || ResumeThread(writer_thread) != 1) {
        fail(6);
    }

    /* While the mailslot datagram stream is in flight, run a transactional
       message-pipe round trip on another pair of guest threads. */
    void *pipe_server_handle = CreateNamedPipeA(pipe_name, PIPE_ACCESS_DUPLEX,
                                                PIPE_MESSAGE_MODE, 1, 32, 32, 0, 0);
    if (pipe_server_handle == (void *)~0ull) {
        fail(10);
    }
    PIPE_SERVER server = {0};
    server.server = pipe_server_handle;
    u32 server_id = 0;
    void *server_thread = CreateThread(0, 0, pipe_server, &server,
                                       CREATE_SUSPENDED, &server_id);
    if (server_thread == 0 || ResumeThread(server_thread) != 1) {
        fail(11);
    }

    const unsigned char request[4] = {'p', 'i', 'n', 'g'};
    unsigned char response[4] = {0, 0, 0, 0};
    u32 read_count = 0;
    if (CallNamedPipeA(pipe_name, request, 4, response, 4, &read_count, 5000) != 1 ||
        read_count != 4 || response[0] != 'p' || response[1] != 'o' ||
        response[2] != 'n' || response[3] != 'g') {
        fail(12);
    }
    join_thread(server_thread, 0x60);
    CloseHandle(pipe_server_handle);

    join_thread(writer_thread, 0x70);
    join_thread(reader_thread, 0x50);
    CloseHandle(reader.ready);
    CloseHandle(slot_client);
    CloseHandle(slot_server);
    ExitProcess(0);
}

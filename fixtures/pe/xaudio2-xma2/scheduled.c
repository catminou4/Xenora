// SPDX-License-Identifier: GPL-3.0-or-later
// Original scheduled XMA2 witness using public Win64 XAudio2 structures,
// independently generated compressed packets and guest-owned callbacks.
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef int HRESULT;
typedef void (*Unused)(void);

__declspec(dllimport) __declspec(noreturn) void ExitProcess(u32);
__declspec(dllimport) void *CreateEventA(void *, int, int, const char *);
__declspec(dllimport) int SetEvent(void *);
__declspec(dllimport) u32 WaitForSingleObject(void *, u32);
__declspec(dllimport) int CloseHandle(void *);
__declspec(dllimport) u32 GetCurrentThreadId(void);

#pragma pack(push, 1)
typedef struct {
    u16 tag, channels;
    u32 rate, average;
    u16 align, bits, cb, streams;
    u32 mask, samples, block_bytes, play_begin, play_length, loop_begin, loop_length;
    u8 loop_count, encoder_version;
    u16 block_count;
} XmaFormat;
typedef struct {
    u32 flags, bytes;
    const u8 *data;
    u32 play_begin, play_length, loop_begin, loop_length, loop_count;
    void *context;
} Buffer;
typedef struct {
    void *context;
    u32 queued;
    u64 samples;
} State;
#pragma pack(pop)
_Static_assert(sizeof(XmaFormat) == 52, "XMA2WAVEFORMATEX");
_Static_assert(sizeof(Buffer) == 44, "XAUDIO2_BUFFER");
_Static_assert(sizeof(State) == 20, "XAUDIO2_VOICE_STATE");

typedef struct Voice Voice;
typedef struct {
    Unused before_destroy[18];
    void (*destroy)(Voice *);
    HRESULT (*start)(Voice *, u32, u32);
    HRESULT (*stop)(Voice *, u32, u32);
    HRESULT (*submit)(Voice *, const Buffer *, const void *);
    HRESULT (*flush)(Voice *);
    Unused before_state[2];
    void (*state)(Voice *, State *, u32);
} VoiceTable;
struct Voice { const VoiceTable *v; };
typedef struct Engine Engine;
typedef struct {
    Unused query, addref;
    u32 (*release)(Engine *);
    Unused register_callback, unregister_callback;
    HRESULT (*source)(Engine *, Voice **, const XmaFormat *, u32,
                      float, void *, const void *, const void *);
    Unused submix;
    HRESULT (*master)(Engine *, Voice **, u32, u32, u32,
                      const void *, const void *, u32);
} EngineTable;
struct Engine { const EngineTable *v; };
__declspec(dllimport) HRESULT XAudio2Create(Engine **, u32, u32);

#define CHECK(ok) do { if (!(ok)) ExitProcess(__LINE__); } while (0)
#define EOS 0x40u
#define INVALID_ARG ((HRESULT)0x80070057)

static u8 stereo[2048] = {
#include "payload.inc"
};
static const u8 surround[6144] = {
#include "surround.inc"
};
static const u8 corrupt[2048] = {12, 0, 1, 0};
static const XmaFormat stereo_format = {
    0x166, 2, 48000, 64000, 4, 16, 34, 1, 3,
    1536, 2048, 0, 1024, 128, 128, 1, 4, 1
};
static const XmaFormat surround_format = {
    0x166, 6, 48000, 192000, 12, 16, 34, 3, 0x3f,
    1536, 2048, 0, 1024, 0, 0, 0, 4, 3
};

typedef struct Callback Callback;
typedef struct {
    void (*pass_start)(Callback *, u32);
    void (*pass_end)(Callback *);
    void (*stream_end)(Callback *);
    void (*buffer_start)(Callback *, void *);
    void (*buffer_end)(Callback *, void *);
    void (*loop_end)(Callback *, void *);
    void (*error)(Callback *, void *, HRESULT);
} CallbackTable;
struct Callback { const CallbackTable *v; };
static Callback callback;
static Voice *voice;
static void *finished;
static u32 main_thread, count, terminal, testing_fragments;
static u32 events[32];
static u64 contexts[32];

static void record(Callback *self, u32 event, u64 context) {
    CHECK(self == &callback && count < 32);
    events[count] = event;
    contexts[count++] = context;
}
static void pass_start(Callback *self, u32 bytes) {
    (void)bytes;
    CHECK(GetCurrentThreadId() != main_thread);
    if (testing_fragments && count == 5) {
        State state;
        voice->v->state(voice, &state, 0);
        CHECK(state.queued == 3 && state.context == (void *)0x21 && state.samples == 480);
    }
    record(self, 0, 0);
}
static void pass_end(Callback *self) {
    record(self, 1, 0);
    if (terminal) {
        CHECK(voice->v->stop(voice, 0, 0) == 0);
        CHECK(SetEvent(finished));
    }
}
static void stream_end(Callback *self) {
    record(self, 2, 0);
    terminal = 1;
}
static void buffer_start(Callback *self, void *context) {
    record(self, 3, (u64)context);
    if ((u64)context == 0x11) {
        // If compressed bytes are decoded before this callback, the packet
        // fails. Restoring its header proves guest ownership until playback.
        stereo[0] = 12;
    }
}
static void buffer_end(Callback *self, void *context) {
    record(self, 4, (u64)context);
}
static void loop_end(Callback *self, void *context) {
    record(self, 5, (u64)context);
}
static void voice_error(Callback *self, void *context, HRESULT error) {
    CHECK((u64)context == 0x55 && error == INVALID_ARG);
    record(self, 6, (u64)context);
    terminal = 1;
}
static const CallbackTable callbacks = {
    pass_start, pass_end, stream_end, buffer_start, buffer_end, loop_end, voice_error
};

static void expect(u32 index, u32 event, u64 context) {
    CHECK(index < count && events[index] == event && contexts[index] == context);
}
static void reset(void) {
    count = terminal = 0;
}
static void await_terminal(void) {
    CHECK(voice->v->start(voice, 0, 0) == 0);
    CHECK(WaitForSingleObject(finished, 0xffffffffu) == 0);
}
static void check_drained(void) {
    State state;
    voice->v->state(voice, &state, 0);
    CHECK(state.queued == 0 && state.samples == 0);
    voice->v->destroy(voice);
}

void entry(void) {
    Engine *engine;
    Voice *master;
    XmaFormat bad = stereo_format;
    main_thread = GetCurrentThreadId();
    finished = CreateEventA(0, 0, 0, 0);
    CHECK(finished != 0);
    callback.v = &callbacks;
    CHECK(XAudio2Create(&engine, 0, 1) == 0);
    CHECK(engine->v->master(engine, &master, 2, 48000, 0, 0, 0, 6) == 0);
    bad.streams = 0;
    voice = 0;
    CHECK(engine->v->source(engine, &voice, &bad, 0, 1.0f, &callback, 0, 0) == INVALID_ARG);
    CHECK(voice == 0);
    bad.streams = 1;
    bad.block_bytes = 2049;
    CHECK(engine->v->source(engine, &voice, &bad, 0, 1.0f, &callback, 0, 0) == INVALID_ARG);
    CHECK(voice == 0);
    bad.block_bytes = 2048;
    bad.cb = 33;
    CHECK(engine->v->source(engine, &voice, &bad, 0, 1.0f, &callback, 0, 0) == INVALID_ARG);
    CHECK(voice == 0);

    CHECK(engine->v->source(engine, &voice, &stereo_format, 0, 1.0f, &callback, 0, 0) == 0);
    const Buffer looped = {EOS, sizeof(stereo), stereo, 0, 0, 0, 0, 0, (void *)0x11};
    stereo[0] = 0;
    CHECK(voice->v->submit(voice, &looped, 0) == 0);
    await_terminal();
    // One loop, end-of-buffer and end-of-stream over exactly three passes.
    CHECK(count == 10);
    expect(0, 0, 0); expect(1, 3, 0x11); expect(2, 5, 0x11); expect(3, 1, 0);
    expect(4, 0, 0); expect(5, 1, 0);
    expect(6, 0, 0); expect(7, 4, 0x11); expect(8, 2, 0); expect(9, 1, 0);
    check_drained();

    reset();
    testing_fragments = 1;
    CHECK(engine->v->source(engine, &voice, &surround_format, 0, 1.0f, &callback, 0, 0) == 0);
    // Each fragment is a packet from a different interleaved stereo stream.
    // The logical extent must be complete before rendering.
    const Buffer first = {0, 2048, surround, 0, 0, 0, 0, 0, (void *)0x21};
    const Buffer second = {0, 2048, surround + 2048, 0, 0, 0, 0, 0, (void *)0x22};
    const Buffer third = {EOS, 2048, surround + 4096, 0, 0, 0, 0, 0, (void *)0x23};
    CHECK(voice->v->submit(voice, &first, 0) == 0);
    CHECK(voice->v->submit(voice, &second, 0) == 0);
    CHECK(voice->v->submit(voice, &third, 0) == 0);
    await_terminal();
    CHECK(count == 13);
    expect(0, 0, 0); expect(1, 3, 0x21); expect(2, 3, 0x22); expect(3, 3, 0x23); expect(4, 1, 0);
    expect(5, 0, 0); expect(6, 1, 0);
    expect(7, 0, 0); expect(8, 4, 0x21); expect(9, 4, 0x22); expect(10, 4, 0x23);
    expect(11, 2, 0); expect(12, 1, 0);
    check_drained();

    reset();
    testing_fragments = 0;
    CHECK(engine->v->source(engine, &voice, &stereo_format, 0, 1.0f, &callback, 0, 0) == 0);
    const Buffer invalid = {EOS, sizeof(corrupt), corrupt, 0, 0, 0, 0, 0, (void *)0x55};
    CHECK(voice->v->submit(voice, &invalid, 0) == 0);
    await_terminal();
    CHECK(count == 4);
    expect(0, 0, 0); expect(1, 3, 0x55); expect(2, 6, 0x55); expect(3, 1, 0);
    State state;
    voice->v->state(voice, &state, 0);
    CHECK(state.queued == 1 && state.samples == 0);
    CHECK(voice->v->flush(voice) == 0);
    CHECK(count == 5);
    expect(4, 4, 0x55);
    voice->v->destroy(voice);
    master->v->destroy(master);
    CHECK(engine->v->release(engine) == 0);
    CHECK(CloseHandle(finished));
    ExitProcess(0);
}

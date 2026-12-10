// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 witness for the public DirectSound and WinMM ABIs.
#include <stdint.h>
#include <stddef.h>

typedef uint32_t U32;
typedef uint64_t U64;
typedef int32_t I32;
typedef void *Handle;
typedef struct { U32 a; uint16_t b, c; uint8_t tail[8]; } Guid;
typedef struct { void **vtable; } Object;

// The documented WAVEFORMATEX layout has byte alignment.
typedef struct __attribute__((packed)) {
    uint16_t tag, channels;
    U32 rate, bytes_per_second;
    uint16_t alignment, bits, extra;
} WaveFormat;
typedef struct {
    U32 size, flags, bytes, reserved;
    WaveFormat *format;
    Guid algorithm;
} BufferDesc;
typedef struct { U32 offset; Handle event; } Notification;
typedef struct { U32 size, flags; Guid effect; U64 reserved1, reserved2; } EffectDesc;
typedef struct { float mix, feedback, left_ms, right_ms; U32 pan_delay; } Echo;
typedef struct { float center, bandwidth, gain; } Eq;
typedef struct { float x, y, z; } Vec3;
typedef struct {
    U32 size;
    Vec3 position, velocity, front, top;
    float distance, rolloff, doppler;
} ListenerParams;
typedef struct {
    U32 size;
    Vec3 position, velocity;
    U32 inside, outside;
    Vec3 orientation;
    I32 outside_volume;
    float minimum, maximum;
    U32 mode;
} SpatialParams;
typedef struct { U32 id, size, type, offset, flags; } Chunk;
typedef struct {
    void *data;
    U32 length, recorded;
    U64 user;
    U32 flags, loops;
    void *next;
    U64 reserved;
} WaveHeader;
typedef struct { U32 type, value, padding; } MMTime;
_Static_assert(sizeof(BufferDesc) == 40, "DSBUFFERDESC Win64");
_Static_assert(sizeof(Notification) == 16, "DSBPOSITIONNOTIFY Win64");
_Static_assert(sizeof(EffectDesc) == 40, "DSEFFECTDESC Win64");
_Static_assert(sizeof(WaveHeader) == 48, "WAVEHDR Win64");
_Static_assert(sizeof(WaveFormat) == 18, "WAVEFORMATEX Win64");
_Static_assert(sizeof(ListenerParams) == 64, "DS3DLISTENER layout");
_Static_assert(sizeof(SpatialParams) == 64, "DS3DBUFFER layout");

__declspec(dllimport) void ExitProcess(U32);
__declspec(dllimport) Handle CreateEventW(void *, I32, I32, const uint16_t *);
__declspec(dllimport) I32 SetEvent(Handle);
__declspec(dllimport) U32 WaitForSingleObject(Handle,U32);
__declspec(dllimport) I32 CloseHandle(Handle);
__declspec(dllimport) U32 DirectSoundCreate8(const Guid *, Object **, void *);
__declspec(dllimport) U32 DirectSoundCaptureCreate8(const Guid *, Object **, void *);
__declspec(dllimport) U32 DirectSoundEnumerateW(I32 (*)(const Guid *, const uint16_t *, const uint16_t *, void *), void *);
__declspec(dllimport) Handle mmioOpenW(const uint16_t *, void *, U32);
__declspec(dllimport) U32 mmioClose(Handle,U32);
__declspec(dllimport) U32 mmioDescend(Handle,Chunk *,const Chunk *,U32);
__declspec(dllimport) U32 mmioAscend(Handle,Chunk *,U32);
__declspec(dllimport) I32 mmioRead(Handle,void *,I32);
__declspec(dllimport) U32 waveOutGetNumDevs(void);
__declspec(dllimport) U32 waveOutOpen(Handle *,U64,const WaveFormat *,U64,U64,U32);
__declspec(dllimport) U32 waveOutClose(Handle);
__declspec(dllimport) U32 waveOutPrepareHeader(Handle,WaveHeader *,U32);
__declspec(dllimport) U32 waveOutUnprepareHeader(Handle,WaveHeader *,U32);
__declspec(dllimport) U32 waveOutWrite(Handle,WaveHeader *,U32);
__declspec(dllimport) U32 waveOutGetPosition(Handle,MMTime *,U32);
__declspec(dllimport) U32 waveInGetNumDevs(void);
__declspec(dllimport) U32 waveInOpen(Handle *,U64,const WaveFormat *,U64,U64,U32);
__declspec(dllimport) U32 waveInClose(Handle);
__declspec(dllimport) U32 waveInPrepareHeader(Handle,WaveHeader *,U32);
__declspec(dllimport) U32 waveInUnprepareHeader(Handle,WaveHeader *,U32);
__declspec(dllimport) U32 waveInAddBuffer(Handle,WaveHeader *,U32);
__declspec(dllimport) U32 waveInStart(Handle);
__declspec(dllimport) U32 waveInStop(Handle);

#define CHECK(condition) do { if (!(condition)) ExitProcess(__LINE__); } while (0)
#define METHOD(object, slot, signature) ((signature)((object)->vtable[(slot)]))
#define FOURCC(a,b,c,d) ((U32)(a)|((U32)(b)<<8)|((U32)(c)<<16)|((U32)(d)<<24))
#define DX_OK 0u
#define INVALID_PARAMETER 0x80070057u
#define INVALID_CALL 0x88780032u
#define WHDR_DONE 1u
#define WHDR_PREPARED 2u
#define WHDR_INQUEUE 16u
#define CALLBACK_EVENT 0x50000u
#define CALLBACK_FUNCTION 0x30000u
#define SECONDARY_BYTES 19200u

static const Guid buffer8 = {0x6825a449,0x7524,0x4d82,{0x92,0x0f,0x50,0xe3,0x6a,0xb3,0xab,0x1e}};
static const Guid notify_id = {0xb0210783,0x89cd,0x11d0,{0xaf,0x08,0x00,0xa0,0xc9,0x25,0xcd,0x16}};
static const Guid listener_id = {0x279afa84,0x4981,0x11ce,{0xa5,0x21,0x00,0x20,0xaf,0x0b,0xe5,0x60}};
static const Guid spatial_id = {0x279afa86,0x4981,0x11ce,{0xa5,0x21,0x00,0x20,0xaf,0x0b,0xe5,0x60}};
static const Guid echo_class = {0xef3e932c,0xd40b,0x4f51,{0x8c,0xcf,0x3f,0x98,0xf1,0xb2,0x9d,0x5d}};
static const Guid eq_class = {0x120ced89,0x3bf4,0x4173,{0xa1,0x32,0x3c,0xb4,0x06,0xcf,0x32,0x31}};
static const Guid echo_id = {0x8bd28edf,0x50db,0x4e92,{0xa2,0xbd,0x44,0x54,0x88,0xd1,0xed,0x42}};
static const Guid eq_id = {0xc03ca9fe,0xfe90,0x4204,{0x80,0x78,0x82,0x33,0x4c,0xd1,0x77,0xda}};

static U32 enumeration_count;
static volatile U32 opened, done, closed;
static volatile U64 finished_header;
static Handle wave_event;
static int16_t samples[960];
static int16_t captured[960];
static const uint16_t tone_file[] = {'C',':','\\','t','o','n','e','.','w','a','v',0};
static const uint16_t bad_file[] = {'C',':','\\','b','a','d','.','w','a','v',0};

static I32 enumerate(const Guid *device, const uint16_t *description, const uint16_t *module, void *context) {
    (void)device;
    CHECK(description && description[0] && module && context == (void *)(U64)0x1234);
    ++enumeration_count;
    return 1;
}

static void wave_callback(Handle device, U32 message, U64 instance, U64 first, U64 second) {
    CHECK(device && instance == 0x1234 && second == 0);
    if (message == 0x3bb) ++opened;
    else if (message == 0x3bd) {
        finished_header = first;
        ++done;
        CHECK(SetEvent(wave_event));
    } else if (message == 0x3bc) ++closed;
    else CHECK(0);
}

static Object *query(Object *object, const Guid *iid) {
    Object *out = 0;
    typedef U32 (*Query)(Object *,const Guid *,Object **);
    CHECK(METHOD(object, 0, Query)(object,iid,&out) == DX_OK && out);
    return out;
}
static void release(Object *object) {
    typedef U32 (*Release)(Object *);
    (void)METHOD(object, 2, Release)(object);
}
static Object *new_buffer(Object *device, BufferDesc *desc) {
    Object *buffer = 0;
    typedef U32 (*Create)(Object *,const BufferDesc *,Object **,void *);
    CHECK(METHOD(device, 3, Create)(device,desc,&buffer,0) == DX_OK && buffer);
    return buffer;
}

static void directsound(void) {
    CHECK(DirectSoundEnumerateW(enumerate,(void *)(U64)0x1234) == DX_OK && enumeration_count > 0);
    Object *device = 0;
    CHECK(DirectSoundCreate8(0,0,0) != DX_OK);
    CHECK(DirectSoundCreate8(0,&device,0) == DX_OK && device);
    typedef U32 (*Cooperate)(Object *,Handle,U32);
    CHECK(METHOD(device, 6, Cooperate)(device,(Handle)(U64)1,2) == DX_OK);
    BufferDesc primary_desc = {sizeof(BufferDesc),0x11,0,0,0,{0,0,0,{0}}};
    Object *primary = new_buffer(device,&primary_desc);
    WaveFormat mono = {1,1,48000,96000,2,16,0};
    BufferDesc desc = {sizeof(BufferDesc),0x3b0,SECONDARY_BYTES,0,&mono,{0,0,0,{0}}};
    Object *base = new_buffer(device,&desc);
    Object *buffer = query(base,&buffer8);
    typedef U32 (*Lock)(Object *,U32,U32,void **,U32 *,void **,U32 *,U32);
    typedef U32 (*Unlock)(Object *,void *,U32,void *,U32);
    void *part1=0,*part2=0;
    U32 size1=0,size2=0;
    CHECK(METHOD(buffer,11,Lock)(buffer,0,SECONDARY_BYTES,&part1,&size1,&part2,&size2,0) == DX_OK);
    CHECK(size1 == SECONDARY_BYTES && size2 == 0 && part1);
    for (U32 i=0;i<size1/2;++i) ((int16_t *)part1)[i]=8192;
    CHECK(METHOD(buffer,19,Unlock)(buffer,part1,size1,part2,size2) == DX_OK);
    CHECK(METHOD(buffer,11,Lock)(buffer,SECONDARY_BYTES,4,&part1,&size1,&part2,&size2,0) == INVALID_PARAMETER);
    CHECK(METHOD(buffer,11,Lock)(buffer,SECONDARY_BYTES-4,8,&part1,&size1,&part2,&size2,0) == DX_OK);
    CHECK(size1 == 4 && size2 == 4 && part1 && part2);
    ((int16_t *)part1)[0]=8192; ((int16_t *)part2)[1]=8192;
    CHECK(METHOD(buffer,19,Unlock)(buffer,part1,size1,part2,size2) == DX_OK);
    // The documented DuplicateSoundBuffer rejects effect-capable buffers.
    // Use a separate backing without CTRLFX and modify it after duplicating.
    desc.flags &= ~0x200u;
    Object *duplicate_source = new_buffer(device,&desc), *duplicate = 0;
    typedef U32 (*Duplicate)(Object *,Object *,Object **);
    CHECK(METHOD(device,5,Duplicate)(device,duplicate_source,&duplicate) == DX_OK && duplicate);
    CHECK(METHOD(duplicate_source,11,Lock)(duplicate_source,SECONDARY_BYTES-4,8,&part1,&size1,&part2,&size2,0) == DX_OK);
    ((int16_t *)part1)[0]=1234; ((int16_t *)part2)[1]=-2345;
    CHECK(METHOD(duplicate_source,19,Unlock)(duplicate_source,part1,size1,part2,size2) == DX_OK);
    CHECK(METHOD(duplicate,11,Lock)(duplicate,SECONDARY_BYTES-4,8,&part1,&size1,&part2,&size2,0) == DX_OK);
    CHECK(((int16_t *)part1)[0]==1234 && ((int16_t *)part2)[1]==-2345);
    CHECK(METHOD(duplicate,19,Unlock)(duplicate,part1,size1,part2,size2) == DX_OK);
    release(duplicate); release(duplicate_source);

    Handle mid=CreateEventW(0,0,0,0), stop=CreateEventW(0,0,0,0);
    CHECK(mid && stop);
    Object *notify=query(buffer,&notify_id);
    Notification positions[2]={{960,mid},{0xffffffffu,stop}};
    typedef U32 (*Notify)(Object *,U32,const Notification *);
    CHECK(METHOD(notify,3,Notify)(notify,2,positions) == DX_OK);
    Object *listener=query(primary,&listener_id), *spatial=query(buffer,&spatial_id);
    ListenerParams listener_params={sizeof(ListenerParams),{0,0,0},{0,0,0},{0,0,1},{0,1,0},1,1,1};
    SpatialParams spatial_params={sizeof(SpatialParams),{0,0,1},{0,0,-1},90,180,{0,0,-1},-1200,1,20,0};
    typedef U32 (*SetParams)(Object *,const void *,U32);
    typedef U32 (*NoArgs)(Object *);
    CHECK(METHOD(listener,10,SetParams)(listener,&listener_params,1) == DX_OK);
    CHECK(METHOD(spatial,12,SetParams)(spatial,&spatial_params,1) == DX_OK);
    CHECK(METHOD(listener,17,NoArgs)(listener) == DX_OK);

    EffectDesc effects[2]={{sizeof(EffectDesc),0,{0},0,0},{sizeof(EffectDesc),0,{0},0,0}};
    effects[0].effect=echo_class; effects[1].effect=eq_class;
    U32 effect_results[2]={0,0};
    typedef U32 (*SetFX)(Object *,U32,EffectDesc *,U32 *);
    CHECK(METHOD(buffer,21,SetFX)(buffer,2,effects,effect_results) == DX_OK);
    typedef U32 (*GetFX)(Object *,const Guid *,U32,const Guid *,Object **);
    Object *echo=0,*eq=0;
    CHECK(METHOD(buffer,23,GetFX)(buffer,&echo_class,0,&echo_id,&echo) == DX_OK && echo);
    CHECK(METHOD(buffer,23,GetFX)(buffer,&eq_class,0,&eq_id,&eq) == DX_OK && eq);
    Echo echo_params={0,25,50,50,0}, echo_read={0};
    Eq eq_params={1000,12,0}, eq_read={0};
    typedef U32 (*Params)(Object *,void *);
    CHECK(METHOD(echo,3,Params)(echo,&echo_params) == DX_OK);
    CHECK(METHOD(echo,4,Params)(echo,&echo_read) == DX_OK && echo_read.left_ms==50);
    CHECK(METHOD(eq,3,Params)(eq,&eq_params) == DX_OK);
    CHECK(METHOD(eq,4,Params)(eq,&eq_read) == DX_OK && eq_read.center==1000);
    Object *capture_device=0;
    CHECK(DirectSoundCaptureCreate8(0,&capture_device,0)==DX_OK && capture_device);
    // DSCBUFFERDESC differs in its tail but here contains zero capture effects.
    BufferDesc capture_desc={sizeof(BufferDesc),0,960,0,&mono,{0}};
    Object *capture_buffer=new_buffer(capture_device,&capture_desc);
    typedef U32 (*CaptureStart)(Object *,U32);
    CHECK(METHOD(capture_buffer,9,CaptureStart)(capture_buffer,0)==DX_OK);
    typedef U32 (*Play)(Object *,U32,U32,U32);
    CHECK(METHOD(buffer,12,Play)(buffer,0,0,1) == DX_OK);
    CHECK(METHOD(buffer,21,SetFX)(buffer,2,effects,effect_results) == INVALID_CALL);
    CHECK(WaitForSingleObject(mid,1000) == 0);
    U32 play=0,write=0;
    typedef U32 (*Position)(Object *,U32 *,U32 *);
    CHECK(METHOD(buffer,4,Position)(buffer,&play,&write) == DX_OK && play>0 && play<SECONDARY_BYTES && write<SECONDARY_BYTES);
    CHECK(METHOD(capture_buffer,8,Lock)(capture_buffer,0,960,&part1,&size1,&part2,&size2,0)==DX_OK);
    CHECK(size1==960 && size2==0);
    for (U32 i=0;i<480;++i) CHECK(((int16_t *)part1)[i]==8192);
    CHECK(METHOD(capture_buffer,11,Unlock)(capture_buffer,part1,size1,part2,size2)==DX_OK);
    release(capture_buffer); release(capture_device);
    CHECK(METHOD(buffer,18,NoArgs)(buffer) == DX_OK);
    CHECK(WaitForSingleObject(stop,0) == 0);
    CHECK(CloseHandle(mid) && CloseHandle(stop));
    release(eq); release(echo); release(spatial); release(listener); release(notify);
    release(buffer); release(base); release(primary); release(device);
}

static void waveform(void) {
    Handle file=mmioOpenW(tone_file,0,0);
    CHECK(file);
    Chunk riff={0,0,FOURCC('W','A','V','E'),0,0};
    CHECK(mmioDescend(file,&riff,0,0x20)==0);
    Chunk fmt={FOURCC('f','m','t',' '),0,0,0,0};
    CHECK(mmioDescend(file,&fmt,&riff,0x10)==0 && fmt.size==16);
    WaveFormat format={0};
    CHECK(mmioRead(file,&format,16)==16 && format.rate==48000 && format.channels==2 && format.bits==16);
    CHECK(mmioAscend(file,&fmt,0)==0);
    Chunk data={FOURCC('d','a','t','a'),0,0,0,0};
    CHECK(mmioDescend(file,&data,&riff,0x10)==0 && data.size==sizeof(samples));
    CHECK(mmioRead(file,samples,sizeof(samples))==(I32)sizeof(samples));
    CHECK(mmioClose(file,0)==0);
    Handle malformed=mmioOpenW(bad_file,0,0);
    CHECK(malformed);
    Chunk bad={0,0,FOURCC('W','A','V','E'),0,0};
    CHECK(mmioDescend(malformed,&bad,0,0x20)==265);
    CHECK(mmioClose(malformed,0)==0);
    CHECK(waveOutGetNumDevs()==1 && waveInGetNumDevs()==1);
    wave_event=CreateEventW(0,0,0,0);
    CHECK(wave_event);
    Handle output=0;
    CHECK(waveOutOpen(&output,0,&format,(U64)wave_callback,0x1234,CALLBACK_FUNCTION)==0 && output);
    CHECK(opened==1);
    WaveHeader header={samples,sizeof(samples),0,0,0,0,0,0};
    CHECK(waveOutWrite(output,&header,sizeof(header))==34);
    CHECK(waveOutPrepareHeader(output,&header,sizeof(header))==0 && (header.flags&WHDR_PREPARED));
    CHECK(waveOutWrite(output,&header,sizeof(header))==0 && (header.flags&WHDR_INQUEUE));
    CHECK(WaitForSingleObject(wave_event,1000)==0);
    CHECK(done==1 && finished_header==(U64)&header && (header.flags&WHDR_DONE) && !(header.flags&WHDR_INQUEUE));
    MMTime time={2,0,0};
    CHECK(waveOutGetPosition(output,&time,sizeof(time))==0 && time.type==2 && time.value==480);
    CHECK(waveOutUnprepareHeader(output,&header,sizeof(header))==0);
    CHECK(waveOutClose(output)==0 && closed==1);
    CHECK(CloseHandle(wave_event));

    Handle input_event=CreateEventW(0,0,0,0), input=0;
    CHECK(input_event);
    CHECK(waveInOpen(&input,0,&format,(U64)input_event,0,CALLBACK_EVENT)==0 && input);
    // The event callback may also signal open; consume that signal before capture.
    (void)WaitForSingleObject(input_event,0);
    WaveHeader capture={captured,sizeof(captured),0,0,0,0,0,0};
    captured[0]=123;
    CHECK(waveInPrepareHeader(input,&capture,sizeof(capture))==0);
    CHECK(waveInAddBuffer(input,&capture,sizeof(capture))==0);
    CHECK(waveInStart(input)==0);
    CHECK(WaitForSingleObject(input_event,1000)==0);
    CHECK((capture.flags&WHDR_DONE) && capture.recorded==sizeof(captured));
    CHECK(captured[0]==0 && captured[959]==0);
    CHECK(waveInStop(input)==0);
    CHECK(waveInUnprepareHeader(input,&capture,sizeof(capture))==0);
    CHECK(waveInClose(input)==0 && CloseHandle(input_event));
}

void entry(void) {
    directsound();
    waveform();
    ExitProcess(0);
}

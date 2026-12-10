// SPDX-License-Identifier: GPL-3.0-or-later
// Original guest acceptance program for X3DAudio spatialization, the
// IMA-ADPCM codec and the XAPOFX effects. Freestanding: no CRT and no SDK
// headers. Layouts are written here from the public Microsoft Learn
// x3daudio.h, xapofx.h and xaudio2 documentation.
//
// The process exit code is the line of the first failed check, or 0.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef int HRESULT;
typedef u32 ULONG;

#define API __declspec(dllimport)
API void __stdcall ExitProcess(u32 code);
API void __stdcall Sleep(u32 milliseconds);
API HRESULT __stdcall XAudio2Create(void **ppv, u32 flags, u32 processor);
API HRESULT __stdcall CreateFX(const void *clsid, void **ppEffect, const void *pInitData, u32 InitDataByteSize);
API HRESULT __stdcall X3DAudioInitialize(u32 SpeakerChannelMask, float SpeedOfSound, u8 *Instance);
API void __stdcall X3DAudioCalculate(const u8 *Instance, const void *pListener, const void *pEmitter, u32 Flags, void *pDSPSettings);

#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define S_OKK 0
#define SPEAKER_5POINT1 0x3f
#define IMA_ADPCM 0x11

#include "adpcm_data.h"

#pragma pack(push, 1)
typedef struct { u16 tag, channels; u32 rate, avg; u16 align, bits, cb; u16 samples_per_block; } IMAWAVEFORMAT;
typedef struct {
    u32 Flags, AudioBytes; const u8 *pAudioData;
    u32 PlayBegin, PlayLength, LoopBegin, LoopLength, LoopCount; void *pContext;
} XAUDIO2_BUFFER;
typedef struct { void *pCurrentBufferContext; u32 BuffersQueued; u64 SamplesPlayed; } XAUDIO2_VOICE_STATE;
typedef struct { u32 CreationFlags, ActiveFlags, InputChannels, InputSampleRate; } XAUDIO2_VOICE_DETAILS;
typedef struct { u32 Type; float Frequency, OneOverQ; } XAUDIO2_FILTER_PARAMETERS;
typedef struct { void *pEffect; int InitialState; u32 OutputChannels; } XAUDIO2_EFFECT_DESCRIPTOR;
typedef struct { u32 EffectCount; const XAUDIO2_EFFECT_DESCRIPTOR *pEffectDescriptors; } XAUDIO2_EFFECT_CHAIN;
typedef struct { u32 Flags; void *pOutputVoice; } XAUDIO2_SEND_DESCRIPTOR;
typedef struct { u32 SendCount; const XAUDIO2_SEND_DESCRIPTOR *pSends; } XAUDIO2_VOICE_SENDS;
#pragma pack(pop)

/* X3DAudio public layouts, x64 natural alignment. */
typedef struct { float x, y, z; } X3DVECTOR;
typedef struct {
    float InnerAngle, OuterAngle, InnerVolume, OuterVolume;
    float InnerLPF, OuterLPF, InnerReverb, OuterReverb;
} X3DCONE;
typedef struct { float Distance, DSPSetting; } X3DCURVEPOINT;
typedef struct { X3DCURVEPOINT *pPoints; u32 PointCount; } X3DCURVE;
typedef struct {
    X3DVECTOR OrientFront, OrientTop, Position, Velocity;
    X3DCONE *pCone;
} X3DLISTENER;
typedef struct {
    X3DCONE *pCone;
    X3DVECTOR OrientFront, OrientTop, Position, Velocity;
    float InnerRadius, InnerRadiusAngle;
    u32 ChannelCount;
    float ChannelRadius;
    float *pChannelAzimuths;
    X3DCURVE *pVolumeCurve, *pLFECurve, *pLPFDirectCurve, *pLPFReverbCurve, *pReverbCurve;
    float CurveDistanceScaler, DopplerScaler;
} X3DEMITTER;
typedef struct {
    float *pMatrixCoefficients;
    float *pDelayTimes;
    u32 SrcChannelCount, DstChannelCount;
    float LPFDirectCoefficient, LPFReverbCoefficient, ReverbLevel, DopplerFactor;
    float EmitterToListenerAngle, EmitterToListenerDistance;
    float EmitterVelocityComponent, ListenerVelocityComponent;
} X3DDSP;
_Static_assert(sizeof(X3DLISTENER) == 56, "listener layout");
_Static_assert(sizeof(X3DEMITTER) == 128, "emitter layout");
_Static_assert(sizeof(X3DDSP) == 56, "dsp settings layout");
_Static_assert(sizeof(X3DCONE) == 32, "cone layout");
_Static_assert(sizeof(X3DCURVE) == 16, "curve layout");

typedef struct { float FrequencyCenter0, Gain0, Bandwidth0, FrequencyCenter1, Gain1, Bandwidth1, FrequencyCenter2, Gain2, Bandwidth2, FrequencyCenter3, Gain3, Bandwidth3; } FXEQ_PARAMETERS;
typedef struct { float WetDryMix, Feedback, Delay; } FXECHO_PARAMETERS;
typedef struct { u32 Release, Loudness; } FXLIMITER_PARAMETERS;
_Static_assert(sizeof(FXEQ_PARAMETERS) == 48, "eq layout");

/* CLSIDs of the public xapofx.h, memory order. */
static const u8 CLSID_FXEQ_B[16] = {0x17,0x11,0xe0,0xf5,0xc4,0xd6,0x5a,0x48,0xa3,0xf5,0x69,0x51,0x96,0xf3,0xdb,0xfa};
static const u8 CLSID_FXECHO_B[16] = {0x40,0xd7,0x39,0x50,0x36,0xf7,0x9a,0x44,0x84,0xd3,0xa5,0x62,0x02,0x55,0x7b,0x87};
static const u8 CLSID_FXLIMITER_B[16] = {0x16,0x79,0x13,0xc4,0xe1,0x2b,0xfd,0x46,0x85,0x99,0x44,0x15,0x36,0xf4,0x98,0x56};
static const u8 CLSID_BOGUS_B[16] = {1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16};

typedef struct IUnknown IUnknown;
typedef struct {
    HRESULT (*QueryInterface)(IUnknown *, const void *, IUnknown **);
    ULONG (*AddRef)(IUnknown *);
    ULONG (*Release)(IUnknown *);
} IUnknownVtbl;
struct IUnknown { const IUnknownVtbl *v; };

#define VOICE_METHODS                                                          \
    void (*GetVoiceDetails)(void *, XAUDIO2_VOICE_DETAILS *);                  \
    HRESULT (*SetOutputVoices)(void *, const XAUDIO2_VOICE_SENDS *);           \
    HRESULT (*SetEffectChain)(void *, const XAUDIO2_EFFECT_CHAIN *);           \
    HRESULT (*EnableEffect)(void *, u32, u32);                                 \
    HRESULT (*DisableEffect)(void *, u32, u32);                                \
    void (*GetEffectState)(void *, u32, int *);                                \
    HRESULT (*SetEffectParameters)(void *, u32, const void *, u32, u32);       \
    HRESULT (*GetEffectParameters)(void *, u32, void *, u32);                  \
    HRESULT (*SetFilterParameters)(void *, const XAUDIO2_FILTER_PARAMETERS *, u32); \
    void (*GetFilterParameters)(void *, XAUDIO2_FILTER_PARAMETERS *);          \
    HRESULT (*SetOutputFilterParameters)(void *, void *, const XAUDIO2_FILTER_PARAMETERS *, u32); \
    void (*GetOutputFilterParameters)(void *, void *, XAUDIO2_FILTER_PARAMETERS *); \
    HRESULT (*SetVolume)(void *, float, u32);                                  \
    void (*GetVolume)(void *, float *);                                        \
    HRESULT (*SetChannelVolumes)(void *, u32, const float *, u32);             \
    void (*GetChannelVolumes)(void *, u32, float *);                           \
    HRESULT (*SetOutputMatrix)(void *, void *, u32, u32, const float *, u32);  \
    void (*GetOutputMatrix)(void *, void *, u32, u32, float *);                \
    void (*DestroyVoice)(void *);

typedef struct { VOICE_METHODS } VoiceVtbl;
typedef struct { const VoiceVtbl *v; } Voice;
typedef struct {
    VOICE_METHODS
    HRESULT (*Start)(void *, u32, u32);
    HRESULT (*Stop)(void *, u32, u32);
    HRESULT (*SubmitSourceBuffer)(void *, const XAUDIO2_BUFFER *, const void *);
    HRESULT (*FlushSourceBuffers)(void *);
    HRESULT (*Discontinuity)(void *);
    HRESULT (*ExitLoop)(void *, u32);
    void (*GetState)(void *, XAUDIO2_VOICE_STATE *, u32);
    HRESULT (*SetFrequencyRatio)(void *, float, u32);
    void (*GetFrequencyRatio)(void *, float *);
    HRESULT (*SetSourceSampleRate)(void *, u32);
} SourceVtbl;
typedef struct { const SourceVtbl *v; } Source;

typedef struct IXAudio2 IXAudio2;
typedef struct {
    HRESULT (*QueryInterface)(IXAudio2 *, const void *, void **);
    ULONG (*AddRef)(IXAudio2 *);
    ULONG (*Release)(IXAudio2 *);
    HRESULT (*RegisterForCallbacks)(IXAudio2 *, void *);
    HRESULT (*UnregisterForCallbacks)(IXAudio2 *, void *);
    HRESULT (*CreateSourceVoice)(IXAudio2 *, Source **, const void *, u32, float, void *, const XAUDIO2_VOICE_SENDS *, const XAUDIO2_EFFECT_CHAIN *);
    HRESULT (*CreateSubmixVoice)(IXAudio2 *, Voice **, u32, u32, u32, u32, const XAUDIO2_VOICE_SENDS *, const XAUDIO2_EFFECT_CHAIN *);
    HRESULT (*CreateMasteringVoice)(IXAudio2 *, Voice **, u32, u32, u32, const void *, const XAUDIO2_EFFECT_CHAIN *, u32);
    HRESULT (*StartEngine)(IXAudio2 *);
    void (*StopEngine)(IXAudio2 *);
    HRESULT (*CommitChanges)(IXAudio2 *, u32);
    void (*GetPerformanceData)(IXAudio2 *, void *);
    void (*SetDebugConfiguration)(IXAudio2 *, const void *, void *);
} IXAudio2Vtbl;
struct IXAudio2 { const IXAudio2Vtbl *v; };

static int closeenough(float a, float b) {
    float d = a - b;
    if (d < 0) d = -d;
    return d < 0.01f;
}

void entry(void) {
    /* ---- negatives first: initialization domain ---- */
    u8 handle[20];
    u64 i;
    for (i = 0; i < 20; i++) handle[i] = 0xee;
    CHECK(X3DAudioInitialize(SPEAKER_5POINT1, -1.0f, handle) != S_OKK);
    CHECK(X3DAudioInitialize(SPEAKER_5POINT1, 0.0f, handle) != S_OKK);
    CHECK(X3DAudioInitialize(0xffff, 343.5f, handle) != S_OKK);
    CHECK(X3DAudioInitialize(SPEAKER_5POINT1, 343.5f, (u8 *)0) != S_OKK);
    for (i = 0; i < 20; i++) CHECK(handle[i] == 0xee);

    /* ---- CreateFX negatives ---- */
    void *fx = (void *)0xdead;
    CHECK(CreateFX(CLSID_BOGUS_B, &fx, (void *)0, 0) != S_OKK);
    CHECK(fx == (void *)0);
    CHECK(CreateFX(CLSID_FXEQ_B, (void **)0, (void *)0, 0) != S_OKK);

    /* ---- engine + mastering voice 5.1 at 48 kHz ---- */
    IXAudio2 *engine = (IXAudio2 *)0;
    CHECK(XAudio2Create((void **)&engine, 0, 0) == S_OKK);
    CHECK(engine != (IXAudio2 *)0);
    Voice *mastering = (Voice *)0;
    CHECK(engine->v->CreateMasteringVoice(engine, &mastering, 6, 48000, 0, (const void *)0, (const XAUDIO2_EFFECT_CHAIN *)0, 0) == S_OKK);
    CHECK(mastering != (Voice *)0);

    /* mastering limiter on the mastering voice */
    void *limiter = (void *)0;
    CHECK(CreateFX(CLSID_FXLIMITER_B, &limiter, (void *)0, 0) == S_OKK);
    CHECK(limiter != (void *)0);
    XAUDIO2_EFFECT_DESCRIPTOR limiter_desc;
    limiter_desc.pEffect = limiter;
    limiter_desc.InitialState = 1;
    limiter_desc.OutputChannels = 6;
    XAUDIO2_EFFECT_CHAIN limiter_chain;
    limiter_chain.EffectCount = 1;
    limiter_chain.pEffectDescriptors = &limiter_desc;
    CHECK(mastering->v->SetEffectChain(mastering, &limiter_chain) == S_OKK);
    FXLIMITER_PARAMETERS lp;
    lp.Release = 6;
    lp.Loudness = 1000;
    CHECK(mastering->v->SetEffectParameters(mastering, 0, &lp, sizeof(lp), 0) == S_OKK);
    lp.Release = 0;
    CHECK(mastering->v->SetEffectParameters(mastering, 0, &lp, sizeof(lp), 0) != S_OKK);
    lp.Release = 21;
    CHECK(mastering->v->SetEffectParameters(mastering, 0, &lp, sizeof(lp), 0) != S_OKK);
    lp.Release = 6;
    lp.Loudness = 900;
    CHECK(mastering->v->SetEffectParameters(mastering, 0, &lp, sizeof(lp), 0) == S_OKK);
    FXLIMITER_PARAMETERS lpback;
    lpback.Release = 0;
    lpback.Loudness = 0;
    CHECK(mastering->v->GetEffectParameters(mastering, 0, &lpback, sizeof(lpback)) == S_OKK);
    CHECK(lpback.Release == 6 && lpback.Loudness == 900);

    /* ---- submix voice with FXEQ + FXEcho chain ---- */
    Voice *submix = (Voice *)0;
    CHECK(engine->v->CreateSubmixVoice(engine, &submix, 6, 48000, 0, 0, (const XAUDIO2_VOICE_SENDS *)0, (const XAUDIO2_EFFECT_CHAIN *)0) == S_OKK);
    void *eq = (void *)0;
    void *echo = (void *)0;
    CHECK(CreateFX(CLSID_FXEQ_B, &eq, (void *)0, 0) == S_OKK);
    CHECK(CreateFX(CLSID_FXECHO_B, &echo, (void *)0, 0) == S_OKK);
    XAUDIO2_EFFECT_DESCRIPTOR pair[2];
    pair[0].pEffect = eq;
    pair[0].InitialState = 1;
    pair[0].OutputChannels = 6;
    pair[1].pEffect = echo;
    pair[1].InitialState = 1;
    pair[1].OutputChannels = 6;
    XAUDIO2_EFFECT_CHAIN chain;
    chain.EffectCount = 2;
    chain.pEffectDescriptors = pair;
    CHECK(submix->v->SetEffectChain(submix, &chain) == S_OKK);

    FXEQ_PARAMETERS eqp;
    for (i = 0; i < 4; i++) {
        ((float *)&eqp)[i * 3] = 100.0f * (float)(1 + i * 7);
        ((float *)&eqp)[i * 3 + 1] = 1.0f;
        ((float *)&eqp)[i * 3 + 2] = 1.0f;
    }
    CHECK(submix->v->SetEffectParameters(submix, 0, &eqp, sizeof(eqp), 0) == S_OKK);
    eqp.Gain0 = 100.0f;
    CHECK(submix->v->SetEffectParameters(submix, 0, &eqp, sizeof(eqp), 0) != S_OKK);
    eqp.Gain0 = 1.0f;
    FXECHO_PARAMETERS echop;
    echop.WetDryMix = 0.5f;
    echop.Feedback = 0.5f;
    echop.Delay = 40.0f;
    CHECK(submix->v->SetEffectParameters(submix, 1, &echop, sizeof(echop), 0) == S_OKK);
    echop.Delay = 3000.0f;
    CHECK(submix->v->SetEffectParameters(submix, 1, &echop, sizeof(echop), 0) != S_OKK);
    echop.Delay = 40.0f;
    FXECHO_PARAMETERS echoback;
    echoback.WetDryMix = 0.0f;
    CHECK(submix->v->GetEffectParameters(submix, 1, &echoback, sizeof(echoback)) == S_OKK);
    CHECK(closeenough(echoback.Delay, 40.0f));

    /* ---- IMA-ADPCM source voice routed to the submix ---- */
    IMAWAVEFORMAT wfx;
    wfx.tag = IMA_ADPCM;
    wfx.channels = 1;
    wfx.rate = 48000;
    wfx.align = ADPCM_BLOCK_BYTES;
    wfx.bits = 4;
    wfx.cb = 2;
    wfx.samples_per_block = ADPCM_BLOCK_FRAMES;
    wfx.avg = 0;
    {
        u32 frames = ADPCM_BLOCK_FRAMES;
        wfx.avg = wfx.rate * wfx.align / frames;
    }
    XAUDIO2_SEND_DESCRIPTOR send;
    send.Flags = 0;
    send.pOutputVoice = submix;
    XAUDIO2_VOICE_SENDS sends;
    sends.SendCount = 1;
    sends.pSends = &send;
    Source *source = (Source *)0;
    CHECK(engine->v->CreateSourceVoice(engine, &source, &wfx, 0x8, 2.0f, (void *)0, &sends, (const XAUDIO2_EFFECT_CHAIN *)0) == S_OKK);
    CHECK(source != (Source *)0);

    /* corrupt ADPCM format negatives */
    IMAWAVEFORMAT bad = wfx;
    Source *rejected = (Source *)0xdead;
    bad.align = 255;
    CHECK(engine->v->CreateSourceVoice(engine, &rejected, &bad, 0, 1.0f, (void *)0, &sends, (const XAUDIO2_EFFECT_CHAIN *)0) != S_OKK);
    bad = wfx;
    bad.samples_per_block = 0;
    CHECK(engine->v->CreateSourceVoice(engine, &rejected, &bad, 0, 1.0f, (void *)0, &sends, (const XAUDIO2_EFFECT_CHAIN *)0) != S_OKK);

    /* ---- X3DAudioInitialize for real ---- */
    CHECK(X3DAudioInitialize(SPEAKER_5POINT1, 343.5f, handle) == S_OKK);
    {
        static const u8 expected_prefix[8] = {0x3f, 0, 0, 0, 0, 0xc0, 0xab, 0x43};
        for (i = 0; i < 8; i++) CHECK(handle[i] == expected_prefix[i]);
    }

    X3DLISTENER listener;
    listener.OrientFront.x = 0; listener.OrientFront.y = 0; listener.OrientFront.z = 1;
    listener.OrientTop.x = 0; listener.OrientTop.y = 1; listener.OrientTop.z = 0;
    listener.Position.x = 0; listener.Position.y = 0; listener.Position.z = 0;
    listener.Velocity.x = 0; listener.Velocity.y = 0; listener.Velocity.z = 0;
    listener.pCone = (X3DCONE *)0;

    X3DEMITTER emitter;
    emitter.pCone = (X3DCONE *)0;
    emitter.OrientFront.x = 0; emitter.OrientFront.y = 0; emitter.OrientFront.z = 1;
    emitter.OrientTop.x = 0; emitter.OrientTop.y = 1; emitter.OrientTop.z = 0;
    emitter.Velocity.x = 0; emitter.Velocity.y = 0; emitter.Velocity.z = 0;
    emitter.InnerRadius = 0;
    emitter.InnerRadiusAngle = 0;
    emitter.ChannelCount = 1;
    emitter.ChannelRadius = 0;
    emitter.pChannelAzimuths = (float *)0;
    emitter.pVolumeCurve = (X3DCURVE *)0;
    emitter.pLFECurve = (X3DCURVE *)0;
    emitter.pLPFDirectCurve = (X3DCURVE *)0;
    emitter.pLPFReverbCurve = (X3DCURVE *)0;
    emitter.pReverbCurve = (X3DCURVE *)0;
    emitter.CurveDistanceScaler = 1.0f;
    emitter.DopplerScaler = 1.0f;

    float matrix[6];
    float delays[6];
    X3DDSP dsp;
    dsp.pMatrixCoefficients = matrix;
    dsp.pDelayTimes = delays;
    dsp.SrcChannelCount = 1;
    dsp.DstChannelCount = 6;
    u32 all_flags = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40;

    /* invalid-input negatives leave the outputs untouched */
    matrix[0] = 1234.5f;
    {
        X3DLISTENER broken = listener;
        broken.OrientFront.z = 0;
        broken.OrientTop.y = 0;
        broken.OrientTop.z = 0;
        /* both orientations zero: not normalizable */
        broken.OrientFront.x = 0; broken.OrientFront.y = 0;
        broken.OrientTop.x = 0;
        X3DEMITTER fine = emitter;
        fine.Position.x = 0; fine.Position.y = 0; fine.Position.z = 2;
        X3DAudioCalculate(handle, &broken, &fine, all_flags, &dsp);
        CHECK(matrix[0] == 1234.5f);
    }
    {
        /* non-monotone curve distances */
        X3DCURVEPOINT points[3];
        points[0].Distance = 0.0f; points[0].DSPSetting = 1.0f;
        points[1].Distance = 0.5f; points[1].DSPSetting = 1.0f;
        points[2].Distance = 0.25f; points[2].DSPSetting = 0.5f;
        X3DCURVE curve;
        curve.pPoints = points;
        curve.PointCount = 3;
        X3DEMITTER curved = emitter;
        curved.Position.x = 0; curved.Position.y = 0; curved.Position.z = 2;
        curved.pVolumeCurve = &curve;
        X3DAudioCalculate(handle, &listener, &curved, all_flags, &dsp);
        CHECK(matrix[0] == 1234.5f);
    }

    /* scenario one: emitter dead ahead at two meters */
    emitter.Position.x = 0; emitter.Position.y = 0; emitter.Position.z = 2;
    for (i = 0; i < 6; i++) matrix[i] = 0;
    X3DAudioCalculate(handle, &listener, &emitter, all_flags, &dsp);
    /* front center carries everything at one half volume */
    CHECK(matrix[0] == 0 && matrix[1] == 0);
    CHECK(closeenough(matrix[2], 0.5f));
    CHECK(matrix[3] == 0 && matrix[4] == 0 && matrix[5] == 0);
    CHECK(closeenough(dsp.EmitterToListenerDistance, 2.0f));
    CHECK(closeenough(dsp.DopplerFactor, 1.0f));
    CHECK(closeenough(dsp.LPFDirectCoefficient, 0.75f));
    CHECK(closeenough(dsp.ReverbLevel, 0.0f));
    /* the matrix is written into the voice */
    CHECK(source->v->SetOutputMatrix(source, submix, 1, 6, matrix, 0) == S_OKK);

    /* scenario two: emitter hard left at two meters, approaching fast */
    emitter.Position.x = -2; emitter.Position.y = 0; emitter.Position.z = 0;
    emitter.Velocity.x = 100.0f; emitter.Velocity.y = 0; emitter.Velocity.z = 0;
    X3DAudioCalculate(handle, &listener, &emitter, all_flags, &dsp);
    /* the surround-left speaker dominates with front-left support; the
       whole right side is silent */
    CHECK(matrix[4] > 0.3f);
    CHECK(matrix[0] > 0.05f);
    CHECK(matrix[1] == 0 && matrix[5] == 0);
    CHECK(matrix[3] == 0);
    /* doppler factor of approach at one hundred per second: c / (c - 100) */
    CHECK(dsp.DopplerFactor > 1.3f && dsp.DopplerFactor < 1.5f);
    CHECK(closeenough(dsp.EmitterVelocityComponent, 100.0f));
    CHECK(source->v->SetOutputMatrix(source, submix, 1, 6, matrix, 0) == S_OKK);
    CHECK(source->v->SetFrequencyRatio(source, dsp.DopplerFactor, 0) == S_OKK);
    {
        XAUDIO2_FILTER_PARAMETERS filter;
        filter.Type = 0;
        /* the LPF coefficient is a unitless zero-to-one attenuation; the
           application chooses the mapping into the documented filter
           frequency domain; the active Doppler ratio narrows the maximum
           further, so the conservative twelfth stays inside every case */
        filter.Frequency = dsp.LPFDirectCoefficient / 12.0f;
        filter.OneOverQ = 1.0f;
        CHECK(source->v->SetFilterParameters(source, &filter, 0) == S_OKK);
    }

    /* scenario three: cone attenuation, emitter behind the listener front */
    {
        X3DCONE cone;
        cone.InnerAngle = 0.5f;
        cone.OuterAngle = 1.5f;
        cone.InnerVolume = 1.0f;
        cone.OuterVolume = 0.1f;
        cone.InnerLPF = 0.0f;
        cone.OuterLPF = 1.0f;
        cone.InnerReverb = 1.0f;
        cone.OuterReverb = 0.2f;
        X3DEMITTER coned = emitter;
        coned.pCone = &cone;
        coned.Velocity.x = 0;
        coned.Position.x = 0; coned.Position.y = 0; coned.Position.z = 1;
        /* the emitter at +z faces the listener at the origin: the angle
           between its front and the emitter-to-listener direction is zero,
           dead inside the cone */
        coned.OrientFront.x = 0; coned.OrientFront.y = 0; coned.OrientFront.z = -1.0f;
        X3DAudioCalculate(handle, &listener, &coned, all_flags, &dsp);
        float inside = matrix[2];
        CHECK(inside > 0.9f);
        /* rotated away the emitter front faces +z: the listener is a full
           pi radians outside the cone, well past the outer angle */
        coned.OrientFront.z = 1.0f;
        X3DAudioCalculate(handle, &listener, &coned, all_flags, &dsp);
        float outside = matrix[2];
        CHECK(outside < inside * 0.2f);
    }

    /* scenario four: multi-segment distance volume curve */
    {
        X3DCURVEPOINT points[4];
        points[0].Distance = 0.0f; points[0].DSPSetting = 1.0f;
        points[1].Distance = 0.5f; points[1].DSPSetting = 0.5f;
        points[2].Distance = 0.75f; points[2].DSPSetting = 0.25f;
        points[3].Distance = 1.0f; points[3].DSPSetting = 0.0f;
        X3DCURVE curve;
        curve.pPoints = points;
        curve.PointCount = 4;
        X3DEMITTER curved = emitter;
        curved.pVolumeCurve = &curve;
        curved.Position.x = 0; curved.Position.y = 0; curved.Position.z = 2;
        curved.CurveDistanceScaler = 4.0f;
        /* normalized distance 0.5 exactly at the middle point */
        X3DAudioCalculate(handle, &listener, &curved, all_flags, &dsp);
        CHECK(closeenough(matrix[2], 0.5f));
        /* normalized distance 0.875 interpolates toward zero */
        curved.Position.z = 3.5f;
        X3DAudioCalculate(handle, &listener, &curved, all_flags, &dsp);
        CHECK(closeenough(matrix[2], 0.125f));
    }

    /* restore a broad mono-to-surround spread for the audible render */
    emitter.pCone = (X3DCONE *)0;
    emitter.Velocity.x = 0;
    emitter.Position.x = -2; emitter.Position.y = 0; emitter.Position.z = 0;
    emitter.CurveDistanceScaler = 1.0f;
    X3DAudioCalculate(handle, &listener, &emitter, all_flags, &dsp);
    CHECK(source->v->SetOutputMatrix(source, submix, 1, 6, matrix, 0) == S_OKK);
    CHECK(source->v->SetFrequencyRatio(source, 1.0f, 0) == S_OKK);

    /* ---- submit the compressed sine and render ---- */
    XAUDIO2_BUFFER buffer;
    buffer.Flags = 0;
    buffer.AudioBytes = ADPCM_BLOCKS * ADPCM_BLOCK_BYTES;
    buffer.pAudioData = ADPCM_DATA;
    buffer.PlayBegin = 0;
    buffer.PlayLength = 0;
    buffer.LoopBegin = 0;
    buffer.LoopLength = 0;
    /* the compressed sine loops forever so both spatial halves render */
    buffer.LoopCount = 255;
    buffer.pContext = (void *)0;
    CHECK(source->v->SubmitSourceBuffer(source, &buffer, (const void *)0) == S_OKK);
    CHECK(engine->v->StartEngine(engine) == S_OKK);
    CHECK(source->v->Start(source, 0, 0) == S_OKK);

    /* a truncated terminal block is refused as a whole buffer only when the
       tail is shorter than the per-channel header */
    XAUDIO2_BUFFER truncated = buffer;
    truncated.AudioBytes = 3;
    CHECK(source->v->SubmitSourceBuffer(source, &truncated, (const void *)0) != S_OKK);

    /* pump the first half of the render. On the unscheduled offline
       contract GetState renders one quantum per call; under the scheduled
       loader GetState is a pure read and the pump worker renders while the
       guest sleeps, so do both in one bounded loop. */
    {
        XAUDIO2_VOICE_STATE state;
        int iteration;
        state.SamplesPlayed = 0;
        for (iteration = 0; iteration < 4000; iteration++) {
            state.BuffersQueued = 0;
            state.SamplesPlayed = 0;
            state.pCurrentBufferContext = (void *)0;
            Sleep(2);
            source->v->GetState(source, &state, 0);
            if (state.SamplesPlayed >= 7680) break;
        }
        CHECK(state.SamplesPlayed >= 7680);
    }

    /* a hard-right matrix for the second half of the render */
    emitter.Position.x = 2;
    X3DAudioCalculate(handle, &listener, &emitter, all_flags, &dsp);
    CHECK(matrix[5] > 0.3f);
    CHECK(matrix[1] > 0.05f);
    CHECK(matrix[0] == 0 && matrix[4] == 0);
    CHECK(source->v->SetOutputMatrix(source, submix, 1, 6, matrix, 0) == S_OKK);
    {
        XAUDIO2_VOICE_STATE state;
        int iteration;
        state.SamplesPlayed = 0;
        for (iteration = 0; iteration < 4000; iteration++) {
            Sleep(2);
            source->v->GetState(source, &state, 0);
            if (state.SamplesPlayed >= 15360) break;
        }
        CHECK(state.SamplesPlayed >= 15360);
    }

    /* teardown */
    source->v->DestroyVoice(source);
    submix->v->DestroyVoice(submix);
    mastering->v->DestroyVoice(mastering);
    ((IUnknown *)eq)->v->Release((IUnknown *)eq);
    ((IUnknown *)echo)->v->Release((IUnknown *)echo);
    ((IUnknown *)limiter)->v->Release((IUnknown *)limiter);
    engine->v->StopEngine(engine);
    ((IUnknown *)engine)->v->Release((IUnknown *)engine);
    ExitProcess(0);
}

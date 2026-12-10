// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 D3D9/DXVA2 witness. All expected pixels follow
// from the authored geometry, block colors, shader arithmetic and 8x8 viewport.
#include "shaders.h"

typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef unsigned long long u64;
typedef long long i64;
typedef u64 (*Method)(u64, ...);
typedef struct { Method *vtable; } Object;

#define IMPORT __declspec(dllimport)
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) CALL(obj, 2, 0ULL)
#define CHECK(expression) do { if (!(expression)) ExitProcess(__LINE__); } while (0)
#define HR(call) ((u32)(call))
#define OK(call) CHECK(HR(call) == 0)
#define INVALID(call) CHECK(HR(call) == 0x8876086cu)
#define WINDOW_SIZE 8u
#define A8R8G8B8 21u
#define X8R8G8B8 22u
#define D24S8 75u
#define DXT1 0x31545844u
#define DEFAULT_POOL 0u
#define SYSTEMMEM_POOL 2u
#define BLACK 0xff000000u
#define RED 0xffff0000u
#define MAGENTA 0xffff00ffu
#define GRADIENT 0x00404000u

int _fltused = 0;

struct WindowClass {
    u32 size, style;
    i64 (*proc)(u64,u32,u64,i64);
    int class_extra, window_extra;
    u64 instance, icon, cursor, background;
    const u16 *menu_name, *class_name;
    u64 small_icon;
};
struct PresentParameters {
    u32 width, height, format, count, multisample, quality, swap_effect;
    u64 hwnd;
    u32 windowed, enable_depth, depth_format, flags, refresh, interval;
};
struct DisplayMode { u32 width, height, refresh, format; };
struct ModeFilter { u32 size, format, scanline_order; };
struct DisplayModeEx { u32 size, width, height, refresh, format, scanline_order; };
struct Viewport { u32 x, y, width, height; float min_depth, max_depth; };
struct LockedRect { int pitch; void *bits; };
struct VertexElement { u16 stream, offset; u8 type, method, usage, usage_index; };
struct Material { float diffuse[4], ambient[4], specular[4], emissive[4], power; };
struct Light {
    u32 type;
    float diffuse[4], specular[4], ambient[4], position[3], direction[3];
    float range, falloff, attenuation0, attenuation1, attenuation2, theta, phi;
};
struct Ffv { float xyz[3], normal[3]; u32 diffuse; float uv[2]; };

_Static_assert(sizeof(struct WindowClass) == 80, "Win64 WNDCLASSEXW");
_Static_assert(sizeof(struct PresentParameters) == 64, "Win64 D3DPRESENT_PARAMETERS");
_Static_assert(sizeof(struct LockedRect) == 16, "Win64 D3DLOCKED_RECT");
_Static_assert(sizeof(struct VertexElement) == 8, "D3DVERTEXELEMENT9");
_Static_assert(sizeof(struct Material) == 68, "D3DMATERIAL9");
_Static_assert(sizeof(struct Light) == 104, "D3DLIGHT9");
_Static_assert(sizeof(struct Ffv) == 36, "FVF XYZ+NORMAL+DIFFUSE+TEX1");

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u16 RegisterClassExW(const struct WindowClass *);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT i64 DefWindowProcW(u64,u32,u64,i64);
IMPORT u32 DestroyWindow(u64);
IMPORT Object *Direct3DCreate9(u32);
IMPORT u32 Direct3DCreate9Ex(u32, Object **);
IMPORT int D3DPERF_BeginEvent(u32, const u16 *);
IMPORT int D3DPERF_EndEvent(void);
IMPORT void D3DPERF_SetMarker(u32,const u16 *);
IMPORT u32 D3DPERF_GetStatus(void);
IMPORT void D3DPERF_SetOptions(u32);
IMPORT u32 DXVA2CreateDirect3DDeviceManager9(u32 *, Object **);

static const u16 name[] = {'D','3','D','9',' ','s','c','e','n','e',0};
static i64 window_proc(u64 hwnd,u32 id,u64 wp,i64 lp) { return DefWindowProcW(hwnd,id,wp,lp); }

static void clear(Object *device, u32 color) {
    typedef u32 (*Clear)(Object*,u32,const void*,u32,u32,float,u32);
    OK(((Clear)(void*)device->vtable[43])(device,0,0,7,color,1.f,0));
}

static Object *render_target(Object *device) {
    Object *target = 0;
    OK(CALL(device,28,WINDOW_SIZE,WINDOW_SIZE,A8R8G8B8,0ULL,0ULL,0ULL,&target,0ULL));
    CHECK(target);
    return target;
}

static Object *readback_surface(Object *device) {
    Object *surface = 0;
    OK(CALL(device,36,WINDOW_SIZE,WINDOW_SIZE,A8R8G8B8,SYSTEMMEM_POOL,&surface,0ULL));
    CHECK(surface);
    return surface;
}

// Every target is copied into SYSTEMMEM before host-visible reading. The
// expected image is split at x=4, or uniform if both values are equal.
static void verify_pixels(Object *device, Object *target, Object *staging, u32 left, u32 right) {
    struct LockedRect map;
    OK(CALL(device,32,target,staging));
    OK(CALL(staging,13,&map,0ULL,0x10ULL));
    CHECK(map.bits && map.pitch >= (int)(WINDOW_SIZE*4));
    for (u32 y=0;y<WINDOW_SIZE;++y) {
        const u32 *row = (const u32*)((const u8*)map.bits + y*(u32)map.pitch);
        for (u32 x=0;x<WINDOW_SIZE;++x) {
            CHECK(row[x] == (x<WINDOW_SIZE/2 ? left : right));
        }
    }
    OK(CALL(staging,14,0ULL));
}

static Object *texture(Object *device, u32 extent, u32 levels, u32 format, u32 pool) {
    Object *result = 0;
    OK(CALL(device,23,extent,extent,levels,0ULL,format,pool,&result,0ULL));
    CHECK(result);
    return result;
}

static void upload_word(Object *image, u32 word) {
    struct LockedRect map;
    OK(CALL(image,19,0ULL,&map,0ULL,0ULL));
    CHECK(map.bits && map.pitch >= 4);
    *(u32*)map.bits = word;
    OK(CALL(image,20,0ULL));
}

// Single BC1 blocks, all selectors zero. Endpoint 0 is red (level 0)
// and blue (level 1), so texldl with lod=1 must sample blue.
static void upload_dxt1(Object *image) {
    for (u32 level=0;level<2;++level) {
        struct LockedRect map;
        OK(CALL(image,19,level,&map,0ULL,0ULL));
        CHECK(map.bits && map.pitch >= 8);
        u32 *block = (u32*)map.bits;
        block[0] = level==0 ? 0xf800u : 0x001fu;
        block[1] = 0;
        OK(CALL(image,20,level));
    }
}

static Object *upload_texture(Object *device, u32 extent, u32 levels, u32 format) {
    Object *source = texture(device,extent,levels,format,SYSTEMMEM_POOL);
    if (format==DXT1) upload_dxt1(source); else upload_word(source,RED);
    Object *destination = texture(device,extent,levels,format,DEFAULT_POOL);
    OK(CALL(device,31,source,destination));
    RELEASE(source);
    return destination;
}

static void create9_reset(const struct PresentParameters *params) {
    Object *adapter = Direct3DCreate9(32);
    CHECK(adapter && CALL(adapter,4,0ULL)==1);
    struct PresentParameters pp = *params;
    Object *device=0;
    OK(CALL(adapter,16,0ULL,1ULL,pp.hwnd,0x40ULL,&pp,&device));
    CHECK(device && HR(CALL(device,3,0ULL))==0);
    Object *live = render_target(device);
    INVALID(CALL(device,16,&pp));
    CHECK(HR(CALL(device,3,0ULL))==0x88760869u); // D3DERR_DEVICENOTRESET
    CHECK(RELEASE(live)==0);
    OK(CALL(device,16,&pp));
    CHECK(pp.width==0 && pp.height==0 && pp.format==0 && pp.count==0);
    OK(CALL(device,3,0ULL));
    Object *new_back=0;
    OK(CALL(device,18,0ULL,0ULL,0ULL,&new_back));
    u32 desc[8];
    OK(CALL(new_back,12,desc)); // D3DSURFACE_DESC
    CHECK(desc[0]==A8R8G8B8 && desc[6]==WINDOW_SIZE && desc[7]==WINDOW_SIZE);
    RELEASE(new_back);
    RELEASE(device);
    RELEASE(adapter);
}

// Pixel and vertex state blocks share fog enable/start/end/density. Pixel
// alpha-blend state and vertex lighting state are independently selected.
static void set_render(Object *device,u32 key,u32 value) {
    OK(CALL(device,57,key,value));
}
static u32 get_render(Object *device,u32 key) {
    u32 value=0;
    OK(CALL(device,58,key,&value));
    return value;
}
static void set_fog(Object *device,u32 enabled,u32 start,u32 end,u32 density) {
    set_render(device,28,enabled);
    set_render(device,36,start);
    set_render(device,37,end);
    set_render(device,38,density);
}
static void check_fog(Object *device,u32 enabled,u32 start,u32 end,u32 density) {
    CHECK(get_render(device,28)==enabled);
    CHECK(get_render(device,36)==start);
    CHECK(get_render(device,37)==end);
    CHECK(get_render(device,38)==density);
}
static void selective_stateblocks(Object *device) {
    Object *original=0, *pixel=0, *vertex=0, *recorded=0;
    OK(CALL(device,59,1ULL,&original)); // D3DSBT_ALL, restore before rendering
    set_render(device,27,1); // ALPHABLENDENABLE (pixel)
    set_render(device,137,0); // LIGHTING (vertex)
    set_fog(device,1,0x3e000000u,0x3f400000u,0x3f000000u);
    OK(CALL(device,59,2ULL,&pixel));  // D3DSBT_PIXELSTATE
    OK(CALL(device,59,3ULL,&vertex)); // D3DSBT_VERTEXSTATE

    set_render(device,27,0);
    set_render(device,137,1);
    set_fog(device,0,0,0x3f800000u,0x3f800000u);
    OK(CALL(pixel,5,0ULL));
    CHECK(get_render(device,27)==1 && get_render(device,137)==1);
    check_fog(device,1,0x3e000000u,0x3f400000u,0x3f000000u);

    set_render(device,27,0);
    set_fog(device,0,0,0x3f800000u,0x3f800000u);
    OK(CALL(vertex,5,0ULL));
    CHECK(get_render(device,27)==0 && get_render(device,137)==0);
    check_fog(device,1,0x3e000000u,0x3f400000u,0x3f000000u);

    // Record setters without changing the live state. An unrecorded vertex
    // state must survive both Apply and a subsequent Capture of this block.
    OK(CALL(device,60,0ULL)); // BeginStateBlock
    set_render(device,27,1);
    set_render(device,28,0);
    CHECK(get_render(device,27)==0 && get_render(device,28)==1);
    OK(CALL(device,61,&recorded)); // EndStateBlock
    CHECK(get_render(device,27)==0 && get_render(device,28)==1);
    set_render(device,137,1);
    OK(CALL(recorded,5,0ULL));
    CHECK(get_render(device,27)==1 && get_render(device,28)==0 && get_render(device,137)==1);
    set_render(device,27,0);
    set_render(device,28,1);
    OK(CALL(recorded,4,0ULL)); // Capture current values of recorded slots
    set_render(device,27,1);
    set_render(device,28,0);
    set_render(device,137,0);
    OK(CALL(recorded,5,0ULL));
    CHECK(get_render(device,27)==0 && get_render(device,28)==1 && get_render(device,137)==0);
    OK(CALL(original,5,0ULL));
    RELEASE(recorded);
    RELEASE(vertex);
    RELEASE(pixel);
    RELEASE(original);
}

static void queries(Object *device) {
    Object *event=0,*timestamp=0;
    u32 complete=0;
    OK(CALL(device,118,8ULL,&event)); // D3DQUERYTYPE_EVENT
    CHECK(CALL(event,4,0ULL)==8 && CALL(event,5,0ULL)==4);
    CHECK(HR(CALL(event,7,&complete,4ULL,0ULL))==1); // S_FALSE before Issue
    INVALID(CALL(event,6,2ULL)); // EVENT does not support BEGIN
    OK(CALL(event,6,1ULL));
    OK(CALL(event,7,&complete,4ULL,1ULL));
    CHECK(complete==1);
    OK(CALL(device,118,10ULL,&timestamp)); // D3DQUERYTYPE_TIMESTAMP
    CHECK(CALL(timestamp,4,0ULL)==10 && CALL(timestamp,5,0ULL)==8);
    u64 first=0,second=0;
    OK(CALL(timestamp,6,1ULL));
    OK(CALL(timestamp,7,&first,8ULL,0ULL));
    OK(CALL(timestamp,6,1ULL));
    OK(CALL(timestamp,7,&second,8ULL,0ULL));
    CHECK(second>=first);
    RELEASE(timestamp);
    RELEASE(event);
}

static void resource_transfers_and_reset_ex(Object *device,const struct PresentParameters *params) {
    // A standalone surface returns its device for IID_IDirect3DDevice9,
    // including when the device was created by Direct3DCreate9Ex.
    static const u8 iid_device[16]={0x96,0x3b,0x22,0xd0,0x7a,0xbf,0xfd,0x43,0x92,0xbd,0xa4,0x3b,0x0d,0x82,0xb9,0xeb};
    Object *source=readback_surface(device), *target=render_target(device), *copy=render_target(device), *container=0;
    OK(CALL(target,11,iid_device,&container)); // GetContainer
    CHECK(container==device);
    RELEASE(container);
    struct LockedRect map;
    OK(CALL(source,13,&map,0ULL,0ULL));
    CHECK(map.bits && map.pitch>=(int)(WINDOW_SIZE*4));
    for (u32 y=0;y<WINDOW_SIZE;++y) {
        u32 *row=(u32*)((u8*)map.bits+y*(u32)map.pitch);
        for (u32 x=0;x<WINDOW_SIZE;++x) row[x]=x<WINDOW_SIZE/2?RED:BLACK;
    }
    OK(CALL(source,14,0ULL));
    OK(CALL(device,30,source,0ULL,target,0ULL)); // UpdateSurface
    OK(CALL(device,35,copy,0ULL,BLACK)); // ColorFill
    OK(CALL(device,34,target,0ULL,copy,0ULL,1ULL)); // StretchRect POINT
    verify_pixels(device,copy,source,RED,BLACK);
    RELEASE(copy);
    // ResetEx retains an explicitly created DEFAULT-pool resource.
    const u32 narrow[6]={1,1,6,6,0,0x3f800000u};
    u32 saved[6]={0};
    OK(CALL(device,47,narrow));
    struct PresentParameters pp=*params;
    OK(CALL(device,132,&pp,0ULL));
    CHECK(pp.width==0 && pp.height==0 && pp.count==0 && pp.format==0);
    OK(CALL(device,48,saved));
    for (u32 i=0;i<6;++i) CHECK(saved[i]==narrow[i]);
    const u32 full[6]={0,0,WINDOW_SIZE,WINDOW_SIZE,0,0x3f800000u};
    OK(CALL(device,47,full));
    OK(CALL(device,3,0ULL));
    verify_pixels(device,target,source,RED,BLACK);
    RELEASE(target);
    RELEASE(source);
}

static void ffp_pass(Object *device, Object *back, Object *staging) {
    static const float identity[16] = {1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1};
    static const struct Material material = {
        .diffuse={1,1,1,1}, .ambient={1,1,1,1}
    };
    static const struct Light light = {
        .type=3, .diffuse={1,1,1,1}, .direction={0,0,-1}, .range=100, .attenuation0=1
    };
    static const struct Ffv quad[6] = {
        {{-1, 1,.5f},{0,0,1},0xffffffffu,{.25f,.25f}},
        {{ 1, 1,.5f},{0,0,1},0xffffffffu,{.25f,.25f}},
        {{-1,-1,.5f},{0,0,1},0xffffffffu,{.25f,.25f}},
        {{ 1, 1,.5f},{0,0,1},0xffffffffu,{.25f,.25f}},
        {{ 1,-1,.5f},{0,0,1},0xffffffffu,{.25f,.25f}},
        {{-1,-1,.5f},{0,0,1},0xffffffffu,{.25f,.25f}},
    };
    Object *red = upload_texture(device,1,1,A8R8G8B8);
    OK(CALL(device,89,0x152ULL)); // XYZ | NORMAL | DIFFUSE | TEX1
    OK(CALL(device,44,256ULL,identity)); // WORLD
    OK(CALL(device,44,2ULL,identity)); // VIEW
    OK(CALL(device,44,3ULL,identity)); // PROJECTION
    OK(CALL(device,49,&material));
    OK(CALL(device,51,0ULL,&light));
    OK(CALL(device,53,0ULL,1ULL));
    OK(CALL(device,57,137ULL,1ULL)); // LIGHTING
    OK(CALL(device,57,139ULL,0ULL)); // AMBIENT
    OK(CALL(device,57,22ULL,1ULL)); // CULLMODE none
    OK(CALL(device,65,0ULL,red));
    OK(CALL(device,67,0ULL,1ULL,4ULL)); // COLOROP MODULATE
    OK(CALL(device,67,0ULL,2ULL,2ULL)); // COLORARG1 TEXTURE
    OK(CALL(device,67,0ULL,3ULL,0ULL)); // COLORARG2 DIFFUSE
    OK(CALL(device,67,0ULL,4ULL,4ULL)); // ALPHAOP MODULATE
    OK(CALL(device,67,0ULL,5ULL,2ULL)); // ALPHAARG1 TEXTURE
    OK(CALL(device,67,0ULL,6ULL,0ULL)); // ALPHAARG2 DIFFUSE
    OK(CALL(device,67,1ULL,1ULL,1ULL)); // disable stage 1
    OK(CALL(device,69,0ULL,1ULL,3ULL)); // CLAMP U/V
    OK(CALL(device,69,0ULL,2ULL,3ULL));
    OK(CALL(device,69,0ULL,5ULL,1ULL)); // POINT MAG/MIN
    OK(CALL(device,69,0ULL,6ULL,1ULL));

    Object *block=0;
    OK(CALL(device,59,1ULL,&block)); // D3DSBT_ALL
    OK(CALL(block,4,0ULL)); // Capture
    clear(device,BLACK);
    OK(CALL(device,41,0ULL));
    OK(CALL(device,83,4ULL,2ULL,quad,(u64)sizeof(quad[0]))); // triangle list
    OK(CALL(device,42,0ULL));
    verify_pixels(device,back,staging,RED,RED);

    OK(CALL(device,57,137ULL,0ULL));
    OK(CALL(device,67,0ULL,1ULL,2ULL)); // SELECTARG1
    OK(CALL(block,5,0ULL)); // Apply
    u32 lighting=0, colorop=0;
    OK(CALL(device,58,137ULL,&lighting));
    OK(CALL(device,66,0ULL,1ULL,&colorop));
    CHECK(lighting==1 && colorop==4);
    clear(device,BLACK);
    OK(CALL(device,41,0ULL));
    OK(CALL(device,83,4ULL,2ULL,quad,(u64)sizeof(quad[0])));
    OK(CALL(device,42,0ULL));
    verify_pixels(device,back,staging,RED,RED);
    OK(CALL(device,121,0ULL,0ULL,0ULL,0ULL,0ULL)); // PresentEx
    RELEASE(block);
    OK(CALL(device,65,0ULL,0ULL));
    RELEASE(red);
}

static Object *buffer(Object *device,u32 slot,const void *initial,u32 bytes,u32 format) {
    Object *result=0;
    OK(CALL(device,slot,bytes,0ULL,format,DEFAULT_POOL,&result,0ULL));
    CHECK(result);
    void *mapped=0, *second=0;
    OK(CALL(result,11,0ULL,bytes,&mapped,0ULL));
    CHECK(mapped);
    INVALID(CALL(result,11,0ULL,bytes,&second,0ULL));
    for (u32 i=0;i<bytes;++i) ((u8*)mapped)[i]=((const u8*)initial)[i];
    OK(CALL(result,12,0ULL));
    return result;
}

static void shader_pass(Object *device,Object *back,Object *staging) {
    static const float positions[4][4] = {
        {-1,1,.5f,1}, {0,1,.5f,1}, {-1,-1,.5f,1}, {0,-1,.5f,1}
    };
    static const float offsets[2][4] = {{0,0,0,0},{1,0,0,0}};
    static const u16 indices[6] = {0,1,2,1,3,2};
    static const struct VertexElement declaration[] = {
        {0,0,3,0,0,0}, // FLOAT4 POSITION0
        {1,0,3,0,5,0}, // FLOAT4 TEXCOORD0 per-instance offset
        {0xff,0,17,0,0,0}
    };
    static const float vc[4][4] = {
        {0,0,0,0}, {1,1,1,1}, {.25f,.25f,0,1}, {1,0,0,0}
    };
    static const float pc[4] = {.5f,0,0,0};
    static const u32 invalid_shader[] = {0xffff0300,0x0200abcd,0,0,0x0000ffff};
    Object *invalid=0;
    INVALID(CALL(device,106,invalid_shader,&invalid));
    CHECK(!invalid);
    INVALID(CALL(device,23,4ULL,4ULL,1ULL,1ULL,A8R8G8B8,SYSTEMMEM_POOL,&invalid,0ULL));
    CHECK(!invalid);

    Object *vs=0,*ps=0,*layout=0;
    OK(CALL(device,91,vertex_shader,&vs));
    OK(CALL(device,106,pixel_shader,&ps));
    OK(CALL(device,86,declaration,&layout));
    OK(CALL(device,87,layout));
    OK(CALL(device,92,vs));
    OK(CALL(device,107,ps));
    OK(CALL(device,94,0ULL,vc,4ULL));
    OK(CALL(device,109,0ULL,pc,1ULL));
    float verifier[4];
    OK(CALL(device,95,1ULL,verifier,1ULL));
    CHECK(verifier[0]==1.f && verifier[3]==1.f);
    OK(CALL(device,110,0ULL,verifier,1ULL));
    CHECK(verifier[0]==.5f && verifier[3]==0.f);
    static const int integers[4]={-7,42,0,19};
    static const u32 booleans[2]={1,0};
    int iv[4]={0};
    u32 bv[2]={0,1};
    OK(CALL(device,96,7ULL,integers,1ULL)); // SetVertexShaderConstantI
    OK(CALL(device,97,7ULL,iv,1ULL));
    CHECK(iv[0]==-7 && iv[1]==42 && iv[2]==0 && iv[3]==19);
    OK(CALL(device,98,7ULL,booleans,2ULL)); // SetVertexShaderConstantB
    OK(CALL(device,99,7ULL,bv,2ULL));
    CHECK(bv[0]==1 && bv[1]==0);
    iv[0]=iv[1]=iv[2]=iv[3]=0;
    bv[0]=0; bv[1]=1;
    OK(CALL(device,111,7ULL,integers,1ULL)); // SetPixelShaderConstantI
    OK(CALL(device,112,7ULL,iv,1ULL));
    CHECK(iv[0]==-7 && iv[1]==42 && iv[2]==0 && iv[3]==19);
    OK(CALL(device,113,7ULL,booleans,2ULL)); // SetPixelShaderConstantB
    OK(CALL(device,114,7ULL,bv,2ULL));
    CHECK(bv[0]==1 && bv[1]==0);

    Object *vertices=buffer(device,26,positions,sizeof(positions),0);
    Object *instances=buffer(device,26,offsets,sizeof(offsets),0);
    Object *index=buffer(device,27,indices,sizeof(indices),101); // INDEX16
    OK(CALL(device,100,0ULL,vertices,0ULL,16ULL));
    OK(CALL(device,100,1ULL,instances,0ULL,16ULL));
    OK(CALL(device,102,0ULL,0x40000002ULL)); // INDEXEDDATA|2
    OK(CALL(device,102,1ULL,0x80000001ULL)); // INSTANCEDATA|1
    OK(CALL(device,104,index));

    Object *dxt = upload_texture(device,4,2,DXT1);
    OK(CALL(device,65,256ULL,dxt));
    Object *vertex_texture=0;
    OK(CALL(device,64,256ULL,&vertex_texture));
    CHECK(vertex_texture==dxt);
    RELEASE(vertex_texture);
    OK(CALL(device,69,256ULL,5ULL,1ULL));
    u32 vertex_filter=0;
    OK(CALL(device,68,256ULL,5ULL,&vertex_filter));
    CHECK(vertex_filter==1);
    OK(CALL(device,65,256ULL,0ULL));
    OK(CALL(device,65,0ULL,dxt));
    OK(CALL(device,69,0ULL,7ULL,1ULL)); // POINT MIP
    Object *mrt=render_target(device);
    OK(CALL(device,37,1ULL,mrt));

    OK(CALL(device,57,7ULL,1ULL)); // ZENABLE
    OK(CALL(device,57,14ULL,1ULL)); // ZWRITEENABLE
    OK(CALL(device,57,23ULL,4ULL)); // ZFUNC LESSEQUAL
    OK(CALL(device,57,52ULL,1ULL)); // STENCILENABLE
    OK(CALL(device,57,53ULL,1ULL)); // STENCILFAIL KEEP
    OK(CALL(device,57,54ULL,1ULL)); // STENCILZFAIL KEEP
    OK(CALL(device,57,55ULL,3ULL)); // STENCILPASS REPLACE
    OK(CALL(device,57,56ULL,8ULL)); // STENCILFUNC ALWAYS
    OK(CALL(device,57,57ULL,7ULL)); // STENCILREF
    OK(CALL(device,57,58ULL,255ULL));
    OK(CALL(device,57,59ULL,255ULL));
    clear(device,BLACK);

    Object *query=0;
    OK(CALL(device,118,9ULL,&query)); // OCCLUSION
    OK(CALL(query,6,2ULL)); // BEGIN
    OK(CALL(device,41,0ULL));
    OK(CALL(device,82,4ULL,0ULL,0ULL,4ULL,0ULL,2ULL));
    OK(CALL(device,42,0ULL));
    OK(CALL(query,6,1ULL)); // END
    u32 samples=0;
    OK(CALL(query,7,&samples,4ULL,1ULL));
    CHECK(samples==32);

    verify_pixels(device,back,staging,BLACK,MAGENTA);
    verify_pixels(device,mrt,staging,BLACK,GRADIENT);
    OK(CALL(device,121,0ULL,0ULL,0ULL,0ULL,0ULL));
    OK(CALL(device,37,1ULL,0ULL));
    OK(CALL(device,65,0ULL,0ULL));
    OK(CALL(device,102,0ULL,1ULL));
    OK(CALL(device,102,1ULL,1ULL));
    OK(CALL(device,100,0ULL,0ULL,0ULL,0ULL));
    OK(CALL(device,100,1ULL,0ULL,0ULL,0ULL));
    OK(CALL(device,104,0ULL));
    OK(CALL(device,92,0ULL));
    OK(CALL(device,107,0ULL));
    OK(CALL(device,87,0ULL));
    RELEASE(query);
    RELEASE(mrt);
    RELEASE(dxt);
    RELEASE(index);
    RELEASE(instances);
    RELEASE(vertices);
    RELEASE(layout);
    RELEASE(vs);
    RELEASE(ps);
}

static void device_manager(Object *device) {
    Object *manager=0;
    u32 token=0;
    OK(DXVA2CreateDirect3DDeviceManager9(&token,&manager));
    CHECK(manager && token);
    CHECK(HR(CALL(manager,3,device,token^1u))!=0);
    OK(CALL(manager,3,device,token));
    u64 handle=0;
    OK(CALL(manager,4,&handle));
    CHECK(handle);
    OK(CALL(manager,6,handle));
    Object *locked=0;
    OK(CALL(manager,7,handle,&locked,1ULL));
    CHECK(locked==device);
    u64 second=0;
    Object *blocked=0;
    OK(CALL(manager,4,&second));
    CHECK(HR(CALL(manager,7,second,&blocked,0ULL))==0x80041002u && blocked==0);
    OK(CALL(locked,57,24ULL,37ULL)); // alpha reference
    OK(CALL(manager,8,handle,1ULL)); // save admitted state
    RELEASE(locked);
    OK(CALL(device,57,24ULL,0ULL));
    OK(CALL(manager,7,handle,&locked,0ULL));
    u32 value=0;
    OK(CALL(locked,58,24ULL,&value));
    CHECK(value==37);
    OK(CALL(manager,8,handle,0ULL));
    RELEASE(locked);
    OK(CALL(manager,3,device,token)); // invalidate the old generation
    CHECK(HR(CALL(manager,6,handle))==0x80041001u);
    CHECK(HR(CALL(manager,6,second))==0x80041001u);
    OK(CALL(manager,5,second));
    OK(CALL(manager,5,handle));
    CHECK(HR(CALL(manager,6,handle))!=0);
    CHECK(HR(CALL(manager,7,handle,&locked,0ULL))!=0);
    RELEASE(manager);
}

void entry(void) {
    static const struct WindowClass wc = {.size=80,.proc=window_proc,.class_name=name};
    CHECK(RegisterClassExW(&wc));
    u64 window=CreateWindowExW(0,name,name,0xcf0000,0,0,WINDOW_SIZE,WINDOW_SIZE,0,0,0,0);
    CHECK(window);
    struct PresentParameters params={
        .width=WINDOW_SIZE,.height=WINDOW_SIZE,.format=A8R8G8B8,.count=1,
        .swap_effect=1,.hwnd=window,.windowed=1,.enable_depth=1,.depth_format=D24S8
    };
    create9_reset(&params);

    Object *adapter=0,*device=0,*back=0;
    OK(Direct3DCreate9Ex(32,&adapter));
    CHECK(adapter && CALL(adapter,4,0ULL)==1);
    u32 caps[76];
    OK(CALL(adapter,14,0ULL,1ULL,caps));
    CHECK(caps[49]==0xfffe0300u && caps[51]==0xffff0300u && caps[60]==4 && caps[47]==8);
    CHECK(CALL(adapter,6,0ULL,X8R8G8B8)>0);
    struct DisplayMode mode;
    OK(CALL(adapter,7,0ULL,X8R8G8B8,0ULL,&mode));
    CHECK(mode.width==640 && mode.height==480 && mode.format==X8R8G8B8);
    OK(CALL(adapter,12,0ULL,1ULL,X8R8G8B8,A8R8G8B8,D24S8));
    struct ModeFilter filter={12,X8R8G8B8,0};
    CHECK(CALL(adapter,17,0ULL,&filter)>0);
    struct DisplayModeEx mode_ex={.size=24};
    OK(CALL(adapter,18,0ULL,&filter,0ULL,&mode_ex));
    CHECK(mode_ex.width==640 && mode_ex.height==480);
    OK(CALL(adapter,20,0ULL,1ULL,window,0x40ULL,&params,0ULL,&device));
    CHECK(device);
    resource_transfers_and_reset_ex(device,&params);
    selective_stateblocks(device);
    queries(device);
    OK(CALL(device,18,0ULL,0ULL,0ULL,&back));
    CHECK(back);
    Object *staging=readback_surface(device);
    static const struct Viewport viewport={0,0,WINDOW_SIZE,WINDOW_SIZE,0,1};
    OK(CALL(device,47,&viewport));
    CHECK(D3DPERF_GetStatus()==0);
    D3DPERF_SetOptions(1);
    D3DPERF_SetOptions(0);
    CHECK(D3DPERF_BeginEvent(0xff00ff00u,name)>=0);
    D3DPERF_SetMarker(0xff3366ffu,name);
    ffp_pass(device,back,staging);
    shader_pass(device,back,staging);
    device_manager(device);
    CHECK(D3DPERF_EndEvent()>=0);
    CHECK(D3DPERF_EndEvent()<0);
    RELEASE(staging);
    RELEASE(back);
    RELEASE(device);
    RELEASE(adapter);
    CHECK(DestroyWindow(window));
    ExitProcess(0);
}

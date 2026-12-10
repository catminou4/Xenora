// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest. Public D3D11 and DXGI ABI declarations.
// Compute and presented image expectations are derived from the original
// fixture's arithmetic and texture coordinates, independently of the runtime.
#include "shaders.h"

int _fltused = 0;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef unsigned long long u64;
typedef long long i64;
typedef u64 (*Method)(u64, ...);
typedef struct { Method *vtable; } Obj;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) CALL(obj, 2, 0ULL)
#define CHECK(cond) do { if (!(cond)) ExitProcess(__LINE__); } while (0)
#define HR(call) ((u32)(call))
#define OK(call) CHECK(HR(call) == 0)
#define IMPORT __declspec(dllimport)
#define E_INVALIDARG 0x80070057u
#define E_POINTER 0x80004003u

struct Guid { u32 a; u16 b,c; u8 d[8]; };
static const struct Guid iid_unknown = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const struct Guid iid_texture2d = {0x6f15aaf2,0xd208,0x4e89,{0x9a,0xb4,0x48,0x95,0x35,0xd3,0x4f,0x9c}};
static const struct Guid iid_dxgi_device = {0x54ec77fa,0x1377,0x44e6,{0x8c,0x32,0x88,0xfd,0x5f,0x44,0xc8,0x4c}};
static const struct Guid iid_adapter = {0x2411e7e1,0x12ac,0x4ccf,{0xbd,0x14,0x97,0x98,0xe8,0x53,0x4d,0xc0}};
static const struct Guid iid_factory = {0x7b7166ec,0x21c7,0x44ae,{0xb2,0x1a,0xc9,0xae,0x32,0x1a,0xe3,0x69}};
static const struct Guid private_key = {0xadcfe123,0x1870,0x4e80,{1,2,3,4,5,6,7,8}};

struct WindowClass {
    u32 size,style;
    i64 (*proc)(u64,u32,u64,i64);
    int class_extra,window_extra;
    u64 instance,icon,cursor,background;
    const u16 *menu_name,*class_name;
    u64 small_icon;
};
struct ModeDesc { u32 width,height,refresh_numerator,refresh_denominator,format,scanline,scaling; };
struct SwapDesc {
    struct ModeDesc mode;
    u32 samples,quality,usage,count;
    u64 hwnd;
    u32 windowed,effect,flags;
};
struct BufferDesc { u32 size,usage,bind,cpu,misc,stride; };
struct TextureDesc {
    u32 width,height,mips,array,format,samples,quality,usage,bind,cpu,misc;
};
struct Subresource { const void *data; u32 pitch,slice_pitch; };
struct Mapped { void *data; u32 row_pitch,depth_pitch; };
struct InputElement { const char *name; u32 index,format,slot,offset,classification,step; };
struct Rasterizer { u32 fill,cull,ccw; int depth_bias; float bias_clamp,slope_bias; u32 depth_clip,scissor,multisample,antialiased; };
struct DepthFace { u32 fail,depth_fail,pass,func; };
struct DepthStencil { u32 enabled,write,compare,stencil; u8 read_mask,write_mask; struct DepthFace front,back; };
struct Sampler { u32 filter,u,v,w; float mip_bias; u32 anisotropy,compare; float border[4],min_lod,max_lod; };
struct BlendTarget { u32 enabled,src,dst,op,src_alpha,dst_alpha,op_alpha; u8 mask; };
struct Blend { u32 coverage,independent; struct BlendTarget target[8]; };
struct Viewport { float x,y,w,h,min,max; };
struct Rect { int left,top,right,bottom; };
struct Box { u32 left,top,front,right,bottom,back; };
_Static_assert(sizeof(struct WindowClass)==80 && sizeof(struct SwapDesc)==72, "Win64 layouts");
_Static_assert(sizeof(struct BufferDesc)==24 && sizeof(struct TextureDesc)==44, "resource layouts");
_Static_assert(sizeof(struct Subresource)==16 && sizeof(struct Mapped)==16 && sizeof(struct InputElement)==32, "transfer layouts");
_Static_assert(sizeof(struct Rasterizer)==40 && sizeof(struct DepthStencil)==52 && sizeof(struct Sampler)==52 && sizeof(struct Blend)==264, "state layouts");

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u16 RegisterClassExW(const struct WindowClass*);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT i64 DefWindowProcW(u64,u32,u64,i64);
IMPORT u32 DestroyWindow(u64);
IMPORT u32 D3D11CreateDevice(void*,u32,void*,u32,const u32*,u32,u32,Obj**,u32*,Obj**);
IMPORT u32 D3D11CreateDeviceAndSwapChain(void*,u32,void*,u32,const u32*,u32,u32,const struct SwapDesc*,Obj**,Obj**,u32*,Obj**);

static i64 window_proc(u64 hwnd,u32 id,u64 wp,i64 lp) { return DefWindowProcW(hwnd,id,wp,lp); }
static const u16 class_name[] = {'X','e','n','o','r','a','D','3','D','1','1',0};

static Obj *buffer(Obj *dev,struct BufferDesc desc,const void *data) {
    struct Subresource init = {data,0,0};
    Obj *object = 0;
    OK(CALL(dev,3,&desc,data?&init:0,&object));
    CHECK(object);
    return object;
}
static Obj *texture(Obj *dev,struct TextureDesc desc,const void *data) {
    struct Subresource init = {data,desc.width*4,0};
    Obj *object = 0;
    OK(CALL(dev,5,&desc,data?&init:0,&object));
    CHECK(object);
    return object;
}
static Obj *view(Obj *dev,u32 slot,Obj *resource) {
    Obj *result = 0;
    OK(CALL(dev,slot,resource,0ULL,&result));
    CHECK(result);
    return result;
}
static Obj *shader(Obj *dev,u32 slot,const unsigned char *code,u64 size) {
    Obj *result = 0;
    OK(CALL(dev,slot,code,size,0ULL,&result));
    CHECK(result);
    return result;
}
static void clear_depth(Obj *ctx,Obj *dsv,float depth) {
    typedef void (*ClearDepth)(Obj *, Obj *,u32,float,u8);
    ((ClearDepth)(void *)ctx->vtable[53])(ctx,dsv,1,depth,0);
}
static void compute(Obj *dev,Obj *ctx) {
    static const u32 initial[8] = {999,2,5,3,9,1,7,4};
    static const u32 expected[8] = {50,51,52,52,64,58,62,61};
    Obj *cb = buffer(dev,(struct BufferDesc){16,2,4,0x10000,0,0},0);
    Obj *input = buffer(dev,(struct BufferDesc){32,0,8,0,0x40,4},initial);
    Obj *output = buffer(dev,(struct BufferDesc){32,0,136,0,0x40,4},0);
    Obj *staging = buffer(dev,(struct BufferDesc){32,3,0,0x30000,0,0},0);
    Obj *srv = view(dev,7,input), *uav = view(dev,8,output), *conflict=view(dev,7,output);
    Obj *cs = shader(dev,18,compute_dxbc,sizeof(compute_dxbc));
    struct Mapped map,second;
    CHECK(HR(CALL(ctx,14,input,0ULL,1ULL,0ULL,&map))==E_INVALIDARG);
    OK(CALL(ctx,14,cb,0ULL,4ULL,0ULL,&map));
    CHECK(map.data && map.row_pitch==16);
    CHECK(HR(CALL(ctx,14,cb,0ULL,4ULL,0ULL,&second))==E_INVALIDARG);
    ((u32 *)map.data)[0]=4;
    CALL(ctx,15,cb,0ULL);
    u32 corrected=3;
    struct Box first_word={0,0,0,4,1,1};
    CALL(ctx,48,input,0ULL,&first_word,&corrected,0ULL,0ULL);
    CALL(ctx,69,cs,0ULL,0ULL);
    CALL(ctx,71,0ULL,1ULL,&cb);
    CALL(ctx,67,0ULL,1ULL,&srv);
    u32 ignored_initial_count=0;
    CALL(ctx,68,0ULL,1ULL,&uav,&ignored_initial_count);
    CALL(ctx,67,0ULL,1ULL,&conflict);
    Obj *unbound=srv;
    CALL(ctx,105,0ULL,1ULL,&unbound);
    CHECK(!unbound);
    CALL(ctx,67,0ULL,1ULL,&srv);
    CALL(ctx,41,2ULL,1ULL,1ULL);
    Obj *null_view=0;
    CALL(ctx,68,0ULL,1ULL,&null_view,0ULL);
    CALL(ctx,47,staging,output);
    OK(CALL(ctx,14,staging,0ULL,1ULL,0ULL,&map));
    CHECK(map.data && map.row_pitch==32);
    for (u32 i=0;i<8;++i) CHECK(((u32 *)map.data)[i]==expected[i]);
    CALL(ctx,15,staging,0ULL);
    OK(CALL(ctx,14,staging,0ULL,2ULL,0ULL,&map));
    for (u32 i=0;i<8;++i) ((u32 *)map.data)[i]=0;
    CALL(ctx,15,staging,0ULL);
    struct Box pair={4,0,0,12,1,1};
    CALL(ctx,46,staging,0ULL,0ULL,0ULL,0ULL,output,0ULL,&pair);
    OK(CALL(ctx,14,staging,0ULL,1ULL,0ULL,&map));
    CHECK(((u32 *)map.data)[0]==expected[1] && ((u32 *)map.data)[1]==expected[2]);
    for (u32 i=2;i<8;++i) CHECK(((u32 *)map.data)[i]==0);
    CALL(ctx,15,staging,0ULL);
    CALL(ctx,110,0ULL);
    CHECK(RELEASE(cs)==0);
    CHECK(RELEASE(srv)==0 && RELEASE(uav)==0 && RELEASE(conflict)==0);
    CHECK(RELEASE(cb)==0 && RELEASE(input)==0 && RELEASE(output)==0 && RELEASE(staging)==0);
}

static void raster(Obj *dev,Obj *ctx,Obj *chain) {
    static const float positions[3][4] = {{-1,1,.5f,1},{-1,-3,.5f,1},{3,1,.5f,1}};
    static const float far_positions[3][4] = {{-1,1,.75f,1},{-1,-3,.75f,1},{3,1,.75f,1}};
    static const u16 indices16[3] = {0,1,2};
    static const u32 indices32[3] = {0,1,2};
    static const float transform[8] = {.5f,-.5f,0,0,.5f,.5f,0,0};
    static const u8 pixels[16] = {255,0,0,255,0,255,0,255,0,0,255,255,255,255,255,255};
    static const u8 red[16] = {255,0,0,255,255,0,0,255,255,0,0,255,255,0,0,255};
    static const float clear[4] = {17.f/255.f,33.f/255.f,65.f/255.f,1.f};
    static const struct Rasterizer rasterizer = {.fill=3,.cull=1,.depth_clip=1,.scissor=1};
    static const struct DepthStencil depth_state = {.enabled=1,.write=1,.compare=2};
    static const struct Blend blending = {.target={{.enabled=1,.src=5,.dst=6,.op=1,.src_alpha=2,.dst_alpha=1,.op_alpha=1,.mask=15}}};
    static const struct Sampler sampling = {.filter=0,.u=3,.v=3,.w=3,.anisotropy=1,.compare=8,.max_lod=1000.f};
    static const struct Viewport viewport = {0,0,8,8,0,1};
    static const struct Rect rect = {0,0,8,8};
    static const struct InputElement good = {"position",0,2,0,0,0,0};
    static const struct InputElement bad = {"NORMAL",0,2,0,0,0,0};
    Obj *back=0,*reject=0,*layout=0,*rs=0,*ds=0,*blend=0,*sampler=0;
    OK(CALL(chain,9,0ULL,&iid_texture2d,&back));
    CHECK(back);
    struct TextureDesc actual;
    CALL(back,10,&actual);
    CHECK(actual.width==8 && actual.height==8 && actual.format==28 && actual.bind==32);
    Obj *rtv=view(dev,9,back);
    Obj *depth=texture(dev,(struct TextureDesc){8,8,1,1,40,1,0,0,64,0,0},0);
    Obj *dsv=view(dev,10,depth);
    Obj *sample=texture(dev,(struct TextureDesc){2,2,1,1,28,1,0,1,8,0,0},pixels);
    Obj *sample_red=texture(dev,(struct TextureDesc){2,2,1,1,28,1,0,1,8,0,0},red);
    Obj *srv=view(dev,7,sample),*srv_red=view(dev,7,sample_red);
    Obj *vb=buffer(dev,(struct BufferDesc){48,1,1,0,0,0},positions);
    Obj *far=buffer(dev,(struct BufferDesc){48,1,1,0,0,0},far_positions);
    Obj *ib16=buffer(dev,(struct BufferDesc){6,1,2,0,0,0},indices16);
    Obj *ib32=buffer(dev,(struct BufferDesc){12,1,2,0,0,0},indices32);
    Obj *cb=buffer(dev,(struct BufferDesc){32,2,4,0x10000,0,0},0);
    Obj *vs=shader(dev,12,vertex_dxbc,sizeof(vertex_dxbc));
    Obj *ps=shader(dev,15,pixel_dxbc,sizeof(pixel_dxbc));
    CHECK(HR(CALL(dev,11,&bad,1ULL,vertex_dxbc,(u64)sizeof(vertex_dxbc),&reject))==E_INVALIDARG && !reject);
    CHECK(HR(CALL(dev,11,&good,1ULL,pixels,(u64)sizeof(pixels),&reject))==E_INVALIDARG && !reject);
    static u8 damaged[sizeof(pixel_dxbc)];
    for (u32 i=0;i<sizeof(pixel_dxbc);++i) damaged[i]=pixel_dxbc[i];
    damaged[4]^=1;
    CHECK(HR(CALL(dev,15,damaged,(u64)sizeof(damaged),0ULL,&reject))==E_INVALIDARG && !reject);
    OK(CALL(dev,11,&good,1ULL,vertex_dxbc,(u64)sizeof(vertex_dxbc),&layout));
    OK(CALL(dev,22,&rasterizer,&rs));
    OK(CALL(dev,21,&depth_state,&ds));
    OK(CALL(dev,20,&blending,&blend));
    OK(CALL(dev,23,&sampling,&sampler));
    struct Mapped map;
    OK(CALL(ctx,14,cb,0ULL,4ULL,0ULL,&map));
    for (u32 i=0;i<8;++i) ((float *)map.data)[i]=transform[i];
    CALL(ctx,15,cb,0ULL);

    CALL(ctx,50,rtv,clear);
    clear_depth(ctx,dsv,1);
    CALL(ctx,17,layout);
    u32 stride=16,offset=0;
    CALL(ctx,18,0ULL,1ULL,&vb,&stride,&offset);
    CALL(ctx,19,ib16,57ULL,0ULL);
    CALL(ctx,24,4ULL);
    CALL(ctx,11,vs,0ULL,0ULL);
    CALL(ctx,7,0ULL,1ULL,&cb);
    CALL(ctx,9,ps,0ULL,0ULL);
    CALL(ctx,8,0ULL,1ULL,&srv);
    CALL(ctx,10,0ULL,1ULL,&sampler);
    CALL(ctx,33,1ULL,&rtv,dsv);
    CALL(ctx,35,blend,0ULL,0xffffffffULL);
    CALL(ctx,36,ds,0ULL);
    CALL(ctx,43,rs);
    CALL(ctx,44,1ULL,&viewport);
    CALL(ctx,45,1ULL,&rect);
    CALL(ctx,12,3ULL,0ULL,0ULL);
    // The same geometry and a different texture at a greater depth must not
    // replace any of the already visible pixels.
    CALL(ctx,18,0ULL,1ULL,&far,&stride,&offset);
    CALL(ctx,19,ib32,42ULL,0ULL);
    CALL(ctx,8,0ULL,1ULL,&srv_red);
    CALL(ctx,12,3ULL,0ULL,0ULL);
    CALL(ctx,111,0ULL);
    OK(CALL(chain,8,0ULL,0ULL));
    Obj *unbound=rtv,*identity=0;
    CALL(ctx,89,1ULL,&unbound,0ULL);
    CHECK(!unbound);
    OK(CALL(chain,9,0ULL,&iid_unknown,&identity));
    CHECK(identity==back);
    RELEASE(identity);
    // The same logical texture now refers to the second physical buffer.
    CALL(ctx,50,rtv,clear);
    clear_depth(ctx,dsv,1);
    CALL(ctx,33,1ULL,&rtv,dsv);
    CALL(ctx,13,3ULL,0ULL);
    OK(CALL(chain,8,0ULL,1ULL)); // DXGI_PRESENT_TEST
    CALL(ctx,89,1ULL,&unbound,0ULL);
    CHECK(unbound==rtv);
    RELEASE(unbound);
    OK(CALL(chain,8,0ULL,0ULL));
    CALL(ctx,110,0ULL);
    CHECK(RELEASE(layout)==0 && RELEASE(vs)==0 && RELEASE(ps)==0);
    CHECK(RELEASE(rs)==0 && RELEASE(ds)==0 && RELEASE(blend)==0 && RELEASE(sampler)==0);
    CHECK(RELEASE(vb)==0 && RELEASE(far)==0 && RELEASE(ib16)==0 && RELEASE(ib32)==0 && RELEASE(cb)==0);
    CHECK(RELEASE(srv)==0 && RELEASE(srv_red)==0 && RELEASE(sample)==0 && RELEASE(sample_red)==0);
    CHECK(RELEASE(dsv)==0 && RELEASE(depth)==0 && RELEASE(rtv)==0 && RELEASE(back)==0);
}

void entry(void) {
    static const struct WindowClass wc={.size=80,.proc=window_proc,.class_name=class_name};
    CHECK(RegisterClassExW(&wc));
    u64 hwnd=CreateWindowExW(0,class_name,class_name,0,0,0,8,8,0,0,0,0);
    CHECK(hwnd);
    struct SwapDesc desc={.mode={8,8,0,1,28,0,0},.samples=1,.usage=32,.count=2,.hwnd=hwnd,.windowed=1,.effect=4};
    Obj *dev=0,*ctx=0,*chain=0,*dxgi=0,*identity=0,*same=0;
    u32 feature=0,levels[]={0xb100,0xb000};
    CHECK(D3D11CreateDevice(0,1,0,0,0,0,6,&dev,&feature,&ctx)==E_INVALIDARG && !dev && !ctx);
    CHECK(D3D11CreateDevice(0,1,0,0,0,0,7,0,0,0)==E_INVALIDARG);
    CHECK(D3D11CreateDevice(0,0,0,0,0,0,7,&dev,&feature,&ctx)==E_INVALIDARG && !dev && !ctx);
    CHECK(D3D11CreateDevice(0,4,0,0,0,0,7,&dev,&feature,&ctx)==E_INVALIDARG && !dev && !ctx);
    OK(D3D11CreateDevice(0,1,0,0,levels,2,7,0,&feature,0));
    CHECK(feature==0xb000);
    OK(D3D11CreateDeviceAndSwapChain(0,1,0,0,levels,2,7,&desc,&chain,&dev,&feature,&ctx));
    CHECK(chain && dev && ctx && feature==0xb000 && CALL(dev,37,0ULL)==0xb000);
    OK(CALL(dev,0,&iid_dxgi_device,&dxgi));
    CHECK(dxgi && dxgi!=dev);
    OK(CALL(dxgi,0,&iid_unknown,&identity));
    CHECK(identity==dev);
    RELEASE(identity);
    Obj *adapter=0,*parent=0,*factory=0,*chain_factory=0;
    OK(CALL(dxgi,7,&adapter));
    OK(CALL(dxgi,6,&iid_adapter,&parent));
    CHECK(adapter==parent);
    OK(CALL(adapter,6,&iid_factory,&factory));
    OK(CALL(chain,6,&iid_factory,&chain_factory));
    CHECK(factory==chain_factory);
    OK(CALL(chain,7,&iid_unknown,&identity));
    CHECK(identity==dev);
    RELEASE(identity);
    RELEASE(chain_factory);
    RELEASE(factory);
    RELEASE(parent);
    RELEASE(adapter);
    RELEASE(dxgi);
    CALL(dev,40,&same);
    CHECK(same==ctx);
    RELEASE(same);
    u32 data=0xc0ffee,length=4,returned=0;
    OK(CALL(dev,35,&private_key,4ULL,&data));
    OK(CALL(dev,34,&private_key,&length,&returned));
    CHECK(returned==data && length==4);
    u32 threading[2]={1,1};
    OK(CALL(dev,33,0ULL,threading,8ULL));
    CHECK(threading[0]==0 && threading[1]==0);
    u32 options[14];
    OK(CALL(dev,33,5ULL,options,56ULL));
    for (u32 i=0;i<14;++i) CHECK(options[i]==0);
    compute(dev,ctx);
    raster(dev,ctx,chain);
    // The device keeps immediate-context state while its direct reference lives.
    Obj *retained=buffer(dev,(struct BufferDesc){16,0,1,0,0,0},0);
    u32 stride=16,offset=0,topology=0;
    CALL(ctx,18,0ULL,1ULL,&retained,&stride,&offset);
    CHECK(RELEASE(retained)==1);
    CALL(ctx,24,4ULL);
    OK(CALL(ctx,5,&private_key,4ULL,&data));
    CHECK(RELEASE(ctx)==0);
    CALL(dev,40,&same);
    CHECK(same==ctx);
    CALL(same,83,&topology);
    CHECK(topology==4);
    length=4; returned=0;
    OK(CALL(same,4,&private_key,&length,&returned));
    CHECK(returned==data);
    Obj *fetched=0;
    u32 fetched_stride=0,fetched_offset=1;
    CALL(same,79,0ULL,1ULL,&fetched,&fetched_stride,&fetched_offset);
    CHECK(fetched==retained && fetched_stride==16 && fetched_offset==0);
    CHECK(RELEASE(fetched)==1);
    CALL(same,110,0ULL);
    CHECK(RELEASE(same)==0);
    CHECK(RELEASE(chain)==0);
    CHECK(RELEASE(dev)==0);
    // Releasing a device before its last context must also tear down bound
    // children when that final context is released.
    OK(D3D11CreateDevice(0,1,0,0,0,0,7,&dev,&feature,&ctx));
    retained=buffer(dev,(struct BufferDesc){16,0,1,0,0,0},0);
    CALL(ctx,18,0ULL,1ULL,&retained,&stride,&offset);
    CHECK(RELEASE(retained)==1);
    CHECK(RELEASE(dev)==2);
    CHECK(RELEASE(ctx)==0);
    CHECK(DestroyWindow(hwnd));
    ExitProcess(0);
}

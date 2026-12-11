// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding desktop D3D11 and DXGI multi-pass witness.
// Public Win64 interface slots and structures follow Microsoft Learn.
// The compute words and every attachment byte have analytic expectations.
#include "shaders.h"

int _fltused = 0;
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef long long i64;
typedef u64 (*Method)(u64, ...);
typedef struct { Method *vtable; } Obj;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) CALL(obj, 2, 0ULL)
#define CHECK(cond) do { if (!(cond)) ExitProcess(__LINE__); } while (0)
#define OK(call) CHECK((u32)(call) == 0)
#define IMPORT __declspec(dllimport)
#define SIDE 128u
#ifndef NEGATIVE_CASE
#define NEGATIVE_CASE 0
#endif

struct Guid { u32 a; u16 b,c; u8 d[8]; };
static const struct Guid factory2 = {0x50c83a1c,0xe072,0x4c48,{0x87,0xb0,0x36,0x30,0xfa,0x36,0xa6,0xd0}};
static const struct Guid context1 = {0xbb2c6faa,0xb5fb,0x4082,{0x8e,0x6b,0x38,0x8b,0x8c,0xfa,0x90,0xe1}};
static const struct Guid texture2d = {0x6f15aaf2,0xd208,0x4e89,{0x9a,0xb4,0x48,0x95,0x35,0xd3,0x4f,0x9c}};
struct WindowClass {
    u32 size,style; i64 (*proc)(u64,u32,u64,i64);
    int class_extra,window_extra; u64 instance,icon,cursor,background;
    const u16 *menu_name,*class_name; u64 small_icon;
};
struct ModeDesc { u32 width,height,num,den,format,scanline,scaling; };
struct SwapDesc { u32 width,height,format,stereo,samples,quality,usage,count,scaling,effect,alpha,flags; };
struct PresentParameters { u32 dirty_count; u64 dirty_rects,scroll_rect,scroll_offset; };
struct FrameStatistics { u32 present,refresh,sync_refresh; i64 qpc,gpu; };
struct BufferDesc { u32 size,usage,bind,cpu,misc,stride; };
struct TextureDesc { u32 width,height,mips,array,format,samples,quality,usage,bind,cpu,misc; };
struct Subresource { const void *data; u32 pitch,slice_pitch; };
struct Mapped { void *data; u32 row_pitch,depth_pitch; };
struct InputElement { const char *name; u32 index,format,slot,offset,classification,step; };
struct DepthFace { u32 fail,depth_fail,pass,func; };
struct DepthStencil { u32 enabled,write,compare,stencil; u8 read_mask,write_mask; struct DepthFace front,back; };
struct Rasterizer { u32 fill,cull,ccw; int depth_bias; float bias_clamp,slope_bias; u32 depth_clip,scissor,multisample,antialiased; };
struct Sampler { u32 filter,u,v,w; float mip_bias; u32 anisotropy,compare; float border[4],min_lod,max_lod; };
struct BlendTarget { u32 enabled,src,dst,op,src_alpha,dst_alpha,op_alpha; u8 mask; };
struct Blend { u32 coverage,independent; struct BlendTarget target[8]; };
struct Viewport { float x,y,w,h,min,max; };
struct QueryDesc { u32 type,flags; };
struct Disjoint { u64 frequency; u32 disjoint; };
struct PipelineStatistics {
    u64 ia_vertices,ia_primitives,vs,gs,gs_primitives,clip,clip_primitives,ps,hs,ds,cs;
};

_Static_assert(sizeof(struct WindowClass)==80 && sizeof(struct SwapDesc)==48 &&
               sizeof(struct PresentParameters)==32 && sizeof(struct FrameStatistics)==32,
               "Win64 window and DXGI layouts");
_Static_assert(sizeof(struct BufferDesc)==24 && sizeof(struct TextureDesc)==44 &&
               sizeof(struct Subresource)==16 && sizeof(struct Mapped)==16 &&
               sizeof(struct InputElement)==32 && sizeof(struct DepthStencil)==52 &&
               sizeof(struct Rasterizer)==40 && sizeof(struct Sampler)==52 &&
               sizeof(struct Blend)==264 && sizeof(struct Disjoint)==16 &&
               sizeof(struct PipelineStatistics)==88,
               "Win64 D3D11 layouts");
IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT void Sleep(u32);
IMPORT u16 RegisterClassExW(const struct WindowClass*);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT i64 DefWindowProcW(u64,u32,u64,i64);
IMPORT u32 DestroyWindow(u64);
IMPORT u32 CreateDXGIFactory2(u32,const struct Guid*,Obj**);
IMPORT u32 D3D11CreateDevice(Obj*,u32,void*,u32,const u32*,u32,u32,Obj**,u32*,Obj**);

static const u16 name[] = {'X','e','n','o','r','a',' ','M','u','l','t','i','p','a','s','s',0};
static const struct Viewport viewport = {0,0,SIDE,SIDE,0,1};
static const struct Rasterizer rasterizer = {.fill=3,.cull=1,.depth_clip=1};
static const float black[4] = {0,0,0,1};
static i64 window_proc(u64 h,u32 id,u64 w,i64 l) { return DefWindowProcW(h,id,w,l); }

static Obj *buffer(Obj *dev,struct BufferDesc desc,const void *data) {
    struct Subresource init={data,0,0};
    Obj *object=0;
    OK(CALL(dev,3,&desc,data?&init:0,&object));
    CHECK(object);
    return object;
}
static Obj *texture(Obj *dev, u32 format, u32 usage, u32 bind, u32 cpu) {
    struct TextureDesc desc={SIDE,SIDE,1,1,format,1,0,usage,bind,cpu,0};
    Obj *object=0;
    OK(CALL(dev,5,&desc,0ULL,&object));
    CHECK(object);
    return object;
}
static Obj *view(Obj *dev,u32 slot,Obj *resource) {
    Obj *object=0;
    OK(CALL(dev,slot,resource,0ULL,&object));
    CHECK(object);
    return object;
}
static Obj *shader(Obj *dev,u32 slot,const u8 *code,u64 length) {
    Obj *object=0;
    OK(CALL(dev,slot,code,length,0ULL,&object));
    CHECK(object);
    return object;
}
static Obj *query(Obj *dev,u32 type) {
    Obj *object=0;
    struct QueryDesc desc={type,0};
    OK(CALL(dev,24,&desc,&object));
    CHECK(object);
    return object;
}
static Obj *layout(Obj *dev,const struct InputElement *elements,u32 count,const u8 *code,u64 length) {
    Obj *object=0;
    OK(CALL(dev,11,elements,count,code,length,&object));
    CHECK(object);
    return object;
}
static void clear_depth(Obj *ctx,Obj *dsv,u32 flags,float depth,u8 stencil) {
    typedef void (*ClearDepth)(Obj *,Obj *,u32,float,u8);
    ((ClearDepth)(void *)ctx->vtable[53])(ctx,dsv,flags,depth,stencil);
}

// Dispatch four 2x2x2 groups. Each group independently sums 1..8 in
// shared memory, then writes 36 + the flattened local thread ID.
static Obj *compute_instances(Obj *dev,Obj *ctx) {
    static const u32 groups[3]={0,1,2};
    static const u32 bias[4]={7,0,0,0};
    static u32 input[32];
    for (u32 i=0;i<32;++i) input[i]=3*i;
    Obj *args=buffer(dev,(struct BufferDesc){12,0,0,0,0x10,0},groups);
    Obj *counter_buffer=buffer(dev,(struct BufferDesc){16,0,128,0,0x40,8},0);
    static const u32 counter_desc[5]={0,1,0,2,4};
    Obj *counter=0;
    OK(CALL(dev,8,counter_buffer,counter_desc,&counter));
    u32 count=0;
    Obj *counter_shader=shader(dev,18,counter_dxbc,sizeof(counter_dxbc));
    CALL(ctx,69,counter_shader,0ULL,0ULL);
    CALL(ctx,68,1ULL,1ULL,&counter,&count);
    CALL(ctx,41,1ULL,1ULL,1ULL);
    Obj *null_view=0;
    CALL(ctx,68,1ULL,1ULL,&null_view,0ULL);
    CALL(ctx,49,args,0ULL,counter);
    // The two increment operations return zero and one. Their new hidden
    // count (2) is copied to args.x, preserving y=1 and z=2.
    Obj *counter_readback=buffer(dev,(struct BufferDesc){16,3,0,0x20000,0,0},0);
    struct Mapped counter_map;
    CALL(ctx,47,counter_readback,counter_buffer);
    OK(CALL(ctx,14,counter_readback,0ULL,1ULL,0ULL,&counter_map));
    const u32 *counter_words=(const u32 *)counter_map.data;
    CHECK(counter_words && counter_words[0]==0 && counter_words[1]==1 &&
          counter_words[2]==0 && counter_words[3]==0);
    CALL(ctx,15,counter_readback,0ULL);
    RELEASE(counter_readback); RELEASE(counter_shader);
    Obj *cb=buffer(dev,(struct BufferDesc){16,1,4,0,0,0},bias);
    Obj *in=buffer(dev,(struct BufferDesc){128,1,8,0,0x40,4},input);
    Obj *srv=view(dev,7,in);
    Obj *out=buffer(dev,(struct BufferDesc){128,0,128,0,0x40,4},0);
    Obj *out7=buffer(dev,(struct BufferDesc){128,0,128,0,0x40,4},0);
    Obj *stream_output=buffer(dev,(struct BufferDesc){128,0,128,0,0x40,4},0);
    Obj *readback=buffer(dev,(struct BufferDesc){128,3,0,0x20000,0,0},0);
    Obj *uav=view(dev,8,out), *uav7=view(dev,8,out7), *stream_uav=view(dev,8,stream_output);
    Obj *cs=shader(dev,18,compute_dxbc,sizeof(compute_dxbc));
    CALL(ctx,69,cs,0ULL,0ULL);
    CALL(ctx,71,7ULL,1ULL,&cb);
    CALL(ctx,67,2ULL,1ULL,&srv);
    CALL(ctx,68,0ULL,1ULL,&uav,0ULL);
    CALL(ctx,68,7ULL,1ULL,&uav7,0ULL);
    CALL(ctx,68,3ULL,1ULL,&stream_uav,0ULL);
    Obj *stats=query(dev,4),*event=query(dev,0);
    CALL(ctx,27,stats);
    CALL(ctx,42,args,0ULL);
    CALL(ctx,28,stats);
    CALL(ctx,28,event);
    struct PipelineStatistics compute_stats={0};
    u32 complete=0;
    OK(CALL(ctx,29,stats,&compute_stats,88ULL,0ULL));
    CHECK(compute_stats.cs==32 && !compute_stats.vs && !compute_stats.ps);
    OK(CALL(ctx,29,event,&complete,4ULL,0ULL));
    CHECK(complete==1);
    RELEASE(stats); RELEASE(event);
    CALL(ctx,110,0ULL);
    CALL(ctx,47,readback,out);
    struct Mapped map;
    OK(CALL(ctx,14,readback,0ULL,1ULL,0ULL,&map));
    CHECK(map.data && map.row_pitch==128);
    const u32 *words=(const u32 *)map.data;
    for (u32 z=0;z<4;++z) for (u32 y=0;y<2;++y) for (u32 x=0;x<4;++x)
        CHECK(words[x+4*y+8*z]==36+(x&1)+2*y+4*(z&1));
    CALL(ctx,15,readback,0ULL);
    CALL(ctx,47,readback,out7);
    OK(CALL(ctx,14,readback,0ULL,1ULL,0ULL,&map));
    words=(const u32 *)map.data;
    for (u32 z=0;z<4;++z) for (u32 y=0;y<2;++y) for (u32 x=0;x<4;++x) {
        u32 i=x+4*y+8*z;
        CHECK(words[i]==43+(x&1)+2*y+4*(z&1)+3*i);
    }
    CALL(ctx,15,readback,0ULL);
    CALL(ctx,47,readback,stream_output);
    OK(CALL(ctx,14,readback,0ULL,1ULL,0ULL,&map));
    words=(const u32 *)map.data;
    for (u32 record=0;record<8;++record) {
        for (u32 channel=0;channel<4;++channel) {
            u32 value=0;
            if (record>=1 && record<=4) {
                u32 lane=record-1;
                u32 col=lane&1,row=(lane>>1)&1;
                value=channel==0?col:channel==1?row:channel==2?(col^row):1;
            }
            CHECK(words[4*record+channel]==(value?0x3f800000u:0u));
        }
    }
    CALL(ctx,15,readback,0ULL);
    // The exact GPU-generated words enter the vertex stream by a public
    // resource copy. The guest never reconstructs instance transforms.
    Obj *stream=buffer(dev,(struct BufferDesc){128,0,1,0,0,0},0);
    CALL(ctx,47,stream,stream_output);
    Obj *immutable=buffer(dev,(struct BufferDesc){16,1,1,0,0,0},bias);
    CHECK((u32)CALL(ctx,14,immutable,0ULL,4ULL,0ULL,&map)==0x80070057u);
    RELEASE(immutable);
    RELEASE(args); RELEASE(counter); RELEASE(counter_buffer); RELEASE(cb);
    RELEASE(in); RELEASE(srv); RELEASE(out); RELEASE(out7); RELEASE(readback);
    RELEASE(stream_output); RELEASE(stream_uav);
    RELEASE(uav); RELEASE(uav7); RELEASE(cs);
    return stream;
}

static u32 expected_word(u32 x,u32 y,u32 target) {
    u32 col=x>=SIDE/2, row=y>=SIDE/2, parity=col^row;
    if (target==0) return 0xff000000u | (255*parity<<16) | (255*row<<8) | 255*col;
    // MRT1 contains the shadow comparison, inverse parity, and BC1
    // mip-1 alpha. Independent write mask preserves its green clear.
    u32 alpha=((x/32)&1)?0:255;
    return (alpha<<24) | (255*(1-parity)<<16) | ((target==1?0:255*row)<<8) | 255*(1-col);
}
static void check_attachment(Obj *dev,Obj *ctx,Obj *image,u32 target) {
    Obj *staging=texture(dev,target==1?10:28,3,0,0x20000);
    CALL(ctx,47,staging,image);
    struct Mapped map;
    OK(CALL(ctx,14,staging,0ULL,1ULL,0ULL,&map));
    CHECK(map.data && map.row_pitch==SIDE*(target==1?8:4));
    for (u32 y=0;y<SIDE;++y) for (u32 x=0;x<SIDE;++x) {
        u32 pixel=y*SIDE+x, expected=expected_word(x,y,target);
        if (target==1) {
            // MRT1 is RGBA16_FLOAT. Its blue channel contains 2.0 (HDR)
            // where inverse parity is true, and is clamped only at final
            // RGBA8 composition. Verify all four packed half words.
            const u16 *actual=(const u16 *)map.data+4*pixel;
            for (u32 channel=0;channel<4;++channel)
                CHECK(actual[channel]==(((expected>>(8*channel))&255)?
                    (channel==2?0x4000u:0x3c00u):0u));
        } else {
            CHECK(((const u32 *)map.data)[pixel]==expected);
        }
    }
    CALL(ctx,15,staging,0ULL);
    RELEASE(staging);
}

// Exact representable HDR box averages through the same guest GenerateMips
// API on both reference and native backends. The 2x2 level keeps each
// quadrant's data; the 1x1 level averages 0 and 2 to 1.
static void generate_hdr_mips(Obj *dev,Obj *ctx) {
    static u16 base[16][4];
    for (u32 y=0;y<4;++y) for (u32 x=0;x<4;++x) {
        u16 *pixel=base[y*4+x];
        pixel[0]=x<2?0:0x4000;
        pixel[1]=y<2?0:0x4000;
        pixel[2]=0x4400; // 4
        pixel[3]=0x3c00; // 1
    }
    const struct TextureDesc desc={4,4,3,1,10,1,0,0,40,0,1};
    const struct TextureDesc stage_desc={4,4,3,1,10,1,0,3,0,0x20000,0};
    Obj *image=0,*staging=0;
    OK(CALL(dev,5,&desc,0ULL,&image));
    OK(CALL(dev,5,&stage_desc,0ULL,&staging));
    Obj *srv=view(dev,7,image);
    CALL(ctx,48,image,0ULL,0ULL,base,32ULL,0ULL);
    CALL(ctx,54,srv);
    CALL(ctx,47,staging,image);
    struct Mapped map;
    OK(CALL(ctx,14,staging,1ULL,1ULL,0ULL,&map));
    CHECK(map.row_pitch==16);
    for (u32 y=0;y<2;++y) for (u32 x=0;x<2;++x) {
        const u16 *pixel=(const u16 *)map.data+4*(y*2+x);
        CHECK(pixel[0]==(x?0x4000u:0u) && pixel[1]==(y?0x4000u:0u));
        CHECK(pixel[2]==0x4400u && pixel[3]==0x3c00u);
    }
    // Distinct staging subresources can remain mapped simultaneously.
    struct Mapped last;
    OK(CALL(ctx,14,staging,2ULL,1ULL,0x100000ULL,&last));
    CHECK(last.row_pitch==8 && last.data!=map.data);
    const u16 *pixel=(const u16 *)last.data;
    CHECK(pixel[0]==0x3c00u && pixel[1]==0x3c00u &&
          pixel[2]==0x4400u && pixel[3]==0x3c00u);
    CALL(ctx,15,staging,2ULL);
    CALL(ctx,15,staging,1ULL);
    RELEASE(srv); RELEASE(image); RELEASE(staging);
}

// The resource is R24G8_TYPELESS, viewed as D24_UNORM_S8_UINT
// during rendering and copied to a read-only typeless staging texture.
static void check_stencil(Obj *dev,Obj *ctx,Obj *image) {
    Obj *staging=texture(dev,44,3,0,0x20000);
    CALL(ctx,47,staging,image);
    struct Mapped map;
    OK(CALL(ctx,14,staging,0ULL,1ULL,0ULL,&map));
    CHECK(map.data && map.row_pitch==SIDE*4);
    // .25 * 16777215 rounds to 0x400000; stencil increments 1 to 2.
    for (u32 i=0;i<SIDE*SIDE;++i)
        CHECK(((const u32 *)map.data)[i]==0x02400000u);
    CALL(ctx,15,staging,0ULL);
    RELEASE(staging);
}

static const float fullscreen[3][4]={{-1,1,.5f,1},{-1,-3,.5f,1},{3,1,.5f,1}};
static const float uv_transform[8]={.5f,-.5f,0,0,.5f,.5f,0,0};
static const struct InputElement post_input={"POSITION",0,2,0,0,0,0};

// One compute invocation reads the vertex texture's blue mip through
// independent CS slots and writes its four raw float words to a UAV.
static void sampled_compute(Obj *dev,Obj *ctx,Obj *srv,Obj *sampler) {
    Obj *output=buffer(dev,(struct BufferDesc){16,0,128,0,0x20,0},0);
    Obj *readback=buffer(dev,(struct BufferDesc){16,3,0,0x20000,0,0},0);
    static const u32 raw_uav_desc[5]={39,1,0,4,1};
    Obj *uav=0;
    OK(CALL(dev,8,output,raw_uav_desc,&uav));
    Obj *cs=shader(dev,18,sample_compute_dxbc,sizeof(sample_compute_dxbc));
    CALL(ctx,69,cs,0ULL,0ULL);
    CALL(ctx,67,6ULL,1ULL,&srv);
    CALL(ctx,70,3ULL,1ULL,&sampler);
    CALL(ctx,68,0ULL,1ULL,&uav,0ULL);
    CALL(ctx,41,1ULL,1ULL,1ULL);
    CALL(ctx,110,0ULL);
    CALL(ctx,47,readback,output);
    struct Mapped map;
    OK(CALL(ctx,14,readback,0ULL,1ULL,0ULL,&map));
    const u32 *words=(const u32 *)map.data;
    CHECK(words[0]==0 && words[1]==0 && words[2]==0x3f800000u && words[3]==0);
    CALL(ctx,15,readback,0ULL);
    RELEASE(output); RELEASE(readback); RELEASE(uav); RELEASE(cs);
}

// Two full-screen indirect draws exercise the same t5/t6/t7/s3 slots
// independently in VS and PS, including typed, raw and structured nonzero
// SRV first elements.
// Each pixel owns one raw UAV word and one structured UAV record.
// VS contributes (.25,0,1,0). PS adds (.25,.25,-.5,0) and a
// BC1 sRGB sample: RGB565 0x8410 expands to (132,130,132).
// Applying the sRGB transfer before addition and RGBA8 conversion
// yields round(255 * (.5 + .230740, .25 + .223228, .5 + .230740, 1)).

static void stage_resources(Obj *dev,Obj *ctx) {
    static const u32 vertex_base[4]={0x00ff00ff,0x00ff00ff,0x00ff00ff,0x00ff00ff};
    static const u32 vertex_mip[1]={0x00ff0000};
    static const u8 pixel_base[8]={0x10,0x84,0,0,0,0,0,0};
    static const struct Subresource vs_data[2]={{vertex_base,8,16},{vertex_mip,4,4}};
    static const struct Subresource ps_data[1]={{pixel_base,8,8}};
    static const struct TextureDesc vs_desc={2,2,2,1,28,1,0,1,8,0,0};
    static const struct TextureDesc ps_desc={4,4,1,1,72,1,0,1,8,0,0};
    static const float raw_data[5]={99,.125f,0,0,0};
    static const float vs_typed_data[2]={99,.125f};
    static const u32 ps_typed_data[2]={99,6};
    static const u32 ps_typed_indexed_data[2]={99,7};
    static const u32 vs_typed_view[6]={41,1,1,1,0,0};
    static const u32 ps_typed_view[6]={42,1,1,1,0,0};
    static const float structured_data[10]={99,99,99,99,99,88,.25f,.25f,-.5f,0};
    static const u32 raw_view[6]={39,11,1,4,1,0};
    static const u32 structured_view[6]={0,1,1,1,0,0};
    static const struct Sampler vs_sample={.filter=0,.u=3,.v=3,.w=3,.anisotropy=1,.compare=8,.max_lod=1};
    static const struct Sampler ps_sample={.filter=0,.u=3,.v=3,.w=3,.anisotropy=1,.compare=8,.max_lod=0};
    static u32 raw_output[SIDE*SIDE+2];
    static u32 structured_output[SIDE*SIDE+2][2];
    static const u32 raw_uav_desc[5]={39,1,1,SIDE*SIDE,1};
    static const u32 structured_uav_desc[5]={0,1,1,SIDE*SIDE,0};
    for (u32 i=0;i<SIDE*SIDE+2;++i) {
        raw_output[i]=0xdeadbeefu;
        structured_output[i][0]=13;
        structured_output[i][1]=99;
    }
    static const struct DepthStencil no_depth={.enabled=0,.write=0,.compare=8};
    Obj *vs_tex=0,*ps_tex=0,*vs_sampler=0,*ps_sampler=0;
    OK(CALL(dev,5,&vs_desc,vs_data,&vs_tex));
    OK(CALL(dev,5,&ps_desc,ps_data,&ps_tex));
    OK(CALL(dev,23,&vs_sample,&vs_sampler));
    OK(CALL(dev,23,&ps_sample,&ps_sampler));
    Obj *raw=buffer(dev,(struct BufferDesc){20,1,8,0,0x20,0},raw_data);
    Obj *structured=buffer(dev,(struct BufferDesc){40,1,8,0,0x40,20},structured_data);
    Obj *vs_typed=buffer(dev,(struct BufferDesc){8,1,8,0,0,0},vs_typed_data);
    Obj *ps_typed=buffer(dev,(struct BufferDesc){8,1,8,0,0,0},ps_typed_data);
    Obj *ps_typed_indexed=buffer(dev,(struct BufferDesc){8,1,8,0,0,0},ps_typed_indexed_data);
    Obj *vs_srvs[3]={0,view(dev,7,vs_tex),0},*ps_srvs[3]={0,view(dev,7,ps_tex),0};
    OK(CALL(dev,7,vs_typed,vs_typed_view,&vs_srvs[0]));
    OK(CALL(dev,7,ps_typed,ps_typed_view,&ps_srvs[0]));
    Obj *indexed_srv=0;
    OK(CALL(dev,7,ps_typed_indexed,ps_typed_view,&indexed_srv));
    OK(CALL(dev,7,raw,raw_view,&vs_srvs[2]));
    OK(CALL(dev,7,structured,structured_view,&ps_srvs[2]));
    sampled_compute(dev,ctx,vs_srvs[1],vs_sampler);
    Obj *screen=buffer(dev,(struct BufferDesc){48,1,1,0,0,0},fullscreen);
    // Nonzero byte offsets select a non-indexed and an indexed argument
    // record. StartIndex=1 and signed BaseVertex=-1 map indices 1,2,3
    // back to the same fullscreen triangle, excluding the guard index.
    static const u32 arguments[11]={0xdeadbeef,3,1,0,0,0xdeadbeef,3,1,1,0xffffffffu,0};
    static const u16 indices[4]={99,1,2,3};
    Obj *args=buffer(dev,(struct BufferDesc){sizeof(arguments),0,0,0,0x10,0},arguments);
    Obj *ib=buffer(dev,(struct BufferDesc){sizeof(indices),1,2,0,0,0},indices);
    Obj *vs=shader(dev,12,stage_vertex_dxbc,sizeof(stage_vertex_dxbc));
    Obj *ps=shader(dev,15,stage_pixel_dxbc,sizeof(stage_pixel_dxbc));
    Obj *il=layout(dev,&post_input,1,stage_vertex_dxbc,sizeof(stage_vertex_dxbc));
    Obj *target=texture(dev,28,0,32,0),*rtv=view(dev,9,target);
    Obj *raw_uav_buffer=buffer(dev,(struct BufferDesc){sizeof(raw_output),0,128,0,0x20,0},raw_output);
    Obj *structured_uav_buffer=buffer(dev,(struct BufferDesc){sizeof(structured_output),0,128,0,0x40,8},structured_output);
    Obj *uavs[2]={0,0};
    OK(CALL(dev,8,raw_uav_buffer,raw_uav_desc,&uavs[0]));
    OK(CALL(dev,8,structured_uav_buffer,structured_uav_desc,&uavs[1]));
    Obj *rs=0,*ds=0;
    OK(CALL(dev,22,&rasterizer,&rs));
    OK(CALL(dev,21,&no_depth,&ds));
    u32 stride=16,offset=0;
    CALL(ctx,17,il);
    CALL(ctx,18,0ULL,1ULL,&screen,&stride,&offset);
    CALL(ctx,24,4ULL);
    CALL(ctx,11,vs,0ULL,0ULL);
    CALL(ctx,9,ps,0ULL,0ULL);
    CALL(ctx,25,5ULL,3ULL,vs_srvs);
    CALL(ctx,26,3ULL,1ULL,&vs_sampler);
    CALL(ctx,8,5ULL,3ULL,ps_srvs);
    CALL(ctx,10,3ULL,1ULL,&ps_sampler);
    CALL(ctx,34,1ULL,&rtv,0ULL,1ULL,2ULL,uavs,0ULL);
    CALL(ctx,36,ds,0ULL);
    CALL(ctx,43,rs);
    CALL(ctx,44,1ULL,&viewport);
    CALL(ctx,50,rtv,black);
    CALL(ctx,40,args,4ULL); // DrawInstancedIndirect
    // A distinct typed value changes the second increment from seven to
    // eight without changing the output color or the raw pixel index.
    CALL(ctx,8,5ULL,1ULL,&indexed_srv);
    CALL(ctx,19,ib,57ULL,0ULL);
    CALL(ctx,39,args,24ULL); // DrawIndexedInstancedIndirect
    CALL(ctx,110,0ULL);
    Obj *staging=texture(dev,28,3,0,0x20000);
    CALL(ctx,47,staging,target);
    struct Mapped map;
    OK(CALL(ctx,14,staging,0ULL,1ULL,0ULL,&map));
    CHECK(map.row_pitch==SIDE*4);
    for (u32 i=0;i<SIDE*SIDE;++i)
        CHECK(((const u32 *)map.data)[i]==0xffba79bau);
    CALL(ctx,15,staging,0ULL);
    // Each view starts at element one; both guard elements stay unchanged.
    Obj *raw_readback=buffer(dev,(struct BufferDesc){sizeof(raw_output),3,0,0x20000,0,0},0);
    Obj *structured_readback=buffer(dev,(struct BufferDesc){sizeof(structured_output),3,0,0x20000,0,0},0);
    CALL(ctx,47,raw_readback,raw_uav_buffer);
    OK(CALL(ctx,14,raw_readback,0ULL,1ULL,0ULL,&map));
    const u32 *raw_words=(const u32 *)map.data;
    CHECK(raw_words[0]==0xdeadbeefu && raw_words[SIDE*SIDE+1]==0xdeadbeefu);
    for (u32 i=0;i<SIDE*SIDE;++i) CHECK(raw_words[i+1]==i);
    CALL(ctx,15,raw_readback,0ULL);
    CALL(ctx,47,structured_readback,structured_uav_buffer);
    OK(CALL(ctx,14,structured_readback,0ULL,1ULL,0ULL,&map));
    const u32 *structured_words=(const u32 *)map.data;
    CHECK(structured_words[0]==13 && structured_words[1]==99);
    CHECK(structured_words[2*(SIDE*SIDE+1)]==13 && structured_words[2*(SIDE*SIDE+1)+1]==99);
    for (u32 i=0;i<SIDE*SIDE;++i)
        // The first draw adds seven and the second adds eight. The
        // second stores the first draw's result, distinguishing the two
        // ordered executions from duplicated or skipped draws.
        CHECK(structured_words[2*(i+1)]==28 && structured_words[2*(i+1)+1]==20);
    CALL(ctx,15,structured_readback,0ULL);
    RELEASE(raw_readback); RELEASE(structured_readback);
    RELEASE(raw_uav_buffer); RELEASE(structured_uav_buffer);
    RELEASE(uavs[0]); RELEASE(uavs[1]);
    RELEASE(staging); RELEASE(target); RELEASE(rtv); RELEASE(rs); RELEASE(ds);
    RELEASE(args); RELEASE(ib); RELEASE(screen); RELEASE(vs); RELEASE(ps); RELEASE(il);
    for (u32 i=0;i<3;++i) { RELEASE(vs_srvs[i]); RELEASE(ps_srvs[i]); }
    RELEASE(indexed_srv); RELEASE(ps_typed_indexed); RELEASE(vs_typed); RELEASE(ps_typed);
    RELEASE(vs_sampler); RELEASE(ps_sampler); RELEASE(vs_tex); RELEASE(ps_tex);
    RELEASE(raw); RELEASE(structured);
}

// Populate only the right half of a typeless texture through its D32 view.
// At z=.5, D32's exponent is -1, so DepthBias=-2^21 gives -.125.
static Obj *draw_shadow_map(Obj *dev,Obj *ctx) {
    static const struct DepthStencil depth_state={.enabled=1,.write=1,.compare=2};
    static const struct Rasterizer biased={.fill=3,.cull=1,.depth_clip=1,
        .depth_bias=-2097152,.bias_clamp=-.125f};
    static const struct Viewport half={SIDE/2,0,SIDE/2,SIDE,0,1};
    static const u32 depth_desc[4]={40,3,0,0};
    static const u32 sample_desc[4]={41,4,0,1};
    static const u32 invalid_desc[4]={28,4,0,1};
    Obj *image=texture(dev,39,0,72,0),*dsv=0,*srv=0,*invalid=0;
    OK(CALL(dev,10,image,depth_desc,&dsv));
    OK(CALL(dev,7,image,sample_desc,&srv));
    CHECK((u32)CALL(dev,7,image,invalid_desc,&invalid)==0x80070057u && !invalid);
    Obj *screen=buffer(dev,(struct BufferDesc){48,1,1,0,0,0},fullscreen);
    Obj *cb=buffer(dev,(struct BufferDesc){32,1,4,0,0,0},uv_transform);
    Obj *vs=shader(dev,12,post_vertex_dxbc,sizeof(post_vertex_dxbc));
    Obj *ps=shader(dev,15,depth_dxbc,sizeof(depth_dxbc));
    Obj *il=layout(dev,&post_input,1,post_vertex_dxbc,sizeof(post_vertex_dxbc));
    Obj *ds=0,*rs=0;
    OK(CALL(dev,21,&depth_state,&ds));
    OK(CALL(dev,22,&biased,&rs));
    u32 stride=16,offset=0;
    clear_depth(ctx,dsv,1,1,0);
    CALL(ctx,17,il);
    CALL(ctx,18,0ULL,1ULL,&screen,&stride,&offset);
    CALL(ctx,24,4ULL);
    CALL(ctx,11,vs,0ULL,0ULL);
    CALL(ctx,7,0ULL,1ULL,&cb);
    CALL(ctx,9,ps,0ULL,0ULL);
    CALL(ctx,33,0ULL,0ULL,dsv);
    CALL(ctx,36,ds,0ULL);
    CALL(ctx,43,rs);
    CALL(ctx,44,1ULL,&half);
    CALL(ctx,13,3ULL,0ULL);
    CALL(ctx,110,0ULL);
    Obj *readback=texture(dev,41,3,0,0x20000);
    CALL(ctx,47,readback,image);
    struct Mapped map;
    OK(CALL(ctx,14,readback,0ULL,1ULL,0ULL,&map));
    CHECK(map.row_pitch==SIDE*4);
    for (u32 y=0;y<SIDE;++y) for (u32 x=0;x<SIDE;++x)
        CHECK(((const u32 *)map.data)[y*SIDE+x]==(x<SIDE/2?0x3f800000u:0x3ec00000u));
    CALL(ctx,15,readback,0ULL);
    RELEASE(readback); RELEASE(screen); RELEASE(cb); RELEASE(vs); RELEASE(ps);
    RELEASE(il); RELEASE(ds); RELEASE(rs); RELEASE(dsv); RELEASE(image);
    return srv;
}

static Obj *bc_mip_view(Obj *dev) {
    static const u8 base[32]={
        0,248,0,0,0,0,0,0, 0,248,0,0,0,0,0,0,
        0,248,0,0,0,0,0,0, 0,248,0,0,0,0,0,0
    };
    // BC1 color0=0, color1=65535. Selector 1 is opaque white, 3
    // transparent black. The sequence 1,3,1,3 repeats across each row.
    static const u8 mip[8]={0,0,255,255,0xdd,0xdd,0xdd,0xdd};
    static const struct Subresource data[2]={{base,16,32},{mip,8,8}};
    const struct TextureDesc desc={8,8,2,1,71,1,0,1,8,0,0};
    Obj *image=0;
    OK(CALL(dev,5,&desc,data,&image));
    Obj *srv=view(dev,7,image);
    RELEASE(image);
    return srv;
}

static void render(Obj *dev,Obj *immediate,Obj *chain,Obj *instances) {
    // Raw indices remain 0..3, while the vertex fetch starts at 1.
    static const float quad[5][4]={{99,99,0,1},{-1,1,.25f,1},{0,1,.25f,1},{-1,0,.25f,1},{0,0,.25f,1}};
    static const u16 indices[6]={0,2,1,1,2,3};
    static const struct InputElement input[]={{"POSITION",0,2,0,0,0,0},{"TEXCOORD",0,2,1,0,1,1}};
    static const struct DepthStencil stencil={
        .enabled=1,.write=1,.compare=2,.stencil=1,.read_mask=255,.write_mask=255,
        .front={1,1,4,3},.back={1,1,4,3}
    };
    static const struct DepthStencil no_depth={.enabled=0,.write=0,.compare=8};
    // RT1 preserves the green component of its clear, independently of RT0.
    static const struct Blend mrt_blend={.independent=1,.target={
        {.src=2,.dst=1,.op=1,.src_alpha=2,.dst_alpha=1,.op_alpha=1,.mask=15},
        {.src=2,.dst=1,.op=1,.src_alpha=2,.dst_alpha=1,.op_alpha=1,.mask=13}}};
    static const struct Blend post_blend={.target={{.mask=13}}};
    static const struct Sampler sampler={.filter=0,.u=3,.v=3,.w=3,.mip_bias=.75f,.anisotropy=1,.compare=8,.max_lod=1.f};
    static const struct Sampler comparison={.filter=0x80,.u=3,.v=3,.w=3,.anisotropy=1,.compare=4,.max_lod=1000.f};
    Obj *shadow=draw_shadow_map(dev,immediate), *bc=bc_mip_view(dev);
    Obj *colors[2]={texture(dev,28,0,40,0),texture(dev,10,0,40,0)};
    Obj *targets[2]={view(dev,9,colors[0]),view(dev,9,colors[1])};
    Obj *depth=texture(dev,44,0,64,0), *dsv=0;
    static const u32 stencil_desc[4]={45,3,0,0};
    OK(CALL(dev,10,depth,stencil_desc,&dsv));
    Obj *vb=buffer(dev,(struct BufferDesc){80,1,1,0,0,0},quad);
    Obj *ib=buffer(dev,(struct BufferDesc){12,1,2,0,0,0},indices);
    Obj *vs=shader(dev,12,vertex_dxbc,sizeof(vertex_dxbc));
    Obj *ps=shader(dev,15,mrt_dxbc,sizeof(mrt_dxbc));
    Obj *il=layout(dev,input,2,vertex_dxbc,sizeof(vertex_dxbc));
    Obj *blend=0,*ds=0,*rs=0,*deferred=0,*list=0,*sample=0,*comparison_sampler=0;
    OK(CALL(dev,23,&sampler,&sample));
    OK(CALL(dev,23,&comparison,&comparison_sampler));
    OK(CALL(dev,20,&mrt_blend,&blend));
    OK(CALL(dev,21,&stencil,&ds));
    OK(CALL(dev,22,&rasterizer,&rs));
    OK(CALL(dev,27,0ULL,&deferred));
    Obj *deferred1=0;
    OK(CALL(deferred,0,&context1,&deferred1));
    CHECK(deferred1);
    // A 256-byte aligned range beginning at constant 16. Earlier words
    // are zero; output fails if range offset is lost during replay.
    static const float vs_constants[128]={[64]=.5f,[65]=.5f,[66]=-.5f};
    static const float ps_constants[128]={[64]=.4375f,[65]=16.f,[66]=-2.f,[67]=2.f};
    Obj *vs_cb=buffer(dev,(struct BufferDesc){512,1,4,0,0,0},vs_constants);
    Obj *ps_cb=buffer(dev,(struct BufferDesc){512,1,4,0,0,0},ps_constants);
    u32 first_constant=16,num_constants=16;
    CALL(deferred1,119,7ULL,1ULL,&vs_cb,&first_constant,&num_constants);
    CALL(deferred1,123,6ULL,1ULL,&ps_cb,&first_constant,&num_constants);
    Obj *returned=0;
    u32 returned_first=0,returned_count=0;
    CALL(deferred1,125,7ULL,1ULL,&returned,&returned_first,&returned_count);
    CHECK(returned==vs_cb && returned_first==16 && returned_count==16);
    RELEASE(returned); RELEASE(deferred1); RELEASE(vs_cb); RELEASE(ps_cb);
    CHECK(CALL(deferred,112,0ULL)==1 && CALL(immediate,112,0ULL)==0);
    Obj *streams[2]={vb,instances};
    u32 strides[2]={16,16},offsets[2]={0,0};
    CALL(deferred,50,targets[0],black);
    CALL(deferred,50,targets[1],black);
    clear_depth(deferred,dsv,3,1,1);
    CALL(deferred,17,il);
    CALL(deferred,18,0ULL,2ULL,streams,strides,offsets);
    CALL(deferred,19,ib,57ULL,0ULL);
    CALL(deferred,24,4ULL);
    CALL(deferred,11,vs,0ULL,0ULL);
    CALL(deferred,9,ps,0ULL,0ULL);
    CALL(deferred,8,2ULL,1ULL,&bc);
    CALL(deferred,8,7ULL,1ULL,&shadow);
    CALL(deferred,10,5ULL,1ULL,&sample);
    CALL(deferred,10,1ULL,1ULL,&comparison_sampler);
    CALL(deferred,33,2ULL,targets,dsv);
    CALL(deferred,35,blend,0ULL,0xffffffffULL);
    CALL(deferred,36,ds,1ULL);
    CALL(deferred,43,rs);
    CALL(deferred,44,1ULL,&viewport);
    CALL(deferred,20,6ULL,4ULL,0ULL,1ULL,1ULL);
    OK(CALL(deferred,114,0ULL,&list));
    CHECK(list);
    // The captured resources must survive retirement of the caller's
    // geometry, shader and state references.
    RELEASE(vb); RELEASE(ib); RELEASE(vs); RELEASE(ps); RELEASE(il);
    RELEASE(blend); RELEASE(ds); RELEASE(rs); RELEASE(deferred);
    Obj *occ=query(dev,1),*start=query(dev,2),*end=query(dev,2),*disjoint=query(dev,3);
    Obj *stats=query(dev,4),*predicate=0;
    struct QueryDesc pred_desc={5,0};
    OK(CALL(dev,25,&pred_desc,&predicate));
    CHECK((u32)CALL(immediate,29,occ,0ULL,0ULL,0ULL)==1);
    CALL(immediate,27,disjoint);
    CALL(immediate,28,start);
    CALL(immediate,27,occ);
    CALL(immediate,27,stats);
    CALL(immediate,27,predicate);
    CALL(immediate,58,list,0ULL);
    CALL(immediate,28,predicate);
    CALL(immediate,28,stats);
    CALL(immediate,28,occ);
    Sleep(1); // guest performance clock advances exactly 10,000 ticks in tests
    CALL(immediate,28,end);
    CALL(immediate,28,disjoint);
    u64 samples=0,a=0,b=0;
    struct Disjoint timing={0};
    OK(CALL(immediate,29,occ,&samples,8ULL,0ULL));
    CHECK(samples==SIDE*SIDE);
    OK(CALL(immediate,29,start,&a,8ULL,0ULL));
    OK(CALL(immediate,29,end,&b,8ULL,0ULL));
    OK(CALL(immediate,29,disjoint,&timing,16ULL,0ULL));
    CHECK(a==0 && b==10000 && timing.frequency==10000000 && !timing.disjoint);
    struct PipelineStatistics drawing={0};
    OK(CALL(immediate,29,stats,&drawing,88ULL,0ULL));
    CHECK(drawing.ia_vertices==24 && drawing.ia_primitives==8 && drawing.vs==24);
    CHECK(drawing.clip==8 && drawing.clip_primitives==8 && drawing.ps==SIDE*SIDE);
    CHECK(!drawing.gs && !drawing.gs_primitives && !drawing.hs && !drawing.ds && !drawing.cs);
    u32 predicate_value=0;
    OK(CALL(immediate,29,predicate,&predicate_value,4ULL,0ULL));
    CHECK(predicate_value==1);
    // A true predicate with PredicateValue=true suppresses resource work.
    static const float poison[4]={1,0,1,1};
    CALL(immediate,30,predicate,1ULL);
    CALL(immediate,50,targets[0],poison);
    CALL(immediate,30,0ULL,0ULL);
    check_attachment(dev,immediate,colors[0],0);
    // Replay is legal after FinishCommandList and clears depth/stencil
    // back to original values, so the resulting images remain identical.
    CALL(immediate,58,list,1ULL);
    RELEASE(list);
    check_attachment(dev,immediate,colors[0],0);
    check_attachment(dev,immediate,colors[1],1);
    check_stencil(dev,immediate,depth);

    // Post-process two independent MRT inputs into the swapchain target.
    // MRT1 overwrites red, blue and alpha. MRT0 supplies green.
    Obj *back=0,*post_mask=0,*post_depth=0,*post_rs=0;
    OK(CALL(chain,9,0ULL,&texture2d,&back));
    Obj *rtv=view(dev,9,back);
    Obj *srvs[2]={view(dev,7,colors[0]),view(dev,7,colors[1])};
    Obj *screen=buffer(dev,(struct BufferDesc){48,1,1,0,0,0},fullscreen);
    Obj *cb=buffer(dev,(struct BufferDesc){32,1,4,0,0,0},uv_transform);
    vs=shader(dev,12,post_vertex_dxbc,sizeof(post_vertex_dxbc));
    ps=shader(dev,15,post_dxbc,sizeof(post_dxbc));
    il=layout(dev,&post_input,1,post_vertex_dxbc,sizeof(post_vertex_dxbc));
    OK(CALL(dev,20,&post_blend,&post_mask));
    OK(CALL(dev,21,&no_depth,&post_depth));
    OK(CALL(dev,22,&rasterizer,&post_rs));
    CALL(immediate,50,rtv,black);
    CALL(immediate,17,il);
    CALL(immediate,18,0ULL,1ULL,&screen,strides,offsets);
    CALL(immediate,24,4ULL);
    CALL(immediate,11,vs,0ULL,0ULL);
    CALL(immediate,7,0ULL,1ULL,&cb);
    CALL(immediate,9,ps,0ULL,0ULL);
    CALL(immediate,10,0ULL,1ULL,&sample);
    CALL(immediate,33,1ULL,&rtv,0ULL);
    CALL(immediate,36,post_depth,0ULL);
    CALL(immediate,43,post_rs);
    CALL(immediate,44,1ULL,&viewport);
    CALL(immediate,8,0ULL,1ULL,&srvs[0]);
    CALL(immediate,13,3ULL,0ULL);
    CALL(immediate,35,post_mask,0ULL,0xffffffffULL);
    CALL(immediate,8,0ULL,1ULL,&srvs[1]);
    CALL(immediate,13,3ULL,0ULL);
    check_attachment(dev,immediate,back,2);
    static const struct PresentParameters params={0};
    OK(CALL(chain,22,0ULL,0ULL,&params));
    struct FrameStatistics frame_stats;
    OK(CALL(chain,16,&frame_stats));
    CHECK(frame_stats.present==1 && frame_stats.refresh==1);
    CALL(immediate,110,0ULL);
    RELEASE(vs); RELEASE(ps); RELEASE(il); RELEASE(screen); RELEASE(cb);
    RELEASE(sample); RELEASE(post_mask); RELEASE(post_depth); RELEASE(post_rs);
    RELEASE(comparison_sampler); RELEASE(shadow); RELEASE(bc);
    RELEASE(srvs[0]); RELEASE(srvs[1]); RELEASE(rtv); RELEASE(back);
    RELEASE(targets[0]); RELEASE(targets[1]); RELEASE(colors[0]); RELEASE(colors[1]);
    RELEASE(dsv); RELEASE(depth); RELEASE(occ); RELEASE(start); RELEASE(end); RELEASE(disjoint);
    RELEASE(stats); RELEASE(predicate);
}

// Invalid void methods terminate the synthetic guest with E_INVALIDARG.
// A distinguishable sentinel is reached if one is erroneously accepted.
static void invalid_case(void) {
    Obj *dev=0,*ctx=0,*deferred=0,*list=0,*other=0,*other_ctx=0;
    OK(D3D11CreateDevice(0,1,0,0,0,0,7,&dev,0,&ctx));
    if (NEGATIVE_CASE==3) {
        Obj *color=texture(dev,28,0,32,0),*depth=0;
        struct TextureDesc wrong={SIDE/2,SIDE,1,1,40,1,0,0,64,0,0};
        OK(CALL(dev,5,&wrong,0ULL,&depth));
        Obj *rtv=view(dev,9,color),*dsv=view(dev,10,depth);
        CALL(ctx,33,1ULL,&rtv,dsv);
    } else {
        OK(CALL(dev,27,0ULL,&deferred));
        CALL(deferred,110,0ULL);
        OK(CALL(deferred,114,0ULL,&list));
        if (NEGATIVE_CASE==1) {
            RELEASE(list);
            CALL(ctx,58,list,0ULL);
        } else {
            OK(D3D11CreateDevice(0,1,0,0,0,0,7,&other,0,&other_ctx));
            CALL(other_ctx,58,list,0ULL);
        }
    }
    ExitProcess(0x12345678u);
}

void entry(void) {
    if (NEGATIVE_CASE) invalid_case();
    static const struct WindowClass wc={.size=80,.proc=window_proc,.class_name=name};
    CHECK(RegisterClassExW(&wc));
    u64 hwnd=CreateWindowExW(0,name,name,0,0,0,SIDE,SIDE,0,0,0,0);
    CHECK(hwnd);
    Obj *factory=0,*adapter=0,*output=0,*dev=0,*ctx=0,*chain=0;
    OK(CreateDXGIFactory2(0,&factory2,&factory));
    OK(CALL(factory,12,0ULL,&adapter));
    OK(CALL(adapter,7,0ULL,&output));
    u32 count=0,level=0,levels[1]={0xb000};
    OK(CALL(output,8,28ULL,0ULL,&count,0ULL));
    CHECK(count==6);
    struct ModeDesc modes[6];
    OK(CALL(output,8,28ULL,0ULL,&count,modes));
    CHECK(modes[0].width==640 && modes[5].width==1920);
    OK(D3D11CreateDevice(adapter,0,0,0,levels,1,7,&dev,&level,&ctx));
    CHECK(level==0xb000);
    const struct SwapDesc swap={SIDE,SIDE,28,0,1,0,32,2,0,4,0,0};
    OK(CALL(factory,15,dev,hwnd,&swap,0ULL,0ULL,&chain));
    Obj *instances=compute_instances(dev,ctx);
    generate_hdr_mips(dev,ctx);
    stage_resources(dev,ctx);
    render(dev,ctx,chain,instances);
    RELEASE(instances); RELEASE(ctx); RELEASE(chain); RELEASE(dev);
    RELEASE(output); RELEASE(adapter); RELEASE(factory);
    CHECK(DestroyWindow(hwnd));
    ExitProcess(0);
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Original clean-room PE32+ scene: shadow depth, sampled instanced strips,
// line overlay, then independently checked render-target-to-SRV reuse.
#include "shadow-shaders.h"
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
#define IMPORT __declspec(dllimport)
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define RGBA(r,g,b,a) ((u32)(r)|((u32)(g)<<8)|((u32)(b)<<16)|((u32)(a)<<24))
#define PIXELS 64
#define BYTES (PIXELS*4)
#define F025 0x3e800000u
#define F100 0x3f800000u

// Freestanding aggregate initialization helper for the MS ABI.
void *memcpy(void *dst,const void *src,u64 n) {
    u8 *d=dst; const u8 *s=src;
    for(u64 i=0;i<n;++i) d[i]=s[i];
    return dst;
}

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u32 XenoraCreateDevice(u64*);
IMPORT u32 XenoraCreateCommandQueue(u64,u32,u64*);
IMPORT u32 XenoraCreateCommandAllocator(u64,u32,u64*);
IMPORT u32 XenoraCreateCommandList(u64,u64,u32,u64*);
IMPORT u32 XenoraDestroyCommandList(u64);
IMPORT u32 XenoraCreateBuffer(u64,u64,u64,u64*);
IMPORT u32 XenoraCreateRenderTarget(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateDepthStencil(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateTranslatedDepthStencil(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateTexture2DFromDesc(u64,u64,u64*);
IMPORT u32 XenoraCreateDescriptorHeap(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateShaderResourceViewFromDesc(u64,u64,u32,u64,u64);
IMPORT u32 XenoraCreateSamplerFromDesc(u64,u64,u32,u64);
IMPORT u32 XenoraCreateRootSignatureRts0(u64,u64,u32,u64*);
IMPORT u32 XenoraCreateTranslatedPipelineStateEx(u64,u64,u64,u32,u64,u32,u64,u64*);
IMPORT u32 XenoraSetDescriptorHeaps(u64,u64,u64);
IMPORT u32 XenoraSetGraphicsRootSignature(u64,u64);
IMPORT u32 XenoraSetGraphicsRootDescriptorTable(u64,u32,u64,u32);
IMPORT u32 XenoraSetPipelineState(u64,u64);
IMPORT u32 XenoraSetTranslatedRenderTargets(u64,u64,u32);
IMPORT u32 XenoraSetTranslatedDepthStencil(u64,u64,u32,u32,u32);
IMPORT u32 XenoraSetTranslatedStencilReference(u64,u32);
IMPORT u32 XenoraSetVertexBuffer(u64,u32,u64,u64,u64);
IMPORT u32 XenoraSetIndexBuffer(u64,u64,u64,u32);
IMPORT u32 XenoraSetViewport(u64,u32,u32);
IMPORT u32 XenoraDrawIndexedInstanced(u64,u32,u32,u32,i32,u32);
IMPORT u32 XenoraResourceBarrier(u64,u64,u32,u32);
IMPORT u32 XenoraCloseCommandList(u64);
IMPORT u32 XenoraExecuteCommandLists(u64,u64);
IMPORT u32 XenoraReadbackResource(u64,u64,u64);

struct Vertex { float pos[4], uv[4]; };
// Two disjoint half-screen strips, with common normalized UV at the seam.
// Shadow list uses clockwise clip winding; main strip uses CCW.
static const struct Vertex vertices[]={
    {{-1,1,.25f,1},{0,0,0,1}}, {{0,1,.25f,1},{.5f,0,0,1}},
    {{-1,-1,.25f,1},{0,1,0,1}}, {{0,-1,.25f,1},{.5f,1,0,1}},
    {{0,1,.25f,1},{.5f,0,0,1}}, {{1,1,.25f,1},{1,0,0,1}},
    {{0,-1,.25f,1},{.5f,1,0,1}}, {{1,-1,.25f,1},{1,1,0,1}},
};
static const struct Vertex line_vertices[]={
    {{-.9375f,.625f,.5f,1},{0,0,0,1}},
    {{.6875f,.625f,.5f,1},{0,0,0,1}},
};
static const u16 shadow_indices[]={0,1,2,2,1,3,4,5,6,6,5,7};
static const u16 strips[]={0,2,1,3,0xffff,4,6,5,7};
static const u16 line_indices[]={0,1};
static const u32 heightmap[]={F025,F025,F025,F025};
static const u32 array[32]={
    [0 ... 15]=RGBA(255,0,0,255),
    [16 ... 31]=RGBA(0,0,255,255),
};
// DXT5/BC3: selector zero, opaque alpha. Cube slice order +X,-X,+Y,-Y,+Z,-Z.
static const u64 cube[12]={
    255,0x07e007e0, 255,0xf800f800, 255,0x001f001f,
    255,0xffe0ffe0, 255,0xf81ff81f, 255,0x07ff07ff,
};
// BC7 mode 6: two identical 7-bit RGBA endpoints (127,0,0,127),
// both p-bits zero, every index zero. Exact red and alpha are 254.
static const u8 bc7[16]={0xc0,0xff,0x1f,0x00,0x00,0x00,0xfe,0x7f,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00};
struct TextureDesc {
    u32 dimension,pad0; u64 alignment,width; u32 height; u16 layers,mips;
    u32 format,samples,quality,layout,flags,pad1; u64 backing;
};
struct ViewDesc { u32 format,dimension,mapping,pad,mip,mips,fields[4]; };
struct SamplerDesc { u32 filter,u,v,w; float bias; u32 anisotropy,compare; float border[4],min,max; };
_Static_assert(sizeof(struct TextureDesc)==64 && sizeof(struct ViewDesc)==40 && sizeof(struct SamplerDesc)==52,"Win64 texture descriptors");
static const struct SamplerDesc point={0,3,3,3,0,1,1,{0},0,0};
static const struct SamplerDesc compare={0x80,3,3,3,0,1,2,{0},0,0};
// Two four-register pixel tables and separate one-register vertex tables.
static const u32 root_payload[46]={
    1,4,24,0,184,0, 0,5,72, 0,5,100, 0,1,128, 0,1,156,
    1,80,0,4,0,0,0, 1,108,3,4,0,0,0, 1,136,0,1,0,0,0, 1,164,3,1,0,0,0,
};
struct ColorState { u32 mask,enable,src_rgb,dst_rgb,rgb_op,src_a,dst_a,alpha_op; };
struct FaceState { u32 compare,fail,depth_fail,pass; };
struct Pipeline {
    u32 count,depth_compare,depth_write,stencil_enable,read_mask,write_mask,ccw,reserved;
    struct ColorState colors[4]; struct FaceState front,back;
    u32 cull,fill,topology,restart;
};
_Static_assert(sizeof(struct Pipeline)==208,"extended pipeline ABI");
static const struct Pipeline shadow_config={.count=0,.depth_compare=2,.depth_write=1,.ccw=1,.cull=2,.fill=3,.topology=4};
static const struct Pipeline main_config={.count=2,.depth_compare=4,.depth_write=1,.stencil_enable=1,.read_mask=255,.write_mask=255,.ccw=1,
    .colors={{.mask=15},{.mask=1}},.front={8,1,1,3},.back={8,1,1,3},.cull=3,.fill=3,.topology=5,.restart=1};
static const struct Pipeline overlay_config={.count=1,.depth_compare=8,.colors={{.mask=15}},.cull=1,.fill=3,.topology=2};
static const struct Pipeline reuse_config={.count=1,.depth_compare=8,.depth_write=1,.colors={{.mask=15}},.cull=1,.fill=3,.topology=5,.restart=1};
struct TargetBinding { u64 target; u32 clear,color; };
struct Report {
    u32 shadow[PIXELS],main_color[PIXELS],r32[PIXELS],main_depth[PIXELS];
    u8 stencil[PIXELS];
    u32 overlay[PIXELS],replayed[PIXELS],replayed_depth[PIXELS];
};
_Static_assert(sizeof(struct Report)==1856,"report ABI");
#pragma section(".shadow",read,write)
__declspec(allocate(".shadow")) static struct Report report;
static u32 scratch[BYTES+PIXELS];
static u64 device,queue,allocator,root,srvs,samplers,vb,shadow_ib,strip_ib,line_vb,line_ib;
static u64 shadow,main_color,r32,depth,copy_color,copy_depth,height,bc7_tex,cube_tex,array_tex;
static u64 shadow_pipeline,main_pipeline,no_restart,overlay_pipeline,reuse_pipeline;

static u32 texture(u32 format,u32 w,u32 h,u16 layers,const void *data,u64 *out) {
    struct TextureDesc desc={.dimension=3,.width=w,.height=h,.layers=layers,.mips=1,.format=format,.samples=1,.backing=(u64)data};
    return XenoraCreateTexture2DFromDesc(device,(u64)&desc,out);
}
static u32 view(u32 slot,u64 target,u32 format,u32 dimension,u32 layers) {
    struct ViewDesc desc={.format=format,.dimension=dimension,.mapping=0x1688,.mips=1};
    if (dimension==5) desc.fields[1]=layers;
    return XenoraCreateShaderResourceViewFromDesc(device,srvs,slot,target,(u64)&desc);
}
static void pipeline(const u8 *vs,u32 vs_len,const u8 *ps,u32 ps_len,const struct Pipeline *config,u64 *out) {
    CHECK(XenoraCreateTranslatedPipelineStateEx(device,root,(u64)vs,vs_len,(u64)ps,ps_len,(u64)config,out)==0);
}
static u64 begin(u64 pipeline_handle,u64 vertices_handle,u64 index_handle) {
    u64 list;
    CHECK(XenoraCreateCommandList(device,allocator,0,&list)==0);
    CHECK(XenoraSetGraphicsRootSignature(list,root)==0);
    CHECK(XenoraSetDescriptorHeaps(list,srvs,samplers)==0);
    CHECK(XenoraSetGraphicsRootDescriptorTable(list,0,srvs,0)==0);
    CHECK(XenoraSetGraphicsRootDescriptorTable(list,1,samplers,0)==0);
    CHECK(XenoraSetGraphicsRootDescriptorTable(list,2,srvs,4)==0);
    CHECK(XenoraSetGraphicsRootDescriptorTable(list,3,samplers,4)==0);
    CHECK(XenoraSetPipelineState(list,pipeline_handle)==0);
    CHECK(XenoraSetVertexBuffer(list,0,vertices_handle,0,sizeof(struct Vertex))==0);
    CHECK(XenoraSetIndexBuffer(list,index_handle,0,57)==0);
    CHECK(XenoraSetViewport(list,8,8)==0);
    return list;
}
static void execute(u64 list,int success) {
    CHECK(XenoraCloseCommandList(list)==0);
    CHECK((XenoraExecuteCommandLists(queue,list)==0)==success);
    CHECK(XenoraDestroyCommandList(list)==0);
}
static void capture(u64 target,void *out,u32 bytes) {
    CHECK(XenoraReadbackResource(target,(u64)out,bytes)==0);
}
static void unchanged(void) {
    capture(shadow,scratch,BYTES);
    for (u32 i=0;i<PIXELS;++i) CHECK(scratch[i]==report.shadow[i]);
    capture(main_color,scratch,BYTES);
    for (u32 i=0;i<PIXELS;++i) CHECK(scratch[i]==0);
    capture(r32,scratch,BYTES);
    for (u32 i=0;i<PIXELS;++i) CHECK(scratch[i]==0);
    capture(depth,scratch,BYTES+PIXELS);
    for (u32 i=0;i<PIXELS;++i) CHECK(scratch[i]==F100 && ((u8*)scratch)[BYTES+i]==0);
}
static void main_draw(u64 pipeline_handle,int good,u32 transition) {
    u64 list=begin(pipeline_handle,vb,strip_ib);
    if (transition) CHECK(XenoraResourceBarrier(list,shadow,0x10,0x80)==0);
    struct TargetBinding targets[]={{main_color,1,0},{r32,1,0}};
    CHECK(XenoraSetTranslatedRenderTargets(list,(u64)targets,2)==0);
    CHECK(XenoraSetTranslatedDepthStencil(list,depth,3,F100,0)==0);
    CHECK(XenoraSetTranslatedStencilReference(list,0x5a)==0);
    CHECK(XenoraDrawIndexedInstanced(list,9,2,0,0,0)==0);
    execute(list,good);
}
void entry(void) {
    CHECK(XenoraCreateDevice(&device)==0);
    CHECK(XenoraCreateCommandQueue(device,0,&queue)==0);
    CHECK(XenoraCreateCommandAllocator(device,0,&allocator)==0);
    CHECK(XenoraCreateRootSignatureRts0(device,(u64)root_payload,sizeof(root_payload),&root)==0);
    CHECK(XenoraCreateDescriptorHeap(device,0,5,&srvs)==0);
    CHECK(XenoraCreateDescriptorHeap(device,1,5,&samplers)==0);
    CHECK(XenoraCreateBuffer(device,(u64)vertices,sizeof(vertices),&vb)==0);
    CHECK(XenoraCreateBuffer(device,(u64)shadow_indices,sizeof(shadow_indices),&shadow_ib)==0);
    CHECK(XenoraCreateBuffer(device,(u64)strips,sizeof(strips),&strip_ib)==0);
    CHECK(XenoraCreateBuffer(device,(u64)line_vertices,sizeof(line_vertices),&line_vb)==0);
    CHECK(XenoraCreateBuffer(device,(u64)line_indices,sizeof(line_indices),&line_ib)==0);
    CHECK(XenoraCreateDepthStencil(device,8,8,&shadow)==0);
    CHECK(XenoraCreateRenderTarget(device,8,8,&main_color)==0);
    CHECK(XenoraCreateRenderTarget(device,8,8,&copy_color)==0);
    CHECK(XenoraCreateDepthStencil(device,8,8,&copy_depth)==0);
    CHECK(XenoraCreateTranslatedDepthStencil(device,8,8,&depth)==0);
    CHECK(texture(41,8,8,1,0,&r32)==0);
    CHECK(texture(41,2,2,1,heightmap,&height)==0);
    CHECK(texture(98,4,4,1,bc7,&bc7_tex)==0);
    CHECK(texture(77,4,4,6,cube,&cube_tex)==0);
    CHECK(texture(28,4,4,2,array,&array_tex)==0);
    u64 reject=0;
    CHECK(texture(98,3,4,1,bc7,&reject)!=0);
    CHECK(texture(77,4,3,6,cube,&reject)!=0);
    CHECK(texture(77,4,4,5,cube,&reject)==0);
    CHECK(view(2,reject,77,9,6)!=0);
    CHECK(view(3,array_tex,28,5,3)!=0);
    CHECK(view(0,shadow,41,4,1)==0);
    CHECK(view(1,bc7_tex,98,4,1)==0);
    CHECK(view(2,cube_tex,77,9,6)==0);
    CHECK(view(3,array_tex,28,5,2)==0);
    CHECK(view(4,height,41,4,1)==0);
    for (u32 i=0;i<5;++i) CHECK(XenoraCreateSamplerFromDesc(device,samplers,i,(u64)(i==0?&compare:&point))==0);
    pipeline(varying_vs,sizeof(varying_vs),depth_ps,sizeof(depth_ps),&shadow_config,&shadow_pipeline);
    pipeline(height_vs,sizeof(height_vs),main_ps,sizeof(main_ps),&main_config,&main_pipeline);
    struct Pipeline invalid=main_config;
    invalid.restart=0;
    pipeline(height_vs,sizeof(height_vs),main_ps,sizeof(main_ps),&invalid,&no_restart);
    invalid.restart=1;invalid.topology=2;
    CHECK(XenoraCreateTranslatedPipelineStateEx(device,root,(u64)height_vs,sizeof(height_vs),(u64)main_ps,sizeof(main_ps),(u64)&invalid,&reject)!=0);
    pipeline(constant_vs,sizeof(constant_vs),red_ps,sizeof(red_ps),&overlay_config,&overlay_pipeline);
    pipeline(height_vs,sizeof(height_vs),sample_ps,sizeof(sample_ps),&reuse_config,&reuse_pipeline);

    // Pass 1: front-cull clockwise back-facing occluders; discard left half.
    u64 list=begin(shadow_pipeline,vb,shadow_ib);
    CHECK(XenoraSetTranslatedRenderTargets(list,0,0)==0);
    CHECK(XenoraSetTranslatedDepthStencil(list,shadow,1,F100,0)==0);
    CHECK(XenoraDrawIndexedInstanced(list,12,1,0,0,0)==0);
    execute(list,1);
    capture(shadow,report.shadow,BYTES);
    for (u32 i=0;i<PIXELS;++i) CHECK(report.shadow[i]==(i%8<4?F100:F025));

    // Reject sampling an untransitioned depth target. No target is published.
    CHECK(XenoraCreateCommandList(device,allocator,0,&list)==0);
    CHECK(XenoraResourceBarrier(list,r32,0,4)==0);
    execute(list,1);
    main_draw(main_pipeline,0,0);
    unchanged();
    CHECK(XenoraCreateCommandList(device,allocator,0,&list)==0);
    CHECK(XenoraResourceBarrier(list,shadow,0x10,0x80)==0);
    execute(list,1);
    CHECK(XenoraCreateSamplerFromDesc(device,samplers,0,(u64)&point)==0);
    main_draw(main_pipeline,0,0); unchanged();
    CHECK(XenoraCreateSamplerFromDesc(device,samplers,0,(u64)&compare)==0);
    CHECK(view(3,array_tex,28,5,1)==0);
    main_draw(main_pipeline,0,0); unchanged();
    CHECK(view(3,array_tex,28,5,2)==0);
    main_draw(no_restart,0,0); unchanged();

    // Pass 2: separate stage tables, two strip instances, comparison and
    // compressed/layered samplers, R32 MRT, depth and stencil retained.
    main_draw(main_pipeline,1,0);
    capture(main_color,report.main_color,BYTES);
    capture(r32,report.r32,BYTES);
    capture(depth,report.main_depth,BYTES+PIXELS);
    for (u32 i=0;i<PIXELS;++i) {
        u32 x=i%8;
        CHECK(report.main_color[i]==(x<2?0:RGBA(x<4?255:0,254,255,255)));
        CHECK(report.r32[i]==(x<2?0:F100));
        CHECK(report.main_depth[i]==(x<2?F100:F025));
        CHECK(report.stencil[i]==(x<2?0:0x5a));
    }

    // Pass 3: line overlay onto the same color texture with Load.
    list=begin(overlay_pipeline,line_vb,line_ib);
    struct TargetBinding target={main_color,0,0};
    CHECK(XenoraSetTranslatedRenderTargets(list,(u64)&target,1)==0);
    CHECK(XenoraSetTranslatedDepthStencil(list,0,0,0,0)==0);
    CHECK(XenoraDrawIndexedInstanced(list,2,1,0,0,0)==0);
    execute(list,1);
    capture(main_color,report.overlay,BYTES);
    for (u32 i=0;i<PIXELS;++i) CHECK(report.overlay[i]==(i/8==1&&i%8<6?RGBA(255,0,0,255):report.main_color[i]));

    // Verify direct attachment reuse at both stages: sample the prior color
    // as PS SRV and the prior R32 target as vertex height through barriers.
    CHECK(view(0,main_color,28,4,1)==0);
    CHECK(view(4,r32,41,4,1)==0);
    CHECK(XenoraCreateSamplerFromDesc(device,samplers,0,(u64)&point)==0);
    list=begin(reuse_pipeline,vb,strip_ib);
    CHECK(XenoraResourceBarrier(list,main_color,4,0x80)==0);
    CHECK(XenoraResourceBarrier(list,r32,4,0x40)==0);
    target=(struct TargetBinding){copy_color,1,0};
    CHECK(XenoraSetTranslatedRenderTargets(list,(u64)&target,1)==0);
    CHECK(XenoraSetTranslatedDepthStencil(list,copy_depth,1,F100,0)==0);
    CHECK(XenoraDrawIndexedInstanced(list,9,1,0,0,0)==0);
    execute(list,1);
    capture(copy_color,report.replayed,BYTES);
    capture(copy_depth,report.replayed_depth,BYTES);
    static const u32 replay_depth[]={0x3e000000,0x3ec00000,0x3f200000,0x3f600000,F100,F100,F100,F100};
    for(u32 i=0;i<PIXELS;++i) {
        CHECK(report.replayed[i]==report.overlay[i]);
        CHECK(report.replayed_depth[i]==replay_depth[i%8]);
    }
    ExitProcess(0);
}

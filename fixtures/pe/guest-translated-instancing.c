// SPDX-License-Identifier: GPL-3.0-or-later

// Original PE witness for the translated vertex/instance streams, paired
// texture slots, view mip ranges and indexed indirect command records.
#include "instancing-shaders.h"
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
#define IMPORT __declspec(dllimport)
#define REQUIRE(condition) do { if (!(condition)) ExitProcess(__LINE__); } while (0)
#define E_INVALIDARG 0x80070057u
#define WIDTH 8u
#define HEIGHT 3u
#define PIXELS (WIDTH * HEIGHT)
#define FRAME_BYTES (PIXELS * 4u)
#define RGBA(r,g,b,a) ((u32)(r) | ((u32)(g) << 8) | ((u32)(b) << 16) | ((u32)(a) << 24))

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u32 XenoraCreateDevice(u64 *);
IMPORT u32 XenoraCreateCommandQueue(u64, u32, u64 *);
IMPORT u32 XenoraCreateCommandAllocator(u64, u32, u64 *);
IMPORT u32 XenoraCreateCommandList(u64, u64, u32, u64 *);
IMPORT u32 XenoraDestroyCommandList(u64);
IMPORT u32 XenoraDestroyResource(u64);
IMPORT u32 XenoraCreateBuffer(u64, u64, u64, u64 *);
IMPORT u32 XenoraCreateRenderTarget(u64, u32, u32, u64 *);
IMPORT u32 XenoraCreateTranslatedDepthStencil(u64, u32, u32, u64 *);
IMPORT u32 XenoraCreateTexture2DFromDesc(u64, u64, u64 *);
IMPORT u32 XenoraCreateDescriptorHeap(u64, u32, u32, u64 *);
IMPORT u32 XenoraCreateShaderResourceViewFromDesc(u64, u64, u32, u64, u64);
IMPORT u32 XenoraCreateSamplerFromDesc(u64, u64, u32, u64);
IMPORT u32 XenoraCreateRootSignatureRts0(u64, u64, u32, u64 *);
IMPORT u32 XenoraCreateTranslatedPipelineState(u64, u64, u64, u32, u64, u32, u64, u64 *);
IMPORT u32 XenoraSetDescriptorHeaps(u64, u64, u64);
IMPORT u32 XenoraSetGraphicsRootSignature(u64, u64);
IMPORT u32 XenoraSetGraphicsRootDescriptorTable(u64, u32, u64, u32);
IMPORT u32 XenoraSetPipelineState(u64, u64);
IMPORT u32 XenoraSetTranslatedRenderTargets(u64, u64, u32);
IMPORT u32 XenoraSetTranslatedDepthStencil(u64, u64, u32, u32, u32);
IMPORT u32 XenoraSetTranslatedStencilReference(u64, u32);
IMPORT u32 XenoraSetTranslatedConstantBuffer(u64, u32, u32, u64, u32);
IMPORT u32 XenoraSetTranslatedInputLayout(u64, u32, u32, u32, u32);
IMPORT u32 XenoraSetVertexBuffer(u64, u32, u64, u64, u64);
IMPORT u32 XenoraSetIndexBuffer(u64, u64, u64, u32);
IMPORT u32 XenoraSetViewport(u64, u32, u32);
IMPORT u32 XenoraDrawIndexedInstanced(u64, u32, u32, u32, i32, u32);
IMPORT u32 XenoraCreateCommandSignature(u64, u32, u32, u64 *);
IMPORT u32 XenoraDestroyCommandSignature(u64);
IMPORT u32 XenoraResourceBarrier(u64, u64, u32, u32);
IMPORT u32 XenoraExecuteIndirect(u64, u64, u32, u64, u64, u64, u64);
IMPORT u32 XenoraCloseCommandList(u64);
IMPORT u32 XenoraExecuteCommandLists(u64, u64);
IMPORT u32 XenoraReadbackResource(u64, u64, u64);
IMPORT u32 XenoraGetLastFrameInfo(u32 *);

// The declared offsets deliberately differ from the historical 0/16 layout.
struct Vertex { u32 guard; float position[4], attribute[4]; };
struct Instance { u32 guard; float xy_lod[4]; };
_Static_assert(sizeof(struct Vertex) == 36 && sizeof(struct Instance) == 20, "input layout");
static const struct Vertex vertices[] = {
    {0xaa,{ 1,0.875f,0.75f,1},{-0.0625f,1.0625f,0,0}},
    {0xaa,{ 1,0.375f,0.75f,1},{-0.0625f,1.0625f,0,0}},
    {0xaa,{-1,0.875f,0.75f,1},{-0.0625f,1.0625f,0,0}},
    {0xaa,{-1,0.375f,0.75f,1},{-0.0625f,1.0625f,0,0}},
};
static const struct Instance instances[] = {
    {0xcc,{99,99,99,99}}, // skipped by StartInstanceLocation=1
    {0xcc,{0.0f,0,0,0}}, {0xcc,{0.5f,0,1,0}},
    {0xcc,{1.0f,0,0,0}}, {0xcc,{1.5f,0,3,0}}, // view clamps LOD 3 to 1
};
static const u16 indices[] = {99,1,2,3,2,4,3}; // start index 1, base vertex -1
__declspec(align(256)) static const float rotation[64] = {0,-1,1,0};
__declspec(align(256)) static const float displacement[64] = {-0.125f,0};

// 16x16, 8x8, 4x4, 2x2 and 1x1 compressed levels. All blocks select
// the first endpoint. Only the middle two levels are visible in the SRV.
static const u64 bc1[23] = {
    [16]=0xf800,[17]=0x07e0,[18]=0x001f,[19]=0xffe0,
    [20]=0xf81f,[21]=0x07ff,[22]=0xffff,
};
// Selector 2 of red/blue in the 4x4 mip exercises the canonical BC1
// interpolated palette on a separate view in the derivative stage.
static const u64 bc1_palette[5] = {[4]=0xaaaaaaaa001ff800ULL};
static const u32 rgba[21] = {
    RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),
    RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),
    RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),
    RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),RGBA(255,0,0,255),
    RGBA(0,255,0,255),RGBA(0,255,0,255),RGBA(0,255,0,255),RGBA(0,255,0,255),
    RGBA(0,0,255,255),
};
struct TextureDesc {
    u32 dimension, pad0; u64 alignment, width; u32 height; u16 depth, mips;
    u32 format, samples, quality, layout, flags, pad1; u64 backing;
};
struct ViewDesc {
    u32 format, dimension, mapping, pad0, mip, mips, plane; float min_lod; u32 pad1[2];
};
struct SamplerDesc {
    u32 filter, u, v, w; float bias; u32 anisotropy, compare; float border[4], min_lod, max_lod;
};
_Static_assert(sizeof(struct TextureDesc)==64 && sizeof(struct ViewDesc)==40 && sizeof(struct SamplerDesc)==52, "descriptor ABI");
static const struct SamplerDesc point_wrap_mirror = {0,1,2,3,0,1,1,{0,0,0,0},0,1};
static const struct SamplerDesc linear_border = {0x15,4,4,3,0.5f,1,1,{0,0,0,1},0,1};
// Serialized version-one RTS0, two pixel tables covering registers 0..2.
static const u32 root_payload[26] = {
    1,2,24,0,104,0, 0,5,48, 0,5,76,
    1,56,0,3,0,0,0, 1,84,3,3,0,0,0,
};

struct ColorState { u32 mask, enable, src_rgb, dst_rgb, rgb_op, src_a, dst_a, alpha_op; };
struct FaceState { u32 compare, fail, depth_fail, pass; };
struct PipelineConfig {
    u32 count, depth_compare, depth_write, stencil_enable, read_mask, write_mask, ccw, reserved;
    struct ColorState colors[4]; struct FaceState front, back;
};
_Static_assert(sizeof(struct PipelineConfig)==192, "pipeline ABI");
#define CONFIG(n) {.count=(n),.depth_compare=2,.depth_write=1,.stencil_enable=1,.read_mask=255,.write_mask=255,.colors={{.mask=15},{.mask=15},{.mask=15}},.front={8,1,1,3},.back={8,1,1,3}}
static const struct PipelineConfig two_colors = {.count=2,.depth_compare=2,.depth_write=1,.stencil_enable=1,.read_mask=255,.write_mask=255,.colors={{.mask=15},{.mask=15}},.front={8,1,1,3},.back={8,1,1,3}};
static const struct PipelineConfig three_colors = CONFIG(3);
// Inactive color-state elements must be zero.
static const struct PipelineConfig one_color = {.count=1,.depth_compare=2,.depth_write=1,.stencil_enable=1,.read_mask=255,.write_mask=255,.colors={{.mask=15}},.front={8,1,1,3},.back={8,1,1,3}};
struct DrawArguments { u32 index_count, instance_count, start_index; i32 base_vertex; u32 start_instance; };
struct ArgumentBuffer { u32 guard; struct DrawArguments records[3]; };
_Static_assert(sizeof(struct DrawArguments)==20 && sizeof(struct ArgumentBuffer)==64, "indirect ABI");
static volatile struct ArgumentBuffer arguments = {0xcc,{{6,2,1,-1,1},{6,2,1,-1,3},{6,1025,1,-1,0}}};
static volatile u32 count_words[2] = {0xcc,1};
struct TargetBinding { u64 target; u32 clear_flag, color; };
struct StageReport { u32 frame[4], color[3][PIXELS], depth[PIXELS]; u8 stencil[PIXELS]; };
struct Report { struct StageReport direct, indirect, advanced, ids; };
_Static_assert(sizeof(struct StageReport)==424 && sizeof(struct Report)==1696, "report ABI");
#pragma section(".inst", read, write)
__declspec(allocate(".inst")) static struct Report report;
static u64 device, queue, allocator, vb, ib, instance_buffer, targets[3], depth, srv, samplers, root;
static u64 arg_resource, count_resource, invalid_state_resource, invalid_count_resource, signature, pipelines[4];

static u64 setup(u64 pipeline, u32 colors, u32 clear, u32 stencil) {
    u64 list;
    REQUIRE(XenoraCreateCommandList(device,allocator,0,&list)==0);
    REQUIRE(XenoraSetGraphicsRootSignature(list,root)==0);
    REQUIRE(XenoraSetDescriptorHeaps(list,srv,samplers)==0);
    REQUIRE(XenoraSetGraphicsRootDescriptorTable(list,0,srv,0)==0);
    REQUIRE(XenoraSetGraphicsRootDescriptorTable(list,1,samplers,0)==0);
    REQUIRE(XenoraSetPipelineState(list,pipeline)==0);
    REQUIRE(XenoraSetTranslatedInputLayout(list,4,8,4,1)==E_INVALIDARG);
    REQUIRE(XenoraSetTranslatedInputLayout(list,4,20,4,2)==E_INVALIDARG);
    REQUIRE(XenoraSetTranslatedInputLayout(list,4,20,4,1)==0);
    REQUIRE(XenoraSetVertexBuffer(list,0,vb,0,sizeof(struct Vertex))==0);
    REQUIRE(XenoraSetVertexBuffer(list,1,instance_buffer,0,sizeof(struct Instance))==0);
    REQUIRE(XenoraSetIndexBuffer(list,ib,0,57)==0);
    REQUIRE(XenoraSetViewport(list,WIDTH,HEIGHT)==0);
    REQUIRE(XenoraSetTranslatedConstantBuffer(list,0,0,(u64)rotation,256)==0);
    REQUIRE(XenoraSetTranslatedConstantBuffer(list,0,1,(u64)displacement,256)==0);
    struct TargetBinding bindings[3];
    for (u32 i=0;i<colors;++i) { bindings[i].target=targets[i]; bindings[i].clear_flag=1; bindings[i].color=clear; }
    REQUIRE(XenoraSetTranslatedRenderTargets(list,(u64)bindings,colors)==0);
    REQUIRE(XenoraSetTranslatedDepthStencil(list,depth,3,0x3f800000,0)==0);
    REQUIRE(XenoraSetTranslatedStencilReference(list,stencil)==0);
    return list;
}
static void execute(u64 list, int success) {
    REQUIRE(XenoraCloseCommandList(list)==0);
    u32 status=XenoraExecuteCommandLists(queue,list);
    REQUIRE((status==0)==success);
    REQUIRE(XenoraDestroyCommandList(list)==0);
}
static void capture(struct StageReport *stage, u32 count, u32 draws) {
    REQUIRE(XenoraGetLastFrameInfo(stage->frame)==0);
    REQUIRE(stage->frame[1]==WIDTH && stage->frame[2]==HEIGHT && stage->frame[3]==draws);
    for (u32 i=0;i<count;++i) REQUIRE(XenoraReadbackResource(targets[i],(u64)stage->color[i],FRAME_BYTES)==0);
    REQUIRE(XenoraReadbackResource(depth,(u64)stage->depth,FRAME_BYTES+PIXELS)==0);
}
static void unchanged(void) {
    static struct StageReport actual;
    capture(&actual,2,2);
    const u8 *a=(const u8 *)&actual,*b=(const u8 *)&report.indirect;
    for (u32 i=0;i<sizeof(actual);++i) REQUIRE(a[i]==b[i]);
}
static void create_pipeline(const u8 *ps,u32 len,const struct PipelineConfig *config,u64 *out) {
    REQUIRE(XenoraCreateTranslatedPipelineState(device,root,(u64)instanced_vs,sizeof(instanced_vs),(u64)ps,len,(u64)config,out)==0);
}

void entry(void) {
    REQUIRE(XenoraCreateDevice(&device)==0);
    REQUIRE(XenoraCreateCommandQueue(device,0,&queue)==0);
    REQUIRE(XenoraCreateCommandAllocator(device,0,&allocator)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)vertices,sizeof(vertices),&vb)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)indices,sizeof(indices),&ib)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)instances,sizeof(instances),&instance_buffer)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)&arguments,sizeof(arguments),&arg_resource)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)count_words,sizeof(count_words),&count_resource)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)&arguments,sizeof(arguments),&invalid_state_resource)==0);
    REQUIRE(XenoraCreateBuffer(device,(u64)count_words,sizeof(count_words),&invalid_count_resource)==0);
    for (u32 i=0;i<3;++i) REQUIRE(XenoraCreateRenderTarget(device,WIDTH,HEIGHT,&targets[i])==0);
    REQUIRE(XenoraCreateTranslatedDepthStencil(device,WIDTH,HEIGHT,&depth)==0);
    u64 bc, color, rejected=0x1234;
    struct TextureDesc bc_desc={3,0,0,16,16,1,5,71,1,0,0,0,0,(u64)bc1};
    struct TextureDesc rgba_desc={3,0,0,4,4,1,3,28,1,0,0,0,0,(u64)rgba};
    struct TextureDesc bad={3,0,0,6,16,1,2,71,1,0,0,0,0,(u64)bc1};
    REQUIRE(XenoraCreateTexture2DFromDesc(device,(u64)&bad,&rejected)==E_INVALIDARG && rejected==0x1234);
    REQUIRE(XenoraCreateTexture2DFromDesc(device,(u64)&bc_desc,&bc)==0);
    REQUIRE(XenoraCreateTexture2DFromDesc(device,(u64)&rgba_desc,&color)==0);
    REQUIRE(XenoraCreateDescriptorHeap(device,0,3,&srv)==0);
    REQUIRE(XenoraCreateDescriptorHeap(device,1,3,&samplers)==0);
    __declspec(align(8)) struct ViewDesc bc_view={71,4,0x1688,0,1,2,0,0,{0,0}};
    __declspec(align(8)) struct ViewDesc rgba_view={28,4,0x1688,0,0,2,0,0,{0,0}};
    __declspec(align(8)) struct ViewDesc query_view={28,4,0x1688,0,1,2,0,0,{0,0}};
    REQUIRE(XenoraCreateShaderResourceViewFromDesc(device,srv,0,bc,(u64)&bc_view)==0);
    bc_view.mips=5;
    REQUIRE(XenoraCreateShaderResourceViewFromDesc(device,srv,0,bc,(u64)&bc_view)==E_INVALIDARG);
    REQUIRE(XenoraCreateShaderResourceViewFromDesc(device,srv,1,color,(u64)&rgba_view)==0);
    REQUIRE(XenoraCreateShaderResourceViewFromDesc(device,srv,2,color,(u64)&query_view)==0);
    REQUIRE(XenoraCreateSamplerFromDesc(device,samplers,0,(u64)&point_wrap_mirror)==0);
    REQUIRE(XenoraCreateSamplerFromDesc(device,samplers,1,(u64)&linear_border)==0);
    REQUIRE(XenoraCreateRootSignatureRts0(device,(u64)root_payload,sizeof(root_payload),&root)==0);
    create_pipeline(multi_ps,sizeof(multi_ps),&two_colors,&pipelines[0]);
    create_pipeline(advanced_ps,sizeof(advanced_ps),&three_colors,&pipelines[1]);
    create_pipeline(ids_ps,sizeof(ids_ps),&one_color,&pipelines[2]);
    create_pipeline(invalid_ps,sizeof(invalid_ps),&one_color,&pipelines[3]);
    REQUIRE(XenoraCreateCommandSignature(device,24,1,&rejected)==E_INVALIDARG && rejected==0x1234);
    REQUIRE(XenoraCreateCommandSignature(device,20,0,&rejected)==E_INVALIDARG && rejected==0x1234);
    REQUIRE(XenoraCreateCommandSignature(device,20,1,&signature)==0);
    u64 other_device,other_signature,other_buffer;
    REQUIRE(XenoraCreateDevice(&other_device)==0);
    REQUIRE(XenoraCreateCommandSignature(other_device,20,1,&other_signature)==0);
    REQUIRE(XenoraCreateBuffer(other_device,(u64)&arguments,sizeof(arguments),&other_buffer)==0);

    u64 list=setup(pipelines[0],2,RGBA(17,33,55,255),7);
    REQUIRE(XenoraExecuteIndirect(list,other_signature,1,arg_resource,4,0,0)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,1,other_buffer,4,0,0)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,1,arg_resource,4,other_buffer,4)==E_INVALIDARG);
    REQUIRE(XenoraDestroyCommandSignature(other_signature)==0);
    REQUIRE(XenoraDestroyResource(other_buffer)==0);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,4,1,-1,1)==0);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,0,1,-1,0xffffffffu)==0);
    execute(list,1); capture(&report.direct,2,1);

    list=setup(pipelines[0],2,RGBA(17,33,55,255),7);
    REQUIRE(XenoraResourceBarrier(list,arg_resource,1,0x200)==0);
    REQUIRE(XenoraResourceBarrier(list,count_resource,1,0x200)==0);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,2,count_resource,4)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,0xfffffffffffffffcULL,count_resource,4)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,65,arg_resource,4,count_resource,4)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,4,arg_resource,4,count_resource,4)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,4,count_resource,2)==E_INVALIDARG);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,4,count_resource,4)==0);
    REQUIRE(XenoraDestroyCommandSignature(signature)!=0);
    REQUIRE(XenoraDestroyResource(arg_resource)!=0);
    REQUIRE(XenoraDestroyResource(instance_buffer)!=0);
    // Count is fetched at queue execution, not when the command is recorded.
    count_words[1]=2;
    execute(list,1); capture(&report.indirect,2,2);
    const u8 *a=(const u8 *)&report.direct,*b=(const u8 *)&report.indirect;
    for (u32 i=16;i<sizeof(struct StageReport);++i) REQUIRE(a[i]==b[i]);

    // Zero-count batches and zero-instance commands consume no load actions.
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    count_words[1]=0;
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,4,count_resource,4)==0);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,0,1,-1,0xffffffffu)==0);
    execute(list,1); unchanged();

    // Each failed submission requests visibly different load/clear values.
    // It must preserve the successful target bytes and last-frame metadata.
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    count_words[1]=4;
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,4,count_resource,4)==0);
    execute(list,0); unchanged();
    count_words[1]=2;
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,invalid_state_resource,4,count_resource,4)==0);
    execute(list,0); unchanged();
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,4,invalid_count_resource,4)==0);
    execute(list,0); unchanged();
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    // COMMON is not a wildcard for the new guest transition.
    REQUIRE(XenoraResourceBarrier(list,invalid_state_resource,0,0x200)==0);
    REQUIRE(XenoraExecuteIndirect(list,signature,3,invalid_state_resource,4,count_resource,4)==0);
    execute(list,0); unchanged();
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    REQUIRE(XenoraSetVertexBuffer(list,1,0,0,0)==0);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,2,1,-1,1)==0);
    execute(list,0); unchanged();
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,2,1,-1,4)==0);
    execute(list,0); unchanged();
    list=setup(pipelines[0],2,RGBA(255,111,222,255),99);
    arguments.records[1].start_instance=4;
    REQUIRE(XenoraExecuteIndirect(list,signature,3,arg_resource,4,count_resource,4)==0);
    execute(list,0); unchanged(); // first draw in the batch was valid; second was not
    arguments.records[1].start_instance=3;
    // A NaN generated by the pixel shader must fail before publishing any
    // native or reference attachment result.
    list=setup(pipelines[3],1,RGBA(255,111,222,255),99);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,4,1,-1,1)==0);
    execute(list,0); unchanged();

    // The derivative pass replaces t0 with the interpolated BC1 palette.
    // The previous stage exercised directly representable compressed colors.
    u64 palette;
    struct TextureDesc palette_desc={3,0,0,8,8,1,2,71,1,0,0,0,0,(u64)bc1_palette};
    __declspec(align(8)) struct ViewDesc palette_view={71,4,0x1688,0,0,2,0,0,{0,0}};
    REQUIRE(XenoraCreateTexture2DFromDesc(device,(u64)&palette_desc,&palette)==0);
    REQUIRE(XenoraCreateShaderResourceViewFromDesc(device,srv,0,palette,(u64)&palette_view)==0);
    // No-count indirect call, with a single four-instance argument record.
    list=setup(pipelines[1],3,RGBA(1,2,3,255),9);
    arguments.records[0].instance_count=4;
    REQUIRE(XenoraExecuteIndirect(list,signature,1,arg_resource,4,0,0)==0);
    execute(list,1); capture(&report.advanced,3,1);
    list=setup(pipelines[2],1,RGBA(1,2,3,255),11);
    REQUIRE(XenoraDrawIndexedInstanced(list,6,4,1,-1,1)==0);
    execute(list,1); capture(&report.ids,1,1);
    REQUIRE(XenoraDestroyCommandSignature(signature)==0);
    REQUIRE(XenoraDestroyCommandSignature(signature)!=0);
    ExitProcess(0);
}

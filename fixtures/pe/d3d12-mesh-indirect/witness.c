// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest exercising compute-generated indirect
// mesh dispatch through the desktop d3d12.dll runtime slice.
#include "shaders.h"

int _fltused = 0;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef unsigned long long u64;
typedef u64 (*Method)(u64, ...);
typedef struct { Method *vtable; } Obj;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define CHECK(cond) do { if (!(cond)) ExitProcess(__LINE__); } while (0)
#define HR(call) ((u32)(call))
#define OK(call) CHECK(HR(call) == 0)
#define IMPORT __declspec(dllimport)

IMPORT void ExitProcess(u32);
IMPORT u64 CreateEventW(u64, u32, u32, u64);
IMPORT u32 WaitForSingleObject(u64, u32);
IMPORT void CloseHandle(u64);
IMPORT u32 D3D12CreateDevice(u64, u32, const void *, Obj **);

struct Guid { u32 a; u16 b, c; u8 d[8]; };
static const struct Guid iid_device = {0x18989830, 0x1b82, 0x4ae9, {0xb5, 0x6e, 0x0e, 0x43, 0x40, 0x38, 0xe2, 0x0c}};
static const struct Guid iid_device5 = {0x8b4f173b, 0x2fea, 0x4b80, {0x8f, 0x58, 0x43, 0x07, 0x19, 0x1a, 0xb9, 0x5d}};
static const struct Guid iid_device6 = {0xc70b221b, 0x40e4, 0x4a17, {0x89, 0xaf, 0x02, 0x5a, 0x07, 0x27, 0xa6, 0xdc}};
static const struct Guid iid_device7 = {0x5c014b53, 0x68a1, 0x4b9b, {0x8b, 0xd1, 0xdd, 0x60, 0x46, 0xb9, 0x35, 0x8b}};
static const struct Guid iid_queue = {0x0ece3e5c, 0x7a3c, 0x4251, {0x8e, 0x22, 0x72, 0xa5, 0xbe, 0x04, 0xf8, 0x12}};
static const struct Guid iid_allocator = {0x61026402, 0x9062, 0x4038, {0xa5, 0x7b, 0x45, 0xee, 0x1a, 0x57, 0x96, 0xa9}};
static const struct Guid iid_list = {0x5b276e6a, 0xbd86, 0x4d19, {0xbf, 0x52, 0xb5, 0xe5, 0x44, 0x98, 0x7f, 0x29}};
static const struct Guid iid_list4 = {0x8754318e, 0xd3a9, 0x4541, {0x98, 0xcf, 0x64, 0x5b, 0x50, 0xdc, 0x48, 0x74}};
static const struct Guid iid_list6 = {0xc3827890, 0xe548, 0x4cfa, {0x96, 0xcf, 0x56, 0x89, 0xa9, 0x37, 0x0f, 0x80}};
static const struct Guid iid_fence = {0xa4685904, 0xfecd, 0x4094, {0x8e, 0xc5, 0x73, 0xf5, 0x60, 0x37, 0xfb, 0x5e}};
static const struct Guid iid_root = {0xc554917a, 0x539a, 0x4ef0, {0x83, 0x38, 0x84, 0xdb, 0xd7, 0x35, 0x44, 0x22}};
static const struct Guid iid_pso = {0x765ac71f, 0xb0e9, 0x4953, {0xa8, 0x80, 0x4b, 0xb4, 0x24, 0x22, 0x36, 0x99}};
static const struct Guid iid_resource = {0x696423cd, 0x7c4c, 0x4ec1, {0x8c, 0x53, 0xbe, 0xeb, 0x01, 0x48, 0x59, 0x20}};
static const struct Guid iid_heap = {0x8e2f811b, 0x4527, 0x4247, {0x9e, 0x76, 0x3d, 0x4c, 0x8b, 0xbd, 0x1e, 0x8b}};
static const struct Guid iid_signature = {0xc36a797c, 0xec80, 0x4f0a, {0x89, 0x85, 0xa7, 0xb2, 0x47, 0x50, 0x82, 0xd1}};

struct HeapProps { u32 type, cpupage, mempools, visible; u64 creation_node, node_mask; };
struct ResourceDesc {
    u32 dimension; u32 alignment_lo; u64 width; u32 height;
    u16 depth, mips; u32 format; u32 sample_count, sample_quality;
    u32 layout; u32 flags; u32 pad;
};
struct QueueDesc { u32 type; int priority; u32 flags, node_mask; };
struct ComputePso {
    Obj *root;
    const void *shader;
    u64 shader_len;
    u64 node_mask, cached_ptr, cached_len, flags;
};
struct Barrier {
    u32 kind, flags;
    Obj *resource;
    u32 subresource, before, after, pad;
};
struct HeapDesc { u32 type, count, flags, node_mask; };
struct SamplerDesc {
    u32 filter, address_u, address_v, address_w;
    float mip_lod_bias; u32 max_anisotropy, comparison_func;
    float border[4]; float min_lod, max_lod;
};
struct TexCopyLoc {
    Obj *res; u32 type, pad;
    u64 offset; u32 format, width, height, depth, rowpitch;
};
struct RayGeometryDesc {
    u32 type, flags; u64 transform;
    u32 index_format, vertex_format, index_count, vertex_count;
    u64 index_buffer, vertex_buffer, vertex_stride;
};
struct RayBuildDesc {
    u64 dest;
    u32 inputs_type, inputs_flags, inputs_count, inputs_layout;
    u64 inputs_descs;
    u64 source;
    u64 scratch;
};
struct PipelineStreamDesc { u64 size; void *stream; };
struct CommandSigDesc { u32 stride, count; void *args; u32 node, pad; };
struct IndirectArg { u32 type, root, second, third; };

static void *memset(void *d, int c, u64 n) {
    u8 *p = d;
    while (n--) *p++ = (u8)c;
    return d;
}

int entry(void) {
    Obj *dev = 0;
    OK(D3D12CreateDevice(0, 0xc000u, &iid_device, &dev));
    CHECK(dev != 0);
    Obj *dev5 = 0;
    OK(CALL(dev, 0, &iid_device5, &dev5));
    CHECK(dev5 != 0);
    Obj *dev6 = 0, *dev7 = 0;
    OK(CALL(dev, 0, &iid_device6, &dev6));
    OK(CALL(dev, 0, &iid_device7, &dev7));
    CHECK(dev6 != 0 && dev7 != 0);

    struct QueueDesc qdesc = {0, 0, 0, 0};
    Obj *queue = 0;
    OK(CALL(dev, 8, &qdesc, &iid_queue, &queue));
    Obj *alloc = 0;
    OK(CALL(dev, 9, 0ULL, &iid_allocator, &alloc));
    Obj *fence = 0;
    OK(CALL(dev, 36, 0ULL, &iid_fence, &fence));
    Obj *list = 0;
    OK(CALL(dev, 12, 0ULL, 0ULL, alloc, 0ULL, &iid_list, &list));
    CHECK(queue && alloc && fence && list);
    Obj *list6 = 0;
    OK(CALL(list, 0, &iid_list6, &list6));
    CHECK(list6 != 0);
    Obj *list4 = 0;
    OK(CALL(list, 0, &iid_list4, &list4));
    CHECK(list4 != 0);

    Obj *mesh_root = 0;
    OK(CALL(dev, 16, 0ULL, bindless_empty_rts0_blob, (u64)sizeof(bindless_empty_rts0_blob), &iid_root, &mesh_root));
    Obj *compute_root = 0;
    OK(CALL(dev, 16, 0ULL, direct_uav_rts0_blob, (u64)sizeof(direct_uav_rts0_blob), &iid_root, &compute_root));
    CHECK(mesh_root && compute_root);

    struct ComputePso compute_desc;
    memset(&compute_desc, 0, sizeof(compute_desc));
    compute_desc.root = compute_root;
    compute_desc.shader = indirect_args_compute_dxil;
    compute_desc.shader_len = sizeof(indirect_args_compute_dxil);
    Obj *compute_pso = 0;
    OK(CALL(dev, 11, &compute_desc, &iid_pso, &compute_pso));
    CHECK(compute_pso != 0);

    Obj *ray_root = 0;
    OK(CALL(dev, 16, 0ULL, ray_srv_uav_rts0_blob, (u64)sizeof(ray_srv_uav_rts0_blob), &iid_root, &ray_root));
    CHECK(ray_root != 0);
    struct ComputePso ray_compute_desc;
    memset(&ray_compute_desc, 0, sizeof(ray_compute_desc));
    ray_compute_desc.root = ray_root;
    ray_compute_desc.shader = rayquery_compute_dxil;
    ray_compute_desc.shader_len = sizeof(rayquery_compute_dxil);
    Obj *ray_pso = 0;
    OK(CALL(dev, 11, &ray_compute_desc, &iid_pso, &ray_pso));
    CHECK(ray_pso != 0);
    ray_compute_desc.shader = rayquery_nonopaque_compute_dxil;
    ray_compute_desc.shader_len = sizeof(rayquery_nonopaque_compute_dxil);
    Obj *ray_nonopaque_pso = 0;
    OK(CALL(dev, 11, &ray_compute_desc, &iid_pso, &ray_nonopaque_pso));
    CHECK(ray_nonopaque_pso != 0);

    // D3D12 pipeline-state stream: root signature, AS, MS, PS and one RGBA8
    // render-target format. Every record starts at an eight-byte boundary.
    static u64 stream[17] __attribute__((aligned(8)));
    memset(stream, 0, sizeof(stream));
    stream[0] = 0;
    stream[1] = (u64)mesh_root;
    stream[2] = 24;
    stream[3] = (u64)amplification_dxil;
    stream[4] = sizeof(amplification_dxil);
    stream[5] = 25;
    stream[6] = (u64)mesh_dxil;
    stream[7] = sizeof(mesh_dxil);
    stream[8] = 2;
    stream[9] = (u64)mesh_pixel_dxil;
    stream[10] = sizeof(mesh_pixel_dxil);
    stream[11] = 15;
    stream[12] = 28;
    stream[16] = 1;
    struct PipelineStreamDesc mesh_desc = {sizeof(stream), stream};
    Obj *mesh_pso = 0;
    OK(CALL(dev5, 47, &mesh_desc, &iid_pso, &mesh_pso));
    CHECK(mesh_pso != 0);

    struct HeapProps upload_heap = {2, 0, 0, 0, 0, 0};
    struct HeapProps default_heap = {1, 0, 0, 0, 0, 0};
    struct HeapProps readback_heap = {3, 0, 0, 0, 0, 0};
    struct ResourceDesc buf;
    memset(&buf, 0, sizeof(buf));
    buf.dimension = 0;
    buf.height = 1;
    buf.depth = 1;
    buf.mips = 1;
    buf.sample_count = 1;
    buf.layout = 1;
    struct ResourceDesc arg_desc = buf;
    arg_desc.width = 1024;
    Obj *arguments = 0, *arg_readback = 0;
    OK(CALL(dev, 27, &default_heap, 0ULL, &arg_desc, 0x8ULL, 0ULL, &iid_resource, &arguments));
    OK(CALL(dev, 27, &readback_heap, 0ULL, &arg_desc, 0x400ULL, 0ULL, &iid_resource, &arg_readback));
    CHECK(arguments && arg_readback);
    u64 arguments_va = CALL(arguments, 11, 0ULL);
    CHECK(arguments_va != 0);

    struct ResourceDesc tex;
    memset(&tex, 0, sizeof(tex));
    tex.dimension = 2;
    tex.width = 8;
    tex.height = 8;
    tex.depth = 1;
    tex.mips = 1;
    tex.format = 28;
    tex.sample_count = 1;
    Obj *target = 0, *target_direct = 0;
    OK(CALL(dev, 27, &default_heap, 0ULL, &tex, 0ULL, 0ULL, &iid_resource, &target));
    OK(CALL(dev, 27, &default_heap, 0ULL, &tex, 0ULL, 0ULL, &iid_resource, &target_direct));
    CHECK(target && target_direct);

    struct ResourceDesc material_tex;
    memset(&material_tex, 0, sizeof(material_tex));
    material_tex.dimension = 2;
    material_tex.width = 4;
    material_tex.height = 4;
    material_tex.depth = 1;
    material_tex.mips = 1;
    material_tex.format = 28;
    material_tex.sample_count = 1;
    Obj *texture_red = 0, *texture_blue = 0;
    OK(CALL(dev, 27, &upload_heap, 0ULL, &material_tex, 0x2c3ULL, 0ULL, &iid_resource, &texture_red));
    OK(CALL(dev, 27, &upload_heap, 0ULL, &material_tex, 0x2c3ULL, 0ULL, &iid_resource, &texture_blue));
    CHECK(texture_red && texture_blue);
    u8 *red_pixels = 0, *blue_pixels = 0;
    OK(CALL(texture_red, 8, 0ULL, 0ULL, &red_pixels));
    OK(CALL(texture_blue, 8, 0ULL, 0ULL, &blue_pixels));
    CHECK(red_pixels != 0 && blue_pixels != 0);
    for (u32 pixel = 0; pixel < 16; ++pixel) {
        red_pixels[pixel * 4 + 0] = 255;
        red_pixels[pixel * 4 + 1] = 0;
        red_pixels[pixel * 4 + 2] = 0;
        red_pixels[pixel * 4 + 3] = 255;
        blue_pixels[pixel * 4 + 0] = 0;
        blue_pixels[pixel * 4 + 1] = 0;
        blue_pixels[pixel * 4 + 2] = 255;
        blue_pixels[pixel * 4 + 3] = 255;
    }
    CALL(texture_red, 9, 0ULL, 0ULL);
    CALL(texture_blue, 9, 0ULL, 0ULL);

    struct HeapDesc srvh = {0, 2, 1, 0};
    struct HeapDesc samplerh = {1, 1, 1, 0};
    Obj *srv_heap = 0, *sampler_heap = 0;
    OK(CALL(dev, 14, &srvh, &iid_heap, &srv_heap));
    OK(CALL(dev, 14, &samplerh, &iid_heap, &sampler_heap));
    CHECK(srv_heap && sampler_heap);
    u64 srv_cpu = CALL(srv_heap, 9, 0ULL);
    u64 sampler_cpu = CALL(sampler_heap, 9, 0ULL);
    u64 srv_increment = CALL(dev, 15, 0ULL);
    CHECK(srv_cpu != 0 && sampler_cpu != 0 && srv_increment == 32);
    CALL(dev, 18, (u64)texture_red, 0ULL, srv_cpu);
    CALL(dev, 18, (u64)texture_blue, 0ULL, srv_cpu + srv_increment);
    struct SamplerDesc sampler_desc;
    memset(&sampler_desc, 0, sizeof(sampler_desc));
    sampler_desc.filter = 0;
    sampler_desc.address_u = 3;
    sampler_desc.address_v = 3;
    sampler_desc.address_w = 3;
    OK(CALL(dev, 22, &sampler_desc, sampler_cpu));

    struct HeapDesc rtvh = {2, 1, 0, 0};
    Obj *rtv_heap = 0, *rtv_heap_direct = 0;
    OK(CALL(dev, 14, &rtvh, &iid_heap, &rtv_heap));
    OK(CALL(dev, 14, &rtvh, &iid_heap, &rtv_heap_direct));
    CHECK(rtv_heap && rtv_heap_direct);
    u64 rtv = CALL(rtv_heap, 9, 0ULL);
    u64 rtv_direct = CALL(rtv_heap_direct, 9, 0ULL);
    CHECK(rtv != 0 && rtv_direct != 0);
    CALL(dev, 20, (u64)target, 0ULL, rtv);
    CALL(dev, 20, (u64)target_direct, 0ULL, rtv_direct);
    struct ResourceDesc texread_desc = buf;
    texread_desc.width = 2048;
    struct ResourceDesc count_desc = buf;
    count_desc.width = 4;
    Obj *count_zero = 0;
    OK(CALL(dev, 27, &upload_heap, 0ULL, &count_desc, 0x2c3ULL, 0ULL, &iid_resource, &count_zero));
    CHECK(count_zero != 0);
    u32 *count_init = 0;
    OK(CALL(count_zero, 8, 0ULL, 0ULL, &count_init));
    CHECK(count_init != 0);
    count_init[0] = 0;
    CALL(count_zero, 9, 0ULL, 0ULL);
    Obj *texread = 0, *texread_direct = 0;
    OK(CALL(dev, 27, &readback_heap, 0ULL, &texread_desc, 0x400ULL, 0ULL, &iid_resource, &texread));
    struct ResourceDesc texread_direct_desc = texread_desc;
    texread_direct_desc.width = 4096;
    OK(CALL(dev, 27, &readback_heap, 0ULL, &texread_direct_desc, 0x400ULL, 0ULL, &iid_resource, &texread_direct));
    CHECK(texread && texread_direct);

    struct ResourceDesc raybuf = buf;
    raybuf.width = 8192;
    struct ResourceDesc smallbuf = buf;
    smallbuf.width = 128;
    struct ResourceDesc vertexbuf = buf;
    vertexbuf.width = 64;
    Obj *vertices_initial = 0, *vertices_updated = 0;
    Obj *blas = 0, *blas_scratch = 0, *tlas = 0, *tlas_scratch = 0;
    Obj *instances_initial = 0, *instances_updated = 0;
    Obj *ray_output_initial = 0, *ray_output_updated = 0, *ray_output_nonopaque = 0, *ray_readback = 0;
    OK(CALL(dev, 27, &upload_heap, 0ULL, &vertexbuf, 0x2c3ULL, 0ULL, &iid_resource, &vertices_initial));
    OK(CALL(dev, 27, &upload_heap, 0ULL, &vertexbuf, 0x2c3ULL, 0ULL, &iid_resource, &vertices_updated));
    smallbuf.width = 512;
    OK(CALL(dev, 27, &default_heap, 0ULL, &smallbuf, 0x8ULL, 0ULL, &iid_resource, &blas));
    OK(CALL(dev, 27, &default_heap, 0ULL, &smallbuf, 0x8ULL, 0ULL, &iid_resource, &blas_scratch));
    OK(CALL(dev, 27, &default_heap, 0ULL, &smallbuf, 0x8ULL, 0ULL, &iid_resource, &tlas));
    OK(CALL(dev, 27, &default_heap, 0ULL, &smallbuf, 0x8ULL, 0ULL, &iid_resource, &tlas_scratch));
    smallbuf.width = 128;
    OK(CALL(dev, 27, &upload_heap, 0ULL, &smallbuf, 0x2c3ULL, 0ULL, &iid_resource, &instances_initial));
    OK(CALL(dev, 27, &upload_heap, 0ULL, &smallbuf, 0x2c3ULL, 0ULL, &iid_resource, &instances_updated));
    OK(CALL(dev, 27, &default_heap, 0ULL, &raybuf, 0x8ULL, 0ULL, &iid_resource, &ray_output_initial));
    OK(CALL(dev, 27, &default_heap, 0ULL, &raybuf, 0x8ULL, 0ULL, &iid_resource, &ray_output_updated));
    OK(CALL(dev, 27, &default_heap, 0ULL, &raybuf, 0x8ULL, 0ULL, &iid_resource, &ray_output_nonopaque));
    OK(CALL(dev, 27, &readback_heap, 0ULL, &raybuf, 0x400ULL, 0ULL, &iid_resource, &ray_readback));
    CHECK(vertices_initial && vertices_updated && blas && blas_scratch && tlas && tlas_scratch);
    CHECK(instances_initial && instances_updated && ray_output_initial && ray_output_updated && ray_output_nonopaque && ray_readback);

    float *vi = 0, *vu = 0;
    OK(CALL(vertices_initial, 8, 0ULL, 0ULL, &vi));
    OK(CALL(vertices_updated, 8, 0ULL, 0ULL, &vu));
    CHECK(vi != 0 && vu != 0);
    const float initial_triangle[9] = {-1.0f, -1.0f, 0.0f, 1.0f, -1.0f, 0.0f, 0.0f, 1.0f, 0.0f};
    const float updated_triangle[9] = {-1.0f, -1.0f, 0.5f, 1.0f, -1.0f, 0.5f, 0.0f, 1.0f, 0.5f};
    for (u32 n = 0; n < 9; ++n) {
        vi[n] = initial_triangle[n];
        vu[n] = updated_triangle[n];
    }
    CALL(vertices_initial, 9, 0ULL, 0ULL);
    CALL(vertices_updated, 9, 0ULL, 0ULL);

    u64 blas_va = CALL(blas, 11, 0ULL);
    u64 blas_scratch_va = CALL(blas_scratch, 11, 0ULL);
    u64 tlas_va = CALL(tlas, 11, 0ULL);
    u64 tlas_scratch_va = CALL(tlas_scratch, 11, 0ULL);
    u64 instances_initial_va = CALL(instances_initial, 11, 0ULL);
    u64 instances_updated_va = CALL(instances_updated, 11, 0ULL);
    u64 vertex_initial_va = CALL(vertices_initial, 11, 0ULL);
    u64 vertex_updated_va = CALL(vertices_updated, 11, 0ULL);
    u64 ray_output_initial_va = CALL(ray_output_initial, 11, 0ULL);
    u64 ray_output_updated_va = CALL(ray_output_updated, 11, 0ULL);
    u64 ray_output_nonopaque_va = CALL(ray_output_nonopaque, 11, 0ULL);
    CHECK(blas_va && blas_scratch_va && tlas_va && tlas_scratch_va && instances_initial_va && instances_updated_va);
    CHECK(vertex_initial_va && vertex_updated_va && ray_output_initial_va && ray_output_updated_va && ray_output_nonopaque_va);

    u8 *instance_ptr = 0;
    OK(CALL(instances_initial, 8, 0ULL, 0ULL, &instance_ptr));
    CHECK(instance_ptr != 0);
    for (u32 instance = 0; instance < 2; ++instance) {
        float *row = (float *)(instance_ptr + instance * 64);
        row[0] = 1.0f; row[1] = 0.0f; row[2] = 0.0f; row[3] = instance == 0 ? 10.0f : 0.0f;
        row[4] = 0.0f; row[5] = 1.0f; row[6] = 0.0f; row[7] = 0.0f;
        row[8] = 0.0f; row[9] = 0.0f; row[10] = 1.0f; row[11] = 0.0f;
        *(u32 *)(instance_ptr + instance * 64 + 48) = 0xff000000u;
        *(u32 *)(instance_ptr + instance * 64 + 52) = 0;
        *(u64 *)(instance_ptr + instance * 64 + 56) = blas_va;
    }
    CALL(instances_initial, 9, 0ULL, 0ULL);
    instance_ptr = 0;
    OK(CALL(instances_updated, 8, 0ULL, 0ULL, &instance_ptr));
    CHECK(instance_ptr != 0);
    for (u32 instance = 0; instance < 2; ++instance) {
        float *row = (float *)(instance_ptr + instance * 64);
        row[0] = 1.0f; row[1] = 0.0f; row[2] = 0.0f; row[3] = instance == 0 ? 0.0f : 10.0f;
        row[4] = 0.0f; row[5] = 1.0f; row[6] = 0.0f; row[7] = 0.0f;
        row[8] = 0.0f; row[9] = 0.0f; row[10] = 1.0f; row[11] = 0.0f;
        *(u32 *)(instance_ptr + instance * 64 + 48) = 0xff000000u;
        *(u32 *)(instance_ptr + instance * 64 + 52) = 0;
        *(u64 *)(instance_ptr + instance * 64 + 56) = blas_va;
    }
    CALL(instances_updated, 9, 0ULL, 0ULL);

    static struct IndirectArg indirect_arg = {10, 0, 0, 0};
    struct CommandSigDesc sigdesc = {12, 1, &indirect_arg, 0, 0};
    Obj *signature = 0;
    OK(CALL(dev, 41, &sigdesc, 0ULL, &iid_signature, &signature));
    CHECK(signature != 0);
    struct CommandSigDesc bad_sigdesc = {8, 1, &indirect_arg, 0, 0};
    Obj *bad_signature = 0;
    CHECK(HR(CALL(dev, 41, &bad_sigdesc, 0ULL, &iid_signature, &bad_signature)) != 0);
    CHECK(bad_signature == 0);

    CALL(list, 25, (u64)compute_pso);
    CALL(list, 29, (u64)compute_root);
    CALL(list, 41, 0ULL, arguments_va); // SetComputeRootUnorderedAccessView
    CALL(list, 14, 1ULL, 1ULL, 1ULL); // Dispatch
    CALL(list, 25, (u64)mesh_pso);
    Obj *shader_heaps[2] = {srv_heap, sampler_heap};
    CALL(list, 28, 2ULL, shader_heaps); // SetDescriptorHeaps
    struct Barrier to_rt = {0, 0, target, 0, 0, 0x4, 0};
    CALL(list, 26, 1ULL, &to_rt);
    u64 rts[1] = {rtv};
    CALL(list, 46, 1ULL, rts, 0ULL, 0ULL); // OMSetRenderTargets
    CALL(list, 59, (u64)signature, 4ULL, (u64)arguments, 256ULL, (u64)arguments, 0ULL); // ExecuteIndirect
    struct Barrier target_copy = {0, 0, target, 0, 0x4, 0x200, 0};
    CALL(list, 26, 1ULL, &target_copy);
    struct Barrier args_copy = {0, 0, arguments, 0, 0x8, 0x200, 0};
    CALL(list, 26, 1ULL, &args_copy);
    CALL(list, 15, (u64)arg_readback, 0ULL, (u64)arguments, 0ULL, 1024ULL); // CopyBufferRegion
    struct TexCopyLoc dstloc = {texread, 2, 0, 0, 28, 8, 8, 1, 256};
    struct TexCopyLoc srcloc;
    memset(&srcloc, 0, sizeof(srcloc));
    srcloc.res = target;
    srcloc.type = 1;
    CALL(list, 16, &dstloc, 0ULL, 0ULL, 0ULL, &srcloc, 0ULL); // CopyTextureRegion
    struct Barrier direct_rt = {0, 0, target_direct, 0, 0, 0x4, 0};
    CALL(list, 26, 1ULL, &direct_rt);
    u64 rts_direct[1] = {rtv_direct};
    CALL(list, 46, 1ULL, rts_direct, 0ULL, 0ULL);
    CALL(list, 59, (u64)signature, 1ULL, (u64)arguments, 256ULL, (u64)count_zero, 0ULL);
    struct Barrier zero_copy = {0, 0, target_direct, 0, 0x4, 0x200, 0};
    CALL(list, 26, 1ULL, &zero_copy);
    struct TexCopyLoc dstloc_zero = {texread_direct, 2, 0, 0, 28, 8, 8, 1, 256};
    struct TexCopyLoc srcloc_zero;
    memset(&srcloc_zero, 0, sizeof(srcloc_zero));
    srcloc_zero.res = target_direct;
    srcloc_zero.type = 1;
    CALL(list, 16, &dstloc_zero, 0ULL, 0ULL, 0ULL, &srcloc_zero, 0ULL);
    struct Barrier direct_back = {0, 0, target_direct, 0, 0x200, 0x4, 0};
    CALL(list, 26, 1ULL, &direct_back);
    CALL(list, 46, 1ULL, rts_direct, 0ULL, 0ULL);
    CALL(list6, 79, 3ULL, 1ULL, 1ULL); // ID3D12GraphicsCommandList6::DispatchMesh
    struct Barrier direct_copy = {0, 0, target_direct, 0, 0x4, 0x200, 0};
    CALL(list, 26, 1ULL, &direct_copy);
    struct TexCopyLoc dstloc_direct = {texread_direct, 2, 0, 2048, 28, 8, 8, 1, 256};
    struct TexCopyLoc srcloc_direct;
    memset(&srcloc_direct, 0, sizeof(srcloc_direct));
    srcloc_direct.res = target_direct;
    srcloc_direct.type = 1;
    CALL(list, 16, &dstloc_direct, 0ULL, 0ULL, 0ULL, &srcloc_direct, 0ULL);

    struct RayGeometryDesc ray_geometry_initial;
    memset(&ray_geometry_initial, 0, sizeof(ray_geometry_initial));
    ray_geometry_initial.type = 0; // triangles
    ray_geometry_initial.flags = 0; // non-opaque; the first query forces opacity
    ray_geometry_initial.vertex_format = 6; // R32G32B32_FLOAT
    ray_geometry_initial.vertex_count = 3;
    ray_geometry_initial.vertex_buffer = vertex_initial_va;
    ray_geometry_initial.vertex_stride = 12;
    struct RayGeometryDesc ray_geometry_updated = ray_geometry_initial;
    ray_geometry_updated.vertex_buffer = vertex_updated_va;

    struct RayBuildDesc blas_build;
    memset(&blas_build, 0, sizeof(blas_build));
    blas_build.dest = blas_va;
    blas_build.inputs_type = 1; // bottom level
    blas_build.inputs_flags = 1; // allow update
    blas_build.inputs_count = 1;
    blas_build.inputs_descs = (u64)&ray_geometry_initial;
    blas_build.scratch = blas_scratch_va;
    CALL(list4, 72, &blas_build); // BuildRaytracingAccelerationStructure

    struct RayBuildDesc tlas_build;
    memset(&tlas_build, 0, sizeof(tlas_build));
    tlas_build.dest = tlas_va;
    tlas_build.inputs_type = 0; // top level
    tlas_build.inputs_flags = 1; // allow update
    tlas_build.inputs_count = 2;
    tlas_build.inputs_descs = instances_initial_va;
    tlas_build.scratch = tlas_scratch_va;
    CALL(list4, 72, &tlas_build);

    CALL(list4, 25, (u64)ray_pso);
    CALL(list4, 29, (u64)ray_root);
    CALL(list4, 39, 0ULL, tlas_va); // SetComputeRootShaderResourceView
    CALL(list4, 41, 1ULL, ray_output_initial_va); // SetComputeRootUnorderedAccessView
    CALL(list4, 14, 1ULL, 1ULL, 1ULL); // Dispatch

    struct RayBuildDesc blas_refit;
    memset(&blas_refit, 0, sizeof(blas_refit));
    blas_refit.dest = blas_va;
    blas_refit.inputs_type = 1;
    blas_refit.inputs_flags = 0x21; // allow update | perform update
    blas_refit.inputs_count = 1;
    blas_refit.inputs_descs = (u64)&ray_geometry_updated;
    blas_refit.source = blas_va;
    blas_refit.scratch = blas_scratch_va;
    CALL(list4, 72, &blas_refit);

    struct RayBuildDesc tlas_update;
    memset(&tlas_update, 0, sizeof(tlas_update));
    tlas_update.dest = tlas_va;
    tlas_update.inputs_type = 0;
    tlas_update.inputs_flags = 0x21;
    tlas_update.inputs_count = 2;
    tlas_update.inputs_descs = instances_updated_va;
    tlas_update.source = tlas_va;
    tlas_update.scratch = tlas_scratch_va;
    CALL(list4, 72, &tlas_update);
    CALL(list4, 41, 1ULL, ray_output_updated_va);
    CALL(list4, 14, 1ULL, 1ULL, 1ULL);

    CALL(list4, 25, (u64)ray_nonopaque_pso);
    CALL(list4, 41, 1ULL, ray_output_nonopaque_va);
    CALL(list4, 14, 1ULL, 1ULL, 1ULL);

    struct Barrier rayout0_copy = {0, 0, ray_output_initial, 0, 0x8, 0x200, 0};
    struct Barrier rayout1_copy = {0, 0, ray_output_updated, 0, 0x8, 0x200, 0};
    struct Barrier rayout2_copy = {0, 0, ray_output_nonopaque, 0, 0x8, 0x200, 0};
    CALL(list, 26, 1ULL, &rayout0_copy);
    CALL(list, 26, 1ULL, &rayout1_copy);
    CALL(list, 26, 1ULL, &rayout2_copy);
    CALL(list, 15, (u64)ray_readback, 0ULL, (u64)ray_output_initial, 0ULL, 2048ULL);
    CALL(list, 15, (u64)ray_readback, 2048ULL, (u64)ray_output_updated, 0ULL, 2048ULL);
    CALL(list, 15, (u64)ray_readback, 4096ULL, (u64)ray_output_nonopaque, 0ULL, 1024ULL);
    OK(CALL(list, 9, 0ULL));

    Obj *lists[1] = {list};
    OK(CALL(queue, 10, 1ULL, lists));
    OK(CALL(queue, 14, (u64)fence, 1ULL));
    u64 event = CreateEventW(0, 0, 0, 0);
    CHECK(event != 0);
    OK(CALL(fence, 9, 1ULL, event));
    CHECK(WaitForSingleObject(event, 5000) == 0);
    CloseHandle(event);

    u32 *arg_words = 0;
    OK(CALL(arg_readback, 8, 0ULL, 0ULL, &arg_words));
    CHECK(arg_words != 0);
    CHECK(arg_words[0] == 1);
    CHECK(arg_words[64] == 3 && arg_words[65] == 1 && arg_words[66] == 1);
    CALL(arg_readback, 9, 0ULL, 0ULL);

    u8 *pixels = 0;
    OK(CALL(texread, 8, 0ULL, 0ULL, &pixels));
    CHECK(pixels != 0);
    u32 covered = 0;
    for (u32 y = 0; y < 8; ++y) {
        for (u32 x = 0; x < 8; ++x) {
            if (pixels[y * 256 + x * 4 + 3] == 255) ++covered;
        }
    }
    CHECK(covered == 18);
    u8 *sample = pixels + 4 * 256 + 2 * 4;
    CHECK(sample[0] == 255 && sample[1] == 0 && sample[2] == 0 && sample[3] == 255);
    u8 *sample_right = pixels + 4 * 256 + 6 * 4;
    CHECK(sample_right[0] == 0 && sample_right[1] == 0 && sample_right[2] == 255 && sample_right[3] == 255);
    CALL(texread, 9, 0ULL, 0ULL);

    u8 *pixels_direct = 0;
    OK(CALL(texread_direct, 8, 0ULL, 0ULL, &pixels_direct));
    CHECK(pixels_direct != 0);
    covered = 0;
    for (u32 y = 0; y < 8; ++y) {
        for (u32 x = 0; x < 8; ++x) {
            if (pixels_direct[y * 256 + x * 4 + 3] == 255) ++covered;
        }
    }
    CHECK(covered == 0);
    pixels_direct += 2048;
    covered = 0;
    for (u32 y = 0; y < 8; ++y) {
        for (u32 x = 0; x < 8; ++x) {
            if (pixels_direct[y * 256 + x * 4 + 3] == 255) ++covered;
        }
    }
    CHECK(covered == 18);
    sample = pixels_direct + 4 * 256 + 2 * 4;
    CHECK(sample[0] == 255 && sample[1] == 0 && sample[2] == 0 && sample[3] == 255);
    sample_right = pixels_direct + 4 * 256 + 6 * 4;
    CHECK(sample_right[0] == 0 && sample_right[1] == 0 && sample_right[2] == 255 && sample_right[3] == 255);
    CALL(texread_direct, 9, 0ULL, 0ULL);

    u32 *ray_words = 0;
    OK(CALL(ray_readback, 8, 0ULL, 0ULL, &ray_words));
    CHECK(ray_words != 0);
    for (u32 lane = 0; lane < 32; ++lane) {
        u32 *w = ray_words + lane * 16;
        CHECK(w[0] == 0 && w[1] == 1 && w[2] == 0x3f800000u);
        CHECK(w[3] == 0x3e800000u && w[4] == 0x3f000000u && w[5] == 0);
        CHECK(w[6] == 1 && w[7] == 1);
        CHECK(w[8] == 0 && w[9] == 0 && w[10] == 0x3f800000u);
        CHECK(w[11] == 0 && w[12] == 0 && w[13] == 0xbf800000u);
        CHECK(w[14] == 0 && w[15] == 0x5150u);
    }
    for (u32 lane = 0; lane < 32; ++lane) {
        u32 *w = ray_words + 512 + lane * 16;
        CHECK(w[0] == 0 && w[1] == 1 && w[2] == 0x3f000000u);
        CHECK(w[3] == 0x3e800000u && w[4] == 0x3f000000u && w[5] == 0);
        CHECK(w[6] == 0 && w[7] == 1);
        CHECK(w[8] == 0 && w[9] == 0 && w[10] == 0x3f800000u);
        CHECK(w[11] == 0 && w[12] == 0 && w[13] == 0xbf800000u);
        CHECK(w[14] == 0 && w[15] == 0x5150u);
    }
    for (u32 lane = 0; lane < 32; ++lane) {
        u32 *w = ray_words + 1024 + lane * 8;
        u32 committed = (lane & 1) == 0;
        CHECK(w[0] == 1 && w[1] == 0 && w[2] == 0);
        CHECK(w[3] == committed);
        CHECK(w[4] == (committed ? 0x3f000000u : 0));
        CHECK(w[5] == 0);
        CHECK(w[6] == 0);
        CHECK(w[7] == 0x5250u);
    }
    CALL(ray_readback, 9, 0ULL, 0ULL);

    ExitProcess(66);
    return 66;
}

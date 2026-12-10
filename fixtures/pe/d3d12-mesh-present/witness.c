// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest proving the strongest production
// graphics composition: a native-capable mesh-shader pipeline rasterizes
// into the physical back buffer of a DXGI swapchain created on a D3D12
// command queue, the rendered pixels are copied out and verified guest-side
// against an independent analytic triangle oracle, and the verified frame
// is presented. Exit 66 is reached only when every stage succeeds and every
// pixel matches the oracle exactly.

int _fltused = 0;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef unsigned long long u64;
typedef long long i64;
typedef u64 (*Method)(u64, ...);
typedef struct { Method *vtable; } Obj;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) ((obj)->vtable[2]((u64)(obj), 0ULL))
#define CHECK(cond) do { if (!(cond)) ExitProcess(__LINE__); } while (0)
#define HR(call) ((u32)(call))
#define OK(call) CHECK(HR(call) == 0)
#define IMPORT __declspec(dllimport)

IMPORT void ExitProcess(u32);
IMPORT u64 CreateEventW(u64, u32, u32, u64);
IMPORT u32 WaitForSingleObject(u64, u32);
IMPORT void CloseHandle(u64);
IMPORT u16 RegisterClassExW(const void *);
IMPORT u64 CreateWindowExW(u32, const u16 *, const u16 *, u32, int, int, int, int, u64, u64, u64, void *);
IMPORT i64 DefWindowProcW(u64, u32, u64, i64);
IMPORT u32 CreateDXGIFactory2(u32, const void *, Obj **);
IMPORT u32 D3D12CreateDevice(u64, u32, const void *, Obj **);

#include "shaders.h"

struct Guid { u32 a; u16 b, c; u8 d[8]; };
static const struct Guid iid_factory4 = {0x1bc6ea02, 0xef36, 0x464f, {0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a}};
static const struct Guid iid_device = {0x18989830, 0x1b82, 0x4ae9, {0xb5, 0x6e, 0x0e, 0x43, 0x40, 0x38, 0xe2, 0x0c}};
static const struct Guid iid_device5 = {0x8b4f173b, 0x2fea, 0x4b80, {0x8f, 0x58, 0x43, 0x07, 0x19, 0x1a, 0xb9, 0x5d}};
static const struct Guid iid_queue = {0x0ece3e5c, 0x7a3c, 0x4251, {0x8e, 0x22, 0x72, 0xa5, 0xbe, 0x04, 0xf8, 0x12}};
static const struct Guid iid_allocator = {0x61026402, 0x9062, 0x4038, {0xa5, 0x7b, 0x45, 0xee, 0x1a, 0x57, 0x96, 0xa9}};
static const struct Guid iid_list = {0x5b276e6a, 0xbd86, 0x4d19, {0xbf, 0x52, 0xb5, 0xe5, 0x44, 0x98, 0x7f, 0x29}};
static const struct Guid iid_list6 = {0xc3827890, 0xe548, 0x4cfa, {0x96, 0xcf, 0x56, 0x89, 0xa9, 0x37, 0x0f, 0x80}};
static const struct Guid iid_fence = {0xa4685904, 0xfecd, 0x4094, {0x8e, 0xc5, 0x73, 0xf5, 0x60, 0x37, 0xfb, 0x5e}};
static const struct Guid iid_root = {0xc554917a, 0x539a, 0x4ef0, {0x83, 0x38, 0x84, 0xdb, 0xd7, 0x35, 0x44, 0x22}};
static const struct Guid iid_pso = {0x765ac71f, 0xb0e9, 0x4953, {0xa8, 0x80, 0x4b, 0xb4, 0x24, 0x22, 0x36, 0x99}};
static const struct Guid iid_resource = {0x696423cd, 0x7c4c, 0x4ec1, {0x8c, 0x53, 0xbe, 0xeb, 0x01, 0x48, 0x59, 0x20}};
static const struct Guid iid_heap = {0x8e2f811b, 0x4527, 0x4247, {0x9e, 0x76, 0x3d, 0x4c, 0x8b, 0xbd, 0x1e, 0x8b}};

struct WindowClass {
    u32 size, style;
    i64 (*proc)(u64, u32, u64, i64);
    int class_extra, window_extra;
    u64 instance, icon, cursor, background;
    const u16 *menu_name, *class_name;
    u64 small_icon;
};
struct QueueDesc { u32 type; int priority; u32 flags, node_mask; };
struct HeapProps { u32 type, cpupage, mempools, visible; u64 creation_node, node_mask; };
struct ResourceDesc {
    u32 dimension; u32 alignment_lo; u64 width; u32 height;
    u16 depth, mips; u32 format; u32 sample_count, sample_quality;
    u32 layout; u32 flags; u32 pad;
};
struct HeapDesc { u32 type, count, flags, node_mask; };
struct Barrier { u32 kind, flags; Obj *resource; u32 subresource, before, after, pad; };
struct TexCopyLoc {
    Obj *res; u32 type, pad;
    u64 offset; u32 format, width, height, depth, rowpitch;
};
struct SwapDesc1 {
    u32 width, height, format, stereo, samples, quality, usage, count, scaling, effect, alpha, flags;
};
struct PipelineStreamDesc { u64 size; void *stream; };

static const u16 cls[] = {'X','e','n','o','r','a','V','7','5','M',0};
static const u16 title[] = {'D','3','D','1','2','M','e','s','h',0};

static i64 window_proc(u64 hwnd, u32 id, u64 wp, i64 lp) {
    return DefWindowProcW(hwnd, id, wp, lp);
}

static void *memset(void *d, int c, u64 n) {
    u8 *p = d;
    while (n--) *p++ = (u8)c;
    return d;
}

int entry(void) {
    static const struct WindowClass window_class = {.size = 80, .proc = window_proc, .class_name = cls};
    CHECK(RegisterClassExW(&window_class));
    u64 hwnd = CreateWindowExW(0, cls, title, 0, 0, 0, 64, 64, 0, 0, 0, 0);
    CHECK(hwnd != 0);

    Obj *factory = 0;
    OK(CreateDXGIFactory2(0, &iid_factory4, &factory));
    CHECK(factory != 0);
    Obj *dev = 0;
    OK(D3D12CreateDevice(0, 0xc000u, &iid_device, &dev));
    CHECK(dev != 0);
    Obj *dev5 = 0;
    OK(CALL(dev, 0, &iid_device5, &dev5));
    CHECK(dev5 != 0);
    struct QueueDesc qdesc = {0, 0, 0, 0};
    Obj *queue = 0;
    OK(CALL(dev, 8, &qdesc, &iid_queue, &queue));
    CHECK(queue != 0);

    // Mesh shading rasterizes RGBA8 only: two physical 8x8 RGBA8
    // flip-sequential back buffers on the D3D12 command queue.
    struct SwapDesc1 swap = {8, 8, 28, 0, 1, 0, 0x20, 2, 0, 3, 0, 0};
    Obj *chain = 0;
    OK(CALL(factory, 15, (u64)queue, hwnd, &swap, 0ULL, 0ULL, &chain));
    CHECK(chain != 0);
    Obj *bb0 = 0, *bb1 = 0;
    OK(CALL(chain, 9, 0ULL, &iid_resource, &bb0));
    OK(CALL(chain, 9, 1ULL, &iid_resource, &bb1));
    CHECK(bb0 != 0 && bb1 != 0 && bb0 != bb1);

    struct HeapDesc rtvh = {2, 2, 0, 0};
    Obj *rtv_heap = 0;
    OK(CALL(dev, 14, &rtvh, &iid_heap, &rtv_heap));
    CHECK(rtv_heap != 0);
    u64 rtv0 = CALL(rtv_heap, 9, 0ULL);
    u64 rtv_increment = CALL(dev, 15, 2ULL);
    CHECK(rtv0 != 0 && rtv_increment != 0);
    u64 rtv1 = rtv0 + rtv_increment;
    CALL(dev, 20, (u64)bb0, 0ULL, rtv0);
    CALL(dev, 20, (u64)bb1, 0ULL, rtv1);

    Obj *alloc = 0;
    OK(CALL(dev, 9, 0ULL, &iid_allocator, &alloc));
    Obj *fence = 0;
    OK(CALL(dev, 36, 0ULL, &iid_fence, &fence));
    Obj *list = 0;
    OK(CALL(dev, 12, 0ULL, 0ULL, alloc, 0ULL, &iid_list, &list));
    CHECK(alloc && fence && list);
    Obj *list6 = 0;
    OK(CALL(list, 0, &iid_list6, &list6));
    CHECK(list6 != 0);

    // Empty root signature and the mesh pipeline-state stream: root
    // signature, amplification, mesh and pixel bytecode plus one RGBA8
    // render-target format record.
    Obj *mesh_root = 0;
    OK(CALL(dev, 16, 0ULL, empty_rts0_blob, (u64)sizeof(empty_rts0_blob), &iid_root, &mesh_root));
    CHECK(mesh_root != 0);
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

    // Readback buffer covering one full 8x8 frame at 256-aligned row pitch.
    struct HeapProps readback_heap = {3, 0, 0, 0, 0, 0};
    struct ResourceDesc buf;
    memset(&buf, 0, sizeof(buf));
    buf.dimension = 0; // buffer
    buf.width = 8 * 256;
    buf.height = 1;
    buf.depth = 1;
    buf.mips = 1;
    buf.sample_count = 1;
    buf.layout = 0;
    Obj *readback = 0;
    OK(CALL(dev, 27, &readback_heap, 0ULL, &buf, 0x400ULL, 0ULL, &iid_resource, &readback));
    CHECK(readback != 0);

    // Record the frame: transition physical back buffer zero into render
    // target state, bind the mesh pipeline and target, dispatch one mesh
    // workgroup, copy out and transition back to present.
    CALL(list, 25, (u64)mesh_pso);
    struct Barrier to_rt = {0, 0, bb0, 0, 0, 0x4, 0};
    CALL(list, 26, 1ULL, &to_rt);
    u64 rts[1] = {rtv0};
    CALL(list, 46, 1ULL, rts, 0ULL, 0ULL);
    CALL(list6, 79, 1ULL, 1ULL, 1ULL); // ID3D12GraphicsCommandList6::DispatchMesh
    struct Barrier to_copy = {0, 0, bb0, 0, 0x4, 0x200, 0};
    CALL(list, 26, 1ULL, &to_copy);
    struct TexCopyLoc dstloc = {readback, 2, 0, 0, 28, 8, 8, 1, 256};
    struct TexCopyLoc srcloc;
    memset(&srcloc, 0, sizeof(srcloc));
    srcloc.res = bb0;
    srcloc.type = 1;
    CALL(list, 16, &dstloc, 0ULL, 0ULL, 0ULL, &srcloc, 0ULL);
    struct Barrier to_present = {0, 0, bb0, 0, 0x200, 0, 0};
    CALL(list, 26, 1ULL, &to_present);
    OK(CALL(list, 9));
    Obj *lists[1] = {list};
    u32 exec_result = HR(CALL(queue, 10, 1ULL, lists));
    if (exec_result != 0) ExitProcess(exec_result);
    OK(CALL(queue, 14, (u64)fence, 1ULL));
    u64 event = CreateEventW(0, 0, 0, 0);
    CHECK(event != 0);
    OK(CALL(fence, 9, 1ULL, event));
    CHECK(WaitForSingleObject(event, 5000) == 0);
    CloseHandle(event);

    // Independent analytic triangle oracle, identical in derivation to the
    // independent CPU witness: screen points (1,7), (4,1), (7,7) with
    // per-vertex grayscale shades 0.25, 0.5, 0.75 interpolated
    // barycentrically. On doubled pixel-center coordinates every edge value
    // is an integer scaling exactly by four, so the interpolated shade is
    // the exact rational (E0 + 2*E1 + 3*E2) / 576 and the output byte is
    // round-to-nearest-even of 255 times that rational — computable in
    // exact integer arithmetic with no floating point at all.
    u8 *pixels = 0;
    OK(CALL(readback, 8, 0ULL, 0ULL, &pixels));
    CHECK(pixels != 0);
    u32 covered = 0;
    for (u32 y = 0; y < 8; ++y) {
        for (u32 x = 0; x < 8; ++x) {
            i64 px = (i64)x * 2 + 1;
            i64 py = (i64)y * 2 + 1;
            i64 e0 = (14 - 8) * (py - 2) - (14 - 2) * (px - 8);
            i64 e1 = (2 - 14) * (py - 14) - (14 - 14) * (px - 14);
            i64 e2 = (8 - 2) * (py - 14) - (2 - 14) * (px - 2);
            u8 *pixel = pixels + y * 256 + x * 4;
            if (e0 >= 0 && e1 >= 0 && e2 >= 0) {
                ++covered;
                i64 num = (e0 + 2 * e1 + 3 * e2) * 255;
                i64 q = num / 576;
                i64 rem = num % 576;
                if (rem * 2 > 576) q += 1;
                else if (rem * 2 == 576) q += q & 1;
                CHECK(pixel[0] == (u8)q && pixel[1] == (u8)q && pixel[2] == (u8)q && pixel[3] == 255);
            } else {
                CHECK(pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0 && pixel[3] == 0);
            }
        }
    }
    CHECK(covered == 18);
    CALL(readback, 9, 0ULL, 0ULL);

    // Present the mesh-rasterized verified frame, then canonical teardown.
    OK(CALL(chain, 8, 1ULL, 0ULL));
    CHECK(RELEASE(bb0) != 0);
    CHECK(RELEASE(bb1) != 0);
    CHECK(RELEASE(chain) == 0);
    RELEASE(list);
    RELEASE(alloc);
    RELEASE(fence);
    RELEASE(readback);
    RELEASE(rtv_heap);
    RELEASE(mesh_pso);
    RELEASE(mesh_root);
    RELEASE(dev5);
    CHECK(RELEASE(queue) == 0);
    CHECK(RELEASE(dev) == 0);
    RELEASE(factory);

    ExitProcess(66);
    return 66;
}

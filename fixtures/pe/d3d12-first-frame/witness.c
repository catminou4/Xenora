// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest exercising the complete production
// graphics lifecycle: device, queue, DXGI swapchain creation on a D3D12
// command queue, physical back-buffer render targets, command-recorded
// rendering, fence-verified completion, guest pixel readback validation and
// flip presentation. Exit 66 is reached only when every stage succeeds and
// the read-back pixels exactly match the authored clear color.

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

struct Guid { u32 a; u16 b, c; u8 d[8]; };
static const struct Guid iid_factory4 = {0x1bc6ea02, 0xef36, 0x464f, {0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a}};
static const struct Guid iid_device = {0x18989830, 0x1b82, 0x4ae9, {0xb5, 0x6e, 0x0e, 0x43, 0x40, 0x38, 0xe2, 0x0c}};
static const struct Guid iid_queue = {0x0ece3e5c, 0x7a3c, 0x4251, {0x8e, 0x22, 0x72, 0xa5, 0xbe, 0x04, 0xf8, 0x12}};
static const struct Guid iid_allocator = {0x61026402, 0x9062, 0x4038, {0xa5, 0x7b, 0x45, 0xee, 0x1a, 0x57, 0x96, 0xa9}};
static const struct Guid iid_list = {0x5b276e6a, 0xbd86, 0x4d19, {0xbf, 0x52, 0xb5, 0xe5, 0x44, 0x98, 0x7f, 0x29}};
static const struct Guid iid_fence = {0xa4685904, 0xfecd, 0x4094, {0x8e, 0xc5, 0x73, 0xf5, 0x60, 0x37, 0xfb, 0x5e}};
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
// DXGI_SWAP_CHAIN_DESC1: twelve consecutive DWORDs.
struct SwapDesc1 {
    u32 width, height, format, stereo, samples, quality, usage, count, scaling, effect, alpha, flags;
};

static const u16 cls[] = {'X','e','n','o','r','a','V','7','5',0};
static const u16 title[] = {'D','3','D','1','2','F','r','a','m','e',0};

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
    u64 hwnd = CreateWindowExW(0, cls, title, 0, 0, 0, 128, 96, 0, 0, 0, 0);
    CHECK(hwnd != 0);

    Obj *factory = 0;
    OK(CreateDXGIFactory2(0, &iid_factory4, &factory));
    CHECK(factory != 0);
    Obj *dev = 0;
    OK(D3D12CreateDevice(0, 0xc000u, &iid_device, &dev));
    CHECK(dev != 0);
    struct QueueDesc qdesc = {0, 0, 0, 0};
    Obj *queue = 0;
    OK(CALL(dev, 8, &qdesc, &iid_queue, &queue));
    CHECK(queue != 0);

    // The D3D12 command queue itself is the swapchain device object. Two
    // physical 128x96 BGRA8 flip-sequential back buffers.
    struct SwapDesc1 swap = {128, 96, 87, 0, 1, 0, 0x20, 2, 0, 3, 0, 0};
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

    // Readback buffer covering one full frame with 256-aligned row pitch.
    struct HeapProps readback_heap = {3, 0, 0, 0, 0, 0};
    struct ResourceDesc buf;
    memset(&buf, 0, sizeof(buf));
    buf.dimension = 0; // buffer
    buf.width = 96 * 512;
    buf.height = 1;
    buf.depth = 1;
    buf.mips = 1;
    buf.sample_count = 1;
    buf.layout = 0;
    Obj *readback = 0;
    OK(CALL(dev, 27, &readback_heap, 0ULL, &buf, 0x400ULL, 0ULL, &iid_resource, &readback));
    CHECK(readback != 0);

    // Render the first frame into physical back buffer zero: transition,
    // bind, clear to exact green, copy out, transition back to present.
    struct Barrier to_rt = {0, 0, bb0, 0, 0, 0x4, 0};
    CALL(list, 26, 1ULL, &to_rt);
    u64 rts[1] = {rtv0};
    CALL(list, 46, 1ULL, rts, 0ULL, 0ULL);
    float color[4] = {0.0f, 1.0f, 0.0f, 1.0f};
    CALL(list, 48, rtv0, color);
    struct Barrier to_copy = {0, 0, bb0, 0, 0x4, 0x200, 0};
    CALL(list, 26, 1ULL, &to_copy);
    struct TexCopyLoc dstloc = {readback, 2, 0, 0, 87, 128, 96, 1, 512};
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

    // Independent guest-side pixel verification: every frame pixel must be
    // the exact authored green in BGRA8 memory order.
    u8 *pixels = 0;
    OK(CALL(readback, 8, 0ULL, 0ULL, &pixels));
    CHECK(pixels != 0);
    for (u32 y = 0; y < 96; ++y) {
        for (u32 x = 0; x < 128; ++x) {
            u8 *px = pixels + y * 512 + x * 4;
            CHECK(px[0] == 0 && px[1] == 255 && px[2] == 0 && px[3] == 255);
        }
    }
    CALL(readback, 9, 0ULL, 0ULL);

    // Present the verified frame, then release the guest-held references in
    // canonical teardown order.
    OK(CALL(chain, 8, 1ULL, 0ULL));
    CHECK(RELEASE(bb0) != 0);
    CHECK(RELEASE(bb1) != 0);
    CHECK(RELEASE(chain) == 0);
    RELEASE(list);
    RELEASE(alloc);
    RELEASE(fence);
    RELEASE(readback);
    RELEASE(rtv_heap);
    CHECK(RELEASE(queue) == 0);
    CHECK(RELEASE(dev) == 0);
    RELEASE(factory);

    ExitProcess(66);
    return 66;
}

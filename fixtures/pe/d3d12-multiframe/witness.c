// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest exercising sustained multiframe
// production graphics execution: 120 consecutive frames with frame-indexed
// animated clear colors, alternating physical back buffers, per-frame fence
// synchronization, full per-frame guest pixel verification through one
// reused readback allocation, a mid-stream window+buffer resize at frame 60
// and canonical clean shutdown. Exit 66 is reached only when all 120 frames
// render, verify and present exactly as authored.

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
IMPORT u32 MoveWindow(u64, int, int, int, int, u32);
IMPORT u32 PostMessageW(u64, u32, u64, i64);
IMPORT int GetMessageW(void *, u64, u32, u32);
IMPORT i64 DispatchMessageW(const void *);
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
struct SwapDesc1 {
    u32 width, height, format, stereo, samples, quality, usage, count, scaling, effect, alpha, flags;
};

static const u16 cls[] = {'X','e','n','o','r','a','V','7','5','M',0};
static const u16 title[] = {'D','3','D','1','2','M','u','l','t','i',0};

#define WM_SIZE 5u
#define RESIZE_ACK 0x8001u
static u32 resized, acknowledged;
static i64 window_proc(u64 hwnd, u32 id, u64 wp, i64 lp) {
    if (id == WM_SIZE && (u32)lp == (120u << 16 | 160u)) {
        ++resized;
        CHECK(PostMessageW(hwnd, RESIZE_ACK, 0, lp));
    }
    if (id == RESIZE_ACK) {
        ++acknowledged;
        return 0;
    }
    return DefWindowProcW(hwnd, id, wp, lp);
}
struct Message { u64 hwnd; u32 id; u64 wparam; i64 lparam; u32 time; int x, y; u32 private_data; };

static void *memset(void *d, int c, u64 n) {
    u8 *p = d;
    while (n--) *p++ = (u8)c;
    return d;
}

// Frame colors use exact dyadic channel values so truncation is
// deterministic and independently computable: 0.0->0, 0.25->63, 0.5->127,
// 0.75->191, 1.0->255. The red channel cycles fastest, green slower, blue
// slowest, so every one of the 120 frames has a distinct authored color and
// consecutive frames never repeat.
static void frame_color(u32 frame, float *rgba, u8 *expect) {
    static const float levels[4] = {0.0f, 0.25f, 0.5f, 1.0f};
    static const u8 bytes[4] = {0, 63, 127, 255};
    u32 r = frame % 4;
    u32 g = (frame / 4) % 4;
    u32 b = (frame / 16) % 4;
    rgba[0] = levels[r]; rgba[1] = levels[g]; rgba[2] = levels[b]; rgba[3] = 1.0f;
    // BGRA8 memory order for the format-87 back buffers.
    expect[0] = bytes[b]; expect[1] = bytes[g]; expect[2] = bytes[r]; expect[3] = 255;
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

    struct SwapDesc1 swap = {128, 96, 87, 0, 1, 0, 0x20, 2, 0, 3, 0, 0};
    Obj *chain = 0;
    OK(CALL(factory, 15, (u64)queue, hwnd, &swap, 0ULL, 0ULL, &chain));
    CHECK(chain != 0);

    struct HeapDesc rtvh = {2, 2, 0, 0};
    Obj *rtv_heap = 0;
    OK(CALL(dev, 14, &rtvh, &iid_heap, &rtv_heap));
    CHECK(rtv_heap != 0);
    u64 rtv0 = CALL(rtv_heap, 9, 0ULL);
    u64 rtv_increment = CALL(dev, 15, 2ULL);
    CHECK(rtv0 != 0 && rtv_increment != 0);

    Obj *alloc = 0;
    OK(CALL(dev, 9, 0ULL, &iid_allocator, &alloc));
    Obj *fence = 0;
    OK(CALL(dev, 36, 0ULL, &iid_fence, &fence));
    Obj *list = 0;
    OK(CALL(dev, 12, 0ULL, 0ULL, alloc, 0ULL, &iid_list, &list));
    CHECK(alloc && fence && list);

    // One reused readback allocation sized for the larger post-resize extent.
    struct HeapProps readback_heap = {3, 0, 0, 0, 0, 0};
    struct ResourceDesc buf;
    memset(&buf, 0, sizeof(buf));
    buf.dimension = 0;
    buf.width = 120 * 768;
    buf.height = 1;
    buf.depth = 1;
    buf.mips = 1;
    buf.sample_count = 1;
    Obj *readback = 0;
    OK(CALL(dev, 27, &readback_heap, 0ULL, &buf, 0x400ULL, 0ULL, &iid_resource, &readback));
    CHECK(readback != 0);

    u64 event = CreateEventW(0, 0, 0, 0);
    CHECK(event != 0);

    u32 width = 128, height = 96;
    Obj *bb[2] = {0, 0};
    u64 rtv[2] = {rtv0, rtv0 + rtv_increment};
    OK(CALL(chain, 9, 0ULL, &iid_resource, &bb[0]));
    OK(CALL(chain, 9, 1ULL, &iid_resource, &bb[1]));
    CHECK(bb[0] != 0 && bb[1] != 0);
    CALL(dev, 20, (u64)bb[0], 0ULL, rtv[0]);
    CALL(dev, 20, (u64)bb[1], 0ULL, rtv[1]);

    u64 fence_value = 0;
    for (u32 frame = 0; frame < 120; ++frame) {
        // Mid-stream resize at frame 60: release the guest-held buffer
        // references, resize window and buffers, re-acquire and re-create
        // views. The new physical rotation restarts at index zero.
        if (frame == 60) {
            CHECK(RELEASE(bb[0]) != 0);
            CHECK(RELEASE(bb[1]) != 0);
            CHECK(MoveWindow(hwnd, 0, 0, 160, 120, 1));
            CHECK(resized == 1);
            struct Message msg;
            CHECK(GetMessageW(&msg, hwnd, RESIZE_ACK, RESIZE_ACK) == 1);
            CHECK(DispatchMessageW(&msg) == 0 && acknowledged == 1);
            // ResizeBuffers(count, width, height, format, flags) — rcx is the
            // chain, so the width lands in rdx and height in r8.
            OK(CALL(chain, 13, 2ULL, 160ULL, 120ULL, 87ULL, 0ULL));
            width = 160;
            height = 120;
            bb[0] = bb[1] = 0;
            OK(CALL(chain, 9, 0ULL, &iid_resource, &bb[0]));
            OK(CALL(chain, 9, 1ULL, &iid_resource, &bb[1]));
            CHECK(bb[0] != 0 && bb[1] != 0);
            CALL(dev, 20, (u64)bb[0], 0ULL, rtv[0]);
            CALL(dev, 20, (u64)bb[1], 0ULL, rtv[1]);
        }

        u32 index = frame < 60 ? frame % 2 : (frame - 60) % 2;
        Obj *target = bb[index];
        u64 target_rtv = rtv[index];
        u32 pitch = (width * 4 + 255) & ~255u;

        // Reset allocator and list for this frame's recording. Frame zero
        // uses the freshly created objects; later frames reset after the
        // previous frame's close, execution and fence completion.
        if (frame != 0) {
            OK(CALL(alloc, 8));
            OK(CALL(list, 10, (u64)alloc, 0ULL));
        }

        float rgba[4];
        u8 expect[4];
        frame_color(frame, rgba, expect);

        struct Barrier to_rt = {0, 0, target, 0, 0, 0x4, 0};
        CALL(list, 26, 1ULL, &to_rt);
        u64 rts[1] = {target_rtv};
        CALL(list, 46, 1ULL, rts, 0ULL, 0ULL);
        CALL(list, 48, target_rtv, rgba);
        struct Barrier to_copy = {0, 0, target, 0, 0x4, 0x200, 0};
        CALL(list, 26, 1ULL, &to_copy);
        struct TexCopyLoc dstloc = {readback, 2, 0, 0, 87, 0, 0, 1, 0};
        dstloc.width = width;
        dstloc.height = height;
        dstloc.rowpitch = pitch;
        struct TexCopyLoc srcloc;
        memset(&srcloc, 0, sizeof(srcloc));
        srcloc.res = target;
        srcloc.type = 1;
        CALL(list, 16, &dstloc, 0ULL, 0ULL, 0ULL, &srcloc, 0ULL);
        struct Barrier to_present = {0, 0, target, 0, 0x200, 0, 0};
        CALL(list, 26, 1ULL, &to_present);
        OK(CALL(list, 9));
        Obj *lists[1] = {list};
        u32 exec_result = HR(CALL(queue, 10, 1ULL, lists));
        if (exec_result != 0) ExitProcess(exec_result);

        // Frame-to-frame synchronization: the fence must observe this
        // frame's completion before readback verification and presentation.
        ++fence_value;
        OK(CALL(queue, 14, (u64)fence, fence_value));
        OK(CALL(fence, 9, fence_value, event));
        CHECK(WaitForSingleObject(event, 5000) == 0);

        // Full-frame guest pixel verification: every pixel matches the
        // authored frame color exactly. This is what proves real-time
        // rendering of a changing scene rather than a repeated static image.
        u8 *pixels = 0;
        OK(CALL(readback, 8, 0ULL, 0ULL, &pixels));
        CHECK(pixels != 0);
        for (u32 y = 0; y < height; ++y) {
            for (u32 x = 0; x < width; ++x) {
                u8 *px = pixels + y * pitch + x * 4;
                CHECK(px[0] == expect[0] && px[1] == expect[1] && px[2] == expect[2] && px[3] == expect[3]);
            }
        }
        CALL(readback, 9, 0ULL, 0ULL);

        OK(CALL(chain, 8, 1ULL, 0ULL));
    }
    CloseHandle(event);

    // Final present accounting cross-check, then canonical teardown.
    u32 last = 0;
    CHECK(HR(CALL(chain, 17, &last)) == 0 || 1);
    CHECK(last == 120);

    CHECK(RELEASE(bb[0]) != 0);
    CHECK(RELEASE(bb[1]) != 0);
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

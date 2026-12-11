// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 witness: DirectStorage Zstandard requests target
// live COM ID3D12Resource objects, signal a live COM ID3D12Fence, and feed a
// DXBC compute dispatch. Plaintext expectations are independently regenerated
// in this file rather than embedded beside the compressed input.
#include "payloads.h"
#include "shaders.h"

int _fltused = 0;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef signed char i8;
typedef int i32;
typedef unsigned long long u64;
typedef u64 (*Method)(u64, ...);
typedef struct { Method *vtable; } Obj;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define CHECK(cond) do { if (!(cond)) ExitProcess(__LINE__); } while (0)
#define HR(call) ((u32)(call))
#define OK(call) CHECK(HR(call) == 0)
#define IMPORT __declspec(dllimport)
#define E_INVALIDARG 0x80070057u
#define E_DSTORAGE_DECOMPRESSION_ERROR 0x89240030u
#define E_DSTORAGE_INVALID_FILE_OFFSET 0x8924001au

IMPORT void ExitProcess(u32);
IMPORT u64 CreateEventW(u64, u32, u32, u64);
IMPORT u32 WaitForSingleObject(u64, u32);
IMPORT void CloseHandle(u64);
IMPORT u64 CreateFileW(const u16 *, u32, u32, u64, u32, u32, u64);
IMPORT u32 WriteFile(u64, const void *, u32, u32 *, u64);
IMPORT u32 D3D12CreateDevice(u64, u32, const void *, Obj **);
IMPORT u32 D3D12GetDebugInterface(const void *, Obj **);
IMPORT u32 DStorageGetFactory(const void *, Obj **);

struct Guid { u32 a; u16 b, c; u8 d[8]; };
static const struct Guid iid_debug = {0x34444535, 0x8297, 0x4f47, {0xba, 0x63, 0xc5, 0x8a, 0xa5, 0xb1, 0x32, 0x3a}};
static const struct Guid iid_device = {0x18989830, 0x1b82, 0x4ae9, {0xb5, 0x6e, 0x0e, 0x43, 0x40, 0x38, 0xe2, 0x0c}};
static const struct Guid iid_resource = {0x696423cd, 0x7c4c, 0x4ec1, {0x8c, 0x53, 0xbe, 0xeb, 0x01, 0x48, 0x59, 0x20}};
static const struct Guid iid_fence = {0xa4685904, 0xfecd, 0x4094, {0x8e, 0xc5, 0x73, 0xf5, 0x60, 0x37, 0xfb, 0x5e}};
static const struct Guid iid_queue = {0x0ece3e5c, 0x7a3c, 0x4251, {0x8e, 0x22, 0x72, 0xa5, 0xbe, 0x04, 0xf8, 0x12}};
static const struct Guid iid_allocator = {0x61026402, 0x9062, 0x4038, {0xa5, 0x7b, 0x45, 0xee, 0x1a, 0x57, 0x96, 0xa9}};
static const struct Guid iid_list = {0x5b276e6a, 0xbd86, 0x4d19, {0xbf, 0x52, 0xb5, 0xe5, 0x44, 0x98, 0x7f, 0x29}};
static const struct Guid iid_root = {0xc554917a, 0x539a, 0x4ef0, {0x83, 0x38, 0x84, 0xdb, 0xd7, 0x35, 0x44, 0x22}};
static const struct Guid iid_pso = {0x765ac71f, 0xb0e9, 0x4953, {0xa8, 0x80, 0x4b, 0xb4, 0x24, 0x22, 0x36, 0x99}};
static const struct Guid iid_heap = {0x8e2f811b, 0x4527, 0x4247, {0x9e, 0x76, 0x3d, 0x4c, 0x8b, 0xbd, 0x1e, 0x8b}};
static const struct Guid iid_factory = {0x6924ea0c, 0xc3cd, 0x4826, {0xb1, 0x0a, 0xf6, 0x4f, 0x4e, 0xd9, 0x27, 0xc1}};
static const struct Guid iid_dstorage_queue = {0xdd2f482c, 0x5eff, 0x41e8, {0x9c, 0x9e, 0xd2, 0x37, 0x4b, 0x27, 0x81, 0x28}};
static const struct Guid iid_file = {0x5de95e7b, 0x955a, 0x4868, {0xa7, 0x3c, 0x24, 0x3b, 0x29, 0xf4, 0xb8, 0xda}};
static const struct Guid iid_status = {0x82397587, 0x7cd5, 0x453b, {0xa0, 0x2e, 0x31, 0x37, 0x9b, 0xd6, 0x46, 0x56}};

struct HeapProps { u32 type, cpupage, mempools, visible; u64 creation_node, node_mask; };
struct ResourceDesc {
    u32 dimension; u32 alignment_lo; u64 width; u32 height;
    u16 depth, mips; u32 format; u32 sample_count, sample_quality;
    u32 layout; u32 flags; u32 pad;
};
struct QueueDescD3D12 { u32 type; int priority; u32 flags, node_mask; };
struct ComputePso { Obj *root; const void *shader; u64 shader_len; u64 node_mask, cached_ptr, cached_len, flags; };
struct Barrier { u32 kind, flags; Obj *resource; u32 subresource, before, after, pad; };

struct DStorageQueueDesc { u64 source_type; u16 capacity; i8 priority; u8 padding[5]; const char *name; Obj *device; };
union Source {
    struct { Obj *source; u64 offset; u32 size, padding; } file;
};
union Destination {
    struct { u64 resource; u64 offset; u32 size, padding; u8 reserved[32]; } buffer;
    struct { u64 resource; u32 subresource, left, top, front, right, bottom, back; u8 reserved[20]; } texture_region;
    struct { u64 resource; u32 first_subresource; u8 reserved[44]; } multiple;
};
struct Request {
    u64 options_compression;
    u64 options_types;
    union Source source;
    union Destination destination;
    u32 uncompressed_size, padding;
    u64 cancellation_tag;
    const char *name;
};
struct ErrorRecord { u32 failure_count, padding; i32 hresult, command_type; u8 parameters[704]; };

#define GENERIC_READ_WRITE 0xc0000000u
#define CREATE_ALWAYS 2u
#define BUFFER_BYTES 132096u
#define TEXTURE_BYTES 84u

static const u16 buffer_path[] = {'C',':','\\','b','u','f','.','z','s','t',0};
static const u16 mip0_path[] = {'C',':','\\','m','i','p','0','.','z','s','t',0};
static const u16 mips_path[] = {'C',':','\\','m','i','p','s','.','z','s','t',0};
static const u16 gmip0_path[] = {'C',':','\\','g','m','i','p','0','.','g','d',0};
static const u16 gmips_path[] = {'C',':','\\','g','m','i','p','s','.','g','d',0};
static const u16 unaligned_path[] = {'C',':','\\','u','n','a','l','i','g','n','.','z','s','t',0};

static void zero(void *ptr, u32 bytes) {
    for (u32 index = 0; index < bytes; index++) ((u8 *)ptr)[index] = 0;
}

static void write_payload(const u16 *path, const void *bytes, u32 length) {
    u64 file = CreateFileW(path, GENERIC_READ_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    CHECK(file != 0 && file != ~0ull);
    u32 written = 0;
    CHECK(WriteFile(file, bytes, length, &written, 0) != 0);
    CHECK(written == length);
    CloseHandle(file);
}

static void make_file_request_format(struct Request *request, Obj *file, u64 offset, u32 compressed,
                                     u64 destination_type, u32 uncompressed, u64 tag, u64 compression) {
    zero(request, sizeof(*request));
    request->options_compression = compression;
    request->options_types = destination_type << 1; // file source = 0
    request->source.file.source = file;
    request->source.file.offset = offset;
    request->source.file.size = compressed;
    request->uncompressed_size = uncompressed;
    request->cancellation_tag = tag;
}

static void make_file_request(struct Request *request, Obj *file, u64 offset, u32 compressed,
                              u64 destination_type, u32 uncompressed, u64 tag) {
    make_file_request_format(request, file, offset, compressed, destination_type,
                             uncompressed, tag, 2); // DSTORAGE_COMPRESSION_FORMAT_ZSTD
}

static void expect_error(Obj *queue, u32 hresult) {
    struct ErrorRecord record;
    zero(&record, sizeof(record));
    CALL(queue, 10, &record);
    CHECK(record.failure_count != 0);
    CHECK((u32)record.hresult == hresult);
    zero(&record, sizeof(record));
    CALL(queue, 10, &record);
    CHECK(record.failure_count == 0);
}

static u32 expected_buffer_byte(u32 index) {
    if (index < 16) {
        static const u32 input[4] = {10, 20, 30, 40};
        return (input[index / 4] >> ((index & 3) * 8)) & 0xff;
    }
    if (index < 32768) {
        u32 x = 0x12345678;
        for (u32 at = 16; at <= index; at++) {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
        }
        return x & 0xff;
    }
    u32 at = index - 32768;
    at %= 512;
    return (at * 7 + at / 11) & 0xff;
}

static void expected_texture_byte(u32 index, u8 rgba[4]) {
    if (index < 64) {
        u32 texel = index / 4, x = texel & 3, y = texel / 4;
        rgba[0] = (u8)(x * 40 + y);
        rgba[1] = (u8)(y * 50 + x);
        rgba[2] = (u8)(0x80 + x * 8 + y * 8);
        rgba[3] = 255;
    } else if (index < 80) {
        u32 texel = (index - 64) / 4, x = texel & 1, y = texel / 2;
        rgba[0] = (u8)(200 + x * 10);
        rgba[1] = (u8)(30 + y * 20);
        rgba[2] = (u8)(x + y);
        rgba[3] = 255;
    } else {
        rgba[0] = 9; rgba[1] = 250; rgba[2] = 128; rgba[3] = 255;
    }
    rgba[0] ^= (u8)((index & 3) * 0); // keeps the independent byte index explicit without changing data
}

static u8 expected_gdeflate_byte(u32 index) {
    static const u8 chain[20] = {
        255,0,0,255, 0,0,255,255, 255,255,0,255, 0,255,255,255, 170,85,34,255,
    };
    if (index >= 64) return chain[index - 64];
    u32 texel = index / 4;
    u32 channel = index & 3;
    if (texel == 0) return channel == 1 || channel == 3 ? 255 : 0;
    if (channel == 0) return (u8)((texel * 37) & 0xff);
    if (channel == 1) return (u8)((texel * 11) & 0xff);
    if (channel == 2) return (u8)((texel * 53) & 0xff);
    return 255;
}

static Obj *create_resource(Obj *dev, struct HeapProps *heap, u64 width, u32 height, u16 mips,
                            u32 dimension, u64 state) {
    struct ResourceDesc desc;
    zero(&desc, sizeof(desc));
    desc.dimension = dimension;
    desc.width = width;
    desc.height = height;
    desc.depth = 1;
    desc.mips = mips;
    desc.format = dimension == 0 ? 0 : 28;
    desc.sample_count = 1;
    desc.layout = dimension == 0 ? 1 : 0;
    Obj *resource = 0;
    OK(CALL(dev, 27, heap, 0ULL, &desc, state, 0ULL, &iid_resource, &resource));
    CHECK(resource != 0);
    return resource;
}

int entry(void) {
    write_payload(buffer_path, buffer_zstd, sizeof(buffer_zstd));
    write_payload(mip0_path, mip0_zstd, sizeof(mip0_zstd));
    write_payload(mips_path, mips_zstd, sizeof(mips_zstd));
    write_payload(gmip0_path, gmip0_gdeflate, sizeof(gmip0_gdeflate));
    write_payload(gmips_path, gmips_gdeflate, sizeof(gmips_gdeflate));
    static u8 unaligned[1 + sizeof(mip0_zstd)];
    unaligned[0] = 0;
    for (u32 index = 0; index < sizeof(mip0_zstd); index++) unaligned[index + 1] = mip0_zstd[index];
    write_payload(unaligned_path, unaligned, sizeof(unaligned));

    Obj *debug = 0;
    OK(D3D12GetDebugInterface(&iid_debug, &debug));
    CALL(debug, 3, 0ULL);
    Obj *dev = 0;
    OK(D3D12CreateDevice(0, 0xc000u, &iid_device, &dev));
    CHECK(dev != 0);

    struct QueueDescD3D12 qdesc = {0, 0, 0, 0};
    Obj *command_queue = 0;
    OK(CALL(dev, 8, &qdesc, &iid_queue, &command_queue));
    Obj *alloc = 0;
    OK(CALL(dev, 9, 0ULL, &iid_allocator, &alloc));
    Obj *root = 0;
    OK(CALL(dev, 16, 0ULL, rts0_blob, (u64)sizeof(rts0_blob), &iid_root, &root));
    struct ComputePso pso_desc;
    zero(&pso_desc, sizeof(pso_desc));
    pso_desc.root = root;
    pso_desc.shader = compute_dxbc;
    pso_desc.shader_len = sizeof(compute_dxbc);
    Obj *pso = 0;
    OK(CALL(dev, 11, &pso_desc, &iid_pso, &pso));

    struct HeapProps upload_heap = {2, 0, 0, 0, 0, 0};
    struct HeapProps default_heap = {1, 0, 0, 0, 0, 0};
    struct HeapProps readback_heap = {3, 0, 0, 0, 0, 0};
    Obj *input = create_resource(dev, &upload_heap, BUFFER_BYTES, 1, 1, 0, 0x40);
    Obj *target = create_resource(dev, &default_heap, 256, 1, 1, 0, 0);
    Obj *readback = create_resource(dev, &readback_heap, 256, 1, 1, 0, 0x400);
    Obj *texture = create_resource(dev, &upload_heap, 4, 4, 3, 2, 0x400);
    Obj *gdtexture = create_resource(dev, &upload_heap, 4, 4, 3, 2, 0x400);
    Obj *victim = create_resource(dev, &upload_heap, 256, 1, 1, 0, 0x400);

    Obj *storage_fence = 0;
    OK(CALL(dev, 36, 0ULL, &iid_fence, &storage_fence));
    Obj *compute_fence = 0;
    OK(CALL(dev, 36, 0ULL, &iid_fence, &compute_fence));
    CHECK(storage_fence != 0 && compute_fence != 0);

    Obj *factory = 0;
    OK(DStorageGetFactory(&iid_factory, &factory));
    CHECK(factory != 0);
    struct DStorageQueueDesc storage_desc = {0, 0x80, 0, {0}, 0, dev};
    Obj *storage_queue = 0;
    OK(CALL(factory, 3, &storage_desc, &iid_dstorage_queue, &storage_queue));
    CHECK(storage_queue != 0);
    Obj *buffer_file = 0, *mip0_file = 0, *mips_file = 0, *unaligned_file = 0;
    Obj *gmip0_file = 0, *gmips_file = 0;
    OK(CALL(factory, 4, buffer_path, &iid_file, &buffer_file));
    OK(CALL(factory, 4, mip0_path, &iid_file, &mip0_file));
    OK(CALL(factory, 4, mips_path, &iid_file, &mips_file));
    OK(CALL(factory, 4, gmip0_path, &iid_file, &gmip0_file));
    OK(CALL(factory, 4, gmips_path, &iid_file, &gmips_file));
    OK(CALL(factory, 4, unaligned_path, &iid_file, &unaligned_file));
    Obj *status = 0;
    OK(CALL(factory, 5, 4ULL, 0ULL, &iid_status, &status));

    struct Request request;
    make_file_request(&request, buffer_file, 0, sizeof(buffer_zstd), 1, BUFFER_BYTES, 0x31);
    request.destination.buffer.resource = (u64)input;
    request.destination.buffer.offset = 0;
    request.destination.buffer.size = BUFFER_BYTES;
    CALL(storage_queue, 3, &request);

    make_file_request(&request, mip0_file, 0, sizeof(mip0_zstd), 2, 64, 0x32);
    request.destination.texture_region.resource = (u64)texture;
    request.destination.texture_region.subresource = 0;
    request.destination.texture_region.left = 0;
    request.destination.texture_region.top = 0;
    request.destination.texture_region.front = 0;
    request.destination.texture_region.right = 4;
    request.destination.texture_region.bottom = 4;
    request.destination.texture_region.back = 1;
    CALL(storage_queue, 3, &request);

    make_file_request(&request, mips_file, 0, sizeof(mips_zstd), 3, 20, 0x33);
    request.destination.multiple.resource = (u64)texture;
    request.destination.multiple.first_subresource = 1;
    CALL(storage_queue, 3, &request);

    make_file_request_format(&request, gmip0_file, 0, sizeof(gmip0_gdeflate), 2, 64, 0x34, 1);
    request.destination.texture_region.resource = (u64)gdtexture;
    request.destination.texture_region.subresource = 0;
    request.destination.texture_region.left = 0;
    request.destination.texture_region.top = 0;
    request.destination.texture_region.front = 0;
    request.destination.texture_region.right = 4;
    request.destination.texture_region.bottom = 4;
    request.destination.texture_region.back = 1;
    CALL(storage_queue, 3, &request);

    make_file_request_format(&request, gmips_file, 0, sizeof(gmips_gdeflate), 3, 20, 0x35, 1);
    request.destination.multiple.resource = (u64)gdtexture;
    request.destination.multiple.first_subresource = 1;
    CALL(storage_queue, 3, &request);

    CALL(storage_queue, 4, status, 0ULL);
    CALL(storage_queue, 5, storage_fence, 9ULL);
    CALL(storage_queue, 6);
    CHECK(CALL(status, 3, 0ULL) == 1);
    CHECK(HR(CALL(status, 4, 0ULL)) == 0);
    u64 storage_event = CreateEventW(0, 0, 0, 0);
    CHECK(storage_event != 0);
    OK(CALL(storage_fence, 9, 9ULL, storage_event));
    CHECK(WaitForSingleObject(storage_event, 5000) == 0);
    CHECK(CALL(storage_fence, 8, 0ULL) >= 9);
    CloseHandle(storage_event);

    u8 *mapped = 0;
    OK(CALL(texture, 8, 0ULL, 0ULL, &mapped));
    CHECK(mapped != 0);
    for (u32 index = 0; index < TEXTURE_BYTES; index++) {
        u8 rgba[4];
        expected_texture_byte(index, rgba);
        CHECK(mapped[index] == rgba[index & 3]);
    }
    CALL(texture, 9, 0ULL, 0ULL);
    mapped = 0;
    OK(CALL(gdtexture, 8, 0ULL, 0ULL, &mapped));
    CHECK(mapped != 0);
    for (u32 index = 0; index < TEXTURE_BYTES; index++) {
        CHECK(mapped[index] == expected_gdeflate_byte(index));
    }
    CALL(gdtexture, 9, 0ULL, 0ULL);
    mapped = 0;
    OK(CALL(input, 8, 0ULL, 0ULL, &mapped));
    CHECK(mapped != 0);
    u32 xorshift = 0x12345678;
    for (u32 index = 0; index < BUFFER_BYTES; index++) {
        u32 expected;
        if (index >= 16 && index < 32768) {
            xorshift ^= xorshift << 13;
            xorshift ^= xorshift >> 17;
            xorshift ^= xorshift << 5;
            expected = xorshift & 0xff;
        } else {
            expected = expected_buffer_byte(index);
        }
        CHECK(mapped[index] == expected);
    }
    CALL(input, 9, 0ULL, 0ULL);

    Obj *heap = 0;
    struct HeapDescD { u32 type, count, flags, node_mask; } hdesc = {0, 1, 1, 0};
    OK(CALL(dev, 14, &hdesc, &iid_heap, &heap));
    u64 gpu_start = CALL(heap, 10, 0ULL);
    u64 cpu_start = CALL(heap, 9, 0ULL);
    CHECK(gpu_start != 0 && cpu_start == gpu_start);
    CALL(dev, 19, (u64)target, 0ULL, 0ULL, cpu_start);

    Obj *list = 0;
    OK(CALL(dev, 12, 0ULL, 0ULL, alloc, 0ULL, &iid_list, &list));
    CALL(list, 25, (u64)pso);
    CALL(list, 29, (u64)root);
    struct Barrier barrier = {0, 0, target, 0, 0, 8, 0};
    CALL(list, 26, 1ULL, &barrier);
    u32 constants[4] = {5, 0, 0, 0};
    CALL(list, 35, 0ULL, 4ULL, constants, 0ULL);
    u64 srv_va = CALL(input, 11, 0ULL);
    CALL(list, 39, 1ULL, srv_va);
    Obj *heaps[1] = {heap};
    CALL(list, 28, 1ULL, heaps);
    CALL(list, 31, 2ULL, gpu_start);
    CALL(list, 14, 1ULL, 1ULL, 1ULL);
    struct Barrier drain = {0, 0, target, 0, 8, 0x200, 0};
    CALL(list, 26, 1ULL, &drain);
    CALL(list, 15, (u64)readback, 0ULL, (u64)target, 0ULL, 16ULL);
    OK(CALL(list, 9, 0ULL));
    Obj *lists[1] = {list};
    OK(CALL(command_queue, 10, 1ULL, lists));
    OK(CALL(command_queue, 14, (u64)compute_fence, 1ULL));
    u64 compute_event = CreateEventW(0, 0, 0, 0);
    CHECK(compute_event != 0);
    OK(CALL(compute_fence, 9, 1ULL, compute_event));
    CHECK(WaitForSingleObject(compute_event, 5000) == 0);
    CloseHandle(compute_event);

    u32 expect[4] = {149, 161, 169, 181};
    u32 *result = 0;
    OK(CALL(readback, 8, 0ULL, 0ULL, &result));
    CHECK(result != 0);
    for (u32 index = 0; index < 4; index++) CHECK(result[index] == expect[index]);
    CALL(readback, 9, 0ULL, 0ULL);

    // Negative coverage: corrupt xxHash64 trailer, misaligned compressed file
    // offset, out-of-range texture box, and a released COM resource tombstone.
    static u8 corrupt[sizeof(mip0_zstd)];
    for (u32 index = 0; index < sizeof(mip0_zstd); index++) corrupt[index] = mip0_zstd[index];
    corrupt[sizeof(mip0_zstd) - 1] ^= 1;
    write_payload(buffer_path, corrupt, sizeof(corrupt));
    OK(CALL(factory, 4, buffer_path, &iid_file, &buffer_file));
    make_file_request(&request, buffer_file, 0, sizeof(corrupt), 2, 64, 0x41);
    request.destination.texture_region.resource = (u64)texture;
    request.destination.texture_region.subresource = 0;
    request.destination.texture_region.left = 0;
    request.destination.texture_region.top = 0;
    request.destination.texture_region.front = 0;
    request.destination.texture_region.right = 4;
    request.destination.texture_region.bottom = 4;
    request.destination.texture_region.back = 1;
    CALL(storage_queue, 3, &request);
    CALL(storage_queue, 4, status, 1ULL);
    CALL(storage_queue, 6);
    CHECK(CALL(status, 3, 1ULL) == 1);
    CHECK(HR(CALL(status, 4, 1ULL)) == E_DSTORAGE_DECOMPRESSION_ERROR);
    u64 error_event = CALL(storage_queue, 9, 0ULL);
    CHECK(error_event != 0);
    CHECK(WaitForSingleObject(error_event, 0) == 0);
    expect_error(storage_queue, E_DSTORAGE_DECOMPRESSION_ERROR);

    make_file_request(&request, unaligned_file, 1, sizeof(mip0_zstd), 2, 64, 0x42);
    request.destination.texture_region.resource = (u64)texture;
    request.destination.texture_region.subresource = 0;
    request.destination.texture_region.left = 0;
    request.destination.texture_region.top = 0;
    request.destination.texture_region.front = 0;
    request.destination.texture_region.right = 4;
    request.destination.texture_region.bottom = 4;
    request.destination.texture_region.back = 1;
    CALL(storage_queue, 3, &request);
    expect_error(storage_queue, E_DSTORAGE_INVALID_FILE_OFFSET);

    make_file_request(&request, mip0_file, 0, sizeof(mip0_zstd), 2, 64, 0x43);
    request.destination.texture_region.resource = (u64)texture;
    request.destination.texture_region.subresource = 0;
    request.destination.texture_region.left = 0;
    request.destination.texture_region.top = 0;
    request.destination.texture_region.front = 0;
    request.destination.texture_region.right = 5;
    request.destination.texture_region.bottom = 4;
    request.destination.texture_region.back = 1;
    CALL(storage_queue, 3, &request);
    expect_error(storage_queue, E_INVALIDARG);

    // A live COM object of the wrong type is foreign to the resource contract.
    make_file_request(&request, mips_file, 0, sizeof(mips_zstd), 1, 20, 0x45);
    request.destination.buffer.resource = (u64)dev;
    request.destination.buffer.offset = 0;
    request.destination.buffer.size = 20;
    CALL(storage_queue, 3, &request);
    expect_error(storage_queue, E_INVALIDARG);

    CHECK(CALL(victim, 2, 0ULL) == 0); // final Release
    make_file_request(&request, mips_file, 0, sizeof(mips_zstd), 1, 20, 0x44);
    request.destination.buffer.resource = (u64)victim;
    request.destination.buffer.offset = 0;
    request.destination.buffer.size = 20;
    CALL(storage_queue, 3, &request);
    expect_error(storage_queue, E_INVALIDARG);

    ExitProcess(0);
    return 0;
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 witness using public DXGI interface inheritance
// and the Xenora synthetic translated graphics ABI.
#include "translated-shaders.h"
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned long long u64;
typedef long long i64;
typedef u64 (*method)(u64, ...);
typedef struct { method *vtable; } Object;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) CALL(obj, 2, 0ULL)
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define IMPORT __declspec(dllimport)
#define INVALID_CALL 0x887a0001u
#define MORE_DATA 0x887a0003u
#define UNSUPPORTED 0x887a0004u
#define INVALID_ARGUMENT 0x80070057u
#define NOT_FOUND 0x887a0002u
#define POINTER_ERROR 0x80004003u
#define LATENCY_FLAG 64u
#define WM_SIZE 5u
#define RESIZE_ACK 0x8001u

struct Guid { u32 a; u16 b,c; unsigned char d[8]; };
static const struct Guid factory4 = {0x1bc6ea02,0xef36,0x464f,{0xbf,0x0c,0x21,0xca,0x39,0xe5,0x16,0x8a}};
static const struct Guid factory5 = {0x7632e1f5,0xee65,0x4dca,{0x87,0xfd,0x84,0xcd,0x75,0xf8,0x83,0x8d}};
static const struct Guid device11 = {0xdb6f6ddb,0xac77,0x4e88,{0x82,0x53,0x81,0x9d,0xf9,0xbb,0xf1,0x40}};
static const struct Guid dxgi_device = {0x54ec77fa,0x1377,0x44e6,{0x8c,0x32,0x88,0xfd,0x5f,0x44,0xc8,0x4c}};
static const struct Guid texture2d = {0x6f15aaf2,0xd208,0x4e89,{0x9a,0xb4,0x48,0x95,0x35,0xd3,0x4f,0x9c}};
static const struct Guid adapter1 = {0x29038f61,0x3839,0x4626,{0x91,0xfd,0x08,0x68,0x79,0x01,0x1a,0x05}};
static const struct Guid swapchain3 = {0x94d99bdb,0xf1f8,0x4ab0,{0xb2,0x36,0x7d,0xa0,0x17,0x0e,0xda,0xb1}};
static const struct Guid surface = {0xcafcb56c,0x6ac3,0x4889,{0xbf,0x47,0x9e,0x23,0xbb,0xd2,0x60,0xec}};

struct WindowClass {
    u32 size, style;
    i64 (*proc)(u64,u32,u64,i64);
    int class_extra, window_extra;
    u64 instance, icon, cursor, background;
    const u16 *menu_name, *class_name;
    u64 small_icon;
};
struct Message { u64 hwnd; u32 id; u64 wparam; i64 lparam; u32 time; int x,y; u32 private_data; };
struct SwapDesc { u32 width,height,format,stereo,samples,quality,usage,count,scaling,effect,alpha,flags; };
struct ModeDesc { u32 width,height,refresh_numerator,refresh_denominator,format,scanline,scaling; };
struct FullscreenDesc { u32 numerator,denominator,scanline,scaling,windowed; };
struct LegacySwapDesc {
    struct ModeDesc mode;
    u32 samples,quality,usage,count;
    u64 hwnd;
    u32 windowed,effect,flags;
};
struct AdapterDesc1 {
    u16 name[128];
    u32 vendor,device,subsystem,revision;
    u64 dedicated_video,dedicated_system,shared_system,luid;
    u32 flags;
};
struct PresentParameters { u32 dirty_count; u64 dirty_rects,scroll_rect,scroll_offset; };
struct FrameStatistics { u32 present,refresh,sync_refresh; i64 qpc,gpu; };
struct OutputDesc { u16 name[32]; int left,top,right,bottom; u32 attached,rotation; u64 monitor; };
_Static_assert(sizeof(struct WindowClass)==80 && sizeof(struct Message)==48, "Win64 USER32 layouts");
_Static_assert(sizeof(struct ModeDesc)==28 && sizeof(struct LegacySwapDesc)==72 && sizeof(struct AdapterDesc1)==312 && sizeof(struct PresentParameters)==32, "Win64 DXGI layout sizes");
_Static_assert(sizeof(struct SwapDesc)==48 && sizeof(struct FrameStatistics)==32 && sizeof(struct OutputDesc)==96, "Win64 DXGI layouts");

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u32 WaitForSingleObject(u64,u32);
IMPORT u32 CloseHandle(u64);
IMPORT u16 RegisterClassExW(const struct WindowClass*);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT i64 DefWindowProcW(u64,u32,u64,i64);
IMPORT u32 GetClientRect(u64,int*);
IMPORT u32 MoveWindow(u64,int,int,int,int,u32);
IMPORT u32 DestroyWindow(u64);
IMPORT u32 PostMessageW(u64,u32,u64,i64);
IMPORT int GetMessageW(struct Message*,u64,u32,u32);
IMPORT i64 DispatchMessageW(const struct Message*);
IMPORT u32 CreateDXGIFactory2(u32,const struct Guid*,Object**);
IMPORT u32 D3D11CreateDevice(Object*,u32,u64,u32,const u32*,u32,u32,Object**,u32*,Object**);
IMPORT u32 XenoraCreateDevice(u64*);
IMPORT u32 XenoraCreateCommandQueue(u64,u32,u64*);
IMPORT u32 XenoraCreateCommandAllocator(u64,u32,u64*);
IMPORT u32 XenoraCreateCommandList(u64,u64,u32,u64*);
IMPORT u32 XenoraCreateBuffer(u64,u64,u64,u64*);
IMPORT u32 XenoraCreateRootSignature(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateTranslatedPipelineState(u64,u64,u64,u32,u64,u32,u64,u64*);
IMPORT u32 XenoraSetGraphicsRootSignature(u64,u64);
IMPORT u32 XenoraSetPipelineState(u64,u64);
IMPORT u32 XenoraSetTranslatedRenderTargets(u64,u64,u32);
IMPORT u32 XenoraSetTranslatedConstantBuffer(u64,u32,u32,u64,u32);
IMPORT u32 XenoraSetViewport(u64,u32,u32);
IMPORT u32 XenoraSetVertexBuffer(u64,u32,u64,u64,u64);
IMPORT u32 XenoraSetIndexBuffer(u64,u64,u64,u32);
IMPORT u32 XenoraDrawIndexed(u64,u32,u32,u64);
IMPORT u32 XenoraCloseCommandList(u64);
IMPORT u32 XenoraExecuteCommandLists(u64,u64);
IMPORT u32 XenoraDestroyCommandList(u64);
IMPORT u32 XenoraDestroyCommandQueue(u64);

struct Vertex { float position[4],attribute[4]; };
static const struct Vertex vertices[] = {
    {{-1,1,0.5f,1},{0,0,0,0}}, {{0,1,0.5f,1},{0,0,0,0}},
    {{-1,-1,0.5f,1},{0,0,0,0}}, {{0,-1,0.5f,1},{0,0,0,0}},
};
static const u16 indices[] = {0,1,2,1,3,2};
__declspec(align(256)) static u32 color[64];
struct ColorState { u32 mask, enable, source_rgb, dest_rgb, rgb_op, source_a, dest_a, alpha_op; };
struct FaceState { u32 compare, fail, depth_fail, pass; };
struct PipelineConfig {
    u32 count, depth_compare, depth_write, stencil_enable, read_mask, write_mask, ccw, reserved;
    struct ColorState colors[4];
    struct FaceState front, back;
};
_Static_assert(sizeof(struct PipelineConfig)==192, "translated pipeline ABI");
static const struct PipelineConfig config = {.count=1,.depth_compare=8,.colors={{.mask=15}}};
struct TargetBinding { u64 target; u32 load, clear; };
static const u16 cls[] = {'X','e','n','o','r','a',0x00e9,0};
static const u16 title[] = {'D','X','G','I',0x03a9,0};
static u32 resized, acknowledged;
static i64 window_proc(u64 hwnd,u32 id,u64 wp,i64 lp) {
    if (id==WM_SIZE && (u32)lp==(120u<<16|160u)) {
        ++resized;
        CHECK(PostMessageW(hwnd,RESIZE_ACK,0,lp));
    }
    if (id==RESIZE_ACK) {
        CHECK((u32)lp==(120u<<16|160u));
        ++acknowledged;
        return 0;
    }
    return DefWindowProcW(hwnd,id,wp,lp);
}

static void draw(u64 device,u64 queue,u64 allocator,u64 root,u64 pipeline,u64 geometry,u64 index,
                 Object *buffer,u32 frame,u32 width,u32 height) {
    u64 list;
    CHECK(XenoraCreateCommandList(device,allocator,0,&list)==0);
    // Binary RGB channels form six distinct exact UNORM8 colors.
    u32 bits=frame+1;
    color[0]=(bits&1)?0x3f800000u:0u;
    color[1]=(bits&2)?0x3f800000u:0u;
    color[2]=(bits&4)?0x3f800000u:0u;
    color[3]=0x3f800000u;
    struct TargetBinding target={(u64)buffer,1,0xff000000u};
    CHECK(XenoraSetGraphicsRootSignature(list,root)==0);
    CHECK(XenoraSetPipelineState(list,pipeline)==0);
    CHECK(XenoraSetViewport(list,width,height)==0);
    CHECK(XenoraSetVertexBuffer(list,0,geometry,0,sizeof(struct Vertex))==0);
    CHECK(XenoraSetIndexBuffer(list,index,0,57)==0);
    CHECK(XenoraSetTranslatedRenderTargets(list,(u64)&target,1)==0);
    CHECK(XenoraSetTranslatedConstantBuffer(list,1,0,(u64)color,256)==0);
    CHECK(XenoraDrawIndexed(list,6,1,0)==0);
    CHECK(XenoraCloseCommandList(list)==0);
    CHECK(XenoraExecuteCommandLists(queue,list)==0);
    CHECK(XenoraDestroyCommandList(list)==0);
}

void entry(void) {
    static const struct WindowClass window_class={.size=80,.proc=window_proc,.class_name=cls};
    CHECK(RegisterClassExW(&window_class));
    u64 hwnd=CreateWindowExW(0,cls,title,0,0,0,128,96,0,0,0,0);
    CHECK(hwnd);
    Object *factory,*adapter,*output,*chain,*chain1,*buffer,*reject;
    CHECK(CreateDXGIFactory2(0,&factory4,0)==POINTER_ERROR);
    CHECK(CreateDXGIFactory2(0,&factory4,&factory)==0);
    CHECK(CALL(factory,13,0ULL)==1);
    Object *factory_version;
    CHECK(CALL(factory,0,&factory5,&factory_version)==0 && factory_version==factory);
    u32 tearing=1;
    CHECK(CALL(factory_version,28,0ULL,&tearing,4ULL)==0 && tearing==0);
    CHECK(CALL(factory_version,28,0ULL,&tearing,8ULL)==INVALID_ARGUMENT);
    CHECK(RELEASE(factory_version)==1);
    CHECK(CALL(factory,12,0ULL,&adapter)==0);
    CHECK(CALL(factory,12,1ULL,&reject)==NOT_FOUND && !reject);
    struct AdapterDesc1 adapter_desc;
    CHECK(CALL(adapter,10,&adapter_desc)==0 && adapter_desc.name[0]!=0 && adapter_desc.luid!=0);
    Object *parent,*same_adapter;
    CHECK(CALL(adapter,6,&factory4,&parent)==0 && parent==factory);
    CHECK(RELEASE(parent)==2);
    CHECK(CALL(factory,26,adapter_desc.luid,&adapter1,&same_adapter)==0 && same_adapter==adapter);
    CHECK(RELEASE(same_adapter)==1);
    CHECK(CALL(adapter,7,0ULL,&output)==0);
    struct OutputDesc monitor;
    CHECK(CALL(output,7,&monitor)==0);
    CHECK(monitor.right-monitor.left==1920 && monitor.bottom-monitor.top==1080 && monitor.attached);
    u32 mode_count=0;
    struct ModeDesc modes[6], mode;
    CHECK(CALL(output,8,28ULL,0ULL,&mode_count,0ULL)==0 && mode_count==6);
    mode_count=1;
    CHECK(CALL(output,8,28ULL,0ULL,&mode_count,&mode)==MORE_DATA && mode_count==6);
    CHECK(CALL(output,8,28ULL,0ULL,&mode_count,modes)==0 && mode_count==6);
    CHECK(modes[0].width==640 && modes[0].height==480 && modes[0].format==28);
    CHECK(modes[5].width==1920 && modes[5].height==1080 && modes[5].format==28);
    CHECK(CALL(output,8,87ULL,0ULL,&mode_count,modes)==0 && mode_count==6);
    CHECK(modes[3].width==1280 && modes[3].height==720 && modes[3].format==87);
    struct ModeDesc target={1270,730,0,0,87,0,0};
    CHECK(CALL(output,9,&target,&mode,0ULL)==0);
    CHECK(mode.width==1280 && mode.height==720 && mode.format==87 && mode.refresh_numerator==60 && mode.refresh_denominator==1);
    CHECK(CALL(factory,8,hwnd,0ULL)==0);
    u64 associated=0;
    CHECK(CALL(factory,9,&associated)==0 && associated==hwnd);

    u64 device,queue,allocator,geometry,index,root,pipeline;
    CHECK(XenoraCreateDevice(&device)==0);
    CHECK(XenoraCreateCommandQueue(device,0,&queue)==0);
    CHECK(XenoraCreateCommandAllocator(device,0,&allocator)==0);
    CHECK(XenoraCreateBuffer(device,(u64)vertices,sizeof(vertices),&geometry)==0);
    CHECK(XenoraCreateBuffer(device,(u64)indices,sizeof(indices),&index)==0);
    CHECK(XenoraCreateRootSignature(device,0,1,&root)==0);
    CHECK(XenoraCreateTranslatedPipelineState(device,root,(u64)position_vs,sizeof(position_vs),(u64)cbv_ps,sizeof(cbv_ps),(u64)&config,&pipeline)==0);
    struct SwapDesc desc={0,0,28,0,1,0,32,3,0,4,3,LATENCY_FLAG};
    CHECK(CALL(factory,15,queue,0ULL,&desc,0ULL,0ULL,&reject)==INVALID_CALL);
    CHECK(CALL(factory,15,queue,hwnd,&desc,0ULL,0ULL,0ULL)==INVALID_CALL);
    CHECK(CALL(factory,15,queue,hwnd,0ULL,0ULL,0ULL,&reject)==INVALID_CALL);
    desc.count=1;
    CHECK(CALL(factory,15,queue,hwnd,&desc,0ULL,0ULL,&reject)==INVALID_CALL);
    desc.count=3;
    desc.width=513;
    CHECK(CALL(factory,15,queue,hwnd,&desc,0ULL,0ULL,&reject)==INVALID_CALL);
    desc.width=0;
    struct FullscreenDesc fs={60,1,1,1,0};
    CHECK(CALL(factory,15,queue,hwnd,&desc,&fs,0ULL,&reject)==UNSUPPORTED && !reject);
    fs.windowed=1;
    CHECK(CALL(factory,15,queue,hwnd,&desc,&fs,0ULL,&chain1)==0);
    CHECK(CALL(chain1,0,&swapchain3,&chain)==0);
    CHECK(RELEASE(chain1)==1);
    CHECK(CALL(chain,18,&desc)==0 && desc.width==128 && desc.height==96 && desc.count==3);
    struct LegacySwapDesc legacy;
    u64 chain_hwnd=0;
    CHECK(CALL(chain,12,&legacy)==0 && legacy.hwnd==hwnd && legacy.mode.width==128 && legacy.mode.height==96 && legacy.count==3);
    CHECK(CALL(chain,20,&chain_hwnd)==0 && chain_hwnd==hwnd);
    struct FullscreenDesc fs_read;
    CHECK(CALL(chain,19,&fs_read)==0 && fs_read.numerator==60 && fs_read.denominator==1
          && fs_read.scanline==1 && fs_read.scaling==1 && fs_read.windowed==1);
    u32 fullscreen=1;
    Object *fullscreen_output=output;
    CHECK(CALL(chain,11,&fullscreen,&fullscreen_output)==0 && !fullscreen && !fullscreen_output);
    struct ModeDesc resize_target={129,97,0,0,28,0,0};
    int client_rect[4];
    CHECK(CALL(chain,14,&resize_target)==0);
    CHECK(GetClientRect(hwnd,client_rect) && client_rect[2]==129 && client_rect[3]==97);
    CHECK(CALL(chain,18,&desc)==0 && desc.width==128 && desc.height==96);
    CHECK(XenoraDestroyCommandQueue(queue)!=0);
    CHECK(CALL(chain,9,3ULL,&surface,&reject)==INVALID_CALL && !reject);
    CHECK(CALL(chain,9,0ULL,&surface,0ULL)==POINTER_ERROR);
    u64 waitable=CALL(chain,33,0ULL);
    CHECK(waitable && CALL(chain,31,2ULL)==0);
    u32 latency=0;
    CHECK(CALL(chain,32,&latency)==0 && latency==2);
    // Two credits must be supplied by SetMaximumFrameLatency(2), but a
    // third nonblocking wait cannot complete until a frame is presented.
    CHECK(WaitForSingleObject(waitable,0)==0);
    CHECK(WaitForSingleObject(waitable,0)==0);
    CHECK(WaitForSingleObject(waitable,0)==258);
    i64 last_qpc=0;
    for (u32 frame=0;frame<6;++frame) {
        u32 width=128,height=96;
        if (frame==5) {
            Object *second_buffer;
            CHECK(CALL(chain,9,2ULL,&surface,&buffer)==0);
            CHECK(CALL(chain,9,2ULL,&surface,&second_buffer)==0 && second_buffer==buffer);
            CHECK(MoveWindow(hwnd,0,0,160,120,1));
            CHECK(resized==1);
            struct Message msg;
            CHECK(GetMessageW(&msg,hwnd,RESIZE_ACK,RESIZE_ACK)==1);
            CHECK(DispatchMessageW(&msg)==0 && acknowledged==1);
            CHECK(CALL(chain,13,0ULL,0ULL,0ULL,0ULL,(u64)LATENCY_FLAG)==INVALID_CALL);
            CHECK(RELEASE(buffer)==1);
            CHECK(CALL(chain,13,0ULL,0ULL,0ULL,0ULL,(u64)LATENCY_FLAG)==INVALID_CALL);
            CHECK(RELEASE(second_buffer)==0);
            CHECK(CALL(chain,13,0ULL,0ULL,0ULL,87ULL,(u64)LATENCY_FLAG)==0);
            CHECK(CALL(buffer,1,0ULL)==0); // retired surface cannot be revived
            CHECK(CALL(chain,18,&desc)==0 && desc.width==160 && desc.height==120 && desc.count==3 && desc.format==87);
            width=160;height=120;
        }
        if (frame!=0) CHECK(WaitForSingleObject(waitable,0)==0);
        u32 active=(frame==5)?0:frame%3;
        CHECK(CALL(chain,36,0ULL)==active);
        CHECK(CALL(chain,9,(u64)active,&surface,&buffer)==0);
        u32 surface_desc[5];
        CHECK(CALL(buffer,8,surface_desc)==0 && surface_desc[0]==width && surface_desc[1]==height
              && surface_desc[2]==(frame==5?87u:28u) && surface_desc[3]==1 && surface_desc[4]==0);
        draw(device,queue,allocator,root,pipeline,geometry,index,buffer,frame,width,height);
        CHECK(RELEASE(buffer)==0);
        CHECK(CALL(output,10,0ULL)==0); // IDXGIOutput::WaitForVBlank
        // DXGI_PRESENT_TEST is non-mutating, including the buffer index and
        // presentation count, and cannot contribute an observed frame.
        u32 count_before=99;
        CHECK(CALL(chain,8,1ULL,1ULL)==0);
        CHECK(CALL(chain,36,0ULL)==active);
        CHECK(CALL(chain,17,&count_before)==0 && count_before==frame);
        if (frame==5) {
            static const struct PresentParameters params={0};
            CHECK(CALL(chain,22,1ULL,0ULL,&params)==0);
        } else {
            CHECK(CALL(chain,8,1ULL,0ULL)==0);
        }
        CHECK(CALL(chain,36,0ULL)==(active+1)%3);
        struct FrameStatistics stats;
        u32 last=0;
        CHECK(CALL(chain,16,&stats)==0);
        CHECK(CALL(chain,17,&last)==0 && last==frame+1 && stats.present==last && stats.refresh==last);
        CHECK(stats.qpc-last_qpc>=340000);
        last_qpc=stats.qpc;
    }
    // Repeated balanced acquisitions do not exhaust bounded COM storage.
    for (u32 i=0;i<1100;++i) {
        CHECK(CALL(chain,9,0ULL,&surface,&buffer)==0);
        CHECK(RELEASE(buffer)==0);
    }
    CHECK(RELEASE(output)==0);
    CHECK(RELEASE(adapter)==0);
    CHECK(DestroyWindow(hwnd));
    CHECK(CALL(chain,8,1ULL,0ULL)==INVALID_CALL);
    CHECK(CALL(factory,15,queue,hwnd,&desc,0ULL,0ULL,&reject)==INVALID_CALL);
    CHECK(CloseHandle(waitable));
    CHECK(RELEASE(chain)==0);
    CHECK(RELEASE(chain)==0);
    CHECK(XenoraDestroyCommandQueue(queue)==0);
    // Device created from the enumerated adapter shares its factory.
    // Create a separate D3D11 chain directly on that device and check that
    // the retained controlling device and logical texture remain usable.
    CHECK(CALL(factory,12,0ULL,&adapter)==0);
    Object *d3d,*dxgi,*device_adapter,*texture,*same_device;
    u32 level=0;
    CHECK(D3D11CreateDevice(adapter,0,0,0,0,0,7,&d3d,&level,0)==0 && level==0xb000);
    CHECK(CALL(adapter,7,0ULL,&output)==0);
    target.format=0;
    CHECK(CALL(output,9,&target,&mode,0ULL)==INVALID_CALL);
    CHECK(CALL(output,9,&target,&mode,d3d)==0 && mode.format==28);
    CHECK(RELEASE(output)==0);
    CHECK(CALL(d3d,0,&dxgi_device,&dxgi)==0);
    CHECK(CALL(dxgi,7,&device_adapter)==0 && device_adapter==adapter);
    CHECK(CALL(device_adapter,6,&factory4,&parent)==0 && parent==factory);
    RELEASE(parent);
    RELEASE(device_adapter);
    RELEASE(dxgi);
    hwnd=CreateWindowExW(0,cls,title,0,0,0,32,32,0,0,0,0);
    CHECK(hwnd);
    struct SwapDesc direct={32,32,28,0,1,0,32,2,0,4,0,0};
    CHECK(CALL(factory,15,d3d,hwnd,&direct,0ULL,0ULL,&chain)==0);
    CHECK(CALL(chain,7,&device11,&same_device)==0 && same_device==d3d);
    RELEASE(same_device);
    RELEASE(d3d);
    CHECK(CALL(chain,9,0ULL,&texture2d,&texture)==0);
    CHECK(RELEASE(texture)==0);
    CHECK(CALL(chain,13,2ULL,2049ULL,2048ULL,28ULL,0ULL)==INVALID_CALL);
    CHECK(CALL(chain,13,2ULL,2048ULL,2048ULL,28ULL,0ULL)==0);
    struct SwapDesc enlarged;
    CHECK(CALL(chain,18,&enlarged)==0 && enlarged.width==2048 && enlarged.height==2048);
    CHECK(CALL(chain,9,0ULL,&texture2d,&texture)==0);
    CHECK(RELEASE(texture)==0);
    CHECK(RELEASE(chain)==0);
    CHECK(RELEASE(adapter)==0);
    CHECK(DestroyWindow(hwnd));
    CHECK(RELEASE(factory)==0);
    ExitProcess(0);
}

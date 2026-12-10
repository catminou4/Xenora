// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 caller for public WIC and DXGI layouts.
#include "images.h"
#include "translated-shaders.h"
int _fltused = 0;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned long long u64;
typedef long long i64;
typedef unsigned char u8;
typedef u64 (*method)(u64, ...);
typedef struct { method *vtable; } Object;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) CALL(obj, 2, 0ULL)
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define IMPORT __declspec(dllimport)
#define INVALID 0x80070057u
#define WRONG_STATE 0x88982f04u
#define LOCKED 0x88982f0du
#define BAD_IMAGE 0x88982f60u
#define BAD_HEADER 0x88982f61u
#define UNSUPPORTED_PIXEL 0x88982f80u
#define SMALL_BUFFER 0x88982f8cu
#define MISSING_FRAME 0x88982f62u

struct Guid { u32 a; u16 b,c; u8 d[8]; };
#define PIXEL(n) {0x6fddc324,0x4e03,0x4bfe,{0xb1,0x85,0x3d,0x77,0x76,0x8d,0xc9,(n)}}
static const struct Guid unknown = {0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const struct Guid wic_class = {0xcacaf262,0x9370,0x4615,{0xa1,0x3b,0x9f,0x55,0x39,0xda,0x4c,0x0a}};
static const struct Guid wic_class2 = {0x317d06e8,0x5f24,0x433d,{0xbd,0xf7,0x79,0xce,0x68,0xd8,0xab,0xc2}};
static const struct Guid wic_factory = {0xec5ec8a9,0xc395,0x4314,{0x9c,0x77,0x54,0xd7,0xa9,0x35,0xff,0x70}};
static const struct Guid wic_factory2 = {0x7b816b45,0x1996,0x4476,{0xb1,0x32,0xde,0x9e,0x24,0x7c,0x8a,0xf0}};
static const struct Guid rgba = {0xf5c7ad2d,0x6a8d,0x43dd,{0xa7,0xa8,0xa2,0x99,0x35,0x26,0x1a,0xe9}};
static const struct Guid bgra = PIXEL(15), pbgra = PIXEL(16);
static const struct Guid unsupported = {0x11111111,0x2222,0x3333,{0}};
static const struct Guid containers[] = {
    {0x1b7cfaf4,0x713f,0x473c,{0xbb,0xcd,0x61,0x37,0x42,0x5f,0xae,0xaf}},
    {0x19e4a5aa,0x5662,0x4fc5,{0xa0,0xc0,0x17,0x58,0x02,0x8e,0x10,0x57}},
    {0x0af1d87e,0xfcfe,0x4188,{0xbd,0xeb,0xa7,0x90,0x64,0x71,0xcb,0xe3}},
    {0x9967cb95,0x2e85,0x4ac8,{0x8c,0xa2,0x83,0xd7,0xcc,0xd4,0x25,0xc9}},
};
static const struct Guid dxgi_factory = {0x1bc6ea02,0xef36,0x464f,{0xbf,0x0c,0x21,0xca,0x39,0xe5,0x16,0x8a}};
static const struct Guid swapchain3 = {0x94d99bdb,0xf1f8,0x4ab0,{0xb2,0x36,0x7d,0xa0,0x17,0x0e,0xda,0xb1}};
static const struct Guid surface = {0xcafcb56c,0x6ac3,0x4889,{0xbf,0x47,0x9e,0x23,0xbb,0xd2,0x60,0xec}};
struct Rect { int x,y,w,h; };
struct Stat { u64 name; u32 type,pad; u64 size; u8 rest[56]; };
struct WindowClass {
    u32 size,style;
    i64 (*proc)(u64,u32,u64,i64);
    int class_extra,window_extra;
    u64 instance,icon,cursor,background;
    const u16 *menu_name,*class_name;
    u64 small_icon;
};
struct SwapDesc { u32 width,height,format,stereo,samples,quality,usage,count,scaling,effect,alpha,flags; };
struct ColorState { u32 mask,enable,source_rgb,dest_rgb,rgb_op,source_a,dest_a,alpha_op; };
struct FaceState { u32 compare,fail,depth_fail,pass; };
struct PipelineConfig {
    u32 count,depth_compare,depth_write,stencil_enable,read_mask,write_mask,ccw,reserved;
    struct ColorState colors[4];
    struct FaceState front,back;
};
struct TargetBinding { u64 target; u32 load,clear; };
_Static_assert(sizeof(struct Guid)==16 && sizeof(struct Rect)==16 && sizeof(struct Stat)==80,"WIC ABI");
_Static_assert(sizeof(struct WindowClass)==80 && sizeof(struct SwapDesc)==48 && sizeof(struct PipelineConfig)==192,"graphics ABI");

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u64 CreateFileW(const u16*,u32,u32,u64,u32,u32,u64);
IMPORT u32 WriteFile(u64,const void*,u32,u32*,u64);
IMPORT u32 CloseHandle(u64);
IMPORT u32 CoInitializeEx(void*,u32);
IMPORT void CoUninitialize(void);
IMPORT u32 CoCreateInstance(const struct Guid*,void*,u32,const struct Guid*,Object**);
IMPORT u32 WICCreateImagingFactory_Proxy(u32,Object**);
IMPORT u32 WICConvertBitmapSource(const struct Guid*,Object*,Object**);
IMPORT u16 RegisterClassExW(const struct WindowClass*);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT i64 DefWindowProcW(u64,u32,u64,i64);
IMPORT u32 DestroyWindow(u64);
IMPORT u32 CreateDXGIFactory2(u32,const struct Guid*,Object**);
IMPORT u32 XenoraCreateDevice(u64*);
IMPORT u32 XenoraCreateCommandQueue(u64,u32,u64*);
IMPORT u32 XenoraCreateCommandAllocator(u64,u32,u64*);
IMPORT u32 XenoraCreateCommandList(u64,u64,u32,u64*);
IMPORT u32 XenoraCreateBuffer(u64,u64,u64,u64*);
IMPORT u32 XenoraCreateTexture2D(u64,u32,u32,u32,u64,u64*);
IMPORT u32 XenoraCreateDescriptorHeap(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateShaderResourceView(u64,u64,u32,u64,u32);
IMPORT u32 XenoraCreateSampler(u64,u64,u32,u32,u32,u32,u32);
IMPORT u32 XenoraCreateRootSignature(u64,u32,u32,u64*);
IMPORT u32 XenoraCreateTranslatedPipelineState(u64,u64,u64,u32,u64,u32,u64,u64*);
IMPORT u32 XenoraSetGraphicsRootSignature(u64,u64);
IMPORT u32 XenoraSetPipelineState(u64,u64);
IMPORT u32 XenoraSetTranslatedRenderTargets(u64,u64,u32);
IMPORT u32 XenoraSetTranslatedConstantBuffer(u64,u32,u32,u64,u32);
IMPORT u32 XenoraSetViewport(u64,u32,u32);
IMPORT u32 XenoraSetVertexBuffer(u64,u32,u64,u64,u64);
IMPORT u32 XenoraSetIndexBuffer(u64,u64,u64,u32);
IMPORT u32 XenoraSetDescriptorHeaps(u64,u64,u64);
IMPORT u32 XenoraSetGraphicsRootDescriptorTable(u64,u32,u64,u32);
IMPORT u32 XenoraDrawIndexed(u64,u32,u32,u64);
IMPORT u32 XenoraCloseCommandList(u64);
IMPORT u32 XenoraExecuteCommandLists(u64,u64);
IMPORT u32 XenoraDestroyCommandList(u64);

static u8 decoded[32*16*4], displayed[8*8*4];
static const struct { const u8 *data; u32 size,width,height; const u16 *path; } assets[] = {
    {png, sizeof(png), 8, 8, (const u16*)L"C:\\adam7.png"},
    {jpeg,sizeof(jpeg),32,16,(const u16*)L"C:\\restart420.jpg"},
    {bmp,sizeof(bmp),8,8,(const u16*)L"C:\\bitfields.bmp"},
    {dds,sizeof(dds),8,8,(const u16*)L"C:\\dxt1.dds"},
};

static int equal(const void *left,const void *right,u32 n) {
    const u8 *a=left,*b=right;
    for (u32 i=0;i<n;++i) if (a[i]!=b[i]) return 0;
    return 1;
}
static u32 expected(u32 index,u32 x,u32 y) {
    u8 r,g,b,a=255;
    if (index==0) { r=(u8)(x*31); g=(u8)(y*29); b=(u8)((x+y)*17); a=(u8)(x*19+y*23); }
    else if (index==1) { r=g=b=(x<16)?80:176; }
    else if (index==2) { r=(u8)(x*32); g=(u8)(y*32); b=64; a=128; }
    else { r=(y<4&&x<4)||(y>=4&&x>=4)?255:0;
           g=x>=4?255:0; b=y>=4?255:0; }
    return (u32)r | ((u32)g<<8) | ((u32)b<<16) | ((u32)a<<24);
}
static void write_asset(u32 index) {
    u64 file=CreateFileW(assets[index].path,0xc0000000u,0,0,2,0,0);
    CHECK(file!=0 && file!=~0ULL);
    u32 written=0;
    CHECK(WriteFile(file,assets[index].data,assets[index].size,&written,0));
    CHECK(written==assets[index].size && CloseHandle(file));
}
static Object *stream_from_memory(Object *factory,u32 index) {
    Object *stream;
    CHECK(CALL(factory,14,&stream)==0);
    CHECK(CALL(stream,16,assets[index].data,(u64)assets[index].size)==0);
    u8 prefix[8]; u32 count=0;
    CHECK(CALL(stream,3,prefix,8ULL,&count)==0 && count==8);
    CHECK(equal(prefix,assets[index].data,8));
    struct Stat stat;
    CHECK(CALL(stream,12,&stat,1ULL)==0 && stat.type==2 && stat.size==assets[index].size);
    u64 position=99;
    CHECK(CALL(stream,5,1ULL,2ULL,&position)==0 && position==assets[index].size+1);
    CHECK(CALL(stream,3,prefix,1ULL,&count)==1 && count==0);
    CHECK(CALL(stream,5,0ULL,0ULL,&position)==0 && position==0);
    return stream;
}
static Object *decode_frame(Object *factory,u32 index,int memory) {
    Object *decoder,*frame,*bad;
    if (memory) {
        Object *stream=stream_from_memory(factory,index);
        CHECK(CALL(factory,4,stream,0ULL,0ULL,&decoder)==0);
        CHECK(RELEASE(stream)==0);
    } else {
        CHECK(CALL(factory,3,assets[index].path,0ULL,0x80000000ULL,0ULL,&decoder)==0);
    }
    struct Guid format;
    u32 count=0,w=0,h=0;
    CHECK(CALL(decoder,5,&format)==0 && equal(&format,&containers[index],16));
    CHECK(CALL(decoder,12,&count)==0 && count==1);
    CHECK(CALL(decoder,13,1ULL,&bad)==MISSING_FRAME && !bad);
    CHECK(CALL(decoder,13,0ULL,&frame)==0);
    CHECK(RELEASE(decoder)==0);
    CHECK(CALL(frame,3,&w,&h)==0 && w==assets[index].width && h==assets[index].height);
    CHECK(CALL(frame,4,&format)==0 && equal(&format,&rgba,16));
    double dpi_x=0,dpi_y=0;
    CHECK(CALL(frame,5,&dpi_x,&dpi_y)==0 && dpi_x==96.0 && dpi_y==96.0);
    CHECK(CALL(frame,7,0ULL,(u64)(w*4),(u64)(w*h*4),decoded)==0);
    for (u32 y=0;y<h;++y) for (u32 x=0;x<w;++x) {
        u32 value=expected(index,x,y);
        CHECK(equal(decoded+(y*w+x)*4,&value,4));
    }
    return frame;
}
static u8 premultiply(u8 c,u8 a) { return (u8)(((u32)c*a+127)/255); }

static void transformations(Object *factory,Object *frame) {
    Object *converter,*premul,*bitmap,*lock,*bad,*memory_bitmap,*blank;
    u32 yes=0;
    CHECK(CALL(factory,10,&converter)==0);
    CHECK(CALL(converter,9,&rgba,&bgra,&yes)==0 && yes==1);
    CHECK(CALL(converter,9,&rgba,&unsupported,&yes)==0 && yes==0);
    CHECK(CALL(converter,8,frame,&unsupported,0ULL,0ULL,0.0,0ULL)==UNSUPPORTED_PIXEL);
    CHECK(CALL(converter,8,frame,&bgra,0ULL,0ULL,0.0,0ULL)==0);
    struct Rect region={1,1,2,2}, outside={7,7,2,2};
    u8 sub[24];
    for (u32 i=0;i<sizeof(sub);++i) sub[i]=0xee;
    CHECK(CALL(converter,7,&region,12ULL,20ULL,sub)==0);
    for (u32 y=0;y<2;++y) for (u32 x=0;x<2;++x) {
        u32 pixel=expected(0,x+1,y+1);
        CHECK(sub[y*12+x*4]==(u8)(pixel>>16));
        CHECK(sub[y*12+x*4+1]==(u8)(pixel>>8));
        CHECK(sub[y*12+x*4+2]==(u8)pixel);
        CHECK(sub[y*12+x*4+3]==(u8)(pixel>>24));
    }
    CHECK(sub[8]==0xee && sub[11]==0xee && sub[20]==0xee);
    CHECK(CALL(converter,7,&region,7ULL,24ULL,sub)==INVALID);
    CHECK(CALL(converter,7,&region,8ULL,15ULL,sub)==SMALL_BUFFER);
    CHECK(CALL(converter,7,&outside,8ULL,24ULL,sub)==INVALID);
    CHECK(WICConvertBitmapSource(&pbgra,frame,&premul)==0);
    CHECK(CALL(premul,7,&region,8ULL,16ULL,sub)==0);
    for (u32 y=0;y<2;++y) for (u32 x=0;x<2;++x) {
        u32 pixel=expected(0,x+1,y+1);
        u8 a=(u8)(pixel>>24),*p=sub+(y*2+x)*4;
        CHECK(p[0]==premultiply((u8)(pixel>>16),a) && p[1]==premultiply((u8)(pixel>>8),a) && p[2]==premultiply((u8)pixel,a) && p[3]==a);
    }
    CHECK(CALL(factory,18,converter,1ULL,&bitmap)==0);
    CHECK(CALL(bitmap,8,&region,2ULL,&lock)==0);
    CHECK(CALL(bitmap,8,&region,1ULL,&bad)==LOCKED && !bad);
    CHECK(CALL(bitmap,7,&region,8ULL,16ULL,sub)==LOCKED);
    u32 w,h,stride,size; u8 *data;
    struct Guid format;
    CHECK(CALL(bitmap,3,&w,&h)==0 && w==8 && h==8);
    CHECK(CALL(bitmap,4,&format)==0 && equal(&format,&bgra,16));
    CHECK(CALL(lock,3,&w,&h)==0 && w==2 && h==2);
    CHECK(CALL(lock,4,&stride)==0 && stride==8);
    CHECK(CALL(lock,5,&size,&data)==0 && size==16 && data);
    CHECK(CALL(lock,6,&format)==0 && equal(&format,&bgra,16));
    data[0]=91; data[1]=92; data[2]=93; data[3]=94;
    CHECK(RELEASE(lock)==0);
    CHECK(CALL(bitmap,7,&region,8ULL,16ULL,sub)==0);
    CHECK(sub[0]==91 && sub[1]==92 && sub[2]==93 && sub[3]==94);
    CHECK(CALL(lock,4,&stride)==WRONG_STATE);
    CHECK(CALL(factory,20,2ULL,2ULL,&bgra,8ULL,16ULL,sub,&memory_bitmap)==0);
    CHECK(CALL(memory_bitmap,7,0ULL,8ULL,16ULL,sub)==0 && sub[0]==91);
    CHECK(CALL(factory,17,2ULL,2ULL,&rgba,1ULL,&blank)==0);
    CHECK(CALL(blank,7,0ULL,8ULL,16ULL,sub)==0);
    for (u32 i=0;i<16;++i) CHECK(sub[i]==0);
    CHECK(RELEASE(blank)==0 && RELEASE(memory_bitmap)==0);
    CHECK(RELEASE(bitmap)==0 && RELEASE(premul)==0 && RELEASE(converter)==0);
    CHECK(CALL(converter,3,&w,&h)==WRONG_STATE);

    // Linear midpoint: 2x2 input to 1x1 has the exact rounded channel means.
    static const u8 square[16]={0,0,0,255, 10,20,30,255, 20,40,60,255, 30,60,90,255};
    Object *scaler;
    CHECK(CALL(factory,20,2ULL,2ULL,&rgba,8ULL,16ULL,square,&memory_bitmap)==0);
    CHECK(CALL(factory,11,&scaler)==0);
    CHECK(CALL(scaler,8,memory_bitmap,1ULL,1ULL,1ULL)==0);
    CHECK(CALL(scaler,7,0ULL,4ULL,4ULL,sub)==0);
    CHECK(sub[0]==15 && sub[1]==30 && sub[2]==45 && sub[3]==255);
    CHECK(RELEASE(scaler)==0 && RELEASE(memory_bitmap)==0);
}
static void negative_cases(Object *factory) {
    Object *stream,*bad;
    static const u8 broken[]={0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a,0};
    CHECK(CALL(factory,14,&stream)==0);
    CHECK(CALL(stream,16,broken,(u64)sizeof(broken))==0);
    u32 result=(u32)CALL(factory,4,stream,0ULL,0ULL,&bad);
    CHECK((result==BAD_IMAGE || result==BAD_HEADER) && !bad);
    CHECK(RELEASE(stream)==0);
    CHECK(CALL(factory,3,(const u16*)L"C:\\..\\adam7.png",0ULL,0x80000000ULL,0ULL,&bad)==INVALID && !bad);
    CHECK(CALL(factory,3,(const u16*)L"/tmp/adam7.png",0ULL,0x80000000ULL,0ULL,&bad)==INVALID && !bad);
    CHECK(CALL(factory,3,assets[0].path,1ULL,0x80000000ULL,0ULL,&bad)==0x80004003u && !bad);
}
static const struct Vertex { float pos[4],uv[4]; } vertices[]={
    {{-1,1,0.5f,1},{0,0,0,0}},
    {{3,1,0.5f,1},{2,0,0,0}},
    {{-1,-3,0.5f,1},{0,2,0,0}},
};
static const u16 indices[]={0,1,2};
__declspec(align(256)) static const float mvp[64]={[0]=1,[5]=1,[10]=1,[15]=1};
static const struct PipelineConfig config={.count=1,.depth_compare=8,.colors={{.mask=15}}};
static const u16 cls[]={'W','I','C',0};
static i64 wndproc(u64 hwnd,u32 msg,u64 wparam,i64 lparam) { return DefWindowProcW(hwnd,msg,wparam,lparam); }
static u64 device,queue,allocator,geometry,index_buffer,root,pipeline,sampler_heap;
static Object *chain;

static u64 create_presentation(void) {
    static const struct WindowClass window_class={.size=80,.proc=wndproc,.class_name=cls};
    CHECK(RegisterClassExW(&window_class));
    u64 hwnd=CreateWindowExW(0,cls,cls,0,0,0,8,8,0,0,0,0);
    CHECK(hwnd);
    CHECK(XenoraCreateDevice(&device)==0);
    CHECK(XenoraCreateCommandQueue(device,0,&queue)==0);
    CHECK(XenoraCreateCommandAllocator(device,0,&allocator)==0);
    CHECK(XenoraCreateBuffer(device,(u64)vertices,sizeof(vertices),&geometry)==0);
    CHECK(XenoraCreateBuffer(device,(u64)indices,sizeof(indices),&index_buffer)==0);
    CHECK(XenoraCreateDescriptorHeap(device,1,1,&sampler_heap)==0);
    CHECK(XenoraCreateSampler(device,sampler_heap,0,0,1,1,1)==0);
    CHECK(XenoraCreateRootSignature(device,0,1,&root)==0);
    CHECK(XenoraCreateTranslatedPipelineState(device,root,(u64)mvp_vs,sizeof(mvp_vs),(u64)sample_ps,sizeof(sample_ps),(u64)&config,&pipeline)==0);
    Object *factory,*chain1;
    CHECK(CreateDXGIFactory2(0,&dxgi_factory,&factory)==0);
    struct SwapDesc desc={8,8,28,0,1,0,32,2,0,4,3,0};
    CHECK(CALL(factory,15,queue,hwnd,&desc,0ULL,0ULL,&chain1)==0);
    CHECK(CALL(chain1,0,&swapchain3,&chain)==0);
    CHECK(RELEASE(chain1)==1);
    CHECK(RELEASE(factory)>0);
    return hwnd;
}
static void present_image(Object *factory,Object *frame,u32 image) {
    Object *scaler,*source,*buffer;
    CHECK(WICConvertBitmapSource(&rgba,frame,&source)==0 && source==frame);
    CHECK(CALL(factory,11,&scaler)==0);
    CHECK(CALL(scaler,8,source,8ULL,8ULL,0ULL)==0);
    CHECK(CALL(scaler,7,0ULL,32ULL,256ULL,displayed)==0);
    CHECK(RELEASE(scaler)==0 && RELEASE(source)==1);
    // Create a guest-backed texture from the actual WIC output; the existing
    // translated sampling path draws it into the live GetBuffer surface.
    u64 texture,heap,list;
    CHECK(XenoraCreateTexture2D(device,8,8,28,(u64)displayed,&texture)==0);
    CHECK(XenoraCreateDescriptorHeap(device,0,1,&heap)==0);
    CHECK(XenoraCreateShaderResourceView(device,heap,0,texture,28)==0);
    if (image!=0) CHECK(CALL(chain,13,0ULL,8ULL,8ULL,(u64)((image&1)?87:28),0ULL)==0);
    u32 active=(u32)CALL(chain,36,0ULL);
    CHECK(CALL(chain,9,(u64)active,&surface,&buffer)==0);
    CHECK(XenoraCreateCommandList(device,allocator,0,&list)==0);
    CHECK(XenoraSetDescriptorHeaps(list,heap,sampler_heap)==0);
    CHECK(XenoraSetGraphicsRootSignature(list,root)==0);
    CHECK(XenoraSetGraphicsRootDescriptorTable(list,0,heap,0)==0);
    CHECK(XenoraSetGraphicsRootDescriptorTable(list,1,sampler_heap,0)==0);
    CHECK(XenoraSetViewport(list,8,8)==0);
    CHECK(XenoraSetVertexBuffer(list,0,geometry,0,sizeof(struct Vertex))==0);
    CHECK(XenoraSetIndexBuffer(list,index_buffer,0,57)==0);
    struct TargetBinding binding={(u64)buffer,1,0xff000000u};
    CHECK(XenoraSetTranslatedRenderTargets(list,(u64)&binding,1)==0);
    CHECK(XenoraSetPipelineState(list,pipeline)==0);
    CHECK(XenoraSetTranslatedConstantBuffer(list,0,0,(u64)mvp,256)==0);
    CHECK(XenoraDrawIndexed(list,3,1,0)==0);
    CHECK(XenoraCloseCommandList(list)==0);
    CHECK(XenoraExecuteCommandLists(queue,list)==0);
    CHECK(XenoraDestroyCommandList(list)==0);
    CHECK(RELEASE(buffer)==0);
    CHECK(CALL(chain,8,0ULL,0ULL)==0);
}
void entry(void) {
    Object *factory,*proxy,*factory2,*identity;
    CHECK(CoInitializeEx(0,2)==0);
    CHECK(CoCreateInstance(&wic_class,0,1,&wic_factory,&factory)==0);
    CHECK(WICCreateImagingFactory_Proxy(0x236,&proxy)==0);
    CHECK(CoCreateInstance(&wic_class2,0,1,&wic_factory2,&factory2)==0);
    CHECK(CALL(factory2,0,&unknown,&identity)==0 && identity==factory2);
    CHECK(RELEASE(identity)==1 && RELEASE(factory2)==0);
    u64 hwnd=create_presentation();
    for (u32 i=0;i<4;++i) {
        write_asset(i);
        Object *file_frame=decode_frame(factory,i,0), *stream_frame=decode_frame(proxy,i,1);
        if (i==0) transformations(factory,file_frame);
        present_image(factory,stream_frame,i);
        CHECK(RELEASE(file_frame)==0 && RELEASE(stream_frame)==0);
    }
    negative_cases(proxy);
    Object *package_decoder,*package_frame;
    CHECK(CALL(factory,3,(const u16*)L"P:\\ADAM7.PNG",0ULL,0x80000000ULL,0ULL,&package_decoder)==0);
    CHECK(CALL(package_decoder,13,0ULL,&package_frame)==0);
    CHECK(RELEASE(package_decoder)==0);
    CHECK(CALL(package_frame,7,0ULL,32ULL,256ULL,decoded)==0);
    for (u32 y=0;y<8;++y) for (u32 x=0;x<8;++x) {
        u32 value=expected(0,x,y);
        CHECK(equal(decoded+(y*8+x)*4,&value,4));
    }
    CHECK(RELEASE(package_frame)==0);
    Object *file_stream,*alias_stream;
    CHECK(CALL(proxy,14,&file_stream)==0 && CALL(file_stream,15,assets[0].path,0x80000000ULL)==0);
    CHECK(CALL(proxy,14,&alias_stream)==0 && CALL(alias_stream,14,file_stream)==0);
    CHECK(RELEASE(file_stream)==0);
    u8 one; u32 count=0;
    CHECK(CALL(alias_stream,3,&one,1ULL,&count)==0 && count==1 && one==png[0]);
    CHECK(RELEASE(alias_stream)==0);
    CHECK(RELEASE(chain)==0 && DestroyWindow(hwnd));
    CHECK(RELEASE(proxy)==0 && RELEASE(factory)==0);
    CoUninitialize();
    // A lock exists in the MTA but its data pointer is explicitly unsupported.
    CHECK(CoInitializeEx(0,0)==0);
    Object *mta_factory,*mta_bitmap,*mta_lock;
    CHECK(WICCreateImagingFactory_Proxy(0x237,&mta_factory)==0);
    CHECK(CALL(mta_factory,17,1ULL,1ULL,&rgba,1ULL,&mta_bitmap)==0);
    CHECK(CALL(mta_bitmap,8,0ULL,1ULL,&mta_lock)==0);
    u8 *mta_pointer=0; u32 size=0;
    CHECK(CALL(mta_lock,5,&size,&mta_pointer)==0x80004001u);
    CHECK(RELEASE(mta_lock)==0 && RELEASE(mta_bitmap)==0 && RELEASE(mta_factory)==0);
    CoUninitialize();
    ExitProcess(0);
}

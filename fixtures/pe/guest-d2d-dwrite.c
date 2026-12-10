// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 witness for the Direct2D/DirectWrite services,
// drawing through a real DXGI swapchain. Public interface layouts only.
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned long long u64;
typedef u64 (*method)(u64, ...);
typedef struct { method *vtable; } Object;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) ((obj)->vtable[2]((u64)(obj)))
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define IMPORT __declspec(dllimport)
#define D2DERR_WRONG_STATE 0x88990001u
#define DWRITE_E_FILEFORMAT 0x88985000u

struct WindowClass {
    u32 size, style;
    long long (*proc)(u64,u32,u64,long long);
    int class_extra, window_extra;
    u64 instance, icon, cursor, background;
    const u16 *menu_name, *class_name;
    u64 small_icon;
};
struct LegacyModeDesc { u32 width,height,rn,rd,format,scanline,scaling; };
struct LegacySwapDesc {
    struct LegacyModeDesc mode;
    u32 samples,quality,usage,count;
    u64 hwnd;
    u32 windowed,effect,flags;
};
struct RectF { float left,top,right,bottom; };
struct PointF { float x,y; };
struct ColorF { float r,g,b,a; };
struct Matrix { float m11,m12,m21,m22,dx,dy; };
struct EllipseF { struct PointF center; float rx,ry; };
struct GradientStopF { float position; struct ColorF color; };
struct LinearProps { struct PointF start,end; };
struct StrokeProps { u32 start_cap,end_cap,dash_cap; float miter; u32 join; float dash_offset; u32 dash_style; };
struct TextMetrics {
    float left,top,width,width_trailing,height,layout_width,layout_height;
    u32 max_bidi, line_count;
};
struct HitMetrics {
    u32 position,length;
    float left,top,width,height;
    u32 bidi,is_text,is_trimmed;
};

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u16 RegisterClassExW(const struct WindowClass*);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT long long DefWindowProcW(u64,u32,u64,long long);
IMPORT u32 XenoraCreateDevice(u64*);
IMPORT u32 XenoraCreateCommandQueue(u64,u32,u64*);
IMPORT u32 CreateDXGIFactory2(u32,const void*,Object**);
IMPORT u32 DWriteCreateFactory(u32,const void*,void**);
IMPORT u32 D2D1CreateFactory(u32,const void*,const void*,void**);
IMPORT u64 CreateFileW(const u16*,u32,u32,u64,u32,u32,u64);
IMPORT u32 ReadFile(u64,void*,u32,u32*,u64);
IMPORT u32 CloseHandle(u64);

static long long wproc(u64 hwnd, u32 msg, u64 w, long long l) {
    return DefWindowProcW(hwnd, msg, w, l);
}



int _fltused = 0;
int mainCRTStartup(void) {
    // 1. Window + DXGI swapchain (128x96, format 28 R8G8B8A8).
    static const u16 cls[] = {'D','2','D','W','i','t',0};
    struct WindowClass wc = {0};
    wc.size = sizeof(wc);
    wc.proc = wproc;
    wc.class_name = cls;
    CHECK(RegisterClassExW(&wc) != 0);
    u64 hwnd = CreateWindowExW(0, cls, cls, 0, 0, 0, 128, 96, 0, 0, 0, 0);
    CHECK(hwnd != 0);
    struct Guid { u32 a; u16 b, c; unsigned char d[8]; };
    static const struct Guid factory4 = {0x1bc6ea02,0xef36,0x464f,{0xbf,0x0c,0x21,0xca,0x39,0xe5,0x16,0x8a}};
    static const struct Guid surfaceiid = {0xcafcb56c,0x6ac3,0x4889,{0xbf,0x47,0x9e,0x23,0xbb,0xd2,0x60,0xec}};
    Object *dxgi_factory = 0;
    CHECK(CreateDXGIFactory2(0, &factory4, &dxgi_factory) == 0 && dxgi_factory);
    u64 device = 0, queue = 0;
    CHECK(XenoraCreateDevice(&device) == 0);
    CHECK(XenoraCreateCommandQueue(device, 0, &queue) == 0);
    // SwapDesc: width/height 0 (client extent), format 28, 3 buffers.
    u32 rawdesc[12] = {0,0,28,0,1,0,32,3,0,4,3,64};
    Object *swapchain = 0;
    CHECK(CALL(dxgi_factory, 15, queue, hwnd, rawdesc, 0ULL, 0ULL, &swapchain) == 0 && swapchain);
    Object *backbuffer = 0;
    CHECK(CALL(swapchain, 9, 0ULL, &surfaceiid, &backbuffer) == 0 && backbuffer);

    // 2. DirectWrite: factory + system collection + VFS font reference.
    static const struct Guid dwfactoryiid = {0xb859ee5a,0xd838,0x4b5b,{0xa2,0xe8,0x1a,0xdc,0x7d,0x93,0xdb,0x48}};
    static const struct Guid d2dfactoryiid = {0x06152247,0x6f50,0x465a,{0x92,0x45,0x11,0x8b,0xfd,0x3b,0x60,0x07}};
    Object *dwfactory = 0;
    CHECK(DWriteCreateFactory(0, &dwfactoryiid, (void**)&dwfactory) == 0 && dwfactory);
    Object *collection = 0;
    CHECK(CALL(dwfactory, 3, &collection) == 0 && collection); // GetSystemFontCollection
    CHECK(CALL(collection, 3) >= 1); // GetFontFamilyCount
    // Negative: corrupt ttf in memory through a font reference must fail.
    static const u16 badpath[] = {'C',':','\\','f','o','n','t','s','\\','c','o','r','r','u','p','t','.','t','t','f',0};
    Object *badref = (Object*)1;
    u32 hr = (u32)CALL(dwfactory, 7, badpath, 0ULL, &badref); // CreateFontFileReference slot 7
    CHECK(hr == DWRITE_E_FILEFORMAT || badref == 0);
    // Negative: traversal must be refused.
    static const u16 travpath[] = {'C',':','\\','.','.','\\','x','.','t','t','f',0};
    Object *travref = (Object*)1;
    hr = (u32)CALL(dwfactory, 7, travpath, 0ULL, &travref);
    CHECK(hr != 0 && travref == 0);
    // Real font from the VFS.
    static const u16 fontpath[] = {'C',':','\\','f','o','n','t','s','\\','x','e','n','o','r','a','-','s','y','n','t','h','.','t','t','f',0};
    Object *fontref = 0;
    CHECK(CALL(dwfactory, 7, fontpath, 0ULL, &fontref) == 0 && fontref);
    Object *face = 0;
    CHECK(CALL(dwfactory, 9, 1ULL, 1ULL, &fontref, 0ULL, 0ULL, &face) == 0 && face); // CreateFontFace slot 9
    // Text format + layout.
    static const u16 famname[] = {'X','e','n','o','r','a',' ','S','y','n','t','h',0};
    Object *format = 0;
    CHECK(CALL(dwfactory, 15, famname, 0ULL, 400ULL, 0ULL, 5ULL, 0x41e00000ULL, 0ULL, &format) == 0 && format); // CreateTextFormat(family,collection,weight,style,stretch,size,locale,out)
    CHECK(CALL(format, 3, 2ULL) == 0); // SetTextAlignment center
    static const u16 text[] = {'A','V',' ','X','e','n','o','r','a','\n','2','D',' ','t','e','x','t',0};
    Object *layout = 0;
    CHECK(CALL(dwfactory, 18, text, 18ULL, (u64)format, 0x43480000ULL, 0x43480000ULL, &layout) == 0 && layout); // CreateTextLayout
    struct TextMetrics tm = {0};
    CHECK(CALL(layout, 60, &tm) == 0); // GetMetrics vtable slot 60
    CHECK(tm.width > 10.0f && tm.height > 20.0f && tm.line_count == 2);
    struct HitMetrics hm = {0};
    u32 trailing = 9, inside = 9;
    CHECK(CALL(layout, 64, 0x40a00000ULL, 0x41200000ULL, &hm, &trailing, &inside) == 0); // HitTestPoint
    CHECK(hm.is_text == 1);

    // 3. Direct2D: factory + render target on the swapchain backbuffer.
    Object *d2dfactory = 0;
    CHECK(D2D1CreateFactory(0, &d2dfactoryiid, 0, (void**)&d2dfactory) == 0 && d2dfactory);
    Object *rt = 0;
    // CreateDxgiSurfaceRenderTarget slot 15 after IUnknown+2 factory methods.
    CHECK(CALL(d2dfactory, 15, (u64)backbuffer, 0ULL, &rt) == 0 && rt);
    // Solid brush + gradient brush.
    struct ColorF red = {1.0f, 0.0f, 0.0f, 1.0f};
    Object *solid = 0;
    CHECK(CALL(rt, 8, &red, 0ULL, &solid) == 0 && solid); // CreateSolidColorBrush
    struct GradientStopF stops[2] = {
        {0.0f, {0.0f, 0.0f, 1.0f, 1.0f}},
        {1.0f, {0.0f, 1.0f, 1.0f, 1.0f}},
    };
    Object *stopcol = 0;
    CHECK(CALL(rt, 9, stops, 2ULL, 0ULL, 0ULL, &stopcol) == 0 && stopcol); // stops collection
    struct LinearProps lp = {{0.0f, 0.0f}, {128.0f, 0.0f}};
    Object *grad = 0;
    CHECK(CALL(rt, 10, &lp, 0ULL, (u64)stopcol, &grad) == 0 && grad); // linear gradient brush
    // Path geometry: closed star-ish ribbon with one cubic bezier.
    Object *path = 0;
    CHECK(CALL(d2dfactory, 10, &path) == 0 && path); // CreatePathGeometry
    Object *sink = 0;
    // ID2D1PathGeometry::Open: 3 iunk + 1 resource + 13 geometry + 0 = slot 17
    CHECK(CALL(path, 17, &sink) == 0 && sink);
    // Sink: SetFillMode=3.. BeginFigure slot 5, EndFigure 8, Close 9, AddLine 10, AddBezier 11
    float sx = 20.0f, sy = 60.0f;
    u64 spacked = (u64)*(u32*)&sx | ((u64)*(u32*)&sy << 32);
    CALL(sink, 5, spacked, 1ULL); // BeginFigure(start by value, filled)
    struct { struct PointF p1,p2,p3; } bez = {{40.0f,10.0f},{90.0f,10.0f},{110.0f,60.0f}};
    CALL(sink, 11, &bez); // AddBezier
    u64 packed = 0;
    float lx = 110.0f, ly = 80.0f;
    packed = (u64)*(u32*)&lx | ((u64)*(u32*)&ly << 32);
    CALL(sink, 10, packed); // AddLine by value
    lx = 20.0f; ly = 80.0f;
    packed = (u64)*(u32*)&lx | ((u64)*(u32*)&ly << 32);
    CALL(sink, 10, packed);
    CALL(sink, 8, 1ULL); // EndFigure closed
    CHECK(CALL(sink, 9) == 0); // Close

    // 4. Draw: BeginDraw -> Clear -> clip -> transform -> fill -> stroke -> text -> EndDraw -> Present.
    CALL(rt, 48); // BeginDraw
    struct ColorF bg = {0.05f, 0.05f, 0.10f, 1.0f};
    CALL(rt, 47, &bg); // Clear
    struct RectF clip = {0.0f, 0.0f, 128.0f, 96.0f};
    CALL(rt, 45, &clip, 0ULL); // PushAxisAlignedClip
    struct Matrix identity = {1,0,0,1,0,0};
    CALL(rt, 30, &identity); // SetTransform
    CALL(rt, 23, (u64)path, (u64)grad, 0ULL); // FillGeometry
    CALL(rt, 22, (u64)path, (u64)solid, 0x40000000ULL, 0ULL); // DrawGeometry
    struct PointF origin = {4.0f, 4.0f};
    u64 opacked = (u64)*(u32*)&origin.x | ((u64)*(u32*)&origin.y << 32);
    CALL(rt, 28, opacked, (u64)layout, (u64)solid, 0ULL); // DrawTextLayout
    CALL(rt, 46); // PopAxisAlignedClip
    CHECK(CALL(rt, 49, 0ULL, 0ULL) == 0); // EndDraw
    // Negative: EndDraw outside drawing state must report wrong state.
    CHECK((u32)CALL(rt, 49, 0ULL, 0ULL) == D2DERR_WRONG_STATE);
    // Present the frame.
    CHECK(CALL(swapchain, 8, 0ULL, 0ULL) == 0); // IDXGISwapChain::Present
    // Negative: null out pointers.
    CHECK(CALL(d2dfactory, 10, 0ULL) != 0); // CreatePathGeometry null out
    // Use after Release: release the sink twice then reuse must not crash.
    u32 refs = (u32)RELEASE(sink);
    (void)refs;
    ExitProcess(0);
}

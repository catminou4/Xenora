// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding guest. Interface layouts follow public Win32 APIs.
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef long long i64;
typedef u64 (*method)(u64, ...);
typedef struct { method *vtable; } Object;
#define CALL(obj, slot, ...) ((obj)->vtable[slot]((u64)(obj), __VA_ARGS__))
#define RELEASE(obj) CALL(obj, 2, 0ULL)
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define IMPORT __declspec(dllimport)
#define WIC_WRONG_STATE 0x88982f04u
#define NOTIMPL 0x80004001u
#define D2D_WRONG_STATE 0x88990001u

struct Guid { u32 a; u16 b,c; u8 d[8]; };
struct Point { float x,y; };
struct Rect { float left,top,right,bottom; };
struct WicRect { int x,y,w,h; };
struct Color { float r,g,b,a; };
struct Matrix { float m11,m12,m21,m22,dx,dy; };
struct Arc { struct Point point,size; float angle; u32 sweep,large; };
struct Quadratic { struct Point control,end; };
struct Stop { float position; struct Color color; };
struct Radial { struct Point center,offset; float rx,ry; };
struct BitmapBrush { u32 extend_x,extend_y,interpolation; };
struct Layer {
    struct Rect bounds;
    Object *mask;
    u32 antialias;
    struct Matrix transform;
    float opacity;
    Object *opacity_brush;
    u32 options;
};
struct WindowClass {
    u32 size,style;
    i64 (*proc)(u64,u32,u64,i64);
    int class_extra,window_extra;
    u64 instance,icon,cursor,background;
    const u16 *menu_name,*class_name;
    u64 small_icon;
};
struct Script { u16 script,pad; u32 shapes; };
struct GlyphOffset { float advance,ascender; };
struct AnalysisSource;
struct AnalysisSink;
struct SourceVtable {
    method unused[3];
    u32 (*text_at)(struct AnalysisSource *,u32,const u16 **,u32 *);
    method text_before;
    u32 (*direction)(struct AnalysisSource *);
    method locale,number;
};
struct SinkVtable {
    method unused[3];
    u32 (*script)(struct AnalysisSink *,u32,u32,const struct Script *);
    method line_breaks;
    u32 (*bidi)(struct AnalysisSink *,u32,u32,u8,u8);
    method number;
};
struct AnalysisSource { const struct SourceVtable *vtable; const u16 *text; u32 length; };
struct AnalysisSink { const struct SinkVtable *vtable; u32 left,right,latin,hebrew,common; };
_Static_assert(sizeof(struct Layer)==72 && sizeof(struct Arc)==28, "Direct2D layout");
_Static_assert(sizeof(struct Script)==8 && sizeof(struct GlyphOffset)==8, "DirectWrite layout");

IMPORT void __declspec(noreturn) ExitProcess(u32);
IMPORT u64 CreateFileW(const u16*,u32,u32,u64,u32,u32,u64);
IMPORT u32 WriteFile(u64,const void*,u32,u32*,u64);
IMPORT u32 CloseHandle(u64);
IMPORT u16 RegisterClassExW(const struct WindowClass*);
IMPORT u64 CreateWindowExW(u32,const u16*,const u16*,u32,int,int,int,int,u64,u64,u64,void*);
IMPORT i64 DefWindowProcW(u64,u32,u64,i64);
IMPORT u32 XenoraCreateDevice(u64*);
IMPORT u32 XenoraCreateCommandQueue(u64,u32,u64*);
IMPORT u32 CreateDXGIFactory2(u32,const struct Guid*,Object**);
IMPORT u32 DWriteCreateFactory(u32,const struct Guid*,void**);
IMPORT u32 D2D1CreateFactory(u32,const struct Guid*,const void*,void**);
IMPORT u32 WICCreateImagingFactory_Proxy(u32,Object**);

static const struct Guid factory4 = {0x1bc6ea02,0xef36,0x464f,{0xbf,0x0c,0x21,0xca,0x39,0xe5,0x16,0x8a}};
static const struct Guid surface = {0xcafcb56c,0x6ac3,0x4889,{0xbf,0x47,0x9e,0x23,0xbb,0xd2,0x60,0xec}};
static const struct Guid dwfactory = {0xb859ee5a,0xd838,0x4b5b,{0xa2,0xe8,0x1a,0xdc,0x7d,0x93,0xdb,0x48}};
static const struct Guid d2dfactory = {0x06152247,0x6f50,0x465a,{0x92,0x45,0x11,0x8b,0xfd,0x3b,0x60,0x07}};
static const struct Guid rgba = {0xf5c7ad2d,0x6a8d,0x43dd,{0xa7,0xa8,0xa2,0x99,0x35,0x26,0x1a,0xe9}};
static const struct Guid png = {0x1b7cfaf4,0x713f,0x473c,{0xbb,0xcd,0x61,0x37,0x42,0x5f,0xae,0xaf}};
static const struct Guid jpeg = {0x19e4a5aa,0x5662,0x4fc5,{0xa0,0xc0,0x17,0x58,0x02,0x8e,0x10,0x57}};
static const struct Matrix identity = {1,0,0,1,0,0};
static u8 stream_capacity[65536];
static u8 original[64*64*4], decoded[64*64*4];
int _fltused = 0;

static i64 window_proc(u64 hwnd,u32 msg,u64 w,i64 l) {
    return DefWindowProcW(hwnd,msg,w,l);
}
static u64 packed(float x, float y) {
    union { float f; u32 u; } a={x},b={y};
    return (u64)a.u | ((u64)b.u<<32);
}
static int close_float(float a,float b,float tolerance) {
    float difference=a-b;
    return difference>=-tolerance && difference<=tolerance;
}
static Object *decode_file(Object *factory, const u16 *path) {
    Object *stream=0,*decoder=0;
    CHECK(CALL(factory,14,&stream)==0 && stream);
    CHECK(CALL(stream,15,path,0x80000000ULL)==0);
    u32 result=(u32)CALL(factory,4,stream,0ULL,0ULL,&decoder);
    RELEASE(stream);
    CHECK(result==0 && decoder);
    return decoder;
}
static void reject_file(Object *factory,const u16 *path) {
    Object *stream=0,*decoder=(Object*)1;
    CHECK(CALL(factory,14,&stream)==0 && stream);
    CHECK(CALL(stream,15,path,0x80000000ULL)==0);
    CHECK(CALL(factory,4,stream,0ULL,0ULL,&decoder)!=0 && !decoder);
    RELEASE(stream);
}
static Object *read_source(Object *factory) {
    Object *animation=decode_file(factory,(const u16*)L"C:\\animation.gif");
    u32 frames=0;
    CHECK(CALL(animation,12,&frames)==0 && frames==2);
    Object *frame=0;
    CHECK(CALL(animation,13,1ULL,&frame)==0 && frame);
    Object *scaled=0,*rotated=0;
    CHECK(CALL(factory,11,&scaled)==0 && scaled);
    CHECK(CALL(scaled,8,frame,8ULL,8ULL,0ULL)==0);
    CHECK(CALL(factory,13,&rotated)==0 && rotated);
    CHECK(CALL(rotated,8,scaled,1ULL)==0); // rotate 90 clockwise
    u32 w=0,h=0;
    CHECK(CALL(rotated,3,&w,&h)==0 && w==8 && h==8);
    u8 pixels[256];
    CHECK(CALL(rotated,7,0ULL,32ULL,256ULL,pixels)==0);
    CHECK(pixels[0]==0 && pixels[1]==255 && pixels[2]==0 && pixels[3]==255);
    CHECK(pixels[7*4]==255 && pixels[7*4+1]==0 && pixels[7*4+2]==0);
    CHECK(pixels[(7*8)*4]==0 && pixels[(7*8)*4+1]==0 && pixels[(7*8)*4+2]==255);
    RELEASE(scaled); RELEASE(frame); RELEASE(animation);

    Object *tiff=decode_file(factory,(const u16*)L"C:\\image.tif"),*tiff_frame=0,*clip=0;
    CHECK(CALL(tiff,12,&frames)==0 && frames==1);
    CHECK(CALL(tiff,13,0ULL,&tiff_frame)==0 && tiff_frame);
    CHECK(CALL(factory,12,&clip)==0 && clip);
    struct WicRect bounds={1,0,1,2};
    CHECK(CALL(clip,8,tiff_frame,&bounds)==0);
    u8 clipped[8];
    CHECK(CALL(clip,7,0ULL,4ULL,8ULL,clipped)==0);
    CHECK(clipped[0]==0 && clipped[1]==255 && clipped[2]==255 && clipped[3]==255);
    CHECK(clipped[4]==0 && clipped[5]==0 && clipped[6]==0 && clipped[7]==255);
    RELEASE(clip); RELEASE(tiff_frame); RELEASE(tiff);
    reject_file(factory,(const u16*)L"C:\\broken.gif");
    reject_file(factory,(const u16*)L"C:\\cyclic.tif");
    return rotated;
}
static void encode_roundtrip(Object *factory,Object *source,const struct Guid *container,int lossy) {
    u32 width=0,height=0;
    CHECK(CALL(source,3,&width,&height)==0 && width<=64 && height<=64 && width && height);
    const u32 size=width*height*4;
    CHECK(CALL(source,7,0ULL,(u64)(width*4),(u64)size,original)==0);
    Object *stream=0,*encoder=0,*frame=0,*decoder=0,*read_frame=0;
    CHECK(CALL(factory,14,&stream)==0 && stream);
    CHECK(CALL(stream,16,stream_capacity,(u64)sizeof(stream_capacity))==0);
    CHECK(CALL(factory,8,container,0ULL,&encoder)==0 && encoder);
    CHECK(CALL(stream,5,1ULL,0ULL,0ULL)==0);
    CHECK((u32)CALL(encoder,3,stream,2ULL)==WIC_WRONG_STATE);
    CHECK(CALL(stream,5,0ULL,0ULL,0ULL)==0);
    CHECK(CALL(encoder,3,stream,2ULL)==0); // WICBitmapEncoderNoCache
    CHECK((u32)CALL(encoder,11,0ULL)==WIC_WRONG_STATE);
    Object *option=(Object*)1;
    CHECK((u32)CALL(encoder,10,&frame,&option)==NOTIMPL && !frame && !option);
    CHECK(CALL(encoder,10,&frame,0ULL)==0 && frame);
    CHECK(CALL(frame,3,0ULL)==0);
    CHECK((u32)CALL(frame,12,0ULL)==WIC_WRONG_STATE);
    CHECK(CALL(frame,4,(u64)width,(u64)height)==0);
    struct Guid format=rgba;
    CHECK(CALL(frame,6,&format)==0);
    CHECK(CALL(frame,11,source,0ULL)==0);
    CHECK(CALL(frame,12,0ULL)==0);
    CHECK(CALL(encoder,11,0ULL)==0);
    CHECK(CALL(stream,5,0ULL,0ULL,0ULL)==0);
    CHECK(CALL(factory,4,stream,0ULL,0ULL,&decoder)==0 && decoder);
    CHECK(CALL(decoder,13,0ULL,&read_frame)==0 && read_frame);
    u32 w=0,h=0;
    CHECK(CALL(read_frame,3,&w,&h)==0 && w==width && h==height);
    CHECK(CALL(read_frame,7,0ULL,(u64)(width*4),(u64)size,decoded)==0);
    u64 squared_error=0;
    for(u32 i=0;i<size;++i) {
        if (!lossy) CHECK(decoded[i]==original[i]);
        else if ((i&3)==3) CHECK(decoded[i]==255);
        else { int delta=(int)decoded[i]-(int)original[i]; squared_error+=(u64)(delta*delta); }
    }
    // MSE < 258, equivalent to PSNR > 24 dB for 8-bit samples.
    if (lossy) CHECK(squared_error < (u64)width*height*3*258);
    else {
        // Persist the lossless decode through the synthetic VFS so the
        // harness can compare every byte with the DXGI presentation.
        u64 file=CreateFileW((const u16*)L"C:\\scene.rgba",0x40000000u,0,0,2,0,0);
        CHECK(file && file!=~0ULL);
        u32 written=0;
        CHECK(WriteFile(file,decoded,size,&written,0) && written==size);
        CHECK(CloseHandle(file));
    }
    RELEASE(read_frame); RELEASE(decoder); RELEASE(frame); RELEASE(encoder); RELEASE(stream);
}
static u32 source_text(struct AnalysisSource *source,u32 pos,const u16 **text,u32 *length) {
    if(pos>=source->length) { *text=0; *length=0; }
    else { *text=source->text+pos; *length=source->length-pos; }
    return 0;
}
static u32 source_direction(struct AnalysisSource *source) { (void)source; return 0; }
static u32 sink_bidi(struct AnalysisSink *sink,u32 position,u32 length,u8 explicit_level,u8 resolved) {
    (void)explicit_level;
    if (position<3 && (resolved&1)==0) sink->left+=length;
    if (position>=3 && (resolved&1)) sink->right+=length;
    return 0;
}
static const struct SourceVtable source_methods={{0,0,0},source_text,0,source_direction,0,0};
static u32 sink_script(struct AnalysisSink *sink,u32 position,u32 length,const struct Script *script) {
    if (position==0 && script->script==1) sink->latin+=length;
    if (position==2 && script->script==0) sink->common+=length;
    if (position==3 && script->script==2) sink->hebrew+=length;
    return 0;
}
static const struct SinkVtable sink_methods={{0,0,0},sink_script,0,sink_bidi,0};
static Object *text_layout(void) {
    Object *factory=0,*fontref=0,*face=0,*analyzer=0,*format=0,*layout=0;
    CHECK(DWriteCreateFactory(0,&dwfactory,(void**)&factory)==0 && factory);
    CHECK(CALL(factory,7,(const u16*)L"C:\\fonts\\xenora-synth.ttf",0ULL,&fontref)==0 && fontref);
    CHECK(CALL(factory,9,1ULL,1ULL,&fontref,0ULL,0ULL,&face)==0 && face);
    CHECK(CALL(factory,21,&analyzer)==0 && analyzer);
    static const u16 mixed[]={'f','i',' ',0x05d0,0x05d1};
    struct AnalysisSource src={&source_methods,mixed,5};
    struct AnalysisSink sink={&sink_methods,0,0,0,0,0};
    CHECK(CALL(analyzer,4,&src,0ULL,5ULL,&sink)==0);
    CHECK(sink.left==3 && sink.right==2);
    CHECK(CALL(analyzer,3,&src,0ULL,5ULL,&sink)==0);
    CHECK(sink.latin==2 && sink.common==1 && sink.hebrew==2);
    static const u16 ligature[]={'f','i'}, pair[]={'T','o'};
    struct Script script={1,0,0};
    u16 clusters[2]={0},text_props[2]={0},glyphs[4]={0},glyph_props[4]={0};
    u32 count=0;
    CHECK(CALL(analyzer,7,ligature,2ULL,face,0ULL,0ULL,&script,0ULL,0ULL,0ULL,0ULL,0ULL,4ULL,
        clusters,text_props,glyphs,glyph_props,&count)==0);
    CHECK(count==1 && clusters[0]==0 && clusters[1]==0 && glyphs[0]==98);
    float advances[4]={0}; struct GlyphOffset offsets[4]={{0}};
    CHECK(CALL(analyzer,8,ligature,clusters,text_props,2ULL,glyphs,glyph_props,(u64)count,face,
        0x41a00000ULL,0ULL,0ULL,&script,0ULL,0ULL,0ULL,0ULL,advances,offsets)==0);
    CHECK(close_float(advances[0],24.0f,0.01f));
    CHECK(CALL(analyzer,7,pair,2ULL,face,0ULL,0ULL,&script,0ULL,0ULL,0ULL,0ULL,0ULL,4ULL,
        clusters,text_props,glyphs,glyph_props,&count)==0 && count==2);
    CHECK(CALL(analyzer,8,pair,clusters,text_props,2ULL,glyphs,glyph_props,(u64)count,face,
        0x41a00000ULL,0ULL,0ULL,&script,0ULL,0ULL,0ULL,0ULL,advances,offsets)==0);
    CHECK(close_float(advances[0],12.4f,0.01f) && close_float(advances[1],14.0f,0.01f));
    CHECK(CALL(factory,15,(const u16*)L"Xenora Synth",0ULL,400ULL,0ULL,5ULL,0x41600000ULL,0ULL,&format)==0 && format);
    static const u16 display[]={'f','i',' ','T','o',' ',0x05d0,0x05d1};
    CHECK(CALL(factory,18,display,8ULL,format,0x42800000ULL,0x41800000ULL,&layout)==0 && layout);
    RELEASE(format); RELEASE(analyzer); RELEASE(face); RELEASE(fontref); RELEASE(factory);
    return layout;
}
static Object *new_path(Object *factory,Object **sink) {
    Object *path=0;
    CHECK(CALL(factory,10,&path)==0 && path);
    CHECK(CALL(path,17,sink)==0 && *sink);
    return path;
}
static u32 compute_area(Object *geometry,float *area) {
    union { method generic; u32 (*typed)(Object*,const struct Matrix*,float,float*); } call;
    call.generic=geometry->vtable[13];
    return call.typed(geometry,0,0.25f,area);
}
static u32 fill_contains(Object *geometry,struct Point point,u32 *inside) {
    union { method generic; u32 (*typed)(Object*,struct Point,const struct Matrix*,float,u32*); } call;
    call.generic=geometry->vtable[7];
    return call.typed(geometry,point,0,0.25f,inside);
}
static u32 widen(Object *geometry,Object *sink) {
    union { method generic; u32 (*typed)(Object*,float,Object*,const struct Matrix*,float,Object*); } call;
    call.generic=geometry->vtable[16];
    return call.typed(geometry,2.0f,0,0,0.25f,sink);
}
static Object *geometry(Object *factory) {
    Object *sink=0,*outer=new_path(factory,&sink);
    CALL(sink,5,packed(8,24),0ULL);
    struct Arc arc={{40,24},{16,12},0,1,0};
    CALL(sink,14,&arc);
    struct Quadratic quad={{48,36},{40,48}};
    CALL(sink,12,&quad);
    CALL(sink,10,packed(8,48)); CALL(sink,8,1ULL);
    CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    struct Rect hole={16,30,24,38}; Object *inner=0;
    CHECK(CALL(factory,5,&hole,&inner)==0 && inner);
    Object *combined=new_path(factory,&sink);
    CHECK(CALL(outer,11,inner,2ULL,0ULL,0x3e800000ULL,sink)==0); // XOR
    CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    float area=0; u32 inside=9;
    CHECK(compute_area(combined,&area)==0);
    // Analytic area: 32*24 + pi*16*12/2 + 8*24/3 - 8*8.
    // Allow the public flattening tolerance to affect the curved boundary.
    CHECK(area>1000.0f && area<1150.0f);
    CHECK(fill_contains(combined,(struct Point){20,34},&inside)==0 && !inside);
    CHECK(fill_contains(combined,(struct Point){30,34},&inside)==0 && inside);
    Object *widened=new_path(factory,&sink);
    CHECK(widen(outer,sink)==0);
    CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    CHECK(compute_area(widened,&area)==0 && area>100 && area<400);
    RELEASE(widened);
    // Degenerate closed geometry has zero filled area, and intersection
    // with an ordinary rectangle remains empty.
    Object *degenerate=new_path(factory,&sink);
    CALL(sink,5,packed(2,2),0ULL);
    CALL(sink,10,packed(4,4)); CALL(sink,10,packed(6,6));
    CALL(sink,8,1ULL); CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    CHECK(compute_area(degenerate,&area)==0 && area==0);
    Object *empty=new_path(factory,&sink);
    CHECK(CALL(degenerate,11,inner,1ULL,0ULL,0x3e800000ULL,sink)==0);
    CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    CHECK(compute_area(empty,&area)==0 && area==0);
    RELEASE(empty); RELEASE(degenerate);
    // The explicit boolean edge budget must be enforced, even for
    // geometries whose repeated points would simplify to a tiny shape.
    static struct Point many[2049];
    for (u32 i=0;i<2049;++i) { many[i].x=(float)(i&1); many[i].y=(float)(i&3); }
    Object *big=new_path(factory,&sink);
    CALL(sink,5,packed(0,0),0ULL); CALL(sink,6,many,2049ULL);
    CALL(sink,8,1ULL); CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    Object *denied=new_path(factory,&sink);
    CHECK(CALL(big,11,inner,0ULL,0ULL,0x3e800000ULL,sink)!=0);
    RELEASE(sink); RELEASE(denied); RELEASE(big);
    Object *hollow=new_path(factory,&sink);
    CALL(sink,5,packed(2,2),1ULL); // hollow figure contributes only a stroke
    CALL(sink,10,packed(10,2)); CALL(sink,10,packed(10,10)); CALL(sink,10,packed(2,10));
    CALL(sink,8,1ULL); CHECK(CALL(sink,9,0ULL)==0); RELEASE(sink);
    CHECK(compute_area(hollow,&area)==0 && area==0);
    CHECK(fill_contains(hollow,(struct Point){5,5},&inside)==0 && !inside);
    RELEASE(hollow); RELEASE(inner); RELEASE(outer);
    return combined;
}
static void check_tessellation(Object *target,Object *mask) {
    Object *mesh=0,*sink=0;
    CHECK(CALL(target,14,&mesh)==0 && mesh);
    CHECK(CALL(mesh,4,&sink)==0 && sink);
    union { method generic; u32 (*typed)(Object*,const struct Matrix*,float,Object*); } tess;
    tess.generic=mask->vtable[10];
    CHECK(tess.typed(mask,0,0.25f,sink)==0);
    CHECK(CALL(sink,4,0ULL)==0);
    RELEASE(sink); RELEASE(mesh);
    CHECK(CALL(target,14,&mesh)==0 && mesh);
    CHECK(CALL(mesh,4,&sink)==0 && sink);
    // A void AddTriangles error is deferred until the sink closes.
    CALL(sink,3,0ULL,1ULL);
    CHECK((u32)CALL(sink,4,0ULL)==D2D_WRONG_STATE);
    RELEASE(sink); RELEASE(mesh);
}
static void render(Object *target,Object *mask,Object *source,Object *layout) {
    Object *bitmap=0,*brush=0,*stops=0,*radial=0,*solid=0,*layer=0;
    CHECK(CALL(target,5,source,0ULL,&bitmap)==0 && bitmap);
    struct BitmapBrush bitmap_props={1,1,0};
    CHECK(CALL(target,7,bitmap,&bitmap_props,0ULL,&brush)==0 && brush);
    struct Stop colors[2]={{0,{1,0,0,1}},{1,{0,0,1,1}}};
    CHECK(CALL(target,9,colors,2ULL,0ULL,0ULL,&stops)==0 && stops);
    struct Radial rp={{24,32},{4,-2},40,32};
    CHECK(CALL(target,11,&rp,0ULL,stops,&radial)==0 && radial);
    struct Color white={1,1,1,1};
    CHECK(CALL(target,8,&white,0ULL,&solid)==0 && solid);
    CHECK(CALL(target,13,0ULL,&layer)==0 && layer);
    CALL(target,48,0ULL);
    struct Color bg={0.05f,0.05f,0.10f,1}; CALL(target,47,&bg);
    struct Rect full={0,0,64,64}; struct Layer p={full,mask,0,identity,0.5f,0,0};
    CALL(target,40,&p,layer); CALL(target,17,&full,radial); CALL(target,41,0ULL);
    struct Rect tile={48,0,64,16}; CALL(target,17,&tile,brush);
    CALL(target,28,packed(2,48),layout,solid,0ULL);
    CHECK(CALL(target,49,0ULL,0ULL)==0);
    RELEASE(layer); RELEASE(solid); RELEASE(radial); RELEASE(stops); RELEASE(brush); RELEASE(bitmap);
}
int mainCRTStartup(void) {
    Object *wic=0;
    CHECK(WICCreateImagingFactory_Proxy(0x0236,&wic)==0 && wic);
    Object *source=read_source(wic),*layout=text_layout();
    Object *factory=0;
    CHECK(D2D1CreateFactory(0,&d2dfactory,0,(void**)&factory)==0 && factory);
    Object *mask=geometry(factory);
    struct WindowClass wc={0};
    static const u16 cls[]={'W','i','c','2','D',0};
    wc.size=sizeof(wc); wc.proc=window_proc; wc.class_name=cls;
    CHECK(RegisterClassExW(&wc));
    u64 hwnd=CreateWindowExW(0,cls,cls,0,0,0,64,64,0,0,0,0);
    CHECK(hwnd);
    Object *dxgi=0,*chain=0,*backbuffer=0,*rt=0;
    CHECK(CreateDXGIFactory2(0,&factory4,&dxgi)==0 && dxgi);
    u64 device=0,queue=0;
    CHECK(XenoraCreateDevice(&device)==0 && XenoraCreateCommandQueue(device,0,&queue)==0);
    u32 desc[12]={0,0,28,0,1,0,32,3,0,4,3,64};
    CHECK(CALL(dxgi,15,queue,hwnd,desc,0ULL,0ULL,&chain)==0 && chain);
    CHECK(CALL(chain,9,0ULL,&surface,&backbuffer)==0 && backbuffer);
    CHECK(CALL(factory,15,backbuffer,0ULL,&rt)==0 && rt);
    check_tessellation(rt,mask);
    render(rt,mask,source,layout);
    CHECK(CALL(chain,8,0ULL,0ULL)==0);
    // An unmatched layer pop must be returned at EndDraw, not ignored.
    CALL(rt,48,0ULL); CALL(rt,41,0ULL);
    CHECK((u32)CALL(rt,49,0ULL,0ULL)==D2D_WRONG_STATE);
    // Rasterize the same scene into a WIC bitmap and encode that output.
    Object *canvas=0,*wic_rt=0;
    CHECK(CALL(wic,17,64ULL,64ULL,&rgba,2ULL,&canvas)==0 && canvas);
    CHECK(CALL(factory,13,source,0ULL,&wic_rt)!=0 && !wic_rt);
    CHECK(CALL(factory,13,canvas,0ULL,&wic_rt)==0 && wic_rt);
    // The render target holds its own reference to the mutable WIC bitmap.
    CHECK(CALL(canvas,1,0ULL)==3 && RELEASE(canvas)==2);
    render(wic_rt,mask,source,layout);
    encode_roundtrip(wic,canvas,&png,0);
    encode_roundtrip(wic,canvas,&jpeg,1);
    RELEASE(wic_rt); CHECK(RELEASE(canvas)==0);
    RELEASE(rt); RELEASE(backbuffer); RELEASE(chain); RELEASE(dxgi);
    RELEASE(mask); RELEASE(factory); RELEASE(layout); RELEASE(source); RELEASE(wic);
    ExitProcess(0);
}

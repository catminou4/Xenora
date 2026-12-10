// SPDX-License-Identifier: GPL-3.0-or-later
// Original Win64 fixture using documented USER32 and GDI32 imports.
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long uptr;
typedef long long iptr;
typedef void *handle;
typedef iptr (*wndproc)(handle,u32,uptr,iptr);

struct rect { int l,t,r,b; };
struct point { int x,y; };
struct wndclass {
    u32 size, style;
    wndproc proc;
    int class_extra, window_extra;
    handle instance, icon, cursor, background;
    const u16 *menu, *name;
    handle small_icon;
};
struct message {
    handle hwnd;
    u32 id;
    uptr wp;
    iptr lp;
    u32 time;
    int x,y;
    u32 private_data;
};
struct paint {
    handle dc;
    int erase;
    struct rect area;
    int restore,update;
    u8 reserved[32];
};
struct bitmap_info {
    u32 size;
    int width,height;
    u16 planes,bpp;
    u32 compression,image_size;
    int xppm,yppm;
    u32 used,important;
};
struct logfont {
    int height,width,escapement,orientation,weight;
    u8 italic,underline,strikeout,charset,out_precision,clip_precision,quality,pitch_family;
    u16 face[32];
};
_Static_assert(sizeof(struct logfont)==92,"LOGFONTW");
struct pal_info {
    struct bitmap_info head;
    u32 palette[4];
};
_Static_assert(sizeof(struct wndclass)==80,"WNDCLASSEXW");
_Static_assert(sizeof(struct message)==48,"MSG");
_Static_assert(sizeof(struct paint)==72,"PAINTSTRUCT");
_Static_assert(sizeof(struct bitmap_info)==40,"BITMAPINFOHEADER");

#define IMPORT __declspec(dllimport)
IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT u16 RegisterClassExW(const struct wndclass *);
IMPORT handle CreateWindowExW(u32,const u16 *,const u16 *,u32,int,int,int,int,handle,handle,handle,void *);
IMPORT iptr DefWindowProcW(handle,u32,uptr,iptr);
IMPORT int ShowWindow(handle,int);
IMPORT int DestroyWindow(handle);
IMPORT int InvalidateRect(handle,const struct rect *,int);
IMPORT int ValidateRect(handle,const struct rect *);
IMPORT int InvalidateRgn(handle,handle,int);
IMPORT int ValidateRgn(handle,handle);
IMPORT int GetUpdateRect(handle,struct rect *,int);
IMPORT int GetUpdateRgn(handle,handle,int);
IMPORT int RedrawWindow(handle,const struct rect *,handle,u32);
IMPORT int UpdateWindow(handle);
IMPORT handle BeginPaint(handle,struct paint *);
IMPORT int EndPaint(handle,const struct paint *);
IMPORT handle GetDC(handle);
IMPORT handle GetDCEx(handle,handle,u32);
IMPORT int ReleaseDC(handle,handle);
IMPORT int PostMessageW(handle,u32,uptr,iptr);
IMPORT int GetMessageW(struct message *,handle,u32,u32);
IMPORT iptr DispatchMessageW(const struct message *);
IMPORT int PeekMessageW(struct message *,handle,u32,u32,u32);
IMPORT int DrawTextW(handle,const u16 *,int,struct rect *,u32);
IMPORT handle CreateCompatibleDC(handle);
IMPORT int DeleteDC(handle);
IMPORT handle CreateDIBSection(handle,const void *,u32,void **,handle,u32);
IMPORT int DeleteObject(handle);
IMPORT handle SelectObject(handle,handle);
IMPORT u32 GetPixel(handle,int,int);
IMPORT int GetDIBits(handle,handle,u32,u32,void *,void *,u32);
IMPORT handle CreateSolidBrush(u32);
IMPORT int PatBlt(handle,int,int,int,int,u32);
IMPORT int BitBlt(handle,int,int,int,int,handle,int,int,u32);
IMPORT int StretchDIBits(handle,int,int,int,int,int,int,int,int,const void *,const void *,u32,u32);
IMPORT int AlphaBlend(handle,int,int,int,int,handle,int,int,int,int,u32);
IMPORT int SetStretchBltMode(handle,int);
IMPORT handle CreatePolygonRgn(const struct point *,int,int);
IMPORT handle CreateEllipticRgn(int,int,int,int);
IMPORT handle CreateRectRgn(int,int,int,int);
IMPORT int CombineRgn(handle,handle,handle,int);
IMPORT int EqualRgn(handle,handle);
IMPORT int SelectClipRgn(handle,handle);
IMPORT int SaveDC(handle);
IMPORT int RestoreDC(handle,int);
IMPORT int BeginPath(handle);
IMPORT int MoveToEx(handle,int,int,struct point *);
IMPORT int PolyBezierTo(handle,const struct point *,u32);
IMPORT int LineTo(handle,int,int);
IMPORT int CloseFigure(handle);
IMPORT int EndPath(handle);
IMPORT int FillPath(handle);
IMPORT handle CreateFontIndirectW(const struct logfont *);
IMPORT int SetBkMode(handle,int);
IMPORT u32 SetTextColor(handle,u32);
IMPORT int ExtTextOutW(handle,int,int,u32,const struct rect *,const u16 *,u32,const int *);

#define CHECK(ok) do { if (!(ok)) ExitProcess(__LINE__); } while (0)
#define RGB(r,g,b) ((u32)(r)|((u32)(g)<<8)|((u32)(b)<<16))
#define BGRA(r,g,b,a) ((u32)(b)|((u32)(g)<<8)|((u32)(r)<<16)|((u32)(a)<<24))
#define SRCCOPY 0x00cc0020u
#define SRCINVERT 0x00660046u
#define PATCOPY 0x00f00021u
#define WM_PAINT 15u
#define WM_ERASEBKGND 20u
#define PAYLOAD 0x8007u
#define WIDTH 40
#define HEIGHT 32

static const u16 name1[]={'X','G','D','I','1',0};
static const u16 name2[]={'X','G','D','I','2',0};
static const u16 font_name[]={'X','e','n','o','r','a',' ','S','y','n','t','h','e','t','i','c',' ','T','e','s','t',0};
static const u16 letter_a[]={'A',0};
static const u16 letter_b[]={'B',0};
static const struct point star[]={{10,2},{12,8},{18,8},{13,12},{15,18},{10,14},{5,18},{7,12},{2,8},{8,8}};
static const struct rect partial1={1,1,39,31},partial2={2,3,18,14};
static handle w1,w2;
static int paints1,paints2,payloads,erases;
static u32 readback[WIDTH*HEIGHT];

// Independent point-in-polygon ray parity at half-integer pixel centers.
static int star_contains(int x,int y) {
    int inside=0;
    for(int i=0;i<10;i++){
        struct point a=star[i],b=star[(i+1)%10];
        if(a.y>b.y){struct point tmp=a;a=b;b=tmp;}
        if(a.y<=y && y<b.y){
            int den=2*(b.y-a.y);
            int crossing=den*a.x+(2*(y-a.y)+1)*(b.x-a.x);
            if(2*crossing>den*(2*x+1)) inside=!inside;
        }
    }
    return inside;
}

static const char *const a_rows[]={".###.","#...#","#...#","#####","#...#","#...#","#...#"};
static const char *const b_rows[]={"####.","#...#","#...#","####.","#...#","#...#","####."};
static u32 expected(int x,int y) {
    u32 base=BGRA(17,34,51,255);
    int dx=2*x+1-20,dy=2*y+1-20;
    int ellipse=dx*dx+dy*dy<=64;
    if ((star_contains(x,y)^ellipse) && !(x>=9 && x<11 && y>=4 && y<6))
        base=BGRA(200,40,80,255);
    if(x>=22&&x<26&&y>=2&&y<6)
        base=((x-22)/2==(y-2)/2)?BGRA(255,255,0,255):BGRA(0,255,255,255);
    if(x>=22&&x<26&&y>=8&&y<10)
        base=y==8?BGRA(0,255,255,255):BGRA(255,255,0,255);
    if(x>=22&&x<24&&y>=12&&y<14)
        base=BGRA(136,17,25,255);
    if(x>=22&&x<24&&y>=16&&y<18)
        base=BGRA(17^0x55,34^0x0f,51^0xaa,255);
    // The original synthetic font uses 100-unit cells, 1000-unit em,
    // 800-unit ascent and a 100-unit horizontal bearing. At -10 height,
    // each glyph cell maps to precisely one pixel.
    if(y>=22&&y<29&&x>=3&&x<8&&a_rows[y-22][x-3]=='#')
        base=BGRA(250,240,230,255);
    if(y>=22&&y<29&&x>=13&&x<18&&b_rows[y-22][x-13]=='#')
        base=BGRA(250,240,230,255);
    return base;
}

static u32 colorref(u32 bgra) {return RGB((bgra>>16)&255,(bgra>>8)&255,bgra&255);}
static int same_rect(struct rect a,struct rect b){return a.l==b.l&&a.t==b.t&&a.r==b.r&&a.b==b.b;}

static void paint_first(handle target){
    static const struct bitmap_info info={40,WIDTH,-HEIGHT,1,32,0,0,0,0,0,0};
    static const struct bitmap_info overlay_info={40,2,-2,1,32,0,0,0,0,0,0};
    static const struct pal_info palette={{40,2,-2,1,8,0,8,0,0,4,0},{0,0x00ffff00,0x0000ffff,0xffffff}};
    static const struct pal_info rle={{40,4,2,1,8,1,10,0,0,4,0},{0,0x00ffff00,0x0000ffff,0xffffff}};
    static const u8 packed[8]={1,2,0,0,2,1,0,0};
    static const u8 compressed[10]={4,1,0,0,4,2,0,0,0,1};
    static const struct point top_curve[]={{6,-4},{14,-4},{20,0}};
    void *bits=0,*small_bits=0;
    handle mem=CreateCompatibleDC(target),small=CreateCompatibleDC(target);
    CHECK(mem&&small);
    handle bitmap=CreateDIBSection(target,&info,0,&bits,0,0);
    CHECK(bitmap&&bits);
    handle stock=SelectObject(mem,bitmap);
    CHECK(stock);
    CHECK(!DeleteObject(bitmap));
    u32 *pixels=bits;
    for(int i=0;i<WIDTH*HEIGHT;i++) pixels[i]=BGRA(17,34,51,255);
    CHECK(GetPixel(mem,0,0)==RGB(17,34,51));
    handle polygon=CreatePolygonRgn(star,10,1);
    handle circle=CreateEllipticRgn(6,6,14,14);
    handle hole=CreateRectRgn(9,4,11,6);
    handle combined=CreateRectRgn(0,0,0,0);
    handle brush=CreateSolidBrush(RGB(200,40,80));
    CHECK(polygon&&circle&&hole&&combined&&brush);
    CHECK(CombineRgn(combined,polygon,circle,3)==3);
    CHECK(CombineRgn(combined,combined,hole,4)==3);
    CHECK(CombineRgn(combined,polygon,circle,999)==0);
    int saved=SaveDC(mem);
    CHECK(saved>0);
    CHECK(SelectObject(mem,brush));
    CHECK(SelectClipRgn(mem,combined)==3);
    CHECK(BeginPath(mem));
    CHECK(MoveToEx(mem,0,0,0));
    CHECK(PolyBezierTo(mem,top_curve,3));
    CHECK(LineTo(mem,20,20));
    CHECK(LineTo(mem,0,20));
    CHECK(CloseFigure(mem));
    CHECK(EndPath(mem));
    CHECK(FillPath(mem));
    CHECK(RestoreDC(mem,saved));
    CHECK(!RestoreDC(mem,saved));
    CHECK(DeleteObject(brush));
    CHECK(DeleteObject(combined)&&DeleteObject(hole)&&DeleteObject(circle)&&DeleteObject(polygon));

    CHECK(SetStretchBltMode(mem,3)>0);
    CHECK(StretchDIBits(mem,22,2,4,4,0,0,2,2,packed,&palette,0,SRCCOPY)==2);
    CHECK(StretchDIBits(mem,22,8,4,2,0,0,4,2,compressed,&rle,0,SRCCOPY)==2);
    handle overlay=CreateDIBSection(target,&overlay_info,0,&small_bits,0,0);
    CHECK(overlay&&small_bits);
    handle stock_small=SelectObject(small,overlay);
    CHECK(stock_small);
    for(int i=0;i<4;i++) ((u32*)small_bits)[i]=BGRA(128,0,0,128);
    // AC_SRC_OVER, SourceConstantAlpha=255, AC_SRC_ALPHA=1.
    CHECK(AlphaBlend(mem,22,12,2,2,small,0,0,2,2,0x01ff0000u));
    for(int i=0;i<4;i++) ((u32*)small_bits)[i]=BGRA(0x55,0x0f,0xaa,0);
    CHECK(BitBlt(mem,22,16,2,2,small,0,0,SRCINVERT));
    CHECK(!BitBlt(mem,22,16,2,2,small,0,0,0x00cc0000));
    CHECK(SelectObject(small,stock_small)==overlay);
    CHECK(DeleteObject(overlay));
    CHECK(DeleteDC(small));

    struct logfont desc={-10,0,0,0,400,0,0,0,1,0,0,0,0,{0}};
    for(unsigned i=0;i<sizeof(font_name)/sizeof(font_name[0]);i++) desc.face[i]=font_name[i];
    handle font=CreateFontIndirectW(&desc);
    CHECK(font);
    handle old_font=SelectObject(mem,font);
    CHECK(old_font);
    CHECK(SetBkMode(mem,1)>0);
    CHECK(SetTextColor(mem,RGB(250,240,230))!=0xffffffffu);
    CHECK(ExtTextOutW(mem,2,21,0,0,letter_a,1,0));
    struct rect text_rect={12,21,22,31};
    CHECK(DrawTextW(mem,letter_b,1,&text_rect,32)==10);
    CHECK(SelectObject(mem,old_font)==font);
    CHECK(DeleteObject(font));

    CHECK(GetPixel(mem,0,0)==colorref(expected(0,0)));
    CHECK(GetPixel(mem,22,2)==colorref(expected(22,2)));
    CHECK(GetPixel(mem,22,12)==colorref(expected(22,12)));
    CHECK(GetPixel(mem,4,22)==colorref(expected(4,22)));
    CHECK(BitBlt(target,0,0,WIDTH,HEIGHT,mem,0,0,SRCCOPY));
    CHECK(BitBlt(target,22,16,2,2,mem,22,16,SRCINVERT));
    CHECK(GetPixel(target,22,16)==0);
    CHECK(BitBlt(target,22,16,2,2,mem,22,16,SRCINVERT));
    for(int y=partial1.t;y<partial1.b;y++) for(int x=partial1.l;x<partial1.r;x++)
        CHECK(GetPixel(target,x,y)==colorref(expected(x,y)));
    CHECK(SelectObject(mem,stock)==bitmap);
    struct bitmap_info queried={40,0,0,0,0,0,0,0,0,0,0};
    CHECK(GetDIBits(target,bitmap,0,0,0,&queried,0));
    CHECK(queried.width==WIDTH&&queried.bpp==32);
    struct bitmap_info output=info;
    CHECK(GetDIBits(target,bitmap,0,HEIGHT,readback,&output,0)==HEIGHT);
    for(int y=0;y<HEIGHT;y++) for(int x=0;x<WIDTH;x++){
        CHECK(readback[y*WIDTH+x]==expected(x,y));
        CHECK(pixels[y*WIDTH+x]==expected(x,y));
    }
    CHECK(DeleteObject(bitmap));
    CHECK(!DeleteObject(bitmap));
    CHECK(DeleteDC(mem));
    CHECK(GetPixel(mem,0,0)==0xffffffffu);
}

static iptr proc1(handle hwnd,u32 message,uptr wp,iptr lp){
    if(message==WM_PAINT){
        CHECK(!BeginPaint(hwnd,0));
        struct paint ps;
        handle dc=BeginPaint(hwnd,&ps);
        CHECK(dc&&dc==ps.dc&&same_rect(ps.area,partial1));
        CHECK(!ps.erase);
        paint_first(dc);
        CHECK(EndPaint(hwnd,&ps));
        CHECK(GetPixel(dc,1,1)==0xffffffffu);
        paints1++;
        return 0;
    }
    return DefWindowProcW(hwnd,message,wp,lp);
}
static iptr proc2(handle hwnd,u32 message,uptr wp,iptr lp){
    if(message==WM_ERASEBKGND){
        CHECK(wp&&GetPixel((handle)wp,2,3)==RGB(0,0,0));
        CHECK(GetPixel((handle)wp,0,0)==0xffffffffu);
        erases++;
        return 1;
    }
    if(message==PAYLOAD){
        CHECK(wp==0x1234&&lp==0x5678);
        CHECK(paints2==0);
        payloads++;
        return 77;
    }
    if(message==WM_PAINT){
        struct paint ps;
        handle dc=BeginPaint(hwnd,&ps);
        CHECK(payloads==1);
        CHECK(dc&&dc==ps.dc&&same_rect(ps.area,partial2));
        CHECK(!ps.erase&&erases==1);
        handle brush=CreateSolidBrush(RGB(7,140,220));
        CHECK(brush);
        handle old=SelectObject(dc,brush);
        CHECK(old);
        CHECK(PatBlt(dc,0,0,20,16,PATCOPY));
        for(int y=partial2.t;y<partial2.b;y++) for(int x=partial2.l;x<partial2.r;x++)
            CHECK(GetPixel(dc,x,y)==RGB(7,140,220));
        CHECK(SelectObject(dc,old)==brush);
        CHECK(DeleteObject(brush));
        CHECK(EndPaint(hwnd,&ps));
        paints2++;
        return 0;
    }
    return DefWindowProcW(hwnd,message,wp,lp);
}

extern char __ImageBase;
void entry(void){
    static struct wndclass c1={80,0,proc1,0,0,&__ImageBase,0,0,0,0,name1,0};
    static struct wndclass c2={80,0,proc2,0,0,&__ImageBase,0,0,0,0,name2,0};
    CHECK(RegisterClassExW(&c1));
    CHECK(RegisterClassExW(&c2));
    // Borderless WS_OVERLAPPED (zero) keeps client and backing dimensions identical.
    w1=CreateWindowExW(0,name1,name1,0,0,0,WIDTH,HEIGHT,0,0,&__ImageBase,0);
    w2=CreateWindowExW(0,name2,name2,0,45,0,20,16,0,0,&__ImageBase,0);
    CHECK(w1&&w2&&w1!=w2);
    ShowWindow(w1,5);
    ShowWindow(w2,5);
    CHECK(ValidateRect(w1,0)&&ValidateRect(w2,0));
    CHECK(InvalidateRect(w1,&partial1,0));
    CHECK(UpdateWindow(w1));
    CHECK(paints1==1&&paints2==0);
    CHECK(UpdateWindow(w1));
    CHECK(paints1==1);

    handle area=CreateRectRgn(partial2.l,partial2.t,partial2.r,partial2.b);
    handle queried=CreateRectRgn(0,0,0,0);
    CHECK(area&&queried);
    CHECK(InvalidateRgn(w2,area,0));
    struct rect update;
    CHECK(GetUpdateRect(w2,&update,0)&&same_rect(update,partial2));
    CHECK(GetUpdateRgn(w2,queried,0)==2&&EqualRgn(area,queried));
    CHECK(ValidateRgn(w2,area));
    CHECK(!GetUpdateRect(w2,&update,0)&&GetUpdateRgn(w2,queried,0)==1);
    CHECK(DeleteObject(area)&&DeleteObject(queried));
    CHECK(RedrawWindow(w2,&partial2,0,5)); // RDW_INVALIDATE | RDW_ERASE
    CHECK(PostMessageW(w2,PAYLOAD,0x1234,0x5678));
    struct message msg;
    CHECK(GetMessageW(&msg,0,0,0)==1);
    CHECK(msg.hwnd==w2&&msg.id==PAYLOAD);
    CHECK(DispatchMessageW(&msg)==77&&payloads==1);
    CHECK(GetMessageW(&msg,0,0,0)==1);
    CHECK(msg.hwnd==w2&&msg.id==WM_PAINT);
    DispatchMessageW(&msg);
    CHECK(paints2==1);
    CHECK(!PeekMessageW(&msg,0,WM_PAINT,WM_PAINT,1));

    handle dc=GetDC(w1);
    CHECK(dc&&GetPixel(dc,0,0)==RGB(0,0,0));
    CHECK(GetPixel(dc,1,1)==colorref(expected(1,1)));
    CHECK(ReleaseDC(w1,dc));
    dc=GetDC(w2);
    CHECK(dc&&GetPixel(dc,0,0)==RGB(0,0,0));
    CHECK(GetPixel(dc,2,3)==RGB(7,140,220));
    CHECK(ReleaseDC(w2,dc));
    handle clip=CreateRectRgn(partial2.l,partial2.t,partial2.r,partial2.b);
    CHECK(clip);
    dc=GetDCEx(w2,clip,0x80); // DCX_INTERSECTRGN transfers ownership
    CHECK(dc&&GetPixel(dc,2,3)==RGB(7,140,220));
    CHECK(GetPixel(dc,0,0)==0xffffffffu);
    CHECK(ReleaseDC(w2,dc)&&!DeleteObject(clip));
    CHECK(DestroyWindow(w1)&&DestroyWindow(w2));
    ExitProcess(0);
}

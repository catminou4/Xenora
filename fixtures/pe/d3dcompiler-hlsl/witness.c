// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 HLSL compilation witness using public d3dcompiler.h ABI.
typedef unsigned char U8;
typedef unsigned short U16;
typedef unsigned int U32;
typedef unsigned long long U64;
typedef void *Ptr;
typedef struct Object { Ptr *vt; } Object;
typedef U32 (*Reflike)(Object *);
typedef Ptr (*BufferPointer)(Object *);
typedef U64 (*BufferSize)(Object *);
typedef U32 (*DescFn)(Object *,void *);
typedef Object *(*ChildName)(Object *,const char *);
typedef U32 (*IndexDesc)(Object *,U32,void *);
#define API __declspec(dllimport)
#define CHECK(test,code) do { if (!(test)) ExitProcess(code); } while (0)
#define S_OK 0
#define E_FAIL 0x80004005u
#define E_NOTIMPL 0x80004001u
#define E_POINTER 0x80004003u
#define INCLUDE_LOCAL 0
#define INCLUDE_SYSTEM 1
typedef U64 (*Method)(U64,...);
#define CALL(obj,slot,...) ((Method)((obj)->vt[slot]))((U64)(obj),__VA_ARGS__)
API void ExitProcess(U32);
API U32 D3DReflect(const void *,U64,const void *,Object **);
API U32 D3DDisassemble(const void *,U64,U32,const char *,Object **);
API U32 D3DCompile(const void *,U64,const char *,Ptr,Ptr,const char *,const char *,U32,U32,Object **,Object **);
API U32 D3DCompile2(const void *,U64,const char *,Ptr,Ptr,const char *,const char *,U32,U32,U32,const void *,U64,Object **,Object **);
API U32 D3DCompileFromFile(const unsigned short *,Ptr,Ptr,const char *,const char *,U32,U32,Object **,Object **);
API U32 D3DPreprocess(const void *,U64,const char *,Ptr,Ptr,Object **,Object **);
API U32 D3D11CreateDevice(void *,U32,void *,U32,const U32 *,U32,U32,Object **,U32 *,Object **);

typedef struct { const char *Name; const char *Definition; } ShaderMacro;
typedef struct { const char *Name; U32 Type,Variables,Size,Flags; } CbDesc;
typedef struct { const char *Name; U32 StartOffset,Size,Flags; Ptr DefaultValue; U32 StartTexture,TextureSize,StartSampler,SamplerSize; } VarDesc;
typedef struct {const char *SemanticName; U32 SemanticIndex,Register,SystemValueType,ComponentType; U8 Mask,ReadWriteMask; U32 Stream,MinPrecision;} SignatureDesc;
typedef struct {
    U32 Version;
    const char *Creator;
    U32 Flags,ConstantBuffers,BoundResources,InputParameters,OutputParameters;
    U32 rest[31];
} ShaderDesc;
_Static_assert(sizeof(ShaderMacro)==16,"macro ABI");
_Static_assert(sizeof(CbDesc)==24,"buffer ABI");
_Static_assert(sizeof(VarDesc)==48,"variable ABI");
_Static_assert(sizeof(SignatureDesc)==40,"signature ABI");
_Static_assert(sizeof(ShaderDesc)==160,"reflection ABI");
typedef struct { U32 Size,Usage,Bind,Cpu,Misc,Stride; } BufferDesc;
typedef struct { void *Data; U32 RowPitch,DepthPitch; } Mapped;
typedef struct { const void *Data; U32 Pitch,SlicePitch; } Subresource;
typedef struct { U32 Width,Height,Mips,Array,Format,Samples,Quality,Usage,Bind,Cpu,Misc; } TextureDesc;
typedef struct { const char *Name; U32 Index,Format,Slot,Offset,Classification,Step; } InputElement;
typedef struct { U32 Filter,U,V,W; float MipBias; U32 Anisotropy,Compare; float Border[4],MinLod,MaxLod; } SamplerDesc;
typedef struct { float X,Y,W,H,MinZ,MaxZ; } Viewport;
typedef struct { U32 Fill,Cull,Ccw; int DepthBias; float BiasClamp,SlopeBias; U32 DepthClip,Scissor,Multisample,Antialiased; } RasterizerDesc;
_Static_assert(sizeof(BufferDesc)==24 && sizeof(Mapped)==16 && sizeof(Subresource)==16,"D3D11 ABI");
_Static_assert(sizeof(TextureDesc)==44 && sizeof(InputElement)==32 && sizeof(SamplerDesc)==52 && sizeof(Viewport)==24,"D3D11 graphics ABI");
_Static_assert(sizeof(RasterizerDesc)==40,"rasterizer ABI");

static int equal(const char *x,const char *y) {
    if (!x || !y) return 0;
    while (*x && *x==*y) { ++x; ++y; }
    return *x==*y;
}
static int contains(const char *text,const char *pattern) {
    if (!text || !pattern) return 0;
    for (;*text;++text) {
        U32 i=0;
        while (pattern[i] && text[i]==pattern[i]) ++i;
        if (!pattern[i]) return 1;
    }
    return 0;
}
static U8 *blob_ptr(Object *o) { return (U8 *)((BufferPointer)o->vt[3])(o); }
static U64 blob_len(Object *o) { return ((BufferSize)o->vt[4])(o); }
static U32 release(Object *o) { return ((Reflike)o->vt[2])(o); }

static const char memory_header[] = "#define HLSL_HEADER 3\n";
static const char circular_header[] = "#include \"loop.hlsli\"\n";
static U32 open_count,close_count,system_count,local_count;
static U32 include_query(Object *self,const void *iid,Object **out) {
    (void)self; (void)iid; *out=0; return 0x80004002u;
}
static U32 include_addref(Object *self) { (void)self; return 1; }
static U32 include_release(Object *self) { (void)self; return 1; }
static U32 include_open(Object *self,U32 type,const char *name,Ptr parent,Ptr *data,U64 *bytes) {
    (void)self; (void)parent;
    ++open_count;
    if (type==INCLUDE_SYSTEM) ++system_count;
    if (type==INCLUDE_LOCAL) ++local_count;
    if (equal(name,"memory.hlsli")) {
        *data=(Ptr)memory_header;
        *bytes=sizeof(memory_header)-1;
        return S_OK;
    }
    if (equal(name,"loop.hlsli")) {
        *data=(Ptr)circular_header;
        *bytes=sizeof(circular_header)-1;
        return S_OK;
    }
    *data=0;
    *bytes=0;
    return E_FAIL;
}
static void include_close(Object *self,Ptr data) {
    (void)self; (void)data;
    ++close_count;
}
static Ptr include_vtable[] = {
    (Ptr)include_query,(Ptr)include_addref,(Ptr)include_release,(Ptr)include_open,(Ptr)include_close
};
static Object include_object = { include_vtable };

static const char compute_source[] =
"#include \"memory.hlsli\"\n"
"RWStructuredBuffer<uint> Output : register(u0);\n"
"[numthreads(1,1,1)]\n"
"void main(uint3 tid : SV_DispatchThreadID) {\n"
"    Output[0] = HLSL_MAGIC + HLSL_HEADER;\n"
"}\n";

static const char vertex_source[] =
"#include \"memory.hlsli\"\n"
"cbuffer Transform : register(b0) { row_major float4x4 World; float4 Tint; };\n"
"struct VsIn { float3 pos : POSITION; float2 uv : TEXCOORD0; };\n"
"struct VsOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };\n"
"VsOut main(VsIn input) {\n"
"    VsOut output;\n"
"    output.pos = mul(float4(input.pos, 1.0), World);\n"
"    output.uv = input.uv + HLSL_HEADER;\n"
"    return output;\n"
"}\n";

static const char pixel_source[] =
"Texture2D<float4> Tex : register(t0);\n"
"SamplerState Samp : register(s0);\n"
"struct PsIn { float2 uv : TEXCOORD0; };\n"
"float4 main(PsIn input) : SV_Target {\n"
"    float4 texel = Tex.Sample(Samp, input.uv);\n"
"    float light = saturate(dot(texel.xyz, float3(0.5, 0.25, 0.25)));\n"
"    return float4(texel.rgb * light, texel.a);\n"
"}\n";

static U64 lenof(const char *s);
static Object *compile_string(const char *source,const char *target,U32 code,Object *inc) {
    static const ShaderMacro macros[] = {
        {"HLSL_MAGIC","4"},
        {0,0}
    };
    Object *blob=0,*error=0;
    CHECK(D3DCompile(source,lenof(source)-1,"memory.hlsl",(Ptr)macros,(Ptr)inc,"main",target,0,0,&blob,&error)==S_OK && blob,code);
    if (error) release(error);
    return blob;
}
static U64 lenof(const char *s) {
    U64 n=0;
    while (s[n]) ++n;
    return n+1;
}

static void test_preprocess(void) {
    Object *text=0,*error=0;
    static const ShaderMacro macros[] = {{"HLSL_MAGIC","4"},{0,0}};
    const char source[] = "#include \"memory.hlsli\"\n#if HLSL_MAGIC == 4\nint kept = HLSL_HEADER;\n#endif\n";
    CHECK(D3DPreprocess(source,sizeof(source)-1,"preprocess.hlsl",(Ptr)macros,(Ptr)&include_object,&text,&error)==S_OK && text,2);
    CHECK(contains((const char *)blob_ptr(text),"int kept = 3") || contains((const char *)blob_ptr(text),"int kept=3"),3);
    if (error) release(error);
    release(text);
}

static Object *test_compile_from_file(void) {
    Object *blob=0,*error=0;
    CHECK(D3DCompileFromFile((const unsigned short *)L"C:\\shaders\\file.hlsl",0,(Ptr)1,"main","cs_5_0",0,0,&blob,&error)==S_OK && blob,4);
    if (error) release(error);
    return blob;
}

static void test_reflection_disassembly(Object *vs,Object *cs) {
    static const U8 iid_bytes[16] = {0x7d,0x79,0x58,0x5a,0x2c,0xa7,0x8d,0x47,0x8b,0xa2,0xef,0xc6,0xb0,0xef,0xe8,0x8e};
    Object *r=0,*cb=0,*var=0,*dis=0;
    ShaderDesc shader;
    CbDesc cbd;
    VarDesc vd;
    SignatureDesc sig;
    CHECK(D3DReflect(blob_ptr(vs),blob_len(vs),iid_bytes,&r)==S_OK && r,20);
    CHECK(((DescFn)r->vt[3])(r,&shader)==S_OK && shader.ConstantBuffers==1 && shader.InputParameters==2 && shader.OutputParameters==2,21);
    CHECK(((IndexDesc)r->vt[7])(r,0,&sig)==S_OK && equal(sig.SemanticName,"POSITION"),22);
    CHECK(((IndexDesc)r->vt[8])(r,0,&sig)==S_OK && equal(sig.SemanticName,"SV_Position") && sig.SystemValueType==1,23);
    cb=((ChildName)r->vt[5])(r,"Transform");
    CHECK(cb && ((DescFn)cb->vt[0])(cb,&cbd)==S_OK && cbd.Size==80,24);
    var=((ChildName)cb->vt[2])(cb,"World");
    CHECK(var && ((DescFn)var->vt[0])(var,&vd)==S_OK && vd.StartOffset==0 && vd.Size==64,25);
    var=((ChildName)cb->vt[2])(cb,"Tint");
    CHECK(var && ((DescFn)var->vt[0])(var,&vd)==S_OK && vd.StartOffset==64 && vd.Size==16,26);
    release(r);
    CHECK(D3DDisassemble(blob_ptr(cs),blob_len(cs),0,0,&dis)==S_OK && dis,27);
    CHECK(contains((const char *)blob_ptr(dis),"cs_5_0"),28);
    release(dis);
}


static void test_compute_execution(Object *compiled) {
    Object *dev=0,*ctx=0,*shader=0,*output=0,*staging=0,*uav=0;
    U32 feature=0;
    static const U32 levels[]={0xb100,0xb000};
    CHECK(D3D11CreateDevice(0,1,0,0,levels,2,7,&dev,&feature,&ctx)==S_OK && dev && ctx,100);
    BufferDesc outdesc={32,0,136,0,0x40,4};
    BufferDesc stagedesc={32,3,0,0x30000,0,0};
    CHECK(CALL(dev,3,&outdesc,0ULL,&output)==S_OK && output,101);
    CHECK(CALL(dev,3,&stagedesc,0ULL,&staging)==S_OK && staging,102);
    CHECK(CALL(dev,8,output,0ULL,&uav)==S_OK && uav,103);
    CHECK(CALL(dev,18,blob_ptr(compiled),blob_len(compiled),0ULL,&shader)==S_OK && shader,104);
    CALL(ctx,69,shader,0ULL,0ULL);
    U32 initial_count=0;
    CALL(ctx,68,0ULL,1ULL,&uav,&initial_count);
    CALL(ctx,41,1ULL,1ULL,1ULL);
    CALL(ctx,47,staging,output);
    Mapped map;
    CHECK(CALL(ctx,14,staging,0ULL,1ULL,0ULL,&map)==S_OK && map.Data,105);
    CHECK(((U32 *)map.Data)[0]==7,106);
    for (U32 i=1;i<8;++i) CHECK(((U32 *)map.Data)[i]==0,107);
    CALL(ctx,15,staging,0ULL);
    release(shader);
    release(uav);
    release(output);
    release(staging);
    release(ctx);
    release(dev);
}


static void test_raster_execution(Object *vsblob,Object *psblob) {
    static const float vertices[3][5] = {
        {-1.0f, 1.0f,0.5f, 0.0f,0.0f},
        {-1.0f,-3.0f,0.5f, 0.0f,2.0f},
        { 3.0f, 1.0f,0.5f, 2.0f,0.0f},
    };
    static const float identity[16] = {
        1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1
    };
    static const U8 white_pixels[16] = {
        255,255,255,255, 255,255,255,255,
        255,255,255,255, 255,255,255,255
    };
    static const float black[4] = {0,0,0,1};
    static const InputElement layout_desc[2] = {
        {"POSITION",0,6,0,0,0,0},
        {"TEXCOORD",0,16,0,12,0,0},
    };
    static const SamplerDesc sampler_desc = {0,3,3,3,0,1,8,{0,0,0,0},0,1000.0f};
    static const Viewport viewport = {0,0,8,8,0,1};
    static const RasterizerDesc rasterizer_desc = {3,1,0,0,0,0,1,0,0,0};
    Object *dev=0,*ctx=0,*target=0,*staging_tex=0,*rtv=0,*texture=0,*srv=0,*sampler=0;
    Object *vb=0,*cb=0,*vs=0,*ps=0,*layout=0,*rasterizer=0;
    U32 feature=0;
    static const U32 levels[]={0xb100,0xb000};
    CHECK(D3D11CreateDevice(0,1,0,0,levels,2,7,&dev,&feature,&ctx)==S_OK && dev && ctx,120);
    TextureDesc targetdesc={8,8,1,1,28,1,0,0,32,0,0};
    TextureDesc stagedesc={8,8,1,1,28,1,0,3,0,0x30000,0};
    TextureDesc texturedesc={2,2,1,1,28,1,0,1,8,0,0};
    Subresource pixels={white_pixels,8,0};
    Subresource vertexdata={vertices,0,0};
    Subresource cbdata={identity,0,0};
    BufferDesc vbdesc={sizeof(vertices),0,1,0,0,0};
    BufferDesc cbdesc={80,2,4,0x10000,0,0};
    CHECK(CALL(dev,5,&targetdesc,0ULL,&target)==S_OK && target,121);
    CHECK(CALL(dev,5,&stagedesc,0ULL,&staging_tex)==S_OK && staging_tex,122);
    CHECK(CALL(dev,5,&texturedesc,&pixels,&texture)==S_OK && texture,123);
    CHECK(CALL(dev,9,target,0ULL,&rtv)==S_OK && rtv,124);
    CHECK(CALL(dev,7,texture,0ULL,&srv)==S_OK && srv,125);
    CHECK(CALL(dev,23,&sampler_desc,&sampler)==S_OK && sampler,126);
    CHECK(CALL(dev,3,&vbdesc,&vertexdata,&vb)==S_OK && vb,127);
    CHECK(CALL(dev,3,&cbdesc,&cbdata,&cb)==S_OK && cb,128);
    CHECK(CALL(dev,12,blob_ptr(vsblob),blob_len(vsblob),0ULL,&vs)==S_OK && vs,129);
    CHECK(CALL(dev,15,blob_ptr(psblob),blob_len(psblob),0ULL,&ps)==S_OK && ps,130);
    CHECK(CALL(dev,11,layout_desc,2ULL,blob_ptr(vsblob),blob_len(vsblob),&layout)==S_OK && layout,131);
    CHECK(CALL(dev,22,&rasterizer_desc,&rasterizer)==S_OK && rasterizer,135);
    CALL(ctx,50,rtv,black);
    CALL(ctx,17,layout);
    U32 stride=20,offset=0;
    CALL(ctx,18,0ULL,1ULL,&vb,&stride,&offset);
    CALL(ctx,24,4ULL);
    CALL(ctx,11,vs,0ULL,0ULL);
    CALL(ctx,7,0ULL,1ULL,&cb);
    CALL(ctx,9,ps,0ULL,0ULL);
    CALL(ctx,8,0ULL,1ULL,&srv);
    CALL(ctx,10,0ULL,1ULL,&sampler);
    CALL(ctx,33,1ULL,&rtv,0ULL);
    CALL(ctx,43,rasterizer);
    CALL(ctx,44,1ULL,&viewport);
    CALL(ctx,13,3ULL,0ULL);
    CALL(ctx,47,staging_tex,target);
    Mapped map;
    CHECK(CALL(ctx,14,staging_tex,0ULL,1ULL,0ULL,&map)==S_OK && map.Data,132);
    CHECK(map.RowPitch>=32,133);
    for (U32 y=0;y<8;++y) {
        const U8 *row=(const U8 *)map.Data+y*map.RowPitch;
        for (U32 x=0;x<8;++x) {
            CHECK(row[x*4+0]==255 && row[x*4+1]==255 && row[x*4+2]==255 && row[x*4+3]==255,134);
        }
    }
    CALL(ctx,15,staging_tex,0ULL);
    release(rasterizer); release(layout); release(ps); release(vs); release(cb); release(vb);
    release(sampler); release(srv); release(rtv); release(texture);
    release(staging_tex); release(target); release(ctx); release(dev);
}

static void test_errors(void) {
    Object *blob=0,*error=0;
    const char invalid[] = "float4 main( {\n";
    CHECK(D3DCompile(invalid,sizeof(invalid)-1,"bad.hlsl",0,0,"main","ps_5_0",0,0,&blob,&error)==E_FAIL && !blob && error,40);
    CHECK(blob_len(error)>1 && blob_ptr(error)[0]!=0,41);
    release(error);
    error=0;
    const char no_include_handler[] = "#include \"memory.hlsli\"\nfloat4 main() : SV_Target { return 1; }";
    CHECK(D3DCompile(no_include_handler,sizeof(no_include_handler)-1,"noinclude.hlsl",0,0,"main","ps_5_0",0,0,&blob,&error)==E_FAIL && !blob,46);
    if (error) release(error);
    blob=0; error=0;
    const char circular[] = "#include \"loop.hlsli\"\n";
    U32 before_open=open_count,before_close=close_count;
    CHECK(D3DCompile(circular,sizeof(circular)-1,"circle.hlsl",0,(Ptr)&include_object,"main","cs_5_0",0,0,&blob,&error)==E_FAIL && !blob,42);
    CHECK(open_count==before_open+1 && close_count==before_close+1,43);
    if (error) release(error);
    blob=0; error=0;
    const char simple[] = "float4 main() : SV_Target { return float4(1,1,1,1); }";
    CHECK(D3DCompile(simple,sizeof(simple)-1,0,0,0,"main","gs_5_0",0,0,&blob,&error)==E_NOTIMPL && !blob,44);
    if (error) release(error);
    blob=0; error=0;
    CHECK(D3DCompile(0,16,0,0,0,"main","ps_5_0",0,0,&blob,&error)==E_POINTER && !blob,45);
}

void entry(void) {
    test_preprocess();
    Object *from_file=test_compile_from_file();
    Object *cs=compile_string(compute_source,"cs_5_0",5,&include_object);
    Object *vs=compile_string(vertex_source,"vs_5_0",6,&include_object);
    Object *ps=compile_string(pixel_source,"ps_5_0",7,&include_object);
    Object *ps2=0,*error=0;
    CHECK(D3DCompile2(pixel_source,sizeof(pixel_source)-1,"pixel.hlsl",0,0,"main","ps_5_0",0,0,0,0,0,&ps2,&error)==S_OK && ps2,8);
    if (error) release(error);
    if (open_count!=close_count) ExitProcess(80+close_count);
    if (open_count<3) ExitProcess(70+open_count);
    CHECK(local_count==open_count && system_count==0,9);
    test_reflection_disassembly(vs,cs);
    test_compute_execution(cs);
    test_raster_execution(vs,ps);
    test_errors();
    release(ps2);
    release(ps);
    release(vs);
    release(cs);
    release(from_file);
    ExitProcess(0);
}

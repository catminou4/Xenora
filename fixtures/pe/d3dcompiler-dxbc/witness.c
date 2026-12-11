// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding public Win64 D3DCompiler interface witness.
typedef unsigned char U8;
typedef unsigned int U32;
typedef unsigned long long U64;
typedef void *Ptr;
typedef struct { U32 a; unsigned short b,c; U8 d[8]; } Guid;
typedef struct Object { Ptr *vt; } Object;
typedef U32 (*Query)(Object *,const Guid *,Object **);
typedef U32 (*Ref)(Object *);
typedef U32 (*Desc)(Object *,void *);
typedef U32 (*IndexDesc)(Object *,U32,void *);
typedef U32 (*NameDesc)(Object *,const char *,void *);
typedef Object *(*IndexChild)(Object *,U32);
typedef Object *(*NameChild)(Object *,const char *);
typedef Object *(*Child)(Object *);
typedef U32 (*Group)(Object *,U32 *,U32 *,U32 *);
typedef U64 (*Flags)(Object *);
typedef Ptr (*BufferPointer)(Object *);
typedef U64 (*BufferSize)(Object *);
#define API __declspec(dllimport)
#define CHECK(test,code) do { if (!(test)) ExitProcess(code); } while (0)
#define S_OK 0
#define E_NOTIMPL 0x80004001u
#define E_NOINTERFACE 0x80004002u
#define E_POINTER 0x80004003u
#define E_INVALIDARG 0x80070057u
API void ExitProcess(U32);
API U32 D3DCreateBlob(U64,Object **);
API U32 D3DReflect(const void *,U64,const Guid *,Object **);
API U32 D3DGetBlobPart(const void *,U64,U32,U32,Object **);
API U32 D3DStripShader(const void *,U64,U32,Object **);
API U32 D3DDisassemble(const void *,U64,U32,const char *,Object **);
API U32 D3DCompile(const void *,U64,const char *,Ptr,Ptr,const char *,const char *,U32,U32,Object **,Object **);
API U32 D3DCompile2(const void *,U64,const char *,Ptr,Ptr,const char *,const char *,U32,U32,U32,const void *,U64,Object **,Object **);
#include "shaders.h"
static const Guid iid12={0x5a58797d,0xa72c,0x478d,{0x8b,0xa2,0xef,0xc6,0xb0,0xef,0xe8,0x8e}};
static const Guid iid11={0x8d536ca1,0x0cca,0x4956,{0xa8,0x37,0x78,0x69,0x63,0x75,0x55,0x84}};
static const Guid iidblob={0x8ba5fb08,0x5195,0x40e2,{0xac,0x58,0x0d,0x98,0x9c,0x3a,0x01,0x02}};
static const Guid unknown={0x12345678,0x4321,0x1abc,{1,2,3,4,5,6,7,8}};
typedef struct {
    U32 Version;
    const char *Creator;
    U32 Flags,ConstantBuffers,BoundResources,InputParameters,OutputParameters;
    U32 InstructionCount,TempRegisterCount,TempArrayCount,DefCount,DclCount;
    U32 TextureNormalInstructions,TextureLoadInstructions,TextureCompInstructions;
    U32 TextureBiasInstructions,TextureGradientInstructions,FloatInstructionCount,IntInstructionCount;
    U32 UintInstructionCount,StaticFlowControlCount,DynamicFlowControlCount,MacroInstructionCount;
    U32 ArrayInstructionCount,CutInstructionCount,EmitInstructionCount,GSOutputTopology,GSMaxOutputVertexCount;
    U32 InputPrimitive,PatchConstantParameters,cGSInstanceCount,cControlPoints,HSOutputPrimitive;
    U32 HSPartitioning,TessellatorDomain,cBarrierInstructions,cInterlockedInstructions,cTextureStoreInstructions;
} ShaderDesc;
typedef struct { const char *Name; U32 Type,Variables,Size,Flags; } CbDesc;
typedef struct { const char *Name; U32 StartOffset,Size,Flags; Ptr DefaultValue; U32 StartTexture,TextureSize,StartSampler,SamplerSize; } VarDesc;
typedef struct { U32 Class,Type,Rows,Columns,Elements,Members,Offset; const char *Name; } TypeDesc;
typedef struct {const char *Name; U32 Type,BindPoint,BindCount,Flags,ReturnType,Dimension,NumSamples,Space,uID;} ResourceDesc;
typedef struct {const char *SemanticName; U32 SemanticIndex,Register,SystemValueType,ComponentType; U8 Mask,ReadWriteMask; U32 Stream,MinPrecision;} SignatureDesc;
_Static_assert(sizeof(ShaderDesc)==160,"shader ABI");
_Static_assert(sizeof(CbDesc)==24,"buffer ABI");
_Static_assert(sizeof(VarDesc)==48,"variable ABI");
_Static_assert(sizeof(TypeDesc)==40,"type ABI");
_Static_assert(sizeof(ResourceDesc)==48,"resource ABI");
_Static_assert(sizeof(SignatureDesc)==40,"signature ABI");

static int equal(const char *x,const char *y) {
    if (!x || !y) return 0;
    while (*x && *x==*y) { ++x; ++y; }
    return *x==*y;
}
static int contains(const char *text,const char *pattern) {
    for (;*text;++text) {
        U32 i=0;
        while (pattern[i] && text[i]==pattern[i]) ++i;
        if (!pattern[i]) return 1;
    }
    return 0;
}
static U32 get32(const U8 *p) {
    return (U32)p[0] | ((U32)p[1]<<8) | ((U32)p[2]<<16) | ((U32)p[3]<<24);
}
static U32 fourcc(const char *s) { return get32((const U8 *)s); }
static U8 *blob_ptr(Object *o) { return (U8 *)((BufferPointer)o->vt[3])(o); }
static U64 blob_len(Object *o) { return ((BufferSize)o->vt[4])(o); }
static U32 release(Object *o) { return ((Ref)o->vt[2])(o); }
static int chunk(Object *b, const char *tag) {
    const U8 *p=blob_ptr(b);
    U64 n=blob_len(b);
    if (!p || n<32 || get32(p)!=fourcc("DXBC") || get32(p+24)!=n) return 0;
    U32 count=get32(p+28);
    if (count>(n-32)/4) return 0;
    for (U32 i=0;i<count;++i) {
        U32 off=get32(p+32+4*i);
        if (off>n-8) return 0;
        if (get32(p+off)==fourcc(tag)) return get32(p+off+4)<=n-off-8;
    }
    return 0;
}

static Object *reflect(const U8 *bytecode,U64 size,const Guid *iid,U32 code) {
    Object *r=0;
    CHECK(D3DReflect(bytecode,size,iid,&r)==S_OK && r && r->vt,code);
    return r;
}
static void test_blob(void) {
    Object *b=0,*other=0;
    CHECK(D3DCreateBlob(16,&b)==S_OK && b,1);
    CHECK(blob_len(b)==16 && blob_ptr(b),2);
    for (U32 i=0;i<16;++i) blob_ptr(b)[i]=(U8)(i*3);
    CHECK(((Query)b->vt[0])(b,&iidblob,&other)==S_OK && other==b,3);
    CHECK(((Ref)b->vt[1])(b)==3,4);
    CHECK(release(other)==2 && release(b)==1,5);
    for (U32 i=0;i<16;++i) CHECK(blob_ptr(b)[i]==(U8)(i*3),6);
    Ref saved_release=(Ref)b->vt[2];
    BufferSize saved_size=(BufferSize)b->vt[4];
    CHECK(release(b)==0,7);
    CHECK(saved_size(b)==0 && saved_release(b)==0,8);
    CHECK(D3DCreateBlob(4,0)==E_POINTER,9);
}
static void test_compute(void) {
    Object *r=reflect(compute_dxbc,sizeof(compute_dxbc),&iid12,20),*other=0;
    ShaderDesc desc;
    CHECK(((Desc)r->vt[3])(r,&desc)==S_OK,21);
    CHECK(desc.Version==0x50050 && desc.Creator && desc.ConstantBuffers==1 && desc.BoundResources==3,22);
    CHECK(desc.InputParameters==0 && desc.OutputParameters==0 && desc.InstructionCount>10 && desc.TempRegisterCount==6,23);
    CHECK(((Group)r->vt[20])(r,0,0,0)==4,24);
    U32 x=0,y=0,z=0;
    CHECK(((Group)r->vt[20])(r,&x,&y,&z)==4 && x==4 && y==1 && z==1,25);
    CHECK(((Flags)r->vt[21])(r)==0,26);
    Object *cb=((IndexChild)r->vt[4])(r,0);
    CHECK(cb && cb==((NameChild)r->vt[5])(r,"Constants"),27);
    CbDesc cbd;
    CHECK(((Desc)cb->vt[0])(cb,&cbd)==S_OK && equal(cbd.Name,"Constants") && cbd.Size==16 && cbd.Variables==1,28);
    Object *var=((NameChild)cb->vt[2])(cb,"Bias");
    CHECK(var && var==((IndexChild)cb->vt[1])(cb,0) && var==((NameChild)r->vt[10])(r,"Bias"),29);
    VarDesc vd;
    CHECK(((Desc)var->vt[0])(var,&vd)==S_OK && equal(vd.Name,"Bias") && vd.StartOffset==0 && vd.Size==4 && vd.DefaultValue==0,30);
    CHECK(((Child)var->vt[2])(var)==cb,31);
    Object *ty=((Child)var->vt[1])(var);
    TypeDesc td;
    CHECK(ty && ((Desc)ty->vt[0])(ty,&td)==S_OK && td.Class==0 && td.Type==19 && td.Rows==1 && td.Columns==1,32);
    ResourceDesc rd;
    CHECK(((IndexDesc)r->vt[6])(r,0,&rd)==S_OK && equal(rd.Name,"Constants") && rd.Type==0 && rd.BindPoint==0 && rd.BindCount==1 && rd.Space==0,33);
    CHECK(((NameDesc)r->vt[11])(r,"Words",&rd)==S_OK && rd.Type==5 && rd.BindPoint==0,34);
    CHECK(((IndexDesc)r->vt[6])(r,2,&rd)==S_OK && equal(rd.Name,"Output") && rd.Type==8,35);
    CHECK(((IndexDesc)r->vt[6])(r,99,&rd)==E_INVALIDARG,36);
    CHECK(((IndexDesc)r->vt[6])(r,0,0)==E_POINTER,37);
    Object *bad=((IndexChild)r->vt[4])(r,99);
    CHECK(bad && ((Desc)bad->vt[0])(bad,&cbd)==E_INVALIDARG,38);
    bad=((NameChild)cb->vt[2])(cb,"missing");
    CHECK(bad && ((Desc)bad->vt[0])(bad,&vd)==E_INVALIDARG,39);
    CHECK(((Desc)r->vt[3])(r,0)==E_POINTER,40);
    CHECK(((Query)r->vt[0])(r,&unknown,&other)==E_NOINTERFACE && !other,41);
    CHECK(((Query)r->vt[0])(r,&iid12,&other)==S_OK && other==r,42);
    CHECK(release(other)==1,43);
    Desc dead_parent=(Desc)r->vt[3],dead_child=(Desc)cb->vt[0];
    CHECK(release(r)==0,44);
    CHECK(dead_parent(r,&desc)==E_INVALIDARG && dead_child(cb,&cbd)==E_INVALIDARG,45);
    r=reflect(compute_dxbc,sizeof(compute_dxbc),&iid11,46);
    CHECK(((Desc)r->vt[3])(r,&desc)==S_OK && desc.ConstantBuffers==1,47);
    // D3D11 binding descriptor has seven DWORDs after its pointer.
    U8 resource11[48];
    for (U32 i=0;i<48;++i) resource11[i]=0xcc;
    CHECK(((IndexDesc)r->vt[6])(r,0,resource11)==S_OK && resource11[40]==0xcc,48);
    CHECK(release(r)==0,49);
}
static void test_graphics(void) {
    ShaderDesc desc;
    SignatureDesc sig;
    Object *r=reflect(vertex_dxbc,sizeof(vertex_dxbc),&iid12,60);
    CHECK(((Desc)r->vt[3])(r,&desc)==S_OK && desc.Version==0x10050 && desc.ConstantBuffers==1 && desc.InputParameters==1 && desc.OutputParameters==2,61);
    CHECK(((IndexDesc)r->vt[7])(r,0,&sig)==S_OK && equal(sig.SemanticName,"POSITION") && sig.Mask==15 && sig.ComponentType==3,62);
    CHECK(((IndexDesc)r->vt[8])(r,0,&sig)==S_OK && equal(sig.SemanticName,"SV_Position") && sig.SystemValueType==1,63);
    CHECK(((IndexDesc)r->vt[8])(r,1,&sig)==S_OK && equal(sig.SemanticName,"TEXCOORD") && sig.Register==1,64);
    CHECK(((IndexDesc)r->vt[8])(r,2,&sig)==E_INVALIDARG,65);
    CHECK(release(r)==0,66);
    r=reflect(pixel_dxbc,sizeof(pixel_dxbc),&iid12,67);
    CHECK(((Desc)r->vt[3])(r,&desc)==S_OK && desc.Version==0x50 && desc.BoundResources==2,68);
    CHECK(((IndexDesc)r->vt[7])(r,0,&sig)==S_OK && equal(sig.SemanticName,"TEXCOORD"),69);
    CHECK(((IndexDesc)r->vt[8])(r,0,&sig)==S_OK && equal(sig.SemanticName,"SV_Target") && sig.SystemValueType==64,70);
    CHECK(release(r)==0,71);
}
static U8 damaged[sizeof(compute_dxbc)];
static void test_operations(void) {
    Object *blob=0,*r=0;
    CHECK(D3DDisassemble(compute_dxbc,sizeof(compute_dxbc),0,"fixture",&blob)==S_OK && blob,80);
    U8 *text=blob_ptr(blob); U64 size=blob_len(blob);
    CHECK(size>0 && text[size-1]==0 && contains((const char *)text,"cs_5_0") && contains((const char *)text,"atomic_iadd") && contains((const char *)text,"ld_structured"),81);
    CHECK(release(blob)==0,82);
    CHECK(D3DGetBlobPart(vertex_dxbc,sizeof(vertex_dxbc),0,0,&blob)==S_OK && chunk(blob,"ISGN") && !chunk(blob,"SHEX"),83);
    CHECK(release(blob)==0,84);
    CHECK(D3DGetBlobPart(vertex_dxbc,sizeof(vertex_dxbc),4,0,&blob)==S_OK && chunk(blob,"ISGN") && chunk(blob,"OSGN"),85);
    CHECK(release(blob)==0,86);
    CHECK(D3DGetBlobPart(compute_dxbc,sizeof(compute_dxbc),11,0,&blob)==S_OK && chunk(blob,"RTS0"),87);
    CHECK(release(blob)==0,88);
    CHECK(D3DStripShader(compute_dxbc,sizeof(compute_dxbc),2,&blob)==S_OK && chunk(blob,"RDEF") && !chunk(blob,"SDBG"),89);
    CHECK(D3DReflect(blob_ptr(blob),blob_len(blob),&iid12,&r)==S_OK && r,90);
    CHECK(release(r)==0 && release(blob)==0,91);
    CHECK(D3DStripShader(compute_dxbc,sizeof(compute_dxbc),4,&blob)==S_OK && chunk(blob,"RDEF") && chunk(blob,"SHEX"),105);
    CHECK(D3DReflect(blob_ptr(blob),blob_len(blob),&iid12,&r)==S_OK && r,106);
    CHECK(release(r)==0 && release(blob)==0,107);
    CHECK(D3DStripShader(compute_dxbc,sizeof(compute_dxbc),1,&blob)==S_OK && !chunk(blob,"RDEF") && !chunk(blob,"STAT") && chunk(blob,"SHEX"),108);
    CHECK(D3DReflect(blob_ptr(blob),blob_len(blob),&iid12,&r)==E_INVALIDARG && !r,109);
    CHECK(release(blob)==0,110);
    CHECK(D3DStripShader(compute_dxbc,sizeof(compute_dxbc),16,&blob)==S_OK && !chunk(blob,"RTS0"),111);
    CHECK(release(blob)==0,112);
    CHECK(D3DStripShader(opaque_dxbc,sizeof(opaque_dxbc),4,&blob)==E_NOTIMPL && !blob,113);
    CHECK(D3DStripShader(opaque_dxbc,sizeof(opaque_dxbc),2,&blob)==S_OK && chunk(blob,"ZZZZ"),114);
    CHECK(release(blob)==0,115);
    for (U32 i=0;i<sizeof(damaged);++i) damaged[i]=compute_dxbc[i];
    damaged[4]^=1;
    CHECK(D3DReflect(damaged,sizeof(damaged),&iid12,&r)==E_INVALIDARG && !r,92);
    CHECK(D3DReflect(compute_dxbc,sizeof(compute_dxbc)-1,&iid12,&r)==E_INVALIDARG && !r,93);
    CHECK(D3DReflect(compute_dxbc,sizeof(compute_dxbc),&unknown,&r)==E_NOINTERFACE && !r,94);
    CHECK(D3DReflect(0,128,&iid12,&r)==E_POINTER && !r,95);
    CHECK(D3DReflect(compute_dxbc,sizeof(compute_dxbc),0,&r)==E_POINTER && !r,96);
    CHECK(D3DReflect(compute_dxbc,sizeof(compute_dxbc),&iid12,0)==E_POINTER,97);
    CHECK(D3DDisassemble(damaged,sizeof(damaged),0,0,&blob)==E_INVALIDARG && !blob,98);
    CHECK(D3DGetBlobPart(damaged,sizeof(damaged),0,0,&blob)==E_INVALIDARG && !blob,99);
    CHECK(D3DStripShader(damaged,sizeof(damaged),2,&blob)==E_INVALIDARG && !blob,100);
    const char hlsl[]="float4 main() : SV_Target { return 1; }";
    Object *error=0;
    CHECK(D3DCompile(hlsl,sizeof(hlsl)-1,0,0,0,"main","ps_5_0",0,0,&blob,&error)==S_OK && blob,101);
    CHECK(D3DReflect(blob_ptr(blob),blob_len(blob),&iid12,&r)==S_OK && r,102);
    CHECK(release(r)==0 && release(blob)==0,103);
    CHECK(D3DCompile2(hlsl,sizeof(hlsl)-1,0,0,0,"main","gs_5_0",0,0,0,0,0,&blob,&error)==E_NOTIMPL && !blob && error,104);
    CHECK(blob_ptr(error) && contains((const char *)blob_ptr(error),"unsupported") && release(error)==0,105);
}
void entry(void) {
    test_blob(); test_compute(); test_graphics(); test_operations();
    ExitProcess(0);
}

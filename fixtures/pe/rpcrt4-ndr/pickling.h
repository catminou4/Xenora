// SPDX-License-Identifier: GPL-3.0-or-later
// Original guest witness. MIDL descriptor layouts follow Microsoft Learn
// RPC NDR Format Strings and the public midles.h ABI.

typedef unsigned int mes_u32;
typedef unsigned long long mes_u64;
typedef unsigned short mes_u16;
typedef void *mes_handle;
typedef void (*mes_alloc_cb)(void *, char **, mes_u32 *);
typedef void (*mes_write_cb)(void *, char *, mes_u32);

__declspec(dllimport) mes_u32 MesEncodeIncrementalHandleCreate(void *,mes_alloc_cb,mes_write_cb,mes_handle *);
__declspec(dllimport) mes_u32 MesDecodeIncrementalHandleCreate(void *,mes_alloc_cb,mes_handle *);
__declspec(dllimport) mes_u32 MesIncrementalHandleReset(mes_handle,void *,mes_alloc_cb,mes_write_cb,mes_alloc_cb,mes_u32);
__declspec(dllimport) mes_u32 MesEncodeFixedBufferHandleCreate(char *,mes_u32,mes_u32 *,mes_handle *);
__declspec(dllimport) mes_u32 MesEncodeDynBufferHandleCreate(char **,mes_u32 *,mes_handle *);
__declspec(dllimport) mes_u32 MesDecodeBufferHandleCreate(char *,mes_u32,mes_handle *);
__declspec(dllimport) mes_u32 MesBufferHandleReset(mes_handle,mes_u32,mes_u32,char **,mes_u32,mes_u32 *);
__declspec(dllimport) mes_u32 MesHandleFree(mes_handle);
__declspec(dllimport) mes_u32 MesInqProcEncodingId(mes_handle,void *,mes_u32 *);
__declspec(dllimport) mes_u64 NdrMesProcEncodeDecode2(mes_handle,const void *,const void *,...);
__declspec(dllimport) mes_u64 NdrMesProcEncodeDecode3(mes_handle,const void *,mes_u32,void *,...);
__declspec(dllimport) mes_u64 NdrMesSimpleTypeAlignSize(mes_handle);
__declspec(dllimport) void NdrMesSimpleTypeEncode(mes_handle,const void *,const void *,short);
__declspec(dllimport) void NdrMesSimpleTypeDecode(mes_handle,void *,short);
__declspec(dllimport) mes_u64 NdrMesTypeAlignSize2(mes_handle,const void *,const void *,const void *,const void *);
__declspec(dllimport) void NdrMesTypeEncode2(mes_handle,const void *,const void *,const void *,const void *);
__declspec(dllimport) void NdrMesTypeDecode2(mes_handle,const void *,const void *,const void *,void *);
__declspec(dllimport) mes_u64 NdrMesTypeAlignSize3(mes_handle,const void *,const void *,const void *,mes_u32,const void *);
__declspec(dllimport) void NdrMesTypeEncode3(mes_handle,const void *,const void *,const void *,mes_u32,const void *);
__declspec(dllimport) void NdrMesTypeDecode3(mes_handle,const void *,const void *,const void *,mes_u32,void *);

struct MesValue {
    mes_u32 count;
    mes_u32 tag;
    mes_u16 *text;
    mes_u32 *items;
    mes_u32 *empty;
    mes_u32 *unique;
    mes_u32 *full_a;
    mes_u32 *full_b;
    mes_u32 arm;
};

_Static_assert(sizeof(struct MesValue)==64,"Win64 object layout");

static const unsigned char mes_type20[]={
    /* 0: FC_BOGUS_STRUCT, native size 64, no conformant tail,
       pointer layout at byte 21. */
    0x1a,7,64,0,0,0,15,0,
    0x09,0x09,0x36,0x36,0x36,0x36,0x36,0x36,
    0x4c,0,39,0,0x5b,
    /* 21: unique string (45), unique array (47), scalar pointers. */
    0x12,0,22,0,
    0x12,0,20,0,
    0x12,8,0x09,0x5c,
    0x12,8,0x09,0x5c,
    0x14,8,0x09,0x5c,
    0x14,8,0x09,0x5c,
    /* 45: FC_C_WSTRING, then FC_CARRAY with pointer-based FC_EXPR
       pointing to expression index zero (count + (*unique - 98)). */
    0x25,0x5c,
    0x1b,3,4,0,0x10,0x5d,0,0,0x09,0x5b,
    /* 57: FC_NON_ENCAPSULATED_UNION, switch at -52 from arm,
       one ULONG arm for discriminator 7. */
    0x2b,0x09,0x09,0,0xcc,0xff,2,0,
    4,0,1,0x30,
    7,0,0,0,0x09,0x80,0xff,0xff
};

/* The numeric expression token and operator encodings are factual MIDL
   format metadata cross-checked against RpcView commit
   9f60360b5daf9e9b446e45d12a52daa57eeed9d3. This original expression
   is count + (*unique - 98), which evaluates to 3 for count=2, unique=99.
   The dereferenced pointer-sized variable is at native offset 32. */
static const unsigned char mes_expr20[]={
    4,0x0e,0,0,            /* OP_PLUS */
    3,0x09,0,0,            /* count */
    4,0x0f,0,0,            /* OP_MINUS */
    4,5,0x09,0,            /* OP_UNARY_INDIRECTION, result ULONG */
    3,0xb9,32,0,           /* FC_UINT3264 pointer-sized unique */
    1,0,0,0,98,0,0,0      /* integer constant */
};
static const mes_u16 mes_expr20_offsets[]={0};
struct MesExprDesc { const mes_u16 *offsets;const unsigned char *format; };
static const struct MesExprDesc mes_expr_desc={mes_expr20_offsets,mes_expr20};

struct MesClientInterface {
    mes_u32 length;
    unsigned char interface[20],transfer[20];
    const void *dispatch;
    mes_u32 endpoint_count;
    const void *endpoints;
    mes_u64 reserved;
    const void *interpreter;
    mes_u32 flags;
};
_Static_assert(sizeof(struct MesClientInterface)==96,"RPC_CLIENT_INTERFACE");
static const struct MesClientInterface mes_interface={
    sizeof(struct MesClientInterface),
    {0x78,0x56,0x34,0x12,0x20,0x10,0x40,0x40,0x80,1,2,3,4,5,6,7,1,0,0,0},
    {4,0x5d,0x88,0x8a,0xeb,0x1c,0xc9,0x11,0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60,2,0,0,0},
    0,0,0,0,0,0
};

struct MesPicklingInfo { mes_u32 version,flags;mes_u64 reserved[3]; };
static const struct MesPicklingInfo mes_pickling={0x33205054,0,{0,0,0}};

static __declspec(align(16)) unsigned char mes_pool[4096];
static mes_u32 mes_pool_used,mes_alloc_calls,mes_free_calls;
static void *mes_allocate(mes_u64 size) {
    mes_u64 start=(mes_pool_used+15)&~15u;
    if(size>4096 || start+size>4096)return 0;
    mes_pool_used=(mes_u32)(start+size);
    mes_alloc_calls++;
    return mes_pool+start;
}
static void mes_free(void *buffer) {
    if(buffer)mes_free_calls++;
}
struct MesStubPrefix {
    const void *interface_info;
    void *(*alloc)(mes_u64);
    void (*free_fn)(void *);
    void *implicit;
    void *rundown;
    void *generic;
    void *eval;
    void *xmit;
    const unsigned char *types;
    mes_u32 check_bounds,version;
    const void *malloc_free;
    mes_u32 midl_version;
    const void *comm_fault;
    const void *user_marshal;
    const void *notify;
    mes_u64 flags;
    const void *cs;
    const void *proxy;
    const struct MesExprDesc *expr_info;
};
_Static_assert(__builtin_offsetof(struct MesStubPrefix,expr_info)==144,"MIDL_STUB_DESC expression metadata");
static const struct MesStubPrefix mes_stub={&mes_interface,mes_allocate,mes_free,0,0,0,0,0,mes_type20,1,0x50002,0,0,0,0,0,0,0,0,&mes_expr_desc};

static __declspec(align(16)) char mes_fixed[1024];
static __declspec(align(16)) char mes_wire[1024];
struct MesStream { mes_u32 length,cursor,allocs,writes,reads; };
static struct MesStream mes_stream;
static mes_handle mes_callback_handle;
static mes_u32 mes_reentry_failures;
static __declspec(align(16)) char mes_chunk[64];

static void mes_alloc_chunk(void *user,char **buffer,mes_u32 *size) {
    unsigned char id[20]={0};
    mes_u32 procnum=0;
    if(MesInqProcEncodingId(mes_callback_handle,id,&procnum)!=6)mes_reentry_failures++;

    struct MesStream *stream=(struct MesStream *)user;
    stream->allocs++;
    *buffer=mes_chunk;
    if(*size>64)*size=64;
}
static void mes_write_chunk(void *user,char *buffer,mes_u32 size) {
    unsigned char id[20]={0};
    mes_u32 procnum=0;
    if(MesInqProcEncodingId(mes_callback_handle,id,&procnum)!=6)mes_reentry_failures++;

    struct MesStream *stream=(struct MesStream *)user;
    stream->writes++;
    if(size>1024-stream->length)return;
    for(mes_u32 i=0;i<size;++i)mes_wire[stream->length+i]=buffer[i];
    stream->length+=size;
}
static void mes_read_chunk(void *user,char **buffer,mes_u32 *size) {
    unsigned char id[20]={0};
    mes_u32 procnum=0;
    if(MesInqProcEncodingId(mes_callback_handle,id,&procnum)!=6)mes_reentry_failures++;

    struct MesStream *stream=(struct MesStream *)user;
    mes_u32 remaining=stream->length-stream->cursor;
    stream->reads++;
    if(remaining>64)remaining=64;
    if(remaining>*size)remaining=*size;
    *size=remaining;
    *buffer=mes_wire+stream->cursor;
    stream->cursor+=remaining;
}

static mes_u32 mes_same(const char *a,const char *b,mes_u32 size) {
    for(mes_u32 i=0;i<size;++i)if(a[i]!=b[i])return 0;
    return 1;
}
static mes_u32 mes_value_ok(const struct MesValue *value) {
    if(value->count!=2 || value->tag!=7 || value->arm!=0x12345678 || value->empty)return 0;
    if(!value->text || !value->items || !value->unique || !value->full_a || value->full_a!=value->full_b)return 0;
    if(value->text[0]!=0x41 || value->text[1]!=0x263a || value->text[2])return 0;
    if(value->items[0]!=11 || value->items[1]!=22 || value->items[2]!=33)return 0;
    return *value->unique==99 && *value->full_a==123;
}


// NDR64 type fragments use native pointers rather than NDR20 relative shorts.
static const unsigned char mes_uint32_code=0x06;
struct MesNdr64Pointer { unsigned char code,flags;mes_u16 reserved;const void *target; };
struct MesNdr64String { unsigned char code,flags;mes_u16 element_size; };
struct MesNdr64Expr { mes_u32 flags;unsigned char code,type;mes_u16 reserved;mes_u32 offset; };
struct MesNdr64Array {
    unsigned char code,alignment,flags,reserved;
    mes_u32 element_size;
    const void *expression;
    mes_u32 memory_size,padding;
    const void *element;
};
static const struct MesNdr64String mes_wstring64={0x64,0,2};
/* NDR64 arithmetic prefix: OP_MINUS(OP_STAR(count,2),1). */
static const unsigned char mes_count64[]={
    1,0,0,0,
    4,0x0f,0,0,
    4,0x10,0,0,
    3,6,0,0,0,0,0,0,
    1,0,0,0,2,0,0,0,
    1,0,0,0,1,0,0,0
};
static const struct MesNdr64Array mes_array64={0x41,3,0,0,4,mes_count64,4,0,&mes_uint32_code};
static const struct MesNdr64Pointer mes_ptr64[]={
    {0x21,0,0,&mes_wstring64}, {0x21,0,0,&mes_array64},
    {0x21,0,0,&mes_uint32_code},{0x21,0,0,&mes_uint32_code},
    {0x23,0,0,&mes_uint32_code},{0x23,0,0,&mes_uint32_code}
};
struct MesNdr64Union {
    unsigned char code,alignment,flags,switch_type;
    mes_u32 memory_size;
    const void *expression;
    mes_u32 reserved,padding;
    unsigned char selector_reserved,selector_alignment;
    mes_u16 selector_padding;
    mes_u32 arms;
    mes_u64 discriminator;
    const void *arm;
    mes_u32 arm_reserved,arm_padding;
    mes_u32 default_arm;
};
static const struct MesNdr64Expr mes_switch64={1,3,6,0,4};
static const struct MesNdr64Union mes_union64={0x51,3,0,6,4,&mes_switch64,0,0,0,3,0,1,7,&mes_uint32_code,0,0,0xffffffff};
struct MesNdr64Members {
    mes_u64 scalar_a,scalar_b,ptrs[6],embedded;
    const void *embedded_type;
    mes_u64 end;
};
struct MesNdr64BogusStruct {
    unsigned char code,alignment,flags,reserved;
    mes_u32 memory_size;
    const void *original_members;
    const void *original_pointers;
    const void *pointer_layout;
    struct MesNdr64Members members;
};
static const struct MesNdr64BogusStruct mes_type64={
    0x34,7,3,0,64,0,0,mes_ptr64,
    {6,6,{0x14,0x14,0x14,0x14,0x14,0x14},0x91,&mes_union64,0x93}
};
struct MesSyntaxInfo {
    unsigned char syntax[20];
    void *dispatch;
    const void *proc;
    const void *offsets;
    const void *types;
    const void *user_marshal;
    const void *properties;
    mes_u64 reserved;
};
struct MesProxyInfo {
    const void *stub;
    const void *proc;
    const void *offsets;
    const void *transfer;
    mes_u64 count;
    const struct MesSyntaxInfo *syntaxes;
};
_Static_assert(sizeof(struct MesSyntaxInfo)==80,"MIDL_SYNTAX_INFO");
static const struct MesSyntaxInfo mes_syntaxes[]={
    {{4,0x5d,0x88,0x8a,0xeb,0x1c,0xc9,0x11,0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60,2,0,0,0},0,0,0,mes_type20,0,0,0},
    {{0x33,5,0x71,0x71,0xba,0xbe,0x37,0x49,0x83,0x19,0xb5,0xdb,0xef,0x9c,0xcc,0x36,1,0,0,0},0,0,0,0,0,0,0}
};
static const struct MesProxyInfo mes_proxy={&mes_stub,0,0,0,2,mes_syntaxes};
static const mes_u32 mes_offsets20[]={0};
static const void *const mes_offsets64[]={&mes_type64};
static const void *const mes_offsets[]={mes_offsets20,mes_offsets64};

static int test_mes(void) {
    mes_u16 text[]={0x41,0x263a,0};
    mes_u32 items[]={11,22,33},unique=99,full=123;
    struct MesValue input={2,7,text,items,0,&unique,&full,&full,0x12345678};
    struct MesValue output={0};
    mes_handle handle=0;
    mes_u32 size=0;
    char *dynamic=0;
    if(MesEncodeFixedBufferHandleCreate(mes_fixed,sizeof(mes_fixed),&size,&handle))return 20;
    int rejected_null=0;
    input.unique=0;
    __try {
        NdrMesTypeAlignSize2(handle,&mes_pickling,&mes_stub,mes_type20,&input);
    } __except(_exception_code()==1783?1:0) {
        rejected_null=1;
    }
    input.unique=&unique;
    if(!rejected_null)return 56;
    mes_u64 expected=NdrMesTypeAlignSize2(handle,&mes_pickling,&mes_stub,mes_type20,&input);
    if(expected!=104)return 21;
    NdrMesTypeEncode2(handle,&mes_pickling,&mes_stub,mes_type20,&input);
    if(size!=expected || (unsigned char)mes_fixed[0]!=1 || (unsigned char)mes_fixed[1]!=0x10 || MesHandleFree(handle))return 22;
    if(MesDecodeBufferHandleCreate(mes_fixed,size,&handle))return 23;
    NdrMesTypeDecode2(handle,&mes_pickling,&mes_stub,mes_type20,&output);
    if(!mes_value_ok(&output) || MesHandleFree(handle) || mes_alloc_calls!=4)return 24;
    if(MesEncodeDynBufferHandleCreate(&dynamic,&size,&handle))return 25;
    NdrMesTypeEncode2(handle,&mes_pickling,&mes_stub,mes_type20,&input);
    if(!dynamic || size!=expected || !mes_same(dynamic,mes_fixed,size) || MesHandleFree(handle))return 26;
    mes_free(dynamic);
    if(MesEncodeIncrementalHandleCreate(&mes_stream,mes_alloc_chunk,mes_write_chunk,&handle))return 27;
    mes_callback_handle=handle;
    NdrMesTypeEncode2(handle,&mes_pickling,&mes_stub,mes_type20,&input);
    if(mes_stream.length!=expected || mes_stream.allocs!=2 || mes_stream.writes!=2 || !mes_same(mes_wire,mes_fixed,size))return 28;
    if(MesIncrementalHandleReset(handle,&mes_stream,0,0,mes_read_chunk,1))return 29;
    NdrMesTypeDecode2(handle,&mes_pickling,&mes_stub,mes_type20,&output);
    if(!mes_value_ok(&output) || mes_stream.reads!=3 || MesHandleFree(handle))return 30;
    // Corrupt the structure count while preserving the complete conformant
    // array payload. Decoding must reject the mismatch before any allocations.
    mes_fixed[16]=3;
    mes_u32 old_allocs=mes_alloc_calls;
    if(MesDecodeBufferHandleCreate(mes_fixed,size,&handle))return 45;
    int caught=0;
    __try {
        NdrMesTypeDecode2(handle,&mes_pickling,&mes_stub,mes_type20,&output);
    } __except(_exception_code()==1783?1:0) {
        caught=1;
    }
    if(!caught || mes_alloc_calls!=old_allocs || !mes_value_ok(&output) || MesHandleFree(handle))return 46;
    mes_fixed[16]=2;
    if(MesEncodeFixedBufferHandleCreate(mes_fixed,sizeof(mes_fixed),&size,&handle))return 31;
    char *fixed=mes_fixed;
    if(MesBufferHandleReset(handle,1,2,&fixed,sizeof(mes_fixed),&size))return 32;
    expected=NdrMesTypeAlignSize3(handle,&mes_pickling,&mes_proxy,mes_offsets,0,&input);
    // 128-byte padded payload + 64-byte common and 16-byte private headers.
    if(expected!=208)return 33;
    NdrMesTypeEncode3(handle,&mes_pickling,&mes_proxy,mes_offsets,0,&input);
    if(size!=expected || (unsigned char)mes_fixed[0]!=2 ||
       !mes_same(mes_fixed+44,(const char *)mes_interface.interface,20) ||
       MesHandleFree(handle))return 34;
    if(MesDecodeBufferHandleCreate(mes_fixed,size,&handle))return 35;
    NdrMesTypeDecode3(handle,&mes_pickling,&mes_proxy,mes_offsets,0,&output);
    if(!mes_value_ok(&output) || MesHandleFree(handle))return 36;
    if(MesEncodeDynBufferHandleCreate(&dynamic,&size,&handle))return 37;
    if(MesBufferHandleReset(handle,2,2,&dynamic,0,&size))return 38;
    NdrMesTypeEncode3(handle,&mes_pickling,&mes_proxy,mes_offsets,0,&input);
    if(!dynamic || size!=expected || !mes_same(dynamic,mes_fixed,size) || MesHandleFree(handle))return 39;
    mes_free(dynamic);
    mes_stream.length=mes_stream.cursor=mes_stream.allocs=mes_stream.writes=mes_stream.reads=0;
    if(MesEncodeIncrementalHandleCreate(&mes_stream,mes_alloc_chunk,mes_write_chunk,&handle))return 40;
    mes_callback_handle=handle;
    if(MesIncrementalHandleReset(handle,&mes_stream,0,0,0,2))return 41;
    NdrMesTypeEncode3(handle,&mes_pickling,&mes_proxy,mes_offsets,0,&input);
    if(mes_stream.length!=expected || !mes_same(mes_wire,mes_fixed,size))return 42;
    if(MesIncrementalHandleReset(handle,&mes_stream,0,0,mes_read_chunk,1))return 43;
    NdrMesTypeDecode3(handle,&mes_pickling,&mes_proxy,mes_offsets,0,&output);
    if(!mes_value_ok(&output) || MesHandleFree(handle) || mes_reentry_failures)return 44;
    // Primitive and constructed objects share one common header in a stream.
    if(MesEncodeFixedBufferHandleCreate(mes_fixed,sizeof(mes_fixed),&size,&handle))return 47;
    mes_u32 primitive=0x89abcdef,decoded=0;
    if(NdrMesSimpleTypeAlignSize(handle)!=16)return 48;
    NdrMesSimpleTypeEncode(handle,&mes_stub,&primitive,4);
    if(size!=16 || NdrMesTypeAlignSize2(handle,&mes_pickling,&mes_stub,mes_type20,&input)!=96)return 49;
    NdrMesTypeEncode2(handle,&mes_pickling,&mes_stub,mes_type20,&input);
    if(size!=112)return 50;
    unsigned char interface[20]={0xa5};
    mes_u32 procnum=0xabcd;
    if(MesInqProcEncodingId(handle,interface,&procnum)!=1717 || interface[0]!=0xa5 || procnum!=0xabcd)return 53;
    caught=0;
    __try {
        NdrMesProcEncodeDecode2(handle,&mes_stub,mes_type20);
    } __except(_exception_code()==87?1:0) {
        caught=1;
    }
    if(!caught)return 54;
    caught=0;
    __try {
        NdrMesProcEncodeDecode3(handle,&mes_proxy,0,0);
    } __except(_exception_code()==87?1:0) {
        caught=1;
    }
    if(!caught || MesHandleFree(handle))return 55;
    if(MesDecodeBufferHandleCreate(mes_fixed,size,&handle))return 51;
    NdrMesSimpleTypeDecode(handle,&decoded,4);
    NdrMesTypeDecode2(handle,&mes_pickling,&mes_stub,mes_type20,&output);
    if(decoded!=primitive || !mes_value_ok(&output) || MesHandleFree(handle))return 52;
    return 0;
}

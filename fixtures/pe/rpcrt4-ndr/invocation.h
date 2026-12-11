// SPDX-License-Identifier: GPL-3.0-or-later
// Original Win64 RPC witness using public RPC and MIDL descriptor layouts.

typedef unsigned int rpc_u32;
typedef unsigned short rpc_u16;
typedef unsigned char rpc_u8;
typedef unsigned long long rpc_u64;
typedef void *rpc_handle;
typedef union { void *Pointer; rpc_u64 Simple; } rpc_client_return;

#define RPC_IMPORT __declspec(dllimport)
RPC_IMPORT rpc_u32 RpcServerUseProtseqEpW(const rpc_u16 *,rpc_u32,const rpc_u16 *,void *);
RPC_IMPORT rpc_u32 RpcServerRegisterIf2(const void *,const void *,void *,rpc_u32,rpc_u32,rpc_u32,void *);
RPC_IMPORT rpc_u32 RpcServerListen(rpc_u32,rpc_u32,rpc_u32);
RPC_IMPORT rpc_u32 RpcServerUnregisterIf(const void *,const void *,rpc_u32);
RPC_IMPORT rpc_u32 RpcMgmtStopServerListening(rpc_handle);
RPC_IMPORT rpc_u32 RpcStringBindingComposeW(const rpc_u16 *,const rpc_u16 *,const rpc_u16 *,const rpc_u16 *,const rpc_u16 *,rpc_u16 **);
RPC_IMPORT rpc_u32 RpcStringFreeW(rpc_u16 **);
RPC_IMPORT rpc_u32 RpcBindingFromStringBindingW(const rpc_u16 *,rpc_handle *);
RPC_IMPORT rpc_u32 RpcBindingFree(rpc_handle *);
RPC_IMPORT rpc_u32 RpcEpRegisterW(const void *,const void *,const void *,const rpc_u16 *);
RPC_IMPORT rpc_u32 RpcEpUnregister(const void *,const void *,const void *);
RPC_IMPORT rpc_u32 RpcEpResolveBinding(rpc_handle,const void *);
RPC_IMPORT rpc_client_return NdrClientCall2(const void *,const rpc_u8 *,...);
RPC_IMPORT rpc_client_return NdrClientCall3(const void *,rpc_u32,void *,...);
RPC_IMPORT void NdrServerCall2(void *);
RPC_IMPORT void NdrServerCallNdr64(void *);
RPC_IMPORT rpc_handle NDRCContextBinding(void *);
RPC_IMPORT void NDRCContextMarshall(void *,void *);
RPC_IMPORT void NDRCContextUnmarshall(void **,rpc_handle,void *,rpc_u32);
RPC_IMPORT void RpcRaiseException(rpc_u32);
RPC_IMPORT int RpcExceptionFilter(rpc_u32);

struct RpcGuid { rpc_u32 a; rpc_u16 b,c; rpc_u8 d[8]; };
struct RpcSyntaxId { struct RpcGuid uuid; rpc_u16 major,minor; };
#define RPC_NDR20_ID {{0x8a885d04,0x1ceb,0x11c9,{0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60}},2,0}
#define RPC_NDR64_ID {{0x71710533,0xbeba,0x4937,{0x83,0x19,0xb5,0xdb,0xef,0x9c,0xcc,0x36}},1,0}
#define RPC_INTERFACE_ID {{0x57a7c4de,0x4421,0x42a8,{0x8b,0x10,0x21,0x53,0xae,0x71,0x02,0x9c}},1,0}
static const struct RpcSyntaxId rpc_ndr20_id=RPC_NDR20_ID;
static const struct RpcSyntaxId rpc_ndr64_id=RPC_NDR64_ID;

struct RpcInterface {
    rpc_u32 length;
    struct RpcSyntaxId interface_id,transfer_syntax;
    const void *dispatch;
    rpc_u32 endpoint_count;
    const void *endpoints,*manager_epv,*interpreter;
    rpc_u32 flags;
};
struct RpcStubDesc {
    const void *interface;
    void *(*allocate)(rpc_u64);
    void (*free_fn)(void *);
    rpc_handle *implicit;
    const void *rundown,*generic,*expressions,*xmit;
    const rpc_u8 *types;
    int check_bounds;
    rpc_u32 version;
    const void *malloc_free;
    int midl_version;
    const void *comm_fault,*user_marshal,*notify;
    rpc_u64 flags;
    const void *cs,*proxy_server,*expression_desc;
};
struct RpcSyntaxInfo {
    struct RpcSyntaxId syntax;
    const void *dispatch,*procedures,*offsets,*types,*user_marshal,*method_properties;
    rpc_u64 reserved;
};
struct RpcProxyInfo {
    const struct RpcStubDesc *stub;
    const void *procedures,*offsets;
    const struct RpcSyntaxId *syntax;
    rpc_u64 syntax_count;
    const struct RpcSyntaxInfo *syntax_info;
};
typedef rpc_u64 (*rpc_server_routine)(void);
struct RpcServerInfo {
    const struct RpcStubDesc *stub;
    const rpc_server_routine *routines;
    const void *procedures,*offsets,*thunks;
    const struct RpcSyntaxId *syntax;
    rpc_u64 syntax_count;
    const struct RpcSyntaxInfo *syntax_info;
};
struct RpcDispatchTable { rpc_u32 count; void (*const *table)(void *); rpc_u64 reserved; };

struct RpcMessage {
    rpc_handle binding;
    rpc_u32 drep;
    void *buffer;
    rpc_u32 length,procnum;
    const struct RpcSyntaxId *transfer;
    const struct RpcInterface *interface;
    void *reserved,*manager_epv,*import_context;
    rpc_u32 flags;
};

_Static_assert(sizeof(struct RpcInterface)==96,"RPC_SERVER_INTERFACE Win64 layout");
_Static_assert(__builtin_offsetof(struct RpcInterface,interpreter)==80,"InterpreterInfo");
_Static_assert(__builtin_offsetof(struct RpcStubDesc,types)==64,"pFormatTypes");
_Static_assert(sizeof(struct RpcSyntaxInfo)==80,"MIDL_SYNTAX_INFO Win64 layout");
_Static_assert(sizeof(struct RpcProxyInfo)==48,"MIDL_STUBLESS_PROXY_INFO Win64 layout");
_Static_assert(sizeof(struct RpcServerInfo)==64,"MIDL_SERVER_INFO Win64 layout");
_Static_assert(__builtin_offsetof(struct RpcMessage,interface)==40,"RPC_MESSAGE interface");
_Static_assert(__builtin_offsetof(struct RpcMessage,buffer)==16,"RPC_MESSAGE buffer");

static rpc_handle rpc_binding;
struct RpcPair { rpc_u32 x,y; };
static struct RpcPair rpc_pair;
static rpc_u32 rpc_out_storage,rpc_context_storage;
static volatile rpc_u32 rpc_calls;
static __declspec(align(16)) rpc_u8 rpc_client_pool[1024],rpc_server_pool[1024];
static rpc_u32 rpc_client_used,rpc_client_allocations,rpc_server_used,rpc_nested_calls;

static int rpc_nested_probe(void);
static void *rpc_client_allocate(rpc_u64 size) {
    // A client pfnAllocate callback is itself allowed to enter another local
    // RPC procedure while the original response is still being decoded.
    if(!rpc_nested_probe())return 0;
    rpc_u32 offset=(rpc_client_used+7)&~7u;
    if(size>sizeof(rpc_client_pool)-offset)return 0;
    rpc_client_allocations++;
    rpc_client_used=offset+(rpc_u32)size;
    return rpc_client_pool+offset;
}
static void *rpc_server_allocate(rpc_u64 size) {
    rpc_u32 offset=(rpc_server_used+7)&~7u;
    if(size>sizeof(rpc_server_pool)-offset)return 0;
    rpc_server_used=offset+(rpc_u32)size;
    return rpc_server_pool+offset;
}
static void rpc_free(void *pointer) { (void)pointer; }

static rpc_u64 rpc_mix(rpc_handle binding,rpc_u32 a,rpc_u32 b,struct RpcPair *pair,
                       rpc_u32 c,rpc_u32 d,rpc_u32 **out) {
    if(binding!=rpc_binding || pair==&rpc_pair || !out || *out)return 0;
    rpc_calls++;
    pair->x+=a+c;
    pair->y+=b+d;
    rpc_out_storage=0xabcd1234u+pair->x+pair->y;
    *out=&rpc_out_storage;
    return 0x1122334400000000ull|(a+b+c+d);
}

static rpc_u64 rpc_open(rpc_handle binding,void **context) {
    if(binding!=rpc_binding || !context || *context)return 0;
    rpc_context_storage=17;
    *context=&rpc_context_storage;
    return 0x1122334455667788ull;
}
static rpc_u64 rpc_consume(void *context,rpc_u32 increment) {
    if(context!=&rpc_context_storage)return 0;
    rpc_context_storage+=increment;
    return 0x2233445500000000ull|rpc_context_storage;
}
static rpc_u64 rpc_close(void **context) {
    if(!context || *context!=&rpc_context_storage)return 0;
    *context=0;
    return 0x33445566778899aaull;
}
static rpc_u64 rpc_scalar(rpc_u32 value) {
    return 0x9abcdeef00000000ull|value;
}
static rpc_u64 rpc_throw(rpc_handle binding,rpc_u32 code) {
    if(binding==rpc_binding)RpcRaiseException(code);
    return 0;
}

static const rpc_u8 rpc_types20[]={
    0x15,3,8,0,0x09,0x09,0x5b,0x5c, // FC_STRUCT: two ULONG
    0x11,0,2,0,                       // FC_RP to the following unique pointer
    0x12,8,0x09,0x5c,                 // FC_UP to ULONG
    0x30,0xa0,0,0,                    // FC_BIND_CONTEXT out, via pointer
    0x30,0x40,0,0,                    // FC_BIND_CONTEXT in
    0x30,0xe0,0,0                     // FC_BIND_CONTEXT in/out, via pointer
};
#define RPC_LE16(v) (rpc_u8)((v)&255),(rpc_u8)(((v)>>8)&255)
#define RPC_OIF_HEAD(handle,proc,slots) handle,0x40,RPC_LE16(proc),RPC_LE16((slots)*8)
#define RPC_OIF_PRIMITIVE 0x32,0,0,0
#define RPC_OIF_CONTEXT(flags) 0x30,flags,0,0,0,0
#define RPC_OIF_PARAMS(n) 0,0,0,0,4,n
#define RPC_OIF_PARAM(flags,slot,type) RPC_LE16(flags),RPC_LE16((slot)*8),RPC_LE16(type)
#define RPC_OIF_LONG(slot) RPC_OIF_PARAM(0x48,slot,0x09)
#define RPC_OIF_RET(slot) RPC_OIF_PARAM(0x70,slot,0x0b)

struct RpcProc20 {
    rpc_u8 mix[58],open[28],consume[36],close[30],implicit[24],automatic[24],raise[28];
};
static const struct RpcProc20 rpc_proc20={
    {RPC_OIF_HEAD(0,0,8),RPC_OIF_PRIMITIVE,RPC_OIF_PARAMS(7),
     RPC_OIF_LONG(1),RPC_OIF_LONG(2),RPC_OIF_PARAM(0x118,3,0),
     RPC_OIF_LONG(4),RPC_OIF_LONG(5),RPC_OIF_PARAM(0x13,6,8),RPC_OIF_RET(7)},
    {RPC_OIF_HEAD(0,1,3),RPC_OIF_PRIMITIVE,RPC_OIF_PARAMS(2),
     RPC_OIF_PARAM(0x110,1,16),RPC_OIF_RET(2)},
    {RPC_OIF_HEAD(0,2,3),RPC_OIF_CONTEXT(0x40),RPC_OIF_PARAMS(3),
     RPC_OIF_PARAM(8,0,20),RPC_OIF_LONG(1),RPC_OIF_RET(2)},
    {RPC_OIF_HEAD(0,3,2),RPC_OIF_CONTEXT(0xe0),RPC_OIF_PARAMS(2),
     RPC_OIF_PARAM(0x118,0,24),RPC_OIF_RET(1)},
    {RPC_OIF_HEAD(0x32,4,2),RPC_OIF_PARAMS(2),RPC_OIF_LONG(0),RPC_OIF_RET(1)},
    {RPC_OIF_HEAD(0x33,5,2),RPC_OIF_PARAMS(2),RPC_OIF_LONG(0),RPC_OIF_RET(1)},
    {RPC_OIF_HEAD(0,6,3),RPC_OIF_PRIMITIVE,RPC_OIF_PARAMS(2),RPC_OIF_LONG(1),RPC_OIF_RET(2)}
};
#define RPC_OFFSET(member) __builtin_offsetof(struct RpcProc20,member)
static const rpc_u16 rpc_offsets20[]={RPC_OFFSET(mix),RPC_OFFSET(open),RPC_OFFSET(consume),
    RPC_OFFSET(close),RPC_OFFSET(implicit),RPC_OFFSET(automatic),RPC_OFFSET(raise)};

static const rpc_u8 rpc_ulong64=6,rpc_hyper64=7;
struct RpcStruct64 { rpc_u8 code,alignment,flags,reserved; rpc_u32 size; };
static const struct RpcStruct64 rpc_pair64={0x30,3,0,0,8};
struct RpcPointer64 { rpc_u8 code,flags; rpc_u16 reserved; const void *target; };
static const struct RpcPointer64 rpc_unique64={0x21,0,0,&rpc_ulong64};
static const struct RpcPointer64 rpc_ref64={0x20,0,0,&rpc_unique64};
static const rpc_u8 rpc_ctx_open64[]={0x70,0xa0,0,0};
static const rpc_u8 rpc_ctx_consume64[]={0x70,0x40,0,0};
static const rpc_u8 rpc_ctx_close64[]={0x70,0xe0,0,0};
struct RpcProcFormat64 {
    rpc_u32 flags,stack_size,client_size,server_size;
    rpc_u16 rpc_flags,float_mask,count,extension_size;
};
struct RpcBindExtension64 {
    rpc_u8 code,flags;
    rpc_u16 offset;
    rpc_u8 routine_index,ordinal;
    rpc_u16 notify_index;
};
struct RpcParameter64 { const void *type; rpc_u16 flags,reserved; rpc_u32 offset; };
#define RPC_N64_HEAD(handle,slots,count,extension) {0x80040u|(handle),(slots)*8,0,0,0,0,count,extension}
#define RPC_N64_PRIMITIVE {0x72,0,0,0,0,0}
#define RPC_N64_CONTEXT(flags) {0x70,flags,0,0,0,0}
#define RPC_N64_PARAM(type,flags,slot) {type,flags,0,(slot)*8}
#define RPC_N64_LONG(slot) RPC_N64_PARAM(&rpc_ulong64,0x48,slot)
#define RPC_N64_RET(slot) RPC_N64_PARAM(&rpc_hyper64,0x70,slot)
#define RPC_N64_EXPLICIT(name,n) static const struct { struct RpcProcFormat64 head; struct RpcBindExtension64 binding; struct RpcParameter64 params[n]; } name
#define RPC_N64_IMPLICIT(name,n) static const struct { struct RpcProcFormat64 head; struct RpcParameter64 params[n]; } name
_Static_assert(sizeof(struct RpcProcFormat64)==24,"NDR64_PROC_FORMAT");
_Static_assert(sizeof(struct RpcBindExtension64)==8,"NDR64_BIND_AND_NOTIFY_EXTENSION");
_Static_assert(sizeof(struct RpcParameter64)==16,"NDR64_PARAM_FORMAT");
RPC_N64_EXPLICIT(rpc_mix64,7)={RPC_N64_HEAD(0,8,7,8),RPC_N64_PRIMITIVE,
    {RPC_N64_LONG(1),RPC_N64_LONG(2),RPC_N64_PARAM(&rpc_pair64,0x118,3),
     RPC_N64_LONG(4),RPC_N64_LONG(5),RPC_N64_PARAM(&rpc_ref64,0x13,6),RPC_N64_RET(7)}};
RPC_N64_EXPLICIT(rpc_open64,2)={RPC_N64_HEAD(0,3,2,8),RPC_N64_PRIMITIVE,
    {RPC_N64_PARAM(rpc_ctx_open64,0x110,1),RPC_N64_RET(2)}};
RPC_N64_EXPLICIT(rpc_consume64,3)={RPC_N64_HEAD(0,3,3,8),RPC_N64_CONTEXT(0x40),
    {RPC_N64_PARAM(rpc_ctx_consume64,8,0),RPC_N64_LONG(1),RPC_N64_RET(2)}};
RPC_N64_EXPLICIT(rpc_close64,2)={RPC_N64_HEAD(0,2,2,8),RPC_N64_CONTEXT(0xe0),
    {RPC_N64_PARAM(rpc_ctx_close64,0x118,0),RPC_N64_RET(1)}};
RPC_N64_IMPLICIT(rpc_implicit64,2)={RPC_N64_HEAD(2,2,2,0),{RPC_N64_LONG(0),RPC_N64_RET(1)}};
RPC_N64_IMPLICIT(rpc_auto64,2)={RPC_N64_HEAD(3,2,2,0),{RPC_N64_LONG(0),RPC_N64_RET(1)}};
RPC_N64_EXPLICIT(rpc_raise64,2)={RPC_N64_HEAD(0,3,2,8),RPC_N64_PRIMITIVE,
    {RPC_N64_LONG(1),RPC_N64_RET(2)}};
static const void *const rpc_offsets64[]={&rpc_mix64,&rpc_open64,&rpc_consume64,
    &rpc_close64,&rpc_implicit64,&rpc_auto64,&rpc_raise64};
static const rpc_server_routine rpc_routines[]={
    (rpc_server_routine)(void *)rpc_mix,(rpc_server_routine)(void *)rpc_open,(rpc_server_routine)(void *)rpc_consume,
    (rpc_server_routine)(void *)rpc_close,(rpc_server_routine)(void *)rpc_scalar,(rpc_server_routine)(void *)rpc_scalar,
    (rpc_server_routine)(void *)rpc_throw
};
static void (*const rpc_dispatch20[])(void *)={NdrServerCall2,NdrServerCall2,NdrServerCall2,
    NdrServerCall2,NdrServerCall2,NdrServerCall2,NdrServerCall2};
static void (*const rpc_dispatch64[])(void *)={NdrServerCallNdr64,NdrServerCallNdr64,NdrServerCallNdr64,
    NdrServerCallNdr64,NdrServerCallNdr64,NdrServerCallNdr64,NdrServerCallNdr64};
static const struct RpcDispatchTable rpc_dispatch_table20={7,rpc_dispatch20,0};
static const struct RpcDispatchTable rpc_dispatch_table64={7,rpc_dispatch64,0};
static const struct RpcServerInfo rpc_server_info;
static const struct RpcInterface rpc_client_interface={96,RPC_INTERFACE_ID,RPC_NDR20_ID,0,0,0,0,0,0};
static const struct RpcInterface rpc_server_interface={96,RPC_INTERFACE_ID,RPC_NDR20_ID,
    &rpc_dispatch_table20,0,0,0,&rpc_server_info,0x06000000};
static const struct RpcStubDesc rpc_client_stub={
    &rpc_client_interface,rpc_client_allocate,rpc_free,&rpc_binding,
    0,0,0,0,rpc_types20,1,0x50002,0,0x801026e,0,0,0,0,0,0,0};
static const struct RpcStubDesc rpc_server_stub={
    &rpc_server_interface,rpc_server_allocate,rpc_free,&rpc_binding,
    0,0,0,0,rpc_types20,1,0x50002,0,0x801026e,0,0,0,0,0,0,0};
static const struct RpcSyntaxInfo rpc_client_syntaxes[]={
    {RPC_NDR20_ID,0,&rpc_proc20,rpc_offsets20,rpc_types20,0,0,0},
    {RPC_NDR64_ID,0,0,rpc_offsets64,0,0,0,0}};
static const struct RpcSyntaxInfo rpc_server_syntaxes[]={
    {RPC_NDR20_ID,&rpc_dispatch_table20,&rpc_proc20,rpc_offsets20,rpc_types20,0,0,0},
    {RPC_NDR64_ID,&rpc_dispatch_table64,0,rpc_offsets64,0,0,0,0}};
static const struct RpcProxyInfo rpc_proxy={&rpc_client_stub,&rpc_proc20,rpc_offsets20,
    &rpc_ndr64_id,2,rpc_client_syntaxes};
static const struct RpcServerInfo rpc_server_info={&rpc_server_stub,rpc_routines,&rpc_proc20,
    rpc_offsets20,0,&rpc_ndr64_id,2,rpc_server_syntaxes};
static const struct RpcServerInfo rpc_legacy_info;
static const struct RpcInterface rpc_legacy_interface={96,
    {{0x57a7c4de,0x4421,0x42a8,{0x8b,0x10,0x21,0x53,0xae,0x71,0x02,0x9c}},1,1},
    RPC_NDR20_ID,&rpc_dispatch_table20,0,0,0,&rpc_legacy_info,0x04000000};
static const struct RpcStubDesc rpc_legacy_stub={
    &rpc_legacy_interface,rpc_server_allocate,rpc_free,&rpc_binding,
    0,0,0,0,rpc_types20,1,0x50002,0,0x801026e,0,0,0,0,0,0,0};
static const struct RpcServerInfo rpc_legacy_info={&rpc_legacy_stub,rpc_routines,&rpc_proc20,
    rpc_offsets20,0,&rpc_ndr20_id,0,0};

static int rpc_nested_probe(void) {
    if(NdrClientCall2(&rpc_client_stub,rpc_proc20.implicit,0x76543210u).Simple
       !=0x9abcdeef76543210ull)return 0;
    rpc_nested_calls++;
    return 1;
}

static const rpc_u8 rpc_bad20[]={0,0x40,0,0,7,0};

static __declspec(noinline) rpc_u32 rpc_catch_raise(rpc_handle binding,int kind) {
    __try {
        if(kind==2)
            NdrClientCall2(&rpc_client_stub,rpc_bad20,binding);
        else
            NdrClientCall2(&rpc_client_stub,rpc_proc20.raise,binding,1722u);
        return 0;
    } __except (RpcExceptionFilter(_exception_code())) {
        return _exception_code();
    }
}

static int rpc_check_mix(int use64) {
    rpc_u32 *output=0;
    rpc_u64 result=0;
    rpc_u32 allocations=rpc_client_allocations;
    rpc_u32 calls=rpc_calls,nested=rpc_nested_calls;
    rpc_pair.x=100;
    rpc_pair.y=200;
    if(use64) {
        if(NdrClientCall3(&rpc_proxy,0,&result,rpc_binding,1u,2u,&rpc_pair,3u,4u,&output).Simple
           !=0x112233440000000aull)return 1;
    } else {
        result=NdrClientCall2(&rpc_client_stub,rpc_proc20.mix,rpc_binding,1u,2u,&rpc_pair,3u,4u,&output).Simple;
    }
    if(result!=0x112233440000000aull || rpc_pair.x!=104 || rpc_pair.y!=206)return 2;
    if(!output || output==&rpc_out_storage || *output!=0xabcd136au)return 3;
    if(rpc_client_allocations!=allocations+1 || rpc_calls!=calls+1 || rpc_nested_calls!=nested+1)return 4;
    return 0;
}

static int rpc_check_context(int use64) {
    // An [out]-only context does not consume the caller’s prior bytes.
    void *context=(void *)0x12345678ull;
    rpc_u64 result=0;
    if(use64)result=NdrClientCall3(&rpc_proxy,1,0,rpc_binding,&context).Simple;
    else result=NdrClientCall2(&rpc_client_stub,rpc_proc20.open,rpc_binding,&context).Simple;
    if(result!=0x1122334455667788ull || !context || context==&rpc_context_storage)return 1;
    if(NDRCContextBinding(context)!=rpc_binding)return 2;
    rpc_u8 wire[20];
    NDRCContextMarshall(context,wire);
    if(wire[0] || wire[1] || wire[2] || wire[3])return 3;
    void *original=context;
    NDRCContextUnmarshall(&context,rpc_binding,wire,0x10);
    if(context!=original)return 4;
    if(use64)result=NdrClientCall3(&rpc_proxy,2,0,context,25u).Simple;
    else result=NdrClientCall2(&rpc_client_stub,rpc_proc20.consume,context,25u).Simple;
    if(result!=0x223344550000002aull)return 5;
    if(use64)result=NdrClientCall3(&rpc_proxy,3,0,&context).Simple;
    else result=NdrClientCall2(&rpc_client_stub,rpc_proc20.close,&context).Simple;
    if(result!=0x33445566778899aaull || context)return 6;
    return 0;
}

static int rpc_check_message(int use64) {
    // Independent little-endian request/response bytes for implicit procedure 4.
    static const rpc_u8 request[]={0x78,0x56,0x34,0x12};
    static const rpc_u8 expected[]={0x78,0x56,0x34,0x12,0xef,0xde,0xbc,0x9a};
    struct RpcMessage message={rpc_binding,0x10,(void *)request,4,4,
        use64?&rpc_ndr64_id:&rpc_ndr20_id,&rpc_server_interface,0,0,0,0};
    if(use64)NdrServerCallNdr64(&message);else NdrServerCall2(&message);
    if(message.buffer==request || message.length!=sizeof(expected))return 1;
    for(rpc_u32 i=0;i<sizeof(expected);++i)
        if(((rpc_u8 *)message.buffer)[i]!=expected[i])return 2;
    return 0;
}

static __declspec(noinline) rpc_u32 rpc_catch_truncated(void) {
    static const rpc_u8 request[]={0x78,0x56,0x34};
    struct RpcMessage message={rpc_binding,0x10,(void *)request,3,4,
        &rpc_ndr20_id,&rpc_server_interface,0,0,0,0};
    __try {
        NdrServerCall2(&message);
        return 0;
    } __except (RpcExceptionFilter(_exception_code())) {
        return _exception_code();
    }
}

static int test_rpc(void) {
    static const rpc_u16 protocol[]=L"ncalrpc", endpoint[]=L"xenora-rpc-ndr", annotation[]=L"synthetic";
    rpc_u16 *string=0;
    rpc_handle registration=0;
    struct {rpc_u32 count;rpc_handle handle[1];} vector={1,{0}};
    if(RpcServerUseProtseqEpW(protocol,4,endpoint,0))return 100;
    if(RpcServerRegisterIf2(&rpc_server_interface,0,0,0,4,65536,0))return 101;
    if(RpcStringBindingComposeW(0,protocol,0,endpoint,0,&string))return 102;
    if(RpcBindingFromStringBindingW(string,&registration) || RpcStringFreeW(&string))return 103;
    vector.handle[0]=registration;
    if(RpcStringBindingComposeW(0,protocol,0,0,0,&string))return 104;
    if(RpcBindingFromStringBindingW(string,&rpc_binding) || RpcStringFreeW(&string))return 105;
    if(RpcEpResolveBinding(rpc_binding,&rpc_client_interface)!=1753)return 106;
    if(RpcEpRegisterW(&rpc_server_interface,&vector,0,annotation))return 107;
    if(RpcEpResolveBinding(rpc_binding,&rpc_client_interface))return 108;
    if(RpcServerListen(1,4,1))return 109;
    int status=rpc_check_mix(0);
    if(status)return 110+status;
    status=rpc_check_mix(1);
    if(status)return 115+status;
    status=rpc_check_context(0);
    if(status)return 120+status;
    status=rpc_check_context(1);
    if(status)return 127+status;
    if(NdrClientCall2(&rpc_client_stub,rpc_proc20.implicit,0x12345678u).Simple!=0x9abcdeef12345678ull)return 134;
    if(NdrClientCall2(&rpc_client_stub,rpc_proc20.automatic,0x87654321u).Simple!=0x9abcdeef87654321ull)return 135;
    if(NdrClientCall3(&rpc_proxy,4,0,0x12345678u).Simple!=0x9abcdeef12345678ull)return 136;
    if(NdrClientCall3(&rpc_proxy,5,0,0x87654321u).Simple!=0x9abcdeef87654321ull)return 137;
    status=rpc_check_message(0);
    if(status)return 138+status;
    status=rpc_check_message(1);
    if(status)return 140+status;
    if(rpc_catch_raise(rpc_binding,0)!=1722)return 143;
    if(rpc_catch_raise(rpc_binding,2)!=1783)return 144;
    if(rpc_catch_truncated()!=1783)return 151;

    // The same dual-syntax proxy must select NDR20 when the compatible
    // server advertises only NDR20 and a later minor interface version.
    if(RpcServerUnregisterIf(&rpc_server_interface,0,1))return 152;
    if(RpcServerRegisterIf2(&rpc_legacy_interface,0,0,0,4,65536,0))return 153;
    if(NdrClientCall3(&rpc_proxy,4,0,0x12345678u).Simple!=0x9abcdeef12345678ull)return 154;
    if(RpcServerUnregisterIf(&rpc_legacy_interface,0,1))return 155;
    if(RpcServerRegisterIf2(&rpc_server_interface,0,0,0,4,65536,0))return 156;

    rpc_handle stale=rpc_binding;
    if(RpcBindingFree(&rpc_binding) || rpc_binding)return 145;
    if(rpc_catch_raise(stale,1)!=1702)return 146;
    if(RpcEpUnregister(&rpc_server_interface,&vector,0))return 147;
    if(RpcBindingFree(&registration) || registration)return 148;
    if(RpcMgmtStopServerListening(0))return 149;
    if(RpcServerUnregisterIf(&rpc_server_interface,0,1))return 150;
    return 0;
}

#undef RPC_IMPORT

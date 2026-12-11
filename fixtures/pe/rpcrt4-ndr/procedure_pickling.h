// SPDX-License-Identifier: GPL-3.0-or-later
// Original Win64 procedure serialization witness. Include after pickling.h.

#define MES_LE16(v) (unsigned char)((v)&255),(unsigned char)(((v)>>8)&255)
#define MES_PROC20_HEAD(flags,opts) 0,flags,7,0,56,0,0x32,0,0,0,0,0,0,0,opts,6
#define MES_PROC20_PARAM(flags,slot,type) MES_LE16(flags),MES_LE16((slot)*8),MES_LE16(type)
static const unsigned char mes_proc20_encode[]={
    MES_PROC20_HEAD(0x50,0),
    MES_PROC20_PARAM(0x10b,1,0),
    MES_PROC20_PARAM(0x148,2,0x09),MES_PROC20_PARAM(0x148,3,0x09),
    MES_PROC20_PARAM(0x148,4,0x09),MES_PROC20_PARAM(0x148,5,0x09),
    MES_PROC20_PARAM(0x48,6,0x0b)
};
static const unsigned char mes_proc20_decode[]={
    MES_PROC20_HEAD(0x60,4),
    MES_PROC20_PARAM(0x113,1,0),
    MES_PROC20_PARAM(0x150,2,0x09),MES_PROC20_PARAM(0x150,3,0x09),
    MES_PROC20_PARAM(0x150,4,0x09),MES_PROC20_PARAM(0x150,5,0x09),
    MES_PROC20_PARAM(0x70,6,0x0b)
};
static const mes_u16 mes_proc_offsets20[8]={0};

struct MesProc64Format {
    mes_u32 flags,stack_size,client_size,server_size;
    mes_u16 rpc_flags,float_mask,count,extension_size;
};
struct MesProc64Bind {
    unsigned char code,flags;
    mes_u16 offset;
    unsigned char routine,ordinal;
    mes_u16 notify;
};
struct MesProc64Parameter { const void *type;mes_u16 flags,reserved;mes_u32 offset; };
struct MesProc64 {
    struct MesProc64Format head;
    struct MesProc64Bind binding;
    struct MesProc64Parameter params[6];
};
_Static_assert(sizeof(struct MesProc64Format)==24,"NDR64_PROC_FORMAT layout");
_Static_assert(sizeof(struct MesProc64Bind)==8,"NDR64_BIND_AND_NOTIFY_EXTENSION layout");
_Static_assert(sizeof(struct MesProc64Parameter)==16,"NDR64_PARAM_FORMAT layout");
static const unsigned char mes_hyper64=7;
#define MES_PROC64_PARAM(type,flags,slot) {type,flags,0,(slot)*8}
static const struct MesProc64 mes_proc64_encode={
    {0x440,56,0,0,0,0,6,8},{0x72,0,0,0,0,0},
    {MES_PROC64_PARAM(&mes_type64,0x10b,1),
     MES_PROC64_PARAM(&mes_uint32_code,0x148,2),
     MES_PROC64_PARAM(&mes_uint32_code,0x148,3),
     MES_PROC64_PARAM(&mes_uint32_code,0x148,4),
     MES_PROC64_PARAM(&mes_uint32_code,0x148,5),
     MES_PROC64_PARAM(&mes_hyper64,0x48,6)}
};
static const struct MesProc64 mes_proc64_decode={
    {0x80840,56,0,0,0,0,6,8},{0x72,0,0,0,0,0},
    {MES_PROC64_PARAM(&mes_type64,0x113,1),
     MES_PROC64_PARAM(&mes_uint32_code,0x150,2),
     MES_PROC64_PARAM(&mes_uint32_code,0x150,3),
     MES_PROC64_PARAM(&mes_uint32_code,0x150,4),
     MES_PROC64_PARAM(&mes_uint32_code,0x150,5),
     MES_PROC64_PARAM(&mes_hyper64,0x70,6)}
};
static const void *const mes_proc64_offsets_encode[8]={[7]=&mes_proc64_encode};
static const void *const mes_proc64_offsets_decode[8]={[7]=&mes_proc64_decode};
#define MES_PROC_NDR20_ID {4,0x5d,0x88,0x8a,0xeb,0x1c,0xc9,0x11,0x9f,0xe8,8,0,0x2b,0x10,0x48,0x60,2,0,0,0}
#define MES_PROC_NDR64_ID {0x33,5,0x71,0x71,0xba,0xbe,0x37,0x49,0x83,0x19,0xb5,0xdb,0xef,0x9c,0xcc,0x36,1,0,0,0}
static const struct MesSyntaxInfo mes_proc_syntaxes_encode[]={
    {MES_PROC_NDR20_ID,0,mes_proc20_encode,mes_proc_offsets20,mes_type20,0,0,0},
    {MES_PROC_NDR64_ID,0,0,mes_proc64_offsets_encode,0,0,0,0}
};
static const struct MesSyntaxInfo mes_proc_syntaxes_decode[]={
    {MES_PROC_NDR20_ID,0,mes_proc20_decode,mes_proc_offsets20,mes_type20,0,0,0},
    {MES_PROC_NDR64_ID,0,0,mes_proc64_offsets_decode,0,0,0,0}
};
static const struct MesProxyInfo mes_proc_proxy_encode={&mes_stub,0,0,0,2,mes_proc_syntaxes_encode};
static const struct MesProxyInfo mes_proc_proxy_decode={&mes_stub,0,0,0,2,mes_proc_syntaxes_decode};

static mes_u64 mes_proc_encode(mes_handle handle,int ndr64,struct MesValue *value,mes_u32 *words,mes_u64 scalar) {
    // The original explicit handle occupies variadic slot zero but is not
    // part of the serialized parameter stream.
    if(ndr64)return NdrMesProcEncodeDecode3(handle,&mes_proc_proxy_encode,7,0,handle,
        value,&words[0],&words[1],&words[2],&words[3],scalar);
    return NdrMesProcEncodeDecode2(handle,&mes_stub,mes_proc20_encode,handle,
        value,&words[0],&words[1],&words[2],&words[3],scalar);
}
static mes_u64 mes_proc_decode(mes_handle handle,int ndr64,struct MesValue *value,mes_u32 *words,mes_u64 *return_value) {
    if(ndr64)return NdrMesProcEncodeDecode3(handle,&mes_proc_proxy_decode,7,return_value,handle,
        value,&words[0],&words[1],&words[2],&words[3]);
    return NdrMesProcEncodeDecode2(handle,&mes_stub,mes_proc20_decode,handle,
        value,&words[0],&words[1],&words[2],&words[3]);
}

static int mes_proc_id_ok(mes_handle handle) {
    unsigned char interface[20]={0};
    mes_u32 operation=0xffffffff;
    return MesInqProcEncodingId(handle,interface,&operation)==0 && operation==7 &&
        mes_same((const char *)interface,(const char *)mes_interface.interface,20);
}
static int mes_proc_header_ok(const char *data,int ndr64) {
    // DCE ES v1 local procedure profile: 56-byte header, version=1,
    // integer representation=1, transfer syntax, interface, opnum,
    // then body DREP=1 and four alignment bytes.
    static const char prefix[]={1,1,0,0};
    static const char identity_tail[]={7,0,0,0,1,0,0,0,0,0,0,0};
    return mes_same(data,prefix,4) &&
        mes_same(data+4,(const char *)mes_syntaxes[ndr64].syntax,20) &&
        mes_same(data+24,(const char *)mes_interface.interface,20) &&
        mes_same(data+44,identity_tail,sizeof(identity_tail));
}
static int mes_proc_read_ok(mes_handle handle,int ndr64,mes_u64 expected,mes_u32 last) {
    struct MesValue output={0};
    mes_u32 words[4]={0};
    mes_u64 returned=0;
    mes_u64 actual=mes_proc_decode(handle,ndr64,&output,words,&returned);
    return actual==expected && (!ndr64 || returned==expected) && mes_value_ok(&output) &&
        words[0]==10 && words[1]==20 && words[2]==30 && words[3]==last;
}

static int test_one_mes_procedure(int ndr64) {
    mes_u16 text[]={0x41,0x263a,0};
    mes_u32 items[]={11,22,33},unique=99,full=123;
    struct MesValue input={2,7,text,items,0,&unique,&full,&full,0x12345678};
    mes_u32 words[]={10,20,30,40};
    const mes_u64 ret1=0x1122334455667788ull,ret2=0x2233445566778899ull;
    // NDR20 object 84 bytes + 4 ULONGs + 4 bytes alignment + HYPER
    // = 112 bytes; NDR64 124 + 16 + 4 + 8 = 152. With the 56-byte
    // procedure header the records are exactly 168 and 208 bytes.
    const mes_u32 expected=ndr64?208:168;
    mes_handle handle=0;
    mes_u32 size=0,operation=0;
    unsigned char id[20]={0};
    char *fixed=mes_fixed,*dynamic=0;

    if(MesEncodeFixedBufferHandleCreate(mes_fixed,sizeof(mes_fixed),&size,&handle))return 60;
    if(ndr64 && MesBufferHandleReset(handle,1,2,&fixed,sizeof(mes_fixed),&size))return 61;
    if(mes_proc_encode(handle,ndr64,&input,words,ret1)!=0 || size!=expected ||
       !mes_proc_id_ok(handle) || !mes_proc_header_ok(mes_fixed,ndr64))return 62;
    words[3]=41;
    if(mes_proc_encode(handle,ndr64,&input,words,ret2)!=0 || size!=expected*2 ||
       !mes_proc_header_ok(mes_fixed+expected,ndr64) || MesHandleFree(handle))return 63;
    words[3]=40;
    if(MesDecodeBufferHandleCreate(mes_fixed,size,&handle))return 64;
    if(!mes_proc_id_ok(handle) || !mes_proc_id_ok(handle) || !mes_proc_read_ok(handle,ndr64,ret1,40))return 65;
    if(!mes_proc_id_ok(handle) || !mes_proc_read_ok(handle,ndr64,ret2,41) ||
       MesInqProcEncodingId(handle,id,&operation)!=1717 || MesHandleFree(handle))return 66;

    // Dynamic and incremental encoders must produce the identical first record.
    if(MesEncodeDynBufferHandleCreate(&dynamic,&size,&handle))return 67;
    if(ndr64 && MesBufferHandleReset(handle,2,2,&dynamic,0,&size))return 68;
    if(mes_proc_encode(handle,ndr64,&input,words,ret1)!=0 || size!=expected || !dynamic ||
       !mes_same(dynamic,mes_fixed,size) || !mes_proc_id_ok(handle) || MesHandleFree(handle))return 69;
    if(MesDecodeBufferHandleCreate(dynamic,size,&handle) || !mes_proc_read_ok(handle,ndr64,ret1,40) ||
       MesHandleFree(handle))return 70;
    mes_free(dynamic);

    mes_stream.length=mes_stream.cursor=mes_stream.allocs=mes_stream.writes=mes_stream.reads=0;
    if(MesEncodeIncrementalHandleCreate(&mes_stream,mes_alloc_chunk,mes_write_chunk,&handle))return 71;
    mes_callback_handle=handle;
    if(ndr64 && MesIncrementalHandleReset(handle,&mes_stream,0,0,0,2))return 72;
    if(mes_proc_encode(handle,ndr64,&input,words,ret1)!=0 || mes_stream.length!=expected ||
       !mes_same(mes_wire,mes_fixed,expected) || !mes_proc_id_ok(handle))return 73;
    if(MesIncrementalHandleReset(handle,&mes_stream,0,0,mes_read_chunk,1) ||
       !mes_proc_id_ok(handle) || mes_stream.cursor!=56)return 74;
    // Inquiry may preload the header, but a second inquiry must not consume it.
    if(!mes_proc_id_ok(handle) || mes_stream.cursor!=56 || !mes_proc_read_ok(handle,ndr64,ret1,40) ||
       mes_stream.cursor!=expected || MesInqProcEncodingId(handle,id,&operation)!=1717 ||
       MesHandleFree(handle) || mes_reentry_failures)return 75;

    // A well-formed but different interface identifier is an identity
    // mismatch, and the decoder must reject it before guest allocation.
    mes_fixed[24]^=1;
    if(MesDecodeBufferHandleCreate(mes_fixed,expected,&handle))return 76;
    mes_u32 old_allocs=mes_alloc_calls;
    int caught=0;
    struct MesValue output={0};
    mes_u32 outwords[4]={0};
    mes_u64 returned=0;
    __try {
        mes_proc_decode(handle,ndr64,&output,outwords,&returned);
    } __except(_exception_code()==1717?1:0) {
        caught=1;
    }
    if(!caught || mes_alloc_calls!=old_allocs || output.text || returned || MesHandleFree(handle))return 77;
    mes_fixed[24]^=1;

    // Malformed procedure metadata must fail before any bytes are emitted.
    if(MesEncodeFixedBufferHandleCreate(mes_fixed,sizeof(mes_fixed),&size,&handle))return 78;
    caught=0;
    __try {
        NdrMesProcEncodeDecode2(handle,&mes_stub,mes_type20);
    } __except(_exception_code()==1783?1:0) {
        caught=1;
    }
    if(!caught || size!=0 || MesHandleFree(handle))return 79;
    return 0;
}


// A record with a known contiguous byte array tests bounded exact Read
// demand above the former eight-KiB callback-by-callback boundary.
#define MES_LARGE_COUNT 12000u
static const unsigned char mes_large_type20[]={0x1d,0,MES_LE16(MES_LARGE_COUNT),1,0x5b};
static const struct MesStubPrefix mes_large_stub={
    &mes_interface,mes_allocate,mes_free,0,0,0,0,0,mes_large_type20,1,0x50002,
    0,0,0,0,0,0,0,0,0
};
static const unsigned char mes_large_proc_encode[]={
    0x32,0x50,8,0,8,0,0,0,0,0,0,1,MES_PROC20_PARAM(0x108,0,0)
};
static const unsigned char mes_large_proc_decode[]={
    0x32,0x60,8,0,8,0,0,0,0,0,0,1,MES_PROC20_PARAM(0x110,0,0)
};
static unsigned char mes_large_input[MES_LARGE_COUNT],mes_large_output[MES_LARGE_COUNT];
static __declspec(align(16)) char mes_large_wire[32768],mes_large_chunk[4096];
static struct MesStream mes_large_stream;

static void mes_large_alloc(void *user,char **buffer,mes_u32 *size) {
    struct MesStream *stream=(struct MesStream *)user;
    stream->allocs++;
    *buffer=mes_large_chunk;
    if(*size>sizeof(mes_large_chunk))*size=sizeof(mes_large_chunk);
}
static void mes_large_write(void *user,char *buffer,mes_u32 size) {
    struct MesStream *stream=(struct MesStream *)user;
    stream->writes++;
    if(size>sizeof(mes_large_wire)-stream->length)return;
    for(mes_u32 i=0;i<size;++i)mes_large_wire[stream->length+i]=buffer[i];
    stream->length+=size;
}
static void mes_large_read(void *user,char **buffer,mes_u32 *size) {
    struct MesStream *stream=(struct MesStream *)user;
    mes_u32 available=stream->length-stream->cursor;
    stream->reads++;
    // An exact-demand consumer never asks beyond the end of a complete
    // available record. Deliberately refuse an oversized demand.
    if(*size>available){*size=0;*buffer=0;return;}
    if(*size>4096)*size=4096;
    *buffer=mes_large_wire+stream->cursor;
    stream->cursor+=*size;
}
static int test_mes_large_procedure(void) {
    mes_handle handle=0;
    for(mes_u32 i=0;i<MES_LARGE_COUNT;++i)mes_large_input[i]=(unsigned char)(i*17+3);
    if(MesEncodeIncrementalHandleCreate(&mes_large_stream,mes_large_alloc,mes_large_write,&handle))return 101;
    if(NdrMesProcEncodeDecode2(handle,&mes_large_stub,mes_large_proc_encode,mes_large_input)!=0 ||
       mes_large_stream.length!=MES_LARGE_COUNT+56)return 102;
    if(MesIncrementalHandleReset(handle,&mes_large_stream,0,0,mes_large_read,1))return 103;
    unsigned char id[20]={0};mes_u32 operation=0;
    if(MesInqProcEncodingId(handle,id,&operation)!=0 || operation!=8 ||
       mes_large_stream.cursor!=56)return 104;
    if(NdrMesProcEncodeDecode2(handle,&mes_large_stub,mes_large_proc_decode,mes_large_output)!=0 ||
       mes_large_stream.cursor!=MES_LARGE_COUNT+56 || mes_large_stream.reads>=32 ||
       !mes_same((const char *)mes_large_input,(const char *)mes_large_output,MES_LARGE_COUNT))return 105;
    if(MesInqProcEncodingId(handle,id,&operation)!=1717 || MesHandleFree(handle))return 106;
    return 0;
}

static int test_mes_procedure(void) {
    int status=test_one_mes_procedure(0);
    if(status)return status;
    status=test_one_mes_procedure(1);
    if(status)return status+20;
    return test_mes_large_procedure();
}

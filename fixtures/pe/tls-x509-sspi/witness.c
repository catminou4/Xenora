// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win64 guest exercising certificate, trust and TLS APIs.
typedef unsigned int DWORD;
typedef unsigned long long U64;
typedef unsigned short WCHAR;
typedef unsigned char BYTE;
typedef int BOOL;
typedef unsigned long long SIZE;
#define API __declspec(dllimport)
#define NULL ((void *)0)
#define ARRAY_LEN(x) ((DWORD)(sizeof(x)/sizeof((x)[0])))
#define BYTES(x) ((DWORD)sizeof(x))

typedef struct { DWORD len; const BYTE *data; } DATA_BLOB;
typedef struct { const char *oid; DATA_BLOB parameters; } ALGORITHM;
typedef struct { DWORD len; const BYTE *data; DWORD unused; } BIT_BLOB;
typedef struct { ALGORITHM algorithm; BIT_BLOB public_key; } PUBLIC_KEY_INFO;
typedef struct { const char *oid; BOOL critical; DATA_BLOB value; } CERT_EXTENSION;
typedef struct {
    DWORD version;
    DATA_BLOB serial;
    ALGORITHM signature;
    DATA_BLOB issuer;
    U64 not_before, not_after;
    DATA_BLOB subject;
    PUBLIC_KEY_INFO key;
    BIT_BLOB issuer_unique, subject_unique;
    DWORD extension_count;
    CERT_EXTENSION *extensions;
} CERT_INFO;
typedef struct {
    DWORD encoding;
    BYTE *der;
    DWORD len;
    CERT_INFO *info;
    U64 store;
} CERT_CONTEXT;
typedef struct {
    DWORD size;
    CERT_CONTEXT *cert;
    DWORD error, info;
    void *revocation, *issuance, *application, *extended;
} CERT_CHAIN_ELEMENT;
typedef struct {
    DWORD size, error, info, count;
    CERT_CHAIN_ELEMENT **elements;
    void *trust_list;
    BOOL has_freshness;
    DWORD freshness;
} CERT_SIMPLE_CHAIN;
typedef struct {
    DWORD size, error, info, count;
    CERT_SIMPLE_CHAIN **chains;
    DWORD lower_count;
    void *lower;
    BOOL has_freshness;
    DWORD freshness, create_flags, chain_id[4];
} CERT_CHAIN_CONTEXT;
typedef struct {
    DWORD size, flags;
    void *extra;
} POLICY_PARA;
typedef struct { DWORD size, error; int chain_index, element_index; void *extra; } POLICY_STATUS;
typedef struct { DWORD size, auth_type, checks; const WCHAR *name; } SSL_PARA;
typedef struct {
    DWORD size;
    U64 match_type;
    DWORD count;
    const char **oids;
} CHAIN_PARA;
typedef struct {
    DWORD size, encoding;
    U64 provider;
    void *get_signer, *arg;
} VERIFY_MESSAGE_PARA;
typedef struct {
    DWORD size;
    const WCHAR *path;
    U64 file;
    void *subject;
} TRUST_FILE;
typedef struct {
    DWORD size, subject[4];
    const WCHAR *display;
    DWORD object_size;
    const BYTE *object;
    DWORD signed_size;
    const BYTE *signed_blob;
} TRUST_BLOB;
typedef struct {
    DWORD size;
    void *policy_callback, *sip;
    DWORD ui_choice, revocation, choice;
    void *subject;
    DWORD action;
    U64 state;
    const WCHAR *reference;
    DWORD flags, context;
} TRUST_DATA;

typedef struct { U64 lower, upper; } SEC_HANDLE;
typedef struct { DWORD len, kind; void *ptr; } BUFFER;
typedef struct { DWORD version, count; BUFFER *buffers; } DESC;
typedef struct {
    DWORD version, cert_count;
    CERT_CONTEXT **certs;
    U64 root;
    DWORD mapper_count;
    void *mappers;
    DWORD alg_count;
    void *algs;
    DWORD protocols, min_cipher, max_cipher, session_lifetime, flags, format;
} SCHANNEL_CRED;
typedef struct { DWORD header, trailer, maximum, buffers, block; } STREAM_SIZES;
typedef struct { DWORD protocol, cipher, cipher_bits, hash, hash_bits, exchange, exchange_bits; } CONNECTION_INFO;

_Static_assert(sizeof(CERT_CONTEXT) == 40, "CERT_CONTEXT ABI");
_Static_assert(sizeof(CERT_INFO) == 208 && sizeof(CERT_EXTENSION) == 32, "CERT_INFO ABI");
_Static_assert(sizeof(CHAIN_PARA) == 32, "CERT_CHAIN_PARA ABI");
_Static_assert(sizeof(CERT_CHAIN_CONTEXT) == 72, "CERT_CHAIN_CONTEXT ABI");
_Static_assert(sizeof(CERT_SIMPLE_CHAIN) == 40, "CERT_SIMPLE_CHAIN ABI");
_Static_assert(sizeof(CERT_CHAIN_ELEMENT) == 56, "CERT_CHAIN_ELEMENT ABI");
_Static_assert(sizeof(TRUST_DATA) == 80, "WINTRUST_DATA ABI");
_Static_assert(sizeof(TRUST_BLOB) == 64, "WINTRUST_BLOB_INFO ABI");
_Static_assert(sizeof(SCHANNEL_CRED) == 80, "SCHANNEL_CRED ABI");
_Static_assert(sizeof(BUFFER) == 16 && sizeof(DESC) == 16, "SSPI ABI");

API void ExitProcess(DWORD);
API U64 CreateFileW(const WCHAR *,DWORD,DWORD,void *,DWORD,DWORD,U64);
API BOOL WriteFile(U64,const BYTE *,DWORD,DWORD *,void *);
API BOOL CloseHandle(U64);
API DWORD GetLastError(void);
API void GetSystemTimeAsFileTime(U64 *);

API U64 CertOpenStore(U64,DWORD,U64,DWORD,const void *);
API BOOL CertCloseStore(U64,DWORD);
API BOOL CertAddEncodedCertificateToStore(U64,DWORD,const BYTE *,DWORD,DWORD,CERT_CONTEXT **);
API BOOL CertFreeCertificateContext(CERT_CONTEXT *);
API DWORD CertGetNameStringW(const CERT_CONTEXT *,DWORD,DWORD,void *,WCHAR *,DWORD);
API CERT_CONTEXT *CertFindCertificateInStore(U64,DWORD,DWORD,DWORD,const void *,CERT_CONTEXT *);
API BOOL CertGetCertificateChain(U64,CERT_CONTEXT *,const U64 *,U64,void *,DWORD,void *,CERT_CHAIN_CONTEXT **);
API void CertFreeCertificateChain(CERT_CHAIN_CONTEXT *);
API BOOL CertVerifyCertificateChainPolicy(U64,CERT_CHAIN_CONTEXT *,POLICY_PARA *,POLICY_STATUS *);
API BOOL CryptVerifyMessageSignature(VERIFY_MESSAGE_PARA *,DWORD,const BYTE *,DWORD,BYTE *,DWORD *,CERT_CONTEXT **);
API BOOL CryptVerifyDetachedMessageSignature(VERIFY_MESSAGE_PARA *,DWORD,const BYTE *,DWORD,DWORD,const BYTE **,DWORD *,CERT_CONTEXT **);
API DWORD WinVerifyTrust(U64,const DWORD *,TRUST_DATA *);
API DWORD XenoraAttachTlsPrivateKey(CERT_CONTEXT *,DWORD,const BYTE *,DWORD);

API DWORD AcquireCredentialsHandleW(const WCHAR *,const WCHAR *,DWORD,void *,void *,void *,void *,SEC_HANDLE *,U64 *);
API DWORD InitializeSecurityContextW(SEC_HANDLE *,SEC_HANDLE *,const WCHAR *,DWORD,DWORD,DWORD,DESC *,DWORD,SEC_HANDLE *,DESC *,DWORD *,U64 *);
API DWORD AcceptSecurityContext(SEC_HANDLE *,SEC_HANDLE *,DESC *,DWORD,DWORD,SEC_HANDLE *,DESC *,DWORD *,U64 *);
API DWORD QueryContextAttributesW(SEC_HANDLE *,DWORD,void *);
API DWORD EncryptMessage(SEC_HANDLE *,DWORD,DESC *,DWORD);
API DWORD DecryptMessage(SEC_HANDLE *,DESC *,DWORD,DWORD *);
API DWORD ApplyControlToken(SEC_HANDLE *,DESC *);
API DWORD DeleteSecurityContext(SEC_HANDLE *);
API DWORD FreeCredentialsHandle(SEC_HANDLE *);
API DWORD FreeContextBuffer(void *);

#include "vectors.h"

#define OK 0
#define CONTINUE 0x00090312u
#define EXPIRED 0x00090317u
#define EXPIRED_ERROR 0x80090317u
#define INCOMPLETE 0x80090318u
#define TOO_SMALL 0x80090321u
#define WRONG_PRINCIPAL 0x80090322u
#define UNTRUSTED_ROOT 0x80090325u
#define CERT_UNKNOWN 0x80090327u
#define CERT_EXPIRED 0x80090328u
#define DECRYPT_FAILURE 0x80090330u
#define INVALID_HANDLE 0x80090301u
#define CERT_E_EXPIRED 0x800B0101u
#define CERT_E_UNTRUSTEDROOT 0x800B0109u
#define CERT_E_CN_NO_MATCH 0x800B010Fu
#define TRUST_E_EXPLICIT_DISTRUST 0x800B0111u
#define TRUST_E_NOSIGNATURE 0x800B0100u
#define TRUST_E_BAD_DIGEST 0x80096010u
#define SSPI_ALLOC 0x100u
#define TOKEN 2u
#define DATA 1u
#define EMPTY 0u
#define MISSING 4u
#define EXTRA 5u
#define TRAILER 6u
#define HEADER 7u
#define CHECK(test,code) do { if (!(test)) ExitProcess(code); } while (0)

static void *byte_copy(void *dst, const void *src, SIZE n) {
    volatile BYTE *d = dst;
    const volatile BYTE *s = src;
    for (SIZE i=0; i<n; ++i) d[i] = s[i];
    return dst;
}
void *memcpy(void *d,const void *s,SIZE n) { return byte_copy(d,s,n); }
void *memset(void *dst,int value,SIZE n) {
    volatile BYTE *d=dst;
    for (SIZE i=0; i<n; ++i) d[i]=(BYTE)value;
    return dst;
}
static int equal(const BYTE *a,const BYTE *b,DWORD n) {
    for (DWORD i=0;i<n;++i) if (a[i]!=b[i]) return 0;
    return 1;
}
static int ascii_equal(const char *a,const char *b) {
    while (*a==*b) { if (!*a) return 1; ++a; ++b; }
    return 0;
}
static int wide_equal(const WCHAR *a,const WCHAR *b) {
    while (*a==*b) { if (!*a) return 1; ++a; ++b; }
    return 0;
}
static int cert_is(const CERT_CONTEXT *cert,const BYTE *der,DWORD len) {
    return cert && cert->encoding==1 && cert->len==len && cert->info && equal(cert->der,der,len);
}
static CERT_CONTEXT *add(U64 store,const BYTE *der,DWORD len,DWORD code) {
    CERT_CONTEXT *cert=NULL;
    CHECK(CertAddEncodedCertificateToStore(store,1,der,len,4,&cert),code);
    CHECK(cert_is(cert,der,len),code+1);
    return cert;
}
static DWORD policy(CERT_CHAIN_CONTEXT *chain,U64 kind,const WCHAR *hostname,DWORD code) {
    SSL_PARA ssl={sizeof(ssl),2,0,hostname};
    POLICY_PARA para={sizeof(para),0,kind==4 ? &ssl:NULL};
    POLICY_STATUS result={sizeof(result),0,0,0,NULL};
    CHECK(CertVerifyCertificateChainPolicy(kind,chain,&para,&result),code);
    CHECK(result.error || (result.chain_index==-1 && result.element_index==-1),code+1);
    return result.error;
}
static void verify_chain(CERT_CONTEXT *leaf,U64 store,DWORD expected) {
    CERT_CHAIN_CONTEXT *chain=NULL;
    const char *server_oid="1.3.6.1.5.5.7.3.1";
    CHAIN_PARA chain_para={sizeof(chain_para),0,1,&server_oid};
    CHECK(CertGetCertificateChain(0,leaf,NULL,store,&chain_para,0,NULL,&chain),20);
    CHECK(chain && chain->size==72 && chain->count==1 && chain->chains,21);
    CERT_SIMPLE_CHAIN *simple=chain->chains[0];
    CHECK(simple && simple->size==40 && simple->count>=1 && simple->elements,22);
    CHECK(simple->elements[0]->size==56 && cert_is(simple->elements[0]->cert,leaf->der,leaf->len),23);
    CHECK(policy(chain,1,NULL,24)==expected,26);
    if (expected==0) {
        CHECK(chain->error==0 && simple->error==0 && simple->count==3,27);
        CHECK(cert_is(simple->elements[1]->cert,intermediate_der,BYTES(intermediate_der)),28);
        CHECK(cert_is(simple->elements[2]->cert,root_der,BYTES(root_der)),29);
        CHECK(policy(chain,4,L"xenora.local",30)==0,32);
        CHECK(policy(chain,4,L"wrong.local",33)==CERT_E_CN_NO_MATCH,35);
        POLICY_PARA bad_flags={sizeof(bad_flags),0x80000000,NULL};
        POLICY_STATUS result={sizeof(result),0,0,0,NULL};
        CHECK(!CertVerifyCertificateChainPolicy(1,chain,&bad_flags,&result),282);
        CHECK(!CertVerifyCertificateChainPolicy(999,chain,NULL,&result),283);
        CHECK(!CertVerifyCertificateChainPolicy(1,chain,NULL,NULL),284);
    } else CHECK(chain->error!=0 && simple->error!=0,36);
    CertFreeCertificateChain(chain);
    CertFreeCertificateChain(chain);
    CHECK(GetLastError()==87,37);
}
static void verify_cert_info(const CERT_CONTEXT *leaf) {
    const CERT_INFO *info=leaf->info;
    CHECK(info && info->version==2 && info->serial.len==1 && info->serial.data[0]==3,285);
    CHECK(info->issuer.len==BYTES(intermediate_name) &&
          equal(info->issuer.data,intermediate_name,info->issuer.len),286);
    CHECK(info->subject.len==BYTES(server_subject) &&
          equal(info->subject.data,server_subject,info->subject.len),287);
    CHECK(info->not_before==133485408000000000ull && info->not_after==136956960000000000ull,288);
    CHECK(ascii_equal(info->signature.oid,"1.2.840.10045.4.3.2") && !info->signature.parameters.len,289);
    CHECK(ascii_equal(info->key.algorithm.oid,"1.2.840.10045.2.1"),290);
    CHECK(info->key.public_key.len==65 && !info->key.public_key.unused &&
          equal(info->key.public_key.data,server_public_key,BYTES(server_public_key)),291);
    CHECK(!info->issuer_unique.len && !info->subject_unique.len && info->extension_count==4,292);
    CERT_EXTENSION *extensions=info->extensions;
    const BYTE constraints[]={0x30,0};
    const BYTE usage[]={3,2,7,0x80};
    CHECK(extensions && ascii_equal(extensions[0].oid,"2.5.29.19") && extensions[0].critical &&
          extensions[0].value.len==BYTES(constraints) &&
          equal(extensions[0].value.data,constraints,BYTES(constraints)),293);
    CHECK(ascii_equal(extensions[1].oid,"2.5.29.15") && extensions[1].critical &&
          extensions[1].value.len==BYTES(usage) &&
          equal(extensions[1].value.data,usage,BYTES(usage)),294);
    CHECK(ascii_equal(extensions[2].oid,"2.5.29.37") &&
          ascii_equal(extensions[3].oid,"2.5.29.17") && !extensions[3].critical,295);
}
static void messages(void) {
    // Public PKCS_7_ASN_ENCODING (0x10000) | X509_ASN_ENCODING (1).
    VERIFY_MESSAGE_PARA para={sizeof(para),0x10001,0,NULL,NULL};
    DWORD len=0;
    CHECK(CryptVerifyMessageSignature(&para,0,encapsulated_p7,BYTES(encapsulated_p7),NULL,&len,NULL),40);
    CHECK(len==BYTES(message_bin),41);
    BYTE content[64];
    CERT_CONTEXT *signer=NULL;
    len=sizeof(content);
    CHECK(CryptVerifyMessageSignature(&para,0,encapsulated_p7,BYTES(encapsulated_p7),content,&len,&signer),42);
    CHECK(len==BYTES(message_bin) && equal(content,message_bin,len),43);
    CHECK(cert_is(signer,code_signing_der,BYTES(code_signing_der)),44);
    CHECK(CertFreeCertificateContext(signer),45);
    const BYTE *parts[2]={message_bin,message_bin+5};
    DWORD lengths[2]={5,BYTES(message_bin)-5};
    CHECK(CryptVerifyDetachedMessageSignature(&para,0,detached_p7,BYTES(detached_p7),2,parts,lengths,&signer),46);
    CHECK(cert_is(signer,code_signing_der,BYTES(code_signing_der)),47);
    CHECK(CertFreeCertificateContext(signer),48);
    content[0]^=1;
    parts[0]=content; parts[1]=content+5;
    CHECK(!CryptVerifyDetachedMessageSignature(&para,0,detached_p7,BYTES(detached_p7),2,parts,lengths,NULL),49);
}
static const DWORD action_guid[4]={0x00aac56b,0x11d0cd44,0xc000c28c,0xee95c24f};
static void verify_trust_blob(const BYTE *data,DWORD len,DWORD expected,DWORD code) {
    TRUST_BLOB blob={.size=sizeof(blob),.object_size=len,.object=data};
    TRUST_DATA trust={.size=sizeof(trust),.ui_choice=2,.choice=3,.subject=&blob,.action=1};
    CHECK(WinVerifyTrust(0,action_guid,&trust)==expected,code);
    CHECK(trust.state!=0,code+1);
    trust.action=2;
    CHECK(WinVerifyTrust(0,action_guid,&trust)==0 && trust.state==0,code+2);
    CHECK(WinVerifyTrust(0,action_guid,&trust)!=0,code+3);
}
static void verify_trust_file(const BYTE *data,DWORD len,const WCHAR *path,DWORD expected,DWORD code) {
    U64 fd=CreateFileW(path,0x40000000,0,NULL,2,0x80,0);
    CHECK(fd!=~(U64)0,code);
    DWORD written=0;
    CHECK(WriteFile(fd,data,len,&written,NULL) && written==len,code+1);
    CHECK(CloseHandle(fd),code+2);
    TRUST_FILE file={sizeof(file),path,0,NULL};
    TRUST_DATA trust={.size=sizeof(trust),.ui_choice=2,.choice=1,.subject=&file,.action=0};
    CHECK(WinVerifyTrust(0,action_guid,&trust)==expected,code+3);
}
static void trust(void) {
    verify_trust_blob(signed_target_exe,BYTES(signed_target_exe),0,50);
    verify_trust_blob(altered_target_exe,BYTES(altered_target_exe),TRUST_E_BAD_DIGEST,54);
    verify_trust_blob(unsigned_target_exe,BYTES(unsigned_target_exe),TRUST_E_NOSIGNATURE,58);
    verify_trust_file(signed_target_exe,BYTES(signed_target_exe),L"C:\\signed.exe",0,62);
    verify_trust_file(altered_target_exe,BYTES(altered_target_exe),L"C:\\altered.exe",TRUST_E_BAD_DIGEST,66);
    verify_trust_file(unsigned_target_exe,BYTES(unsigned_target_exe),L"C:\\unsigned.exe",TRUST_E_NOSIGNATURE,70);
}

static BUFFER buffer(DWORD kind,void *ptr,DWORD len) {
    BUFFER b={len,kind,ptr}; return b;
}
static DWORD client_step(SEC_HANDLE *cred,SEC_HANDLE *old,SEC_HANDLE *next,const WCHAR *hostname,
                         BUFFER *incoming,BUFFER *output,DWORD requirements) {
    BUFFER in[2];
    DESC desc_in={0,2,in};
    DESC desc_out={0,1,output};
    if (incoming) {
        in[0]=*incoming; in[1]=buffer(EMPTY,NULL,0);
    }
    DWORD attrs=0;
    DWORD result=InitializeSecurityContextW(cred,old,hostname,requirements,0,0,
        incoming ? &desc_in:NULL,0,next,&desc_out,&attrs,NULL);
    if (result==OK || result==CONTINUE) CHECK((attrs&0x8010)==0x8010,80);
    if (result==INCOMPLETE) CHECK(in[1].kind==MISSING && in[1].len>0,81);
    return result;
}
static DWORD server_step(SEC_HANDLE *cred,SEC_HANDLE *old,SEC_HANDLE *next,
                         BUFFER *incoming,BUFFER *output,DWORD requirements) {
    BUFFER in[2];
    DESC desc_in={0,2,in};
    DESC desc_out={0,1,output};
    if (incoming) {
        in[0]=*incoming; in[1]=buffer(EMPTY,NULL,0);
    }
    DWORD attrs=0;
    DWORD result=AcceptSecurityContext(cred,old,incoming?&desc_in:NULL,requirements,0,next,&desc_out,&attrs,NULL);
    if (result==OK || result==CONTINUE) CHECK((attrs&0x10010)==0x10010,82);
    if (result==INCOMPLETE) CHECK(in[1].kind==MISSING && in[1].len>0,83);
    return result;
}
static void release(BUFFER *token,DWORD code) {
    CHECK(token->kind==TOKEN && token->ptr && token->len,code);
    CHECK(FreeContextBuffer(token->ptr)==OK,code+1);
    CHECK(FreeContextBuffer(token->ptr)==INVALID_HANDLE,code+2);
    *token=buffer(TOKEN,NULL,0);
}
static SEC_HANDLE acquire(U64 root,CERT_CONTEXT *leaf,DWORD role,DWORD code) {
    SCHANNEL_CRED config={.version=4,.cert_count=(leaf!=NULL),.certs=leaf?&leaf:NULL,
        .root=root,.protocols=role==1?0x400:0x800};
    SEC_HANDLE cred={0,0}; U64 expiry=0;
    CHECK(AcquireCredentialsHandleW(NULL,L"Schannel",role,NULL,&config,NULL,NULL,&cred,&expiry)==OK,code);
    CHECK(cred.lower && cred.upper && expiry,code+1);
    return cred;
}
typedef struct { SEC_HANDLE client, server; } SESSION;
static SESSION handshake(SEC_HANDLE *cc,SEC_HANDLE *sc,const WCHAR *hostname,DWORD expected,DWORD code) {
    SESSION session={{0,0},{0,0}};
    BYTE small_byte=0xa5;
    BUFFER small=buffer(TOKEN,&small_byte,1);
    CHECK(client_step(cc,NULL,&session.client,hostname,NULL,&small,0)==TOO_SMALL,321);
    CHECK(!session.client.lower && !session.client.upper && small_byte==0xa5,322);
    BUFFER a=buffer(TOKEN,NULL,0), b=buffer(TOKEN,NULL,0);
    CHECK(client_step(cc,NULL,&session.client,hostname,NULL,&a,SSPI_ALLOC)==CONTINUE,code);
    CHECK(a.ptr && a.len>5,code+1);
    BUFFER truncated=buffer(TOKEN,a.ptr,3);
    CHECK(server_step(sc,NULL,&session.server,&truncated,&b,SSPI_ALLOC)==INCOMPLETE,code+2);
    small=buffer(TOKEN,&small_byte,1);
    CHECK(server_step(sc,NULL,&session.server,&a,&small,0)==TOO_SMALL,323);
    CHECK(!session.server.lower && !session.server.upper && small_byte==0xa5,324);
    CHECK(server_step(sc,NULL,&session.server,&a,&b,SSPI_ALLOC)==CONTINUE,code+3);
    release(&a,code+4);
    CHECK(b.ptr && b.len>5,code+7);
    truncated=buffer(TOKEN,b.ptr,4);
    CHECK(client_step(cc,&session.client,&session.client,hostname,&truncated,&a,SSPI_ALLOC)==INCOMPLETE,code+8);
    DWORD status=client_step(cc,&session.client,&session.client,hostname,&b,&a,SSPI_ALLOC);
    CHECK(status==(expected?expected:CONTINUE),code+9);
    release(&b,code+10);
    if (expected) {
        CHECK(!a.len && !a.ptr,320);
        CHECK(DeleteSecurityContext(&session.client)==OK,code+13);
        CHECK(DeleteSecurityContext(&session.server)==OK,code+14);
        return session;
    }
    CHECK(a.ptr && a.len>5,code+15);
    CHECK(server_step(sc,&session.server,&session.server,&a,&b,SSPI_ALLOC)==OK,code+16);
    release(&a,code+17);
    CHECK(client_step(cc,&session.client,&session.client,hostname,&b,&a,SSPI_ALLOC)==OK,code+20);
    CHECK(a.len==0 && a.ptr==NULL,code+21);
    release(&b,code+22);
    return session;
}
static BYTE wire[512], copy_wire[512];
static DWORD encrypt(SEC_HANDLE *handle,BYTE *out,const BYTE *plain,DWORD len,DWORD code) {
    byte_copy(out+13,plain,len);
    BUFFER fields[4]={buffer(HEADER,out,13),buffer(DATA,out+13,len),buffer(TRAILER,out+13+len,16),buffer(EMPTY,NULL,0)};
    DESC desc={0,4,fields};
    CHECK(EncryptMessage(handle,0,&desc,0)==OK,code);
    CHECK(fields[0].len==13 && fields[1].len==len && fields[2].len==16 && out[0]==23 && out[1]==3 && out[2]==3,code+1);
    CHECK(((DWORD)out[3]<<8|out[4])==len+24,code+2);
    return len+29;
}
static DWORD decrypt(SEC_HANDLE *handle,BYTE *data,DWORD len,BUFFER fields[4]) {
    fields[0]=buffer(DATA,data,len);
    for (DWORD i=1;i<4;++i) fields[i]=buffer(EMPTY,NULL,0);
    DESC desc={0,4,fields};
    DWORD qop=0xffffffff;
    DWORD result=DecryptMessage(handle,&desc,0,&qop);
    if (result==OK || result==EXPIRED) CHECK(qop==0,140);
    return result;
}
static void close_one(SESSION *session,SEC_HANDLE *cc,SEC_HANDLE *sc,DWORD code) {
    DWORD shutdown=1;
    BUFFER ctrl=buffer(TOKEN,&shutdown,4), token=buffer(TOKEN,NULL,0), fields[4];
    DESC desc={0,1,&ctrl};
    CHECK(ApplyControlToken(&session->client,&desc)==OK,code);
    CHECK(client_step(cc,&session->client,&session->client,L"xenora.local",NULL,&token,SSPI_ALLOC)==OK,code+1);
    CHECK(decrypt(&session->server,token.ptr,token.len,fields)==EXPIRED,code+2);
    release(&token,code+3);
    CHECK(ApplyControlToken(&session->server,&desc)==OK,code+6);
    CHECK(server_step(sc,&session->server,&session->server,NULL,&token,SSPI_ALLOC)==OK,code+7);
    CHECK(decrypt(&session->client,token.ptr,token.len,fields)==EXPIRED,code+8);
    release(&token,code+9);
}
static void drop_session(SESSION *session,DWORD code) {
    CHECK(DeleteSecurityContext(&session->client)==OK,code);
    CHECK(DeleteSecurityContext(&session->server)==OK,code+1);
    CHECK(DeleteSecurityContext(&session->client)==INVALID_HANDLE,code+2);
}
static void tls_exchange(U64 root,CERT_CONTEXT *leaf,const BYTE *key,DWORD key_len,DWORD kind) {
    CHECK(XenoraAttachTlsPrivateKey(leaf,kind,key,key_len)==OK,100);
    SEC_HANDLE cc=acquire(root,NULL,2,101), sc=acquire(0,leaf,1,103);
    SESSION session=handshake(&cc,&sc,L"xenora.local",OK,105);
    STREAM_SIZES sizes;
    CONNECTION_INFO connection;
    CERT_CONTEXT *remote=NULL;
    CHECK(QueryContextAttributesW(&session.client,4,&sizes)==OK,130);
    CHECK(sizes.header==13 && sizes.trailer==16 && sizes.maximum==16384 && sizes.buffers==4 && sizes.block==1,131);
    CHECK(QueryContextAttributesW(&session.client,0x5a,&connection)==OK,132);
    CHECK(connection.protocol==0x800 && connection.cipher==0x660e && connection.cipher_bits==128 && connection.hash==0x800c,133);
    CHECK(QueryContextAttributesW(&session.client,0x53,&remote)==OK,134);
    CHECK(cert_is(remote,leaf->der,leaf->len),135);
    CHECK(CertFreeCertificateContext(remote),136);
    const BYTE first[]="first message", second[]="second message", reply[]="reply";
    byte_copy(wire+13,first,BYTES(first));
    BUFFER wrong[4]={buffer(HEADER,wire,12),buffer(DATA,wire+13,BYTES(first)),
        buffer(TRAILER,wire+13+BYTES(first),16),buffer(EMPTY,NULL,0)};
    DESC short_header={0,4,wrong};
    CHECK(EncryptMessage(&session.client,0,&short_header,0)==TOO_SMALL,325);
    CHECK(equal(wire+13,first,BYTES(first)),326);
    DWORD n1=encrypt(&session.client,wire,first,BYTES(first),141);
    DWORD n2=encrypt(&session.client,wire+n1,second,BYTES(second),144);
    BUFFER fields[4];
    CHECK(decrypt(&session.server,wire,n1-1,fields)==INCOMPLETE,147);
    CHECK(fields[1].kind==MISSING && fields[1].len==1,148);
    CHECK(decrypt(&session.server,wire,n1+n2,fields)==OK,149);
    CHECK(fields[1].kind==DATA && fields[1].len==BYTES(first) && equal(fields[1].ptr,first,BYTES(first)),150);
    CHECK(fields[3].kind==EXTRA && fields[3].ptr==wire+n1 && fields[3].len==n2,151);
    CHECK(decrypt(&session.server,wire+n1,n2,fields)==OK,152);
    CHECK(fields[1].kind==DATA && fields[1].len==BYTES(second) && equal(fields[1].ptr,second,BYTES(second)),153);
    DWORD n=encrypt(&session.server,wire,reply,BYTES(reply),154);
    CHECK(decrypt(&session.client,wire,n,fields)==OK,157);
    CHECK(fields[1].len==BYTES(reply) && equal(fields[1].ptr,reply,BYTES(reply)),158);
    close_one(&session,&cc,&sc,159);
    drop_session(&session,171);

    // A fatal authentication failure must not allow replaying the intact record.
    session=handshake(&cc,&sc,L"xenora.local",OK,180);
    n=encrypt(&session.client,wire,first,BYTES(first),205);
    byte_copy(copy_wire,wire,n); wire[n-1]^=1;
    CHECK(decrypt(&session.server,wire,n,fields)==DECRYPT_FAILURE,208);
    CHECK(decrypt(&session.server,copy_wire,n,fields)==EXPIRED_ERROR,209);
    drop_session(&session,210);
    CHECK(FreeCredentialsHandle(&cc)==OK && FreeCredentialsHandle(&sc)==OK,213);
    CHECK(FreeCredentialsHandle(&cc)==INVALID_HANDLE,214);
}
static void tls_negative(U64 root,CERT_CONTEXT *leaf,const WCHAR *hostname,DWORD expected) {
    SEC_HANDLE cc=acquire(root,NULL,2,230), sc=acquire(0,leaf,1,232);
    (void)handshake(&cc,&sc,hostname,expected,240);
    CHECK(FreeCredentialsHandle(&cc)==OK && FreeCredentialsHandle(&sc)==OK,265);
}

void entry(void) {
    U64 root=CertOpenStore(10,1,0,0x10000,L"ROOT");
    U64 memory=CertOpenStore(2,1,0,0,NULL);
    U64 empty_root=CertOpenStore(2,1,0,0,NULL);
    CHECK(root && memory && empty_root,1);
    U64 now=0;
    GetSystemTimeAsFileTime(&now);
    // No trust anchor has been populated yet; a valid signature is insufficient.
    if (now<137272320000000000ull)
        verify_trust_blob(signed_target_exe,BYTES(signed_target_exe),CERT_E_UNTRUSTEDROOT,296);
    CERT_CONTEXT *anchor=add(root,root_der,BYTES(root_der),2);
    if (now>=137272320000000000ull) {
        verify_trust_blob(signed_target_exe,BYTES(signed_target_exe),CERT_E_EXPIRED,300);
        verify_trust_file(signed_target_exe,BYTES(signed_target_exe),L"C:\\expired.exe",CERT_E_EXPIRED,304);
        CHECK(CertFreeCertificateContext(anchor),308);
        CHECK(CertCloseStore(root,2) && CertCloseStore(memory,2) && CertCloseStore(empty_root,2),309);
        ExitProcess(0);
    }
    CERT_CONTEXT *intermediate=add(memory,intermediate_der,BYTES(intermediate_der),4);
    CERT_CONTEXT *leaf=add(memory,server_der,BYTES(server_der),6);
    CERT_CONTEXT *rsa=add(memory,server_rsa_der,BYTES(server_rsa_der),8);
    CERT_CONTEXT *expired=add(memory,expired_der,BYTES(expired_der),10);
    CERT_CONTEXT *untrusted_root=add(memory,untrusted_root_der,BYTES(untrusted_root_der),12);
    CERT_CONTEXT *untrusted=add(memory,untrusted_leaf_der,BYTES(untrusted_leaf_der),14);
    WCHAR name[64];
    CHECK(CertGetNameStringW(leaf,6,0,NULL,name,ARRAY_LEN(name))==13 && wide_equal(name,L"xenora.local"),16);
    CERT_CONTEXT *found=CertFindCertificateInStore(memory,1,0,0x80007,L"test TLS server",NULL);
    CHECK(cert_is(found,server_der,BYTES(server_der)),17);
    CHECK(CertFreeCertificateContext(found),18);
    DATA_BLOB issuer={BYTES(intermediate_name),intermediate_name};
    found=CertFindCertificateInStore(memory,1,0,0x20004,&issuer,NULL);
    CHECK(cert_is(found,server_der,BYTES(server_der)),19);
    CHECK(CertFreeCertificateContext(found),19);
    verify_cert_info(leaf);
    verify_chain(leaf,memory,0);
    verify_chain(expired,memory,CERT_E_EXPIRED);
    verify_chain(untrusted,memory,CERT_E_UNTRUSTEDROOT);
    CHECK(!CertGetCertificateChain(0,leaf,NULL,memory,NULL,0,NULL,NULL),38);
    CERT_CHAIN_CONTEXT *invalid_chain=NULL;
    CHECK(!CertGetCertificateChain(0,leaf,NULL,memory,NULL,0x80000000u,NULL,&invalid_chain),310);
    CHECK(!CertGetCertificateChain(0,NULL,NULL,memory,NULL,0,NULL,&invalid_chain),311);
    CertFreeCertificateChain(NULL);
    CHECK(CertFreeCertificateContext(NULL),312);
    CHECK(DeleteSecurityContext(NULL)==INVALID_HANDLE && FreeCredentialsHandle(NULL)==INVALID_HANDLE,313);
    messages();
    trust();
    tls_exchange(root,leaf,server_p256_key,BYTES(server_p256_key),1);
    tls_exchange(root,rsa,server_rsa_key,BYTES(server_rsa_key),2);
    tls_negative(root,leaf,L"wrong.local",WRONG_PRINCIPAL);
    tls_negative(empty_root,leaf,L"xenora.local",UNTRUSTED_ROOT);
    CHECK(XenoraAttachTlsPrivateKey(expired,1,server_p256_key,BYTES(server_p256_key))==OK,266);
    tls_negative(root,expired,L"xenora.local",CERT_EXPIRED);
    CHECK(XenoraAttachTlsPrivateKey(untrusted,1,server_p256_key,BYTES(server_p256_key))==OK,267);
    tls_negative(root,untrusted,L"xenora.local",UNTRUSTED_ROOT);

    // Explicit distrust is checked against the same verified local anchor set.
    U64 disallowed=CertOpenStore(10,1,0,0x10000,L"Disallowed");
    CHECK(disallowed,268);
    CERT_CONTEXT *denied_leaf=add(disallowed,server_der,BYTES(server_der),327);
    tls_negative(root,leaf,L"xenora.local",CERT_UNKNOWN);
    CHECK(CertFreeCertificateContext(denied_leaf),329);
    CERT_CONTEXT *denied=add(disallowed,code_signing_der,BYTES(code_signing_der),269);
    verify_trust_blob(signed_target_exe,BYTES(signed_target_exe),TRUST_E_EXPLICIT_DISTRUST,271);
    CHECK(CertFreeCertificateContext(denied) && CertCloseStore(disallowed,0),275);

    CHECK(CertFreeCertificateContext(leaf) && CertFreeCertificateContext(rsa),276);
    CHECK(CertFreeCertificateContext(expired) && CertFreeCertificateContext(untrusted),277);
    CHECK(CertFreeCertificateContext(intermediate) && CertFreeCertificateContext(untrusted_root),278);
    CHECK(CertFreeCertificateContext(anchor),279);
    CHECK(!CertFreeCertificateContext(anchor),280);
    CHECK(CertCloseStore(root,2) && CertCloseStore(memory,2) && CertCloseStore(empty_root,2),281);
    ExitProcess(0);
}

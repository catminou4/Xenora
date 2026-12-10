// SPDX-License-Identifier: GPL-3.0-or-later
// Original Win64 guest. Each failure has a distinct exit code.
typedef unsigned char byte;
typedef unsigned int u32;
typedef unsigned long long handle;
typedef unsigned short wide;
#define API __declspec(dllimport)
#define NULL ((void *)0)
#define SIZE(x) ((u32)sizeof(x))
#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)
#define SUCCESS(call, code) CHECK((call) == 0, code)
#define INVALID_HANDLE 0xc0000008u
#define INVALID_SIGNATURE 0xc000a000u
#define BAD_KEY_STATE 0x8009000bu
#define NTE_PERM 0x80090010u
#define NTE_BAD_KEYSET 0x80090016u
#define NTE_INVALID_HANDLE 0x80090026u
#define NTE_BAD_SIGNATURE 0x80090006u

typedef struct { const wide *hash; u32 salt; } pss_padding;
typedef struct { const wide *hash; const byte *label; u32 length; } oaep_padding;
typedef struct { u32 size, type; const void *data; } buffer;
typedef struct { u32 version, count; buffer *buffers; } buffer_desc;
typedef struct { u32 size; const byte *data; } blob;
typedef struct { const wide *name, *algorithm; u32 legacy, flags; } key_name;
typedef struct {
    u32 size, encoding;
    handle cert;
    const char *hash;
    blob hash_params;
    void *aux;
    u32 cert_count;
    const handle *certs;
    u32 crl_count;
    const void *crls;
    u32 auth_count;
    const void *auth;
    u32 unauth_count;
    const void *unauth;
    u32 flags, inner;
} sign_para;
typedef struct {
    u32 size, encoding;
    handle provider;
    void *get_signer, *arg;
} verify_para;
typedef struct {
    u32 size, encoding;
    handle provider;
    const char *algorithm;
    blob params;
    void *aux;
    u32 flags, inner;
} encrypt_para;
typedef struct { u32 size, encoding, count; const handle *stores; } decrypt_para;

API void ExitProcess(u32);
API u32 GetLastError(void);
API handle FixtureStage(void);
API handle FixtureSaveSignature(const byte *, u32, handle);
API handle FixtureLoadSignature(byte *, u32);
API handle FixtureOldHandle(void);

API handle BCryptOpenAlgorithmProvider(handle *, const wide *, const wide *, u32);
API handle BCryptCloseAlgorithmProvider(handle, u32);
API handle BCryptGenerateKeyPair(handle, handle *, u32, u32);
API handle BCryptFinalizeKeyPair(handle, u32);
API handle BCryptDestroyKey(handle);
API handle BCryptSetProperty(handle, const wide *, const void *, u32, u32);
API handle BCryptSignHash(handle, const void *, const byte *, u32, byte *, u32, u32 *, u32);
API handle BCryptVerifySignature(handle, const void *, const byte *, u32, const byte *, u32, u32);
API handle BCryptExportKey(handle, handle, const wide *, byte *, u32, u32 *, u32);
API handle BCryptImportKeyPair(handle, handle, const wide *, handle *, const byte *, u32, u32);
API handle BCryptEncrypt(handle, const byte *, u32, const void *, byte *, u32, byte *, u32, u32 *, u32);
API handle BCryptDecrypt(handle, const byte *, u32, const void *, byte *, u32, byte *, u32, u32 *, u32);
API handle BCryptSecretAgreement(handle, handle, handle *, u32);
API handle BCryptDestroySecret(handle);
API handle BCryptDeriveKey(handle, const wide *, const buffer_desc *, byte *, u32, u32 *, u32);

API u32 NCryptOpenStorageProvider(handle *, const wide *, u32);
API u32 NCryptIsAlgSupported(handle, const wide *, u32);
API u32 NCryptIsKeyHandle(handle);
API u32 NCryptEnumAlgorithms(handle, u32, u32 *, void **, u32);
API u32 NCryptEnumStorageProviders(u32 *, void **, u32);
API u32 NCryptFreeBuffer(void *);
API u32 NCryptCreatePersistedKey(handle, handle *, const wide *, const wide *, u32, u32);
API u32 NCryptOpenKey(handle, handle *, const wide *, u32, u32);
API u32 NCryptFinalizeKey(handle, u32);
API u32 NCryptDeleteKey(handle, u32);
API u32 NCryptFreeObject(handle);
API u32 NCryptSetProperty(handle, const wide *, const void *, u32, u32);
API u32 NCryptGetProperty(handle, const wide *, void *, u32, u32 *, u32);
API u32 NCryptSignHash(handle, const void *, const byte *, u32, byte *, u32, u32 *, u32);
API u32 NCryptVerifySignature(handle, const void *, const byte *, u32, const byte *, u32, u32);
API u32 NCryptImportKey(handle, handle, const wide *, const buffer_desc *, handle *, const byte *, u32, u32);
API u32 NCryptExportKey(handle, handle, const wide *, const buffer_desc *, byte *, u32, u32 *, u32);
API u32 NCryptEnumKeys(handle, const wide *, key_name **, void **, u32);
API u32 NCryptTranslateHandle(handle *, handle *, handle, handle, u32, u32);
API u32 NCryptEncrypt(handle, const byte *, u32, const void *, byte *, u32, u32 *, u32);
API u32 NCryptDecrypt(handle, const byte *, u32, const void *, byte *, u32, u32 *, u32);
API u32 NCryptSecretAgreement(handle, handle, handle *, u32);
API u32 NCryptDeriveKey(handle, const wide *, const buffer_desc *, byte *, u32, u32 *, u32);

API u32 PFXIsPFXBlob(const blob *);
API u32 PFXVerifyPassword(const blob *, const wide *, u32);
API handle PFXImportCertStore(const blob *, const wide *, u32);
API u32 PFXExportCertStoreEx(handle, blob *, const wide *, void *, u32);
API u32 PFXExportCertStore(handle, blob *, const wide *, u32);
API handle CertEnumCertificatesInStore(handle, handle);
API u32 CertFreeCertificateContext(handle);
API handle CertOpenStore(handle, u32, handle, u32, const void *);
API u32 CertCloseStore(handle, u32);
API u32 CertAddEncodedCertificateToStore(handle, u32, const byte *, u32, u32, handle *);
API u32 CryptAcquireCertificatePrivateKey(handle, u32, void *, handle *, u32 *, u32 *);
API u32 CryptFindCertificateKeyProvInfo(handle, u32, void *);
API u32 CryptImportPublicKeyInfoEx2(u32, const void *, u32, void *, handle *);
API u32 CryptExportPublicKeyInfoFromBCryptKeyHandle(handle, u32, const char *, u32, void *, void *, u32 *);
API u32 CryptSignMessage(const sign_para *, u32, u32, const byte **, const u32 *, byte *, u32 *);
API u32 CryptVerifyMessageSignature(const verify_para *, u32, const byte *, u32, byte *, u32 *, handle *);
API u32 CryptEncryptMessage(const encrypt_para *, u32, const handle *, const byte *, u32, byte *, u32 *);
API u32 CryptDecryptMessage(const decrypt_para *, const byte *, u32, byte *, u32 *, handle *);

#include "data.h"

static const byte digest[32] = {
    0x6a,0xa7,0x2d,0x62,0x1a,0x11,0xbe,0xc8,0xd2,0x2a,0x8d,0x04,0xa5,0x39,0xd1,0xac,
    0xea,0xa5,0x3f,0x4c,0x95,0x2c,0x45,0x0f,0xe6,0x86,0xdd,0xa4,0xe7,0x52,0xef,0xbc
};
static const byte payload[] = "Xenora local cryptographic witness";
static const byte label[] = "xenora-label";
static const wide ecdsa_name[] = L"xenora-test-ecdsa";
static const wide rsa_name[] = L"xenora-locked-rsa";
static const wide provider_name[] = L"Microsoft Software Key Storage Provider";
static const wide sha256[] = L"SHA256";
static const pss_padding pss = { sha256, 32 };
static const oaep_padding oaep = { sha256, label, SIZE(label)-1 };
static byte signature[384], encoded[16384], decoded[16384], key_blob[4096], exported_pfx[16384];

static int equal(const byte *a, const byte *b, u32 len) {
    for (u32 i = 0; i < len; ++i) if (a[i] != b[i]) return 0;
    return 1;
}
static int wide_equal(const wide *a, const wide *b) {
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}
static handle pair(handle provider, u32 bits, u32 code) {
    handle key = 0;
    SUCCESS(BCryptGenerateKeyPair(provider, &key, bits, 0), code);
    SUCCESS(BCryptFinalizeKeyPair(key, 0), code+1);
    return key;
}

static void bcrypt_rsa(void) {
    handle provider = 0, key = 0, public_key = 0;
    u32 size = 0, length = 0;
    SUCCESS(BCryptOpenAlgorithmProvider(&provider,L"RSA",NULL,0),1);
    SUCCESS(BCryptGenerateKeyPair(provider,&key,2048,0),2);
    CHECK(BCryptSignHash(key,&pss,digest,SIZE(digest),NULL,0,&size,8)==INVALID_HANDLE,3);
    SUCCESS(BCryptFinalizeKeyPair(key,0),4);
    SUCCESS(BCryptSignHash(key,&pss,digest,SIZE(digest),NULL,0,&size,8),5);
    CHECK(size==256,6);
    SUCCESS(BCryptSignHash(key,&pss,digest,SIZE(digest),signature,SIZE(signature),&size,8),7);
    SUCCESS(BCryptVerifySignature(key,&pss,digest,SIZE(digest),signature,size,8),8);
    signature[10]^=1;
    CHECK(BCryptVerifySignature(key,&pss,digest,SIZE(digest),signature,size,8)==INVALID_SIGNATURE,9);
    signature[10]^=1;
    SUCCESS(BCryptExportKey(key,0,L"RSAPUBLICBLOB",NULL,0,&length,0),10);
    CHECK(length==283,11);
    SUCCESS(BCryptExportKey(key,0,L"RSAPUBLICBLOB",key_blob,SIZE(key_blob),&length,0),12);
    SUCCESS(BCryptImportKeyPair(provider,0,L"RSAPUBLICBLOB",&public_key,key_blob,length,0),13);
    SUCCESS(BCryptVerifySignature(public_key,&pss,digest,SIZE(digest),signature,size,8),14);
    SUCCESS(BCryptEncrypt(public_key,payload,SIZE(payload),&oaep,NULL,0,NULL,0,&size,4),15);
    CHECK(size==256,16);
    SUCCESS(BCryptEncrypt(public_key,payload,SIZE(payload),&oaep,NULL,0,encoded,SIZE(encoded),&size,4),17);
    SUCCESS(BCryptDecrypt(key,encoded,size,&oaep,NULL,0,NULL,0,&length,4),18);
    CHECK(length==SIZE(payload),19);
    SUCCESS(BCryptDecrypt(key,encoded,size,&oaep,NULL,0,decoded,SIZE(decoded),&length,4),20);
    CHECK(length==SIZE(payload) && equal(decoded,payload,length),21);
    encoded[20]^=1;
    CHECK(BCryptDecrypt(key,encoded,size,&oaep,NULL,0,decoded,SIZE(decoded),&length,4)==0xc000003eu,22);
    SUCCESS(BCryptDestroyKey(public_key),23);
    CHECK(BCryptVerifySignature(public_key,&pss,digest,SIZE(digest),signature,256,8)==INVALID_HANDLE,24);
    SUCCESS(BCryptDestroyKey(key),25);
    SUCCESS(BCryptCloseAlgorithmProvider(provider,0),26);
}

static void bcrypt_ecdsa(const wide *algorithm, u32 bits, u32 code) {
    handle provider = 0, key = 0, imported = 0;
    u32 size = 0, length = 0;
    SUCCESS(BCryptOpenAlgorithmProvider(&provider,algorithm,NULL,0),code);
    key = pair(provider,bits,code+1);
    SUCCESS(BCryptSignHash(key,NULL,digest,SIZE(digest),NULL,0,&size,0),code+3);
    CHECK(size==bits/4,code+4);
    SUCCESS(BCryptSignHash(key,NULL,digest,SIZE(digest),signature,SIZE(signature),&size,0),code+5);
    SUCCESS(BCryptExportKey(key,0,L"ECCPUBLICBLOB",key_blob,SIZE(key_blob),&length,0),code+6);
    CHECK(length==size+8,code+7);
    SUCCESS(BCryptImportKeyPair(provider,0,L"ECCPUBLICBLOB",&imported,key_blob,length,0),code+8);
    SUCCESS(BCryptVerifySignature(imported,NULL,digest,SIZE(digest),signature,size,0),code+9);
    signature[0]^=1;
    CHECK(BCryptVerifySignature(imported,NULL,digest,SIZE(digest),signature,size,0)==INVALID_SIGNATURE,code+10);
    SUCCESS(BCryptDestroyKey(imported),code+11);
    SUCCESS(BCryptDestroyKey(key),code+12);
    SUCCESS(BCryptCloseAlgorithmProvider(provider,0),code+13);
}

static void bcrypt_agreement(const wide *algorithm, u32 bits, u32 code) {
    handle provider=0, alice=0, bob=0, ab=0, ba=0;
    byte first[32], second[32];
    u32 size=0;
    buffer info={SIZE(label),0x14,label};
    buffer_desc hkdf={0,1,&info};
    buffer counter_params[]={{SIZE(sha256),0,sha256},{SIZE(label),13,label},{SIZE(payload),14,payload}};
    buffer_desc counter={0,3,counter_params};
    SUCCESS(BCryptOpenAlgorithmProvider(&provider,algorithm,NULL,0),code);
    alice=pair(provider,bits,code+1);
    bob=pair(provider,bits,code+3);
    SUCCESS(BCryptSecretAgreement(alice,bob,&ab,0),code+5);
    SUCCESS(BCryptSecretAgreement(bob,alice,&ba,0),code+6);
    CHECK(BCryptDeriveKey(ab,L"HKDF",&hkdf,first,SIZE(first),&size,0)==0xc000000du,code+7);
    SUCCESS(BCryptSetProperty(ab,L"HkdfHashAlgorithm",sha256,SIZE(sha256),0),code+8);
    SUCCESS(BCryptSetProperty(ba,L"HkdfHashAlgorithm",sha256,SIZE(sha256),0),code+9);
    SUCCESS(BCryptSetProperty(ab,L"HkdfSaltAndFinalize",payload,SIZE(payload),0),code+10);
    SUCCESS(BCryptSetProperty(ba,L"HkdfSaltAndFinalize",payload,SIZE(payload),0),code+11);
    SUCCESS(BCryptDeriveKey(ab,L"HKDF",&hkdf,first,SIZE(first),&size,0),code+12);
    CHECK(size==SIZE(first),code+13);
    SUCCESS(BCryptDeriveKey(ba,L"HKDF",&hkdf,second,SIZE(second),&size,0),code+14);
    CHECK(size==SIZE(second) && equal(first,second,size),code+15);
    SUCCESS(BCryptDeriveKey(ab,L"SP800_108_CTR_HMAC",&counter,first,SIZE(first),&size,0),code+16);
    SUCCESS(BCryptDeriveKey(ba,L"SP800_108_CTR_HMAC",&counter,second,SIZE(second),&size,0),code+17);
    CHECK(size==SIZE(second) && equal(first,second,size),code+18);
    counter.version=1;
    CHECK(BCryptDeriveKey(ab,L"SP800_108_CTR_HMAC",&counter,first,SIZE(first),&size,0)==0xc000000du,code+19);
    SUCCESS(BCryptDestroySecret(ab),code+20);
    SUCCESS(BCryptDestroySecret(ba),code+21);
    SUCCESS(BCryptDestroyKey(alice),code+22);
    SUCCESS(BCryptDestroyKey(bob),code+23);
    SUCCESS(BCryptCloseAlgorithmProvider(provider,0),code+24);
}

static void ncrypt_first(void) {
    handle provider=0, key=0, imported=0, locked=0, duplicate=0;
    u32 size=0, length=0, policy=3, usage=2, count=0;
    void *algorithms=NULL;
    SUCCESS(NCryptEnumStorageProviders(&count,&algorithms,0),250);
    CHECK(count==1 && algorithms && wide_equal(*(const wide **)algorithms,provider_name),251);
    SUCCESS(NCryptFreeBuffer(algorithms),252);
    SUCCESS(NCryptOpenStorageProvider(&provider,provider_name,0),110);
    CHECK(NCryptTranslateHandle(NULL,NULL,0,0,0,0)==0x80090029u,253);
    SUCCESS(NCryptIsAlgSupported(provider,L"ECDSA_P256",0),111);
    SUCCESS(NCryptEnumAlgorithms(provider,0,&count,&algorithms,0),112);
    CHECK(count>=5 && algorithms,113);
    SUCCESS(NCryptFreeBuffer(algorithms),114);
    SUCCESS(NCryptCreatePersistedKey(provider,&key,L"ECDSA_P256",ecdsa_name,0,0),115);
    CHECK(NCryptSignHash(key,NULL,digest,SIZE(digest),NULL,0,&size,0)==BAD_KEY_STATE,116);
    SUCCESS(NCryptSetProperty(key,L"Export Policy",&policy,SIZE(policy),0),117);
    SUCCESS(NCryptSetProperty(key,L"Key Usage",&usage,SIZE(usage),0),118);
    SUCCESS(NCryptFinalizeKey(key,0),119);
    CHECK(NCryptSetProperty(key,L"Export Policy",&policy,SIZE(policy),0)==NTE_PERM,120);
    CHECK(NCryptCreatePersistedKey(provider,&duplicate,L"ECDSA_P256",ecdsa_name,0,0)==0x8009000fu,121);
    SUCCESS(NCryptSignHash(key,NULL,digest,SIZE(digest),signature,SIZE(signature),&size,0),122);
    CHECK(size==64 && FixtureSaveSignature(signature,size,key)==0,123);
    signature[3]^=1;
    CHECK(NCryptVerifySignature(key,NULL,digest,SIZE(digest),signature,size,0)==NTE_BAD_SIGNATURE,124);
    signature[3]^=1;
    SUCCESS(NCryptExportKey(key,0,L"PKCS8_PRIVATEKEY",NULL,NULL,0,&length,0),125);
    CHECK(length>64 && length<=SIZE(key_blob),126);
    SUCCESS(NCryptExportKey(key,0,L"PKCS8_PRIVATEKEY",NULL,key_blob,SIZE(key_blob),&length,0),127);
    SUCCESS(NCryptImportKey(provider,0,L"PKCS8_PRIVATEKEY",NULL,&imported,key_blob,length,0),128);
    SUCCESS(NCryptVerifySignature(imported,NULL,digest,SIZE(digest),signature,size,0),129);
    SUCCESS(NCryptFreeObject(imported),130);
    SUCCESS(NCryptExportKey(key,0,L"OpaqueTransport",NULL,key_blob,SIZE(key_blob),&length,0),254);
    SUCCESS(NCryptImportKey(provider,0,L"OpaqueTransport",NULL,&imported,key_blob,length,0),255);
    SUCCESS(NCryptVerifySignature(imported,NULL,digest,SIZE(digest),signature,size,0),256);
    SUCCESS(NCryptFreeObject(imported),257);
    SUCCESS(NCryptFreeObject(key),131);
    CHECK(!NCryptIsKeyHandle(key),132);
    SUCCESS(NCryptCreatePersistedKey(provider,&locked,L"RSA",rsa_name,0,0),133);
    SUCCESS(NCryptFinalizeKey(locked,0),134);
    SUCCESS(NCryptSignHash(locked,&pss,digest,SIZE(digest),signature,SIZE(signature),&size,8),135);
    SUCCESS(NCryptVerifySignature(locked,&pss,digest,SIZE(digest),signature,size,8),136);
    CHECK(NCryptExportKey(locked,0,L"PKCS8_PRIVATEKEY",NULL,NULL,0,&length,0)==NTE_PERM,137);
    SUCCESS(NCryptExportKey(locked,0,L"RSAPUBLICBLOB",NULL,key_blob,SIZE(key_blob),&length,0),138);
    CHECK(length==283,139);
    CHECK(NCryptExportKey(locked,0,L"OpaqueTransport",NULL,NULL,0,&length,0)==NTE_PERM,258);
    SUCCESS(NCryptEncrypt(locked,payload,SIZE(payload),&oaep,encoded,SIZE(encoded),&size,4),259);
    SUCCESS(NCryptDecrypt(locked,encoded,size,&oaep,decoded,SIZE(decoded),&length,4),260);
    CHECK(length==SIZE(payload) && equal(decoded,payload,length),261);
    SUCCESS(NCryptFreeObject(locked),140);
    SUCCESS(NCryptFreeObject(provider),141);
}

static void ncrypt_agreement(void) {
    handle provider=0, alice=0, bob=0, ab=0, ba=0;
    byte first[32], second[32];
    u32 size=0;
    buffer params[]={{SIZE(sha256),0,sha256},{SIZE(label),8,label},{SIZE(payload),9,payload},{SIZE(label),10,label}};
    buffer_desc concat={0,4,params};
    SUCCESS(NCryptOpenStorageProvider(&provider,provider_name,0),270);
    SUCCESS(NCryptCreatePersistedKey(provider,&alice,L"ECDH_P256",NULL,0,0),271);
    SUCCESS(NCryptCreatePersistedKey(provider,&bob,L"ECDH_P256",NULL,0,0),272);
    SUCCESS(NCryptFinalizeKey(alice,0),273);
    SUCCESS(NCryptFinalizeKey(bob,0),274);
    SUCCESS(NCryptSecretAgreement(alice,bob,&ab,0),275);
    SUCCESS(NCryptSecretAgreement(bob,alice,&ba,0),276);
    SUCCESS(NCryptDeriveKey(ab,L"SP800_56A_CONCAT",&concat,first,SIZE(first),&size,0),277);
    CHECK(size==SIZE(first),278);
    SUCCESS(NCryptDeriveKey(ba,L"SP800_56A_CONCAT",&concat,second,SIZE(second),&size,0),279);
    CHECK(size==SIZE(second) && equal(first,second,size),280);
    SUCCESS(NCryptFreeObject(ab),281);
    SUCCESS(NCryptFreeObject(ba),282);
    SUCCESS(NCryptFreeObject(alice),283);
    SUCCESS(NCryptFreeObject(bob),284);
    SUCCESS(NCryptFreeObject(provider),285);
}

static void ncrypt_second(void) {
    handle provider=0, key=0, locked=0;
    u32 status, count=0, found=0, size=0, policy=0;
    void *enumeration=NULL;
    key_name *item=NULL;
    SUCCESS(NCryptOpenStorageProvider(&provider,provider_name,0),150);
    CHECK(!NCryptIsKeyHandle(FixtureOldHandle()),151);
    CHECK(NCryptVerifySignature(FixtureOldHandle(),NULL,digest,SIZE(digest),signature,64,0)==NTE_INVALID_HANDLE,152);
    while ((status=NCryptEnumKeys(provider,NULL,&item,&enumeration,0))==0) {
        CHECK(item && item->name && item->algorithm,153);
        if (wide_equal(item->name,ecdsa_name) && wide_equal(item->algorithm,L"ECDSA_P256")) found|=1;
        if (wide_equal(item->name,rsa_name) && wide_equal(item->algorithm,L"RSA")) found|=2;
        SUCCESS(NCryptFreeBuffer(item),154);
        CHECK(++count<=8,155);
    }
    CHECK(status==0x8009002au && found==3,156);
    SUCCESS(NCryptFreeBuffer(enumeration),157);
    SUCCESS(NCryptOpenKey(provider,&key,ecdsa_name,0,0),158);
    CHECK(FixtureLoadSignature(signature,SIZE(signature))==64,159);
    SUCCESS(NCryptVerifySignature(key,NULL,digest,SIZE(digest),signature,64,0),160);
    SUCCESS(NCryptGetProperty(key,L"Export Policy",&policy,SIZE(policy),&size,0),161);
    CHECK(policy==3 && size==4,162);
    SUCCESS(NCryptDeleteKey(key,0),163);
    CHECK(NCryptOpenKey(provider,&key,ecdsa_name,0,0)==NTE_BAD_KEYSET,164);
    SUCCESS(NCryptOpenKey(provider,&locked,rsa_name,0,0),165);
    CHECK(NCryptExportKey(locked,0,L"PKCS8_PRIVATEKEY",NULL,NULL,0,&size,0)==NTE_PERM,166);
    SUCCESS(NCryptDeleteKey(locked,0),167);
    CHECK(NCryptOpenKey(provider,&locked,rsa_name,0,0)==NTE_BAD_KEYSET,168);
    SUCCESS(NCryptFreeObject(provider),169);
}

static void pfx_cms(void) {
    blob pfx={SIZE(fixture_p256_p12),fixture_p256_p12}, result={0,NULL};
    handle store, root, cert, root_cert=0, key=0, public_key=0, reimport, second_cert, second_key=0;
    u32 size=0, length=0, spec=0, free_key=0;
    CHECK(PFXIsPFXBlob(&pfx),180);
    CHECK(!PFXVerifyPassword(&pfx,L"wrong",0) && GetLastError()==86,181);
    CHECK(PFXVerifyPassword(&pfx,L"xenora",0),182);
    CHECK(!PFXImportCertStore(&pfx,L"wrong",0x8001) && GetLastError()==86,183);
    store=PFXImportCertStore(&pfx,L"xenora",0x8001);
    CHECK(store,184);
    cert=CertEnumCertificatesInStore(store,0);
    CHECK(cert,185);
    CHECK(CryptAcquireCertificatePrivateKey(cert,0x40000,NULL,&key,&spec,&free_key),186);
    CHECK(spec==0xffffffffu && free_key && NCryptIsKeyHandle(key),187);
    SUCCESS(NCryptSignHash(key,NULL,digest,SIZE(digest),signature,SIZE(signature),&size,0),188);
    CHECK(size==64,189);
    // Public-key conversion crosses the BCrypt and Crypt32 service boundaries.
    SUCCESS(NCryptExportKey(key,0,L"ECCPUBLICBLOB",NULL,key_blob,SIZE(key_blob),&length,0),190);
    handle provider=0, public_blob_key=0;
    SUCCESS(BCryptOpenAlgorithmProvider(&provider,L"ECDSA_P256",NULL,0),191);
    SUCCESS(BCryptImportKeyPair(provider,0,L"ECCPUBLICBLOB",&public_blob_key,key_blob,length,0),192);
    CHECK(CryptExportPublicKeyInfoFromBCryptKeyHandle(public_blob_key,1,NULL,0,NULL,NULL,&length),193);
    CHECK(length>64 && length<=SIZE(encoded),194);
    CHECK(CryptExportPublicKeyInfoFromBCryptKeyHandle(public_blob_key,1,NULL,0,NULL,encoded,&length),195);
    CHECK(CryptImportPublicKeyInfoEx2(1,encoded,0,NULL,&public_key),196);
    SUCCESS(BCryptVerifySignature(public_key,NULL,digest,SIZE(digest),signature,size,0),197);
    SUCCESS(BCryptDestroyKey(public_key),198);
    SUCCESS(BCryptDestroyKey(public_blob_key),199);
    SUCCESS(BCryptCloseAlgorithmProvider(provider,0),200);
    root=CertOpenStore(10,1,0,0x10000,L"ROOT");
    CHECK(root && CertAddEncodedCertificateToStore(root,1,fixture_p256_der,SIZE(fixture_p256_der),4,&root_cert),201);
    const byte *parts[]={payload};
    const u32 lengths[]={SIZE(payload)};
    const sign_para sign={.size=SIZE(sign),.encoding=0x10001,.cert=cert,
        .hash="2.16.840.1.101.3.4.2.1",.cert_count=1,.certs=&cert};
    const verify_para verify={SIZE(verify),0x10001,0,NULL,NULL};
    CHECK(CryptSignMessage(&sign,0,1,parts,lengths,NULL,&length),202);
    CHECK(length>SIZE(payload) && length<=SIZE(encoded),203);
    length=SIZE(encoded);
    CHECK(CryptSignMessage(&sign,0,1,parts,lengths,encoded,&length),204);
    CHECK(CryptVerifyMessageSignature(&verify,0,encoded,length,NULL,&size,NULL),205);
    CHECK(size==SIZE(payload),206);
    size=SIZE(decoded);
    CHECK(CryptVerifyMessageSignature(&verify,0,encoded,length,decoded,&size,NULL),207);
    CHECK(size==SIZE(payload) && equal(decoded,payload,size),208);
    encoded[length-1]^=1;
    CHECK(!CryptVerifyMessageSignature(&verify,0,encoded,length,decoded,&size,NULL),209);
    CHECK(PFXExportCertStoreEx(store,&result,L"xenora",NULL,4),210);
    CHECK(result.size>64 && result.size<=SIZE(exported_pfx),211);
    result.data=exported_pfx;
    result.size=SIZE(exported_pfx);
    CHECK(PFXExportCertStoreEx(store,&result,L"xenora",NULL,4),212);
    CHECK(PFXIsPFXBlob(&result) && PFXVerifyPassword(&result,L"xenora",0),213);
    reimport=PFXImportCertStore(&result,L"xenora",0x8001);
    CHECK(reimport,214);
    second_cert=CertEnumCertificatesInStore(reimport,0);
    CHECK(second_cert && CryptAcquireCertificatePrivateKey(second_cert,0x40000,NULL,&second_key,&spec,&free_key),215);
    SUCCESS(NCryptVerifySignature(second_key,NULL,digest,SIZE(digest),signature,64,0),216);
    SUCCESS(NCryptFreeObject(second_key),217);
    CHECK(CertFreeCertificateContext(second_cert) && CertCloseStore(reimport,0),218);
    SUCCESS(NCryptFreeObject(key),219);
    CHECK(CertFreeCertificateContext(cert) && CertCloseStore(store,0),220);
    CHECK(CertFreeCertificateContext(root_cert) && CertCloseStore(root,0),221);
    // Named PFX imports resolve through the current profile record.
    store=PFXImportCertStore(&pfx,L"xenora",1);
    CHECK(store,290);
    cert=CertEnumCertificatesInStore(store,0);
    CHECK(cert && CryptFindCertificateKeyProvInfo(cert,0,NULL),291);
    CHECK(CryptAcquireCertificatePrivateKey(cert,0x40000,NULL,&key,&spec,&free_key),292);
    SUCCESS(NCryptVerifySignature(key,NULL,digest,SIZE(digest),signature,64,0),293);
    result.size=0;
    result.data=NULL;
    CHECK(PFXExportCertStore(store,&result,L"xenora",0) && result.size>64,294);
    SUCCESS(NCryptDeleteKey(key,0),295);
    CHECK(!CryptFindCertificateKeyProvInfo(cert,0,NULL),296);
    CHECK(!CryptAcquireCertificatePrivateKey(cert,0x40000,NULL,&key,&spec,&free_key),297);
    CHECK(CertFreeCertificateContext(cert) && CertCloseStore(store,0),298);
}

static void cms_enveloped(void) {
    const blob pfx={SIZE(fixture_rsa_p12),fixture_rsa_p12};
    handle store=PFXImportCertStore(&pfx,L"xenora",0x8000), cert=0, recipient=0;
    u32 length=0,size=0;
    CHECK(store,230);
    cert=CertEnumCertificatesInStore(store,0);
    CHECK(cert,231);
    const encrypt_para encrypt={.size=SIZE(encrypt),.encoding=0x10001,
        .algorithm="2.16.840.1.101.3.4.1.42"};
    const decrypt_para decrypt={SIZE(decrypt),0x10001,1,&store};
    CHECK(CryptEncryptMessage(&encrypt,1,&cert,payload,SIZE(payload),NULL,&length),232);
    CHECK(length>SIZE(payload) && length<=SIZE(encoded),233);
    CHECK(CryptEncryptMessage(&encrypt,1,&cert,payload,SIZE(payload),encoded,&length),234);
    CHECK(CryptDecryptMessage(&decrypt,encoded,length,NULL,&size,NULL),235);
    CHECK(size==SIZE(payload),236);
    CHECK(CryptDecryptMessage(&decrypt,encoded,length,decoded,&size,&recipient),237);
    CHECK(size==SIZE(payload) && equal(decoded,payload,size) && recipient,238);
    CHECK(CertFreeCertificateContext(recipient) && CertFreeCertificateContext(cert) && CertCloseStore(store,0),239);
}

void entry(void) {
    if (FixtureStage()==1) {
        bcrypt_rsa();
        bcrypt_ecdsa(L"ECDSA_P256",256,27);
        bcrypt_ecdsa(L"ECDSA_P384",384,41);
        bcrypt_agreement(L"ECDH_P384",384,55);
        bcrypt_agreement(L"X25519",256,80);
        ncrypt_first();
        ncrypt_agreement();
        pfx_cms();
        cms_enveloped();
    } else {
        CHECK(FixtureStage()==2,249);
        ncrypt_second();
    }
    ExitProcess(0);
}

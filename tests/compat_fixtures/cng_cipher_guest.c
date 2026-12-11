// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original freestanding guest witness for the local bcrypt.dll AES-CBC, ECB and
// CFB paths and BCryptDeriveKeyPBKDF2. The derived key is the first block of
// the second RFC 7914 section 11 vector. The ECB and CFB tables are NIST SP
// 800-38A appendix F examples. The padded CBC ciphertext under the derived key
// was computed with LibreSSL 3.3.6 `openssl enc`. Exits with a distinct nonzero
// status identifying the first failed check, zero on success.

typedef unsigned long long UINT64;
typedef unsigned long ULONG;
typedef unsigned short WCHAR;
typedef unsigned char UCHAR;
typedef long NTSTATUS;
typedef void *HANDLE;

#define IMPORT __declspec(dllimport)

IMPORT NTSTATUS __stdcall BCryptOpenAlgorithmProvider(
    HANDLE *algorithm, const WCHAR *id, const WCHAR *implementation, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptCloseAlgorithmProvider(HANDLE algorithm, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptSetProperty(
    HANDLE object, const WCHAR *property, UCHAR *input, ULONG input_length, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptGetProperty(
    HANDLE object, const WCHAR *property, UCHAR *output, ULONG output_length,
    ULONG *result, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptGenerateSymmetricKey(
    HANDLE algorithm, HANDLE *key, UCHAR *object, ULONG object_length,
    UCHAR *secret, ULONG secret_length, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptDestroyKey(HANDLE key);
IMPORT NTSTATUS __stdcall BCryptEncrypt(
    HANDLE key, UCHAR *input, ULONG input_length, void *padding, UCHAR *iv,
    ULONG iv_length, UCHAR *output, ULONG output_length, ULONG *result, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptDecrypt(
    HANDLE key, UCHAR *input, ULONG input_length, void *padding, UCHAR *iv,
    ULONG iv_length, UCHAR *output, ULONG output_length, ULONG *result, ULONG flags);
IMPORT NTSTATUS __stdcall BCryptDeriveKeyPBKDF2(
    HANDLE prf, UCHAR *password, ULONG password_length, UCHAR *salt, ULONG salt_length,
    UINT64 iterations, UCHAR *derived, ULONG derived_length, ULONG flags);
IMPORT void __stdcall ExitProcess(unsigned int code);

#define BCRYPT_BLOCK_PADDING 1u
#define BCRYPT_ALG_HANDLE_HMAC_FLAG 8u
#define STATUS_SUCCESS 0u
#define STATUS_INVALID_HANDLE 0xC0000008u
#define STATUS_INVALID_PARAMETER 0xC000000Du
#define STATUS_BUFFER_TOO_SMALL 0xC0000023u
#define STATUS_DATA_ERROR 0xC000003Eu
#define STATUS_INVALID_BUFFER_SIZE 0xC0000206u

#define CHECK(code, condition) \
    do {                       \
        if (!(condition))      \
            ExitProcess(code); \
    } while (0)
#define EXPECT(code, status, call) CHECK(code, (ULONG)(call) == (status))

static const UCHAR PASSWORD[8] = {'P', 'a', 's', 's', 'w', 'o', 'r', 'd'};
static const UCHAR SALT[4] = {'N', 'a', 'C', 'l'};
static const UCHAR DERIVED_KEY[32] = {
    0x4d, 0xdc, 0xd8, 0xf6, 0x0b, 0x98, 0xbe, 0x21, 0x83, 0x0c, 0xee, 0x5e, 0xf2, 0x27, 0x01, 0xf9,
    0x64, 0x1a, 0x44, 0x18, 0xd0, 0x4c, 0x04, 0x14, 0xae, 0xff, 0x08, 0x87, 0x6b, 0x34, 0xab, 0x56};

static const char MESSAGE[] = "Original save record: slot 3, coins 1250";
#define MESSAGE_BYTES 40
static const UCHAR SEALED[48] = {
    0xc1, 0x87, 0xe0, 0x9f, 0x06, 0x8f, 0x85, 0xf7, 0xcd, 0xb5, 0xc3, 0x4a, 0xc1, 0x70, 0x6c, 0xc7,
    0x21, 0x7d, 0xc6, 0xd1, 0x36, 0x31, 0x92, 0xfe, 0x46, 0xf8, 0xb8, 0xae, 0xae, 0x51, 0xf9, 0xbd,
    0x48, 0xb1, 0x52, 0xd9, 0x70, 0xbb, 0x0d, 0x54, 0xe5, 0x49, 0x2f, 0x38, 0x91, 0xce, 0xfe, 0x9b};

static const UCHAR NIST_KEY[16] = {
    0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c};
static const UCHAR NIST_PLAIN[64] = {
    0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a,
    0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac, 0x45, 0xaf, 0x8e, 0x51,
    0x30, 0xc8, 0x1c, 0x46, 0xa3, 0x5c, 0xe4, 0x11, 0xe5, 0xfb, 0xc1, 0x19, 0x1a, 0x0a, 0x52, 0xef,
    0xf6, 0x9f, 0x24, 0x45, 0xdf, 0x4f, 0x9b, 0x17, 0xad, 0x2b, 0x41, 0x7b, 0xe6, 0x6c, 0x37, 0x10};
static const UCHAR NIST_ECB[64] = {
    0x3a, 0xd7, 0x7b, 0xb4, 0x0d, 0x7a, 0x36, 0x60, 0xa8, 0x9e, 0xca, 0xf3, 0x24, 0x66, 0xef, 0x97,
    0xf5, 0xd3, 0xd5, 0x85, 0x03, 0xb9, 0x69, 0x9d, 0xe7, 0x85, 0x89, 0x5a, 0x96, 0xfd, 0xba, 0xaf,
    0x43, 0xb1, 0xcd, 0x7f, 0x59, 0x8e, 0xce, 0x23, 0x88, 0x1b, 0x00, 0xe3, 0xed, 0x03, 0x06, 0x88,
    0x7b, 0x0c, 0x78, 0x5e, 0x27, 0xe8, 0xad, 0x3f, 0x82, 0x23, 0x20, 0x71, 0x04, 0x72, 0x5d, 0xd4};
static const UCHAR NIST_CFB8[18] = {
    0x3b, 0x79, 0x42, 0x4c, 0x9c, 0x0d, 0xd4, 0x36, 0xba, 0xce, 0x9e, 0x0e, 0xd4, 0x58, 0x6a, 0x4f,
    0x32, 0xb9};
static const UCHAR NIST_CFB128[64] = {
    0x3b, 0x3f, 0xd9, 0x2e, 0xb7, 0x2d, 0xad, 0x20, 0x33, 0x34, 0x49, 0xf8, 0xe8, 0x3c, 0xfb, 0x4a,
    0xc8, 0xa6, 0x45, 0x37, 0xa0, 0xb3, 0xa9, 0x3f, 0xcd, 0xe3, 0xcd, 0xad, 0x9f, 0x1c, 0xe5, 0x8b,
    0x26, 0x75, 0x1f, 0x67, 0xa3, 0xcb, 0xb1, 0x40, 0xb1, 0x80, 0x8c, 0xf1, 0x87, 0xa4, 0xf4, 0xdf,
    0xc0, 0x4b, 0x05, 0x35, 0x7c, 0x5d, 0x1c, 0x0e, 0xea, 0xc4, 0xc6, 0x6f, 0x9f, 0xf7, 0xf2, 0xe6};

static UCHAR input[96];
static UCHAR sealed[96];
static UCHAR opened[96];
static UCHAR iv[16];
static UCHAR derived[32];

static void copy(UCHAR *to, const void *from, ULONG length) {
    const UCHAR *source = (const UCHAR *)from;
    for (ULONG index = 0; index < length; index++)
        to[index] = source[index];
}

static void fill(UCHAR *to, UCHAR value, ULONG length) {
    for (ULONG index = 0; index < length; index++)
        to[index] = value;
}

static int equal(const void *left, const void *right, ULONG length) {
    const UCHAR *a = (const UCHAR *)left, *b = (const UCHAR *)right;
    for (ULONG index = 0; index < length; index++)
        if (a[index] != b[index])
            return 0;
    return 1;
}

static int filled(const UCHAR *bytes, UCHAR value, ULONG length) {
    for (ULONG index = 0; index < length; index++)
        if (bytes[index] != value)
            return 0;
    return 1;
}

static void reset_iv(void) {
    for (ULONG index = 0; index < 16; index++)
        iv[index] = (UCHAR)index;
}

static HANDLE open_aes(unsigned int code, const WCHAR *mode, ULONG mode_bytes) {
    HANDLE provider = 0;
    EXPECT(code, STATUS_SUCCESS, BCryptOpenAlgorithmProvider(&provider, L"AES", 0, 0));
    EXPECT(code + 1, STATUS_SUCCESS,
           BCryptSetProperty(provider, L"ChainingMode", (UCHAR *)mode, mode_bytes, 0));
    return provider;
}

static HANDLE make_key(unsigned int code, const WCHAR *mode, ULONG mode_bytes,
                       const UCHAR *secret, ULONG secret_length) {
    HANDLE provider = open_aes(code, mode, mode_bytes);
    HANDLE key = 0;
    EXPECT(code + 2, STATUS_SUCCESS,
           BCryptGenerateSymmetricKey(provider, &key, 0, 0, (UCHAR *)secret, secret_length, 0));
    EXPECT(code + 3, STATUS_SUCCESS, BCryptCloseAlgorithmProvider(provider, 0));
    return key;
}

static void derive(void) {
    HANDLE prf = 0, plain = 0;
    EXPECT(10, STATUS_SUCCESS,
           BCryptOpenAlgorithmProvider(&prf, L"SHA256", 0, BCRYPT_ALG_HANDLE_HMAC_FLAG));
    EXPECT(11, STATUS_SUCCESS, BCryptOpenAlgorithmProvider(&plain, L"SHA256", 0, 0));
    EXPECT(12, STATUS_SUCCESS,
           BCryptDeriveKeyPBKDF2(prf, (UCHAR *)PASSWORD, 8, (UCHAR *)SALT, 4, 80000, derived, 32, 0));
    CHECK(13, equal(derived, DERIVED_KEY, 32));
    fill(opened, 0x5a, 32);
    EXPECT(14, STATUS_INVALID_HANDLE,
           BCryptDeriveKeyPBKDF2(plain, (UCHAR *)PASSWORD, 8, (UCHAR *)SALT, 4, 1, opened, 32, 0));
    EXPECT(15, STATUS_INVALID_PARAMETER,
           BCryptDeriveKeyPBKDF2(prf, (UCHAR *)PASSWORD, 8, (UCHAR *)SALT, 4, 0, opened, 32, 0));
    CHECK(16, filled(opened, 0x5a, 32));
    EXPECT(17, STATUS_SUCCESS, BCryptCloseAlgorithmProvider(prf, 0));
    EXPECT(18, STATUS_SUCCESS, BCryptCloseAlgorithmProvider(plain, 0));
}

static void cbc(void) {
    static const WCHAR MODE[] = L"ChainingModeCBC";
    HANDLE key = make_key(20, MODE, sizeof MODE, derived, 32);
    ULONG result = 0, value = 0;
    EXPECT(24, STATUS_SUCCESS,
           BCryptGetProperty(key, L"KeyLength", (UCHAR *)&value, 4, &result, 0));
    CHECK(25, result == 4 && value == 256);
    copy(input, MESSAGE, MESSAGE_BYTES);

    /* Size query: the exact padded length, with pbIV untouched. */
    reset_iv();
    EXPECT(26, STATUS_SUCCESS,
           BCryptEncrypt(key, input, MESSAGE_BYTES, 0, iv, 16, 0, 0, &result, BCRYPT_BLOCK_PADDING));
    CHECK(27, result == 48 && iv[0] == 0 && iv[15] == 15);

    /* Two chained calls, padded only on the last one. */
    EXPECT(28, STATUS_SUCCESS,
           BCryptEncrypt(key, input, 32, 0, iv, 16, sealed, 32, &result, 0));
    CHECK(29, result == 32 && equal(iv, SEALED + 16, 16));
    EXPECT(30, STATUS_SUCCESS,
           BCryptEncrypt(key, input + 32, 8, 0, iv, 16, sealed + 32, 16, &result,
                         BCRYPT_BLOCK_PADDING));
    CHECK(31, result == 16 && equal(sealed, SEALED, 48) && equal(iv, SEALED + 32, 16));

    reset_iv();
    EXPECT(32, STATUS_SUCCESS,
           BCryptDecrypt(key, sealed, 32, 0, iv, 16, opened, 32, &result, 0));
    CHECK(33, result == 32 && equal(iv, SEALED + 16, 16));
    EXPECT(34, STATUS_SUCCESS,
           BCryptDecrypt(key, sealed + 32, 16, 0, iv, 16, 0, 0, &result, BCRYPT_BLOCK_PADDING));
    CHECK(35, result == 8 && equal(iv, SEALED + 16, 16));
    EXPECT(36, STATUS_SUCCESS,
           BCryptDecrypt(key, sealed + 32, 16, 0, iv, 16, opened + 32, 8, &result,
                         BCRYPT_BLOCK_PADDING));
    CHECK(37, result == 8 && equal(opened, MESSAGE, MESSAGE_BYTES));

    /* Corrupted padding, a short buffer and malformed lengths write nothing. */
    copy(input, SEALED, 48);
    input[31] ^= 0x40;
    fill(opened, 0x5a, 48);
    reset_iv();
    result = 0x1234;
    EXPECT(38, STATUS_DATA_ERROR,
           BCryptDecrypt(key, input, 48, 0, iv, 16, opened, 48, &result, BCRYPT_BLOCK_PADDING));
    CHECK(39, filled(opened, 0x5a, 48) && result == 0x1234 && iv[15] == 15);
    EXPECT(40, STATUS_BUFFER_TOO_SMALL,
           BCryptDecrypt(key, sealed, 48, 0, iv, 16, opened, 39, &result, BCRYPT_BLOCK_PADDING));
    EXPECT(41, STATUS_BUFFER_TOO_SMALL,
           BCryptEncrypt(key, input, 40, 0, iv, 16, opened, 47, &result, BCRYPT_BLOCK_PADDING));
    EXPECT(42, STATUS_INVALID_BUFFER_SIZE,
           BCryptEncrypt(key, input, 40, 0, iv, 16, opened, 96, &result, 0));
    EXPECT(43, STATUS_INVALID_PARAMETER,
           BCryptEncrypt(key, input, 32, 0, iv, 12, opened, 96, &result, 0));
    CHECK(44, filled(opened, 0x5a, 48) && result == 0x1234 && iv[0] == 0 && iv[15] == 15);

    EXPECT(45, STATUS_SUCCESS, BCryptDestroyKey(key));
    EXPECT(46, STATUS_INVALID_HANDLE,
           BCryptEncrypt(key, input, 32, 0, iv, 16, opened, 96, &result, 0));
}

static void ecb(void) {
    static const WCHAR MODE[] = L"ChainingModeECB";
    HANDLE key = make_key(50, MODE, sizeof MODE, NIST_KEY, 16);
    ULONG result = 0;
    copy(input, NIST_PLAIN, 64);
    EXPECT(54, STATUS_SUCCESS,
           BCryptEncrypt(key, input, 64, 0, 0, 0, sealed, 64, &result, 0));
    CHECK(55, result == 64 && equal(sealed, NIST_ECB, 64));
    EXPECT(56, STATUS_SUCCESS,
           BCryptEncrypt(key, input, 64, 0, 0, 0, 0, 0, &result, BCRYPT_BLOCK_PADDING));
    CHECK(57, result == 80);
    EXPECT(58, STATUS_SUCCESS,
           BCryptEncrypt(key, input, 64, 0, 0, 0, sealed, 80, &result, BCRYPT_BLOCK_PADDING));
    CHECK(59, result == 80 && equal(sealed, NIST_ECB, 64));
    EXPECT(60, STATUS_SUCCESS,
           BCryptDecrypt(key, sealed, 80, 0, 0, 0, opened, 64, &result, BCRYPT_BLOCK_PADDING));
    CHECK(61, result == 64 && equal(opened, NIST_PLAIN, 64));
    reset_iv();
    EXPECT(62, STATUS_INVALID_PARAMETER,
           BCryptEncrypt(key, input, 64, 0, iv, 16, sealed, 64, &result, 0));
    EXPECT(63, STATUS_SUCCESS, BCryptDestroyKey(key));
}

static void cfb(void) {
    static const WCHAR MODE[] = L"ChainingModeCFB";
    HANDLE key = make_key(70, MODE, sizeof MODE, NIST_KEY, 16);
    ULONG result = 0, segment = 0;
    copy(input, NIST_PLAIN, 64);

    /* The default segment is one byte, so any length is accepted. */
    EXPECT(74, STATUS_SUCCESS,
           BCryptGetProperty(key, L"MessageBlockLength", (UCHAR *)&segment, 4, &result, 0));
    CHECK(75, segment == 1);
    reset_iv();
    EXPECT(76, STATUS_SUCCESS,
           BCryptEncrypt(key, input, 7, 0, iv, 16, sealed, 7, &result, 0));
    EXPECT(77, STATUS_SUCCESS,
           BCryptEncrypt(key, input + 7, 11, 0, iv, 16, sealed + 7, 11, &result, 0));
    CHECK(78, equal(sealed, NIST_CFB8, 18) && equal(iv, NIST_CFB8 + 2, 16));
    reset_iv();
    EXPECT(79, STATUS_SUCCESS,
           BCryptDecrypt(key, sealed, 18, 0, iv, 16, opened, 18, &result, 0));
    CHECK(80, equal(opened, NIST_PLAIN, 18));

    /* Full-block feedback, selected on the key. */
    segment = 16;
    EXPECT(81, STATUS_SUCCESS,
           BCryptSetProperty(key, L"MessageBlockLength", (UCHAR *)&segment, 4, 0));
    reset_iv();
    EXPECT(82, STATUS_SUCCESS,
           BCryptEncrypt(key, input, 16, 0, iv, 16, sealed, 16, &result, 0));
    EXPECT(83, STATUS_SUCCESS,
           BCryptEncrypt(key, input + 16, 48, 0, iv, 16, sealed + 16, 48, &result, 0));
    CHECK(84, equal(sealed, NIST_CFB128, 64) && equal(iv, NIST_CFB128 + 48, 16));
    reset_iv();
    EXPECT(85, STATUS_SUCCESS,
           BCryptDecrypt(key, sealed, 64, 0, iv, 16, opened, 64, &result, 0));
    CHECK(86, equal(opened, NIST_PLAIN, 64));
    EXPECT(87, STATUS_INVALID_BUFFER_SIZE,
           BCryptEncrypt(key, input, 18, 0, iv, 16, sealed, 64, &result, 0));
    EXPECT(88, STATUS_SUCCESS, BCryptDestroyKey(key));
}

void entry(void) {
    derive();
    cbc();
    ecb();
    cfb();
    ExitProcess(0);
}

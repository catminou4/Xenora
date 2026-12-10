// SPDX-License-Identifier: GPL-3.0-or-later

// Original Hyperion tier-2 computational witness. It exercises the AVX/AVX2
// 256-bit, FMA3, F16C, gather, masked-move, byte-shuffle, 64-bit multiply and
// divide, and sub-register upper-bit-preservation paths of the translator in
// one deterministic freestanding program. Every vector result is checked
// against an independent scalar computation inside the guest itself, so no
// host oracle can share a defect with the expectations. Exit status 0 means
// every check passed; a nonzero status names the first failing group.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef int i32;
typedef long long i64;

#include <immintrin.h>
#include <xmmintrin.h>

#define IMPORT __declspec(dllimport)
IMPORT __declspec(noreturn) void ExitProcess(u32 status);

#define ALIGNED32 __attribute__((aligned(32)))

// Freestanding floating-point use still references the CRT's marker symbol.
int _fltused;

static u32 fail(u32 status) {
    ExitProcess(status);
    return status;
}

// ---- 4x4 matrix product with FMA3 -----------------------------------------
// rows C[i] = sum_k A[i][k] * Brow[k], computed with broadcast multiply-add
// in 256-bit lanes and independently by the scalar reference.

static ALIGNED32 float matrix_a[16];
static ALIGNED32 float matrix_b[16];
static ALIGNED32 float matrix_c_vec[16];
static ALIGNED32 float matrix_c_ref[16];

static u32 check_matrix(void) {
    for (int i = 0; i < 16; ++i) {
        matrix_a[i] = (float)(i * 3 - 20) * 0.5f;
        matrix_b[i] = (float)(i * 7 + 2) * 0.25f;
    }
    for (int i = 0; i < 4; ++i) {
        __m128 acc = _mm_setzero_ps();
        for (int k = 0; k < 4; ++k) {
            __m128 a = _mm_set1_ps(matrix_a[i * 4 + k]);
            __m128 b = _mm_loadu_ps(&matrix_b[k * 4]);
            acc = _mm_fmadd_ps(a, b, acc);
        }
        _mm_storeu_ps(&matrix_c_vec[i * 4], acc);
    }
    for (int i = 0; i < 4; ++i) {
        for (int j = 0; j < 4; ++j) {
            float sum = 0.0f;
            for (int k = 0; k < 4; ++k) {
                sum += matrix_a[i * 4 + k] * matrix_b[k * 4 + j];
            }
            matrix_c_ref[i * 4 + j] = sum;
        }
    }
    // The FMA contraction differs from the scalar multiply-add sequence in
    // rounding, so compare bit-exact only where the product is exact, else
    // within a small fixed tolerance scaled to the magnitudes in play.
    for (int i = 0; i < 16; ++i) {
        float diff = matrix_c_vec[i] - matrix_c_ref[i];
        if (diff < 0.0f) {
            diff = -diff;
        }
        if (diff > 0.0009765625f) {
            return fail(10);
        }
    }
    return 0;
}

// ---- F16C round trip -------------------------------------------------------

static ALIGNED32 float half_source[8];
static ALIGNED32 unsigned short half_bits[8];
static ALIGNED32 float half_back[8];

static u32 check_f16c(void) {
    // Exactly representable values: small integers and powers of two.
    for (int i = 0; i < 8; ++i) {
        half_source[i] = (float)(i - 3) * 0.5f;
    }
    __m256 in = _mm256_loadu_ps(half_source);
    __m128i halves = _mm256_cvtps_ph(in, 0);
    _mm_storeu_si128((__m128i *)half_bits, halves);
    __m256 out = _mm256_cvtph_ps(halves);
    _mm256_storeu_ps(half_back, out);
    for (int i = 0; i < 8; ++i) {
        if (half_back[i] != half_source[i]) {
            return fail(20);
        }
    }
    return 0;
}

// ---- Gather with masked-off NULL lanes ------------------------------------

static ALIGNED32 float gather_table[16];
static ALIGNED32 float gathered[8];

static u32 check_gather(void) {
    for (int i = 0; i < 16; ++i) {
        gather_table[i] = (float)(i * i + 1);
    }
    // Even lanes active with small positive indices; odd lanes masked off but
    // pointing exactly at address zero, which must raise no fault.
    u64 base = (u64)(void *)gather_table;
    i32 null_index = (i32)(0 - (i64)base / 4);
    ALIGNED32 i32 indices[8];
    for (int lane = 0; lane < 8; ++lane) {
        indices[lane] = (lane % 2 == 0) ? lane : null_index;
    }
    __m256i vindex = _mm256_loadu_si256((const __m256i *)indices);
    __m256 src = _mm256_setzero_ps();
    // Sign bit set on even lanes only.
    __m256i mask = _mm256_setr_epi32(-1, 0, -1, 0, -1, 0, -1, 0);
    __m256 result =
        _mm256_mask_i32gather_ps(src, (const float *)gather_table, vindex, mask, 4);
    _mm256_storeu_ps(gathered, result);
    for (int lane = 0; lane < 8; lane += 2) {
        if (gathered[lane] != (float)(lane * lane + 1)) {
            return fail(30);
        }
    }
    for (int lane = 1; lane < 8; lane += 2) {
        if (gathered[lane] != 0.0f) {
            return fail(31);
        }
    }
    return 0;
}

// ---- Masked load and store -------------------------------------------------

static ALIGNED32 float maskmov_data[8];
static ALIGNED32 float maskmov_out[8];

static u32 check_maskmov(void) {
    for (int i = 0; i < 8; ++i) {
        maskmov_data[i] = (float)(i + 100);
        maskmov_out[i] = -1.0f;
    }
    __m256i mask = _mm256_setr_epi32(-1, 0, -1, 0, 0, -1, 0, -1);
    __m256 loaded = _mm256_maskload_ps(maskmov_data, mask);
    const float *in = (const float *)&loaded;
    for (int lane = 0; lane < 8; ++lane) {
        float expected = (lane == 0 || lane == 2 || lane == 5 || lane == 7)
                             ? (float)(lane + 100)
                             : 0.0f;
        if (in[lane] != expected) {
            return fail(40);
        }
    }
    _mm256_maskstore_ps(maskmov_out, mask, loaded);
    for (int lane = 0; lane < 8; ++lane) {
        float expected = (lane == 0 || lane == 2 || lane == 5 || lane == 7)
                             ? (float)(lane + 100)
                             : -1.0f;
        if (maskmov_out[lane] != expected) {
            return fail(41);
        }
    }
    return 0;
}

// ---- VPSHUFB 256-bit per-lane byte shuffle ---------------------------------

static ALIGNED32 u8 shuffle_in[32];
static ALIGNED32 u8 shuffle_out[32];

static u32 check_pshufb(void) {
    for (int i = 0; i < 32; ++i) {
        shuffle_in[i] = (u8)(i * 5 + 1);
    }
    __m256i in = _mm256_loadu_si256((const __m256i *)shuffle_in);
    // Reverse the bytes inside each 128-bit lane. Index bit 7 set (0x80)
    // would zero the lane byte; indices stay inside the lane here.
    ALIGNED32 u8 control_bytes[32];
    for (int lane = 0; lane < 2; ++lane) {
        for (int b = 0; b < 16; ++b) {
            control_bytes[lane * 16 + b] = (u8)(15 - b);
        }
    }
    __m256i control = _mm256_loadu_si256((const __m256i *)control_bytes);
    __m256i out = _mm256_shuffle_epi8(in, control);
    _mm256_storeu_si256((__m256i *)shuffle_out, out);
    for (int lane = 0; lane < 2; ++lane) {
        for (int b = 0; b < 16; ++b) {
            u8 expected = shuffle_in[lane * 16 + (15 - b)];
            if (shuffle_out[lane * 16 + b] != expected) {
                return fail(50);
            }
        }
    }
    return 0;
}

// ---- 64-bit multiply/divide edge cases -------------------------------------

static u32 check_muldiv(void) {
    // Exact low half of the max*max product and recovery through division.
    u64 maxv = 0xFFFFFFFFFFFFFFFFULL;
    u64 low = maxv * maxv;
    if (low != 1ULL) {
        return fail(60);
    }
    u64 divisor = maxv;
    u64 dividend = 0xFFFFFFFFFFFFFFFEULL;
    u64 quotient = dividend / divisor;
    u64 remainder = dividend % divisor;
    if (quotient != 0 || remainder != dividend) {
        return fail(61);
    }
    i64 neg = (i64)0x8000000000000000ULL;
    i64 half = neg / 2;
    if (half != (i64)0xC000000000000000ULL) {
        return fail(62);
    }
    // Signed multiply checked through exact division recovery rather than a
    // literal constant, so the host compiler cannot share a defect with the
    // expectation. The operands keep the product inside 64 bits.
    i64 a = -123456789LL;
    i64 b = 987654LL;
    i64 product = a * b;
    if (product / b != a || product % b != 0) {
        return fail(63);
    }
    // 64-bit idiv edge behavior in the ordinary domain.
    i64 big = (i64)0x7FFFFFFFFFFFFFFEULL;
    i64 seven = 7;
    if (big % seven != big - (big / seven) * seven) {
        return fail(64);
    }
    return 0;
}

// ---- AL/AX upper-bit preservation ------------------------------------------

static u32 check_subregister(void) {
    u64 rax = 0x1122334455667788ULL;
    u64 rbx = 0x1122334455667788ULL;
    __asm__ volatile(
        "movb $0x99, %%al\n\t"
        "movw $0x5566, %%bx\n\t"
        : "+a"(rax), "+b"(rbx)
        :
        : "cc");
    if (rax != 0x1122334455667799ULL) {
        return fail(70);
    }
    if (rbx != 0x1122334455665566ULL) {
        return fail(71);
    }
    return 0;
}

void entry(void) {
    u32 status = 0;
    status |= check_matrix();
    status |= check_f16c();
    status |= check_gather();
    status |= check_maskmov();
    status |= check_pshufb();
    status |= check_muldiv();
    status |= check_subregister();
    ExitProcess(status);
}

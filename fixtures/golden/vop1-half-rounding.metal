#include <metal_stdlib>
using namespace metal;
static inline uint xenora_f16_from_integer(uint sign, uint magnitude) {
    if (magnitude == 0u) { return sign; }
    uint top = 31u - clz(magnitude);
    uint fraction = top <= 10u ? ((magnitude << (10u - top)) & 0x3ffu) : 0u;
    return sign | ((top + 15u) << 10u) | fraction;
}
static inline uint xenora_f16_integral(uint h, uint mode) {
    uint bits = h & 0xffffu;
    uint sign = bits & 0x8000u;
    uint e = (bits >> 10u) & 0x1fu;
    uint f = bits & 0x3ffu;
    if (e == 31u) { return f != 0u ? 0x7e00u : bits; }
    if (e == 0u) {
        if (f == 0u) { return bits; }
        if (mode == 0u) { return sign; }
        if (mode == 1u) { return sign != 0u ? 0xbc00u : 0x0000u; }
        if (mode == 2u) { return sign != 0u ? 0x8000u : 0x3c00u; }
        return sign;
    }
    int eu = int(e) - 15;
    if (eu >= 11) { return bits; }
    uint drop = uint(10 - eu);
    uint mag = f | 0x400u;
    uint whole = mag >> drop;
    uint frac = mag & ((1u << drop) - 1u);
    if (frac == 0u) { return bits; }
    uint negative = sign != 0u;
    uint magnitude;
    if (mode == 0u) {
        magnitude = whole;
    } else if (mode == 1u) {
        magnitude = negative ? whole + 1u : whole;
    } else if (mode == 2u) {
        magnitude = negative ? whole : whole + 1u;
    } else {
        uint mid = 1u << (drop - 1u);
        magnitude = whole + ((frac > mid || (frac == mid && (whole & 1u) == 1u)) ? 1u : 0u);
    }
    uint result_sign = negative ? 0x8000u : 0u;
    return xenora_f16_from_integer(result_sign, magnitude);
}
kernel void xenora_compute(
    device const uint* input [[buffer(0)]],
    device uint* output [[buffer(1)]],
    uint index [[thread_position_in_grid]]) {
    uint t0 = input[index];
    uint t1 = xenora_f16_integral(t0, 0u);
    uint t2 = xenora_f16_integral(t0, 1u);
    uint t3 = xenora_f16_integral(t0, 2u);
    uint t4 = xenora_f16_integral(t0, 3u);
    uint t5 = 0x7fff8001u;
    uint t6 = (uint(as_type<uchar>(char(clamp(int(as_type<short>(ushort(t5 & 0xffffu))), -128, 127)))) | (uint(as_type<uchar>(char(clamp(int(as_type<short>(ushort(t5 >> 16u))), -128, 127)))) << 8u));
    uint t7 = 0x0080ff80u;
    uint t8 = (uint(as_type<uchar>(char(clamp(int(as_type<short>(ushort(t7 & 0xffffu))), -128, 127)))) | (uint(as_type<uchar>(char(clamp(int(as_type<short>(ushort(t7 >> 16u))), -128, 127)))) << 8u));
    uint t9 = t1 ^ t2;
    uint t10 = t3 ^ t9;
    uint t11 = t4 ^ t10;
    uint t12 = t6 ^ t11;
    uint t13 = t8 ^ t12;
    output[index] = t13;
}

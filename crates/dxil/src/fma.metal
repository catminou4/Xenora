// SPDX-License-Identifier: GPL-3.0-or-later
// Software binary64 FMA. A finite number is represented by a 53-bit
// significand times a power of two, with the same scale for subnormal and
// smallest normal values. All arithmetic before the final rounding is exact.
inline uint dx_fma_shifted_word(thread const uint* words, int count, int shift, int index) {
    int source = index - shift / 32;
    uint offset = uint(shift % 32);
    uint low = (source >= 0 && source < count) ? words[source] : 0u;
    if (offset == 0u) return low;
    uint high = (source > 0 && source <= count) ? words[source - 1] : 0u;
    return (low << offset) | (high >> (32u - offset));
}

inline uint dx_fma_bit(thread const uint* words, int bit) {
    return (words[bit / 32] >> uint(bit % 32)) & 1u;
}

inline ulong dx_fma64(ulong a, ulong b, ulong c) {
    const ulong sign_bit = 0x8000000000000000ul;
    const ulong infinity = 0x7ff0000000000000ul;
    const ulong fraction = 0x000ffffffffffffful;
    const ulong hidden = 0x0010000000000000ul;
    const ulong nan_bits = 0x7ff8000000000000ul;
    ulong ma = a & ~sign_bit, mb = b & ~sign_bit, mc = c & ~sign_bit;
    bool negative_product = ((a ^ b) & sign_bit) != 0ul;
    bool negative_c = (c & sign_bit) != 0ul;
    if (ma > infinity || mb > infinity || mc > infinity) return nan_bits;
    if (ma == infinity || mb == infinity) {
        if (ma == 0ul || mb == 0ul ||
            (mc == infinity && negative_product != negative_c)) return nan_bits;
        return infinity | (negative_product ? sign_bit : 0ul);
    }
    if (mc == infinity) return c;
    if (ma == 0ul || mb == 0ul) {
        if (mc != 0ul) return c;
        return negative_product && negative_c ? sign_bit : 0ul;
    }

    int ea = int(ma >> 52), eb = int(mb >> 52), ec = int(mc >> 52);
    ulong sa = (ma & fraction) | (ea != 0 ? hidden : 0ul);
    ulong sb = (mb & fraction) | (eb != 0 ? hidden : 0ul);
    ulong sc = (mc & fraction) | (ec != 0 ? hidden : 0ul);
    uint wa[2] = {uint(sa), uint(sa >> 32)};
    uint wb[2] = {uint(sb), uint(sb >> 32)};
    uint wc[2] = {uint(sc), uint(sc >> 32)};
    uint product[4] = {};
    // Schoolbook multiplication. Each partial sum fits in an unsigned
    // 64-bit word even if all three 32-bit inputs have maximum value.
    for (int i = 0; i < 2; ++i) {
        ulong carry = 0ul;
        for (int j = 0; j < 2; ++j) {
            ulong partial = ulong(wa[i]) * ulong(wb[j]) + ulong(product[i + j]) + carry;
            product[i + j] = uint(partial);
            carry = partial >> 32;
        }
        product[i + 2] = uint(carry);
    }

    // An exact signed accumulator in units of 2^-2148. Even the largest
    // finite product ends at bit 4195, leaving space for the sum and sign.
    // Convert each shifted magnitude to two's complement while adding it.
    int product_shift = max(ea - 1, 0) + max(eb - 1, 0);
    int c_shift = 1074 + max(ec - 1, 0);
    const int limb_count = 132;
    uint words[limb_count];
    ulong p_carry = negative_product ? 1ul : 0ul;
    ulong c_carry = negative_c ? 1ul : 0ul;
    ulong sum_carry = 0ul;
    for (int i = 0; i < limb_count; ++i) {
        uint p = dx_fma_shifted_word(product, 4, product_shift, i);
        uint q = dx_fma_shifted_word(wc, 2, c_shift, i);
        p_carry += ulong(negative_product ? ~p : p);
        c_carry += ulong(negative_c ? ~q : q);
        ulong sum = ulong(uint(p_carry)) + ulong(uint(c_carry)) + sum_carry;
        words[i] = uint(sum);
        p_carry >>= 32;
        c_carry >>= 32;
        sum_carry = sum >> 32;
    }

    ulong sign = 0ul;
    if ((words[limb_count - 1] & 0x80000000u) != 0u) {
        sign = sign_bit;
        ulong carry = 1ul;
        for (int i = 0; i < limb_count; ++i) {
            carry += ulong(~words[i]);
            words[i] = uint(carry);
            carry >>= 32;
        }
    }

    int top = limb_count - 1;
    while (top >= 0 && words[top] == 0u) --top;
    if (top < 0) return 0ul; // exact cancellation
    int highest = top * 32 + 31 - int(clz(words[top]));
    // The smallest subnormal is bit 1074 of the accumulator. Normal
    // results keep 53 significant bits; subnormals keep fewer.
    int discard = max(1074, highest - 52);
    ulong rounded = 0ul;
    for (int i = highest; i >= discard; --i) {
        rounded = (rounded << 1) | ulong(dx_fma_bit(words, i));
    }
    // Round to nearest, ties to even, only after the exact addition.
    int guard = discard - 1;
    if (dx_fma_bit(words, guard) != 0u) {
        bool sticky = false;
        for (int i = 0; i < guard / 32; ++i) sticky |= words[i] != 0u;
        sticky |= (words[guard / 32] & ((1u << uint(guard % 32)) - 1u)) != 0u;
        if (sticky || (rounded & 1ul) != 0ul) ++rounded;
    }

    // A rounded subnormal can become the smallest normal. Its bit pattern
    // already includes the correctly positioned exponent in that case.
    if (highest < 1126) return sign | rounded;
    if (rounded == (hidden << 1)) {
        rounded >>= 1;
        ++highest;
    }
    int exponent = highest - 1125;
    if (exponent >= 2047) return sign | infinity;
    return sign | (ulong(exponent) << 52) | (rounded & fraction);
}

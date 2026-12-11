// SPDX-License-Identifier: GPL-3.0-or-later
// Original VOP1 SRC0 source-class coverage (AMD RDNA 2 ISA guide Table 20,
// section 6.2 and 12.8). It reads EXEC_LO and EXEC_HI, an inline integer as a
// binary32 source and as a binary16 source, and inline floats as integer
// sources. The partial EXEC mask makes odd lanes compute and even lanes keep
// the zero written before the mask.
.text
v_mov_b32_e32 v1, 0                    // Define v1 for the inactive lanes.
s_mov_b32 exec_lo, 0xaaaaaaaa          // Odd lanes active (Table 20: 126).
v_not_b32_e32 v1, exec_lo              // Odd lanes: ~0xaaaaaaaa.
s_mov_b32 exec_lo, -1                  // Restore the full mask.
v_not_b32_e32 v2, exec_hi              // Wave32: exec[63:32] reads zero.
v_trunc_f32_e32 v3, 64                 // Inline integer 64 = 0x40, a subnormal.
v_cvt_f32_f16_e32 v4, 64               // Inline integer 64 read as binary16.
v_not_b32_e32 v5, 1.0                  // Inline float +1.0 as 0x3f800000.
v_ffbh_u32_e32 v6, 0.5                 // Inline float +0.5 as 0x3f000000.
v_xor_b32_e32 v7, v1, v2               // Fold every result.
v_xor_b32_e32 v7, v3, v7
v_xor_b32_e32 v7, v4, v7
v_xor_b32_e32 v7, v5, v7
v_xor_b32_e32 v7, v6, v7
buffer_store_dword v7, v0, s[4:7], 0 idxen
s_waitcnt_vscnt null, 0
s_endpgm

// SPDX-License-Identifier: GPL-3.0-or-later
// Encode the interpolated converted instance ID in a normalized channel.
.text
v_interp_p1_f32_e32 v2, v0, attr0.w
v_interp_p2_f32_e32 v2, v1, attr0.w
v_mov_b32_e32 v5, 0.125
v_mul_f32_e32 v2, v5, v2
v_mov_b32_e32 v3, 0
v_mov_b32_e32 v4, lit(0x3f800000)
exp mrt0, v2, v3, v3, v4 done vm
s_endpgm

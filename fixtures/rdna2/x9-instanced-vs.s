// SPDX-License-Identifier: GPL-3.0-or-later
// Row-major b0 2x2 transform, b1 global XY offset, per-instance XY offset,
// explicit LOD, and raw instance ID conversion.
.text
s_buffer_load_dwordx4 s[44:47], s[28:31], 0x00
s_buffer_load_dwordx4 s[48:51], s[32:35], 0x00
s_waitcnt lgkmcnt(0)
v_mov_b32_e32 v13, s44
v_mov_b32_e32 v14, s45
v_mov_b32_e32 v15, s46
v_mov_b32_e32 v16, s47
v_mov_b32_e32 v17, s48
v_mov_b32_e32 v18, s49
v_mul_f32_e32 v13, v0, v13
v_mul_f32_e32 v14, v1, v14
v_mul_f32_e32 v15, v0, v15
v_mul_f32_e32 v16, v1, v16
v_add_f32_e32 v13, v13, v14
v_add_f32_e32 v15, v15, v16
v_add_f32_e32 v13, v13, v8
v_add_f32_e32 v15, v15, v9
v_add_f32_e32 v13, v13, v17
v_add_f32_e32 v15, v15, v18
v_cvt_f32_u32_e32 v19, v12
exp pos0, v13, v15, v2, v3 done
exp param0, v4, v5, v10, v19
s_endpgm

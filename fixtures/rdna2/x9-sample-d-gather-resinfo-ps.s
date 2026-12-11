// SPDX-License-Identifier: GPL-3.0-or-later
// Sample D at explicit derivatives (0.25,0,0,0.25), gather t1 red,
// query mip 0 dimensions from t2, and export normalized query results.
.text
v_mov_b32_e32 v2, 0.25
v_mov_b32_e32 v3, 0
v_mov_b32_e32 v4, 0
v_mov_b32_e32 v5, 0.25
v_interp_p1_f32_e32 v6, v0, attr0.x
v_interp_p2_f32_e32 v6, v1, attr0.x
v_interp_p1_f32_e32 v7, v0, attr0.y
v_interp_p2_f32_e32 v7, v1, attr0.y
image_sample_d v[8:11], v[2:7], s[0:7], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D
image_gather4 v[12:15], v[6:7], s[12:19], s[20:23] dmask:0x1 dim:SQ_RSRC_IMG_2D
v_mov_b32_e32 v16, 0
image_get_resinfo v[17:20], v16, s[24:31] dmask:0xf dim:SQ_RSRC_IMG_2D unorm
s_waitcnt vmcnt(0)
v_cvt_f32_u32_e32 v17, v17
v_cvt_f32_u32_e32 v18, v18
v_cvt_f32_u32_e32 v19, v19
v_cvt_f32_u32_e32 v20, v20
v_mov_b32_e32 v21, 0.125
v_mul_f32_e32 v17, v21, v17
v_mul_f32_e32 v18, v21, v18
v_mul_f32_e32 v20, v21, v20
exp mrt0, v8, v9, v10, v11 vm
exp mrt1, v12, v13, v14, v15 vm
exp mrt2, v17, v18, v19, v20 done vm
s_endpgm

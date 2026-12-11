// SPDX-License-Identifier: GPL-3.0-or-later
// Discard when attr0.x < 0.25; sample four deliberately distinct resources.
.text
v_interp_p1_f32_e32 v2, v0, attr0.x
v_interp_p2_f32_e32 v2, v1, attr0.x
v_mov_b32_e32 v3, 0.25
v_cmpx_ge_f32_e32 v2, v3
v_mov_b32_e32 v4, 0.5
v_mov_b32_e32 v5, v2
v_interp_p1_f32_e32 v6, v0, attr0.y
v_interp_p2_f32_e32 v6, v1, attr0.y
image_sample_c_lz v10, v[4:6], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D
v_mov_b32_e32 v5, 0.5
v_mov_b32_e32 v6, 0.5
image_sample_lz v11, v[5:6], s[12:19], s[20:23] dmask:0x1 dim:SQ_RSRC_IMG_2D
v_mov_b32_e32 v7, 1.0
v_mov_b32_e32 v8, 0
v_mov_b32_e32 v9, 0
image_sample_lz v12, v[7:9], s[24:31], s[32:35] dmask:0x2 dim:SQ_RSRC_IMG_CUBE
v_mov_b32_e32 v7, 0.5
v_mov_b32_e32 v8, 0.5
v_mov_b32_e32 v9, 1.0
image_sample_lz v13, v[7:9], s[36:43], s[44:47] dmask:0x4 dim:SQ_RSRC_IMG_2D_ARRAY
s_waitcnt vmcnt(0)
v_mov_b32_e32 v14, 1.0
exp mrt0, v10, v11, v12, v14 vm
exp mrt1, v13, v12, v11, v14 done vm
s_endpgm

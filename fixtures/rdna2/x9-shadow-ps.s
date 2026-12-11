// SPDX-License-Identifier: GPL-3.0-or-later
// Depth comparison at LOD zero, then implicit and explicit comparison samples.
.text
v_interp_p1_f32_e32 v2, v0, attr0.x
v_interp_p2_f32_e32 v2, v1, attr0.x
v_interp_p1_f32_e32 v3, v0, attr0.y
v_interp_p2_f32_e32 v3, v1, attr0.y
v_interp_p1_f32_e32 v4, v0, attr0.z
v_interp_p2_f32_e32 v4, v1, attr0.z
v_mov_b32_e32 v5, 0
image_sample_c_lz v6, v[2:4], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D
image_sample_c v7, v[2:4], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D
image_sample_c_l v8, v[2:5], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D
s_waitcnt vmcnt(0)
v_mov_b32_e32 v9, 1.0
exp mrt0, v6, v7, v8, v9 done vm
s_endpgm

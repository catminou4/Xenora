// SPDX-License-Identifier: GPL-3.0-or-later
// Sample t0/s0 at the interpolated LOD and t1/s1 at level zero.
.text
v_interp_p1_f32_e32 v2, v0, attr0.x
v_interp_p2_f32_e32 v2, v1, attr0.x
v_interp_p1_f32_e32 v3, v0, attr0.y
v_interp_p2_f32_e32 v3, v1, attr0.y
v_interp_p1_f32_e32 v4, v0, attr0.z
v_interp_p2_f32_e32 v4, v1, attr0.z
image_sample_l v[5:8], v[2:4], s[0:7], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D
image_sample_lz v[9:12], v[2:3], s[12:19], s[20:23] dmask:0xf dim:SQ_RSRC_IMG_2D
s_waitcnt vmcnt(0)
v_mov_b32_e32 v13, lit(0x3f000000)
v_mov_b32_e32 v14, 0
exp mrt0, v5, v6, v7, v8 vm
exp mrt1, v9, v10, v11, v12 vm
exp mrtz, v13, v14, v14, v14 done vm
s_endpgm

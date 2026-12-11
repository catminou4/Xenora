// SPDX-License-Identifier: GPL-3.0-or-later
// Array sample/gather/query and cube sample/gather/query at explicit LOD zero.
.text
v_interp_p1_f32_e32 v2, v0, attr0.x
v_interp_p2_f32_e32 v2, v1, attr0.x
v_interp_p1_f32_e32 v3, v0, attr0.y
v_interp_p2_f32_e32 v3, v1, attr0.y
v_interp_p1_f32_e32 v4, v0, attr0.z
v_interp_p2_f32_e32 v4, v1, attr0.z
v_mov_b32_e32 v5, 0
image_sample_l v[6:9], v[2:5], s[0:7], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D_ARRAY
image_gather4 v[10:13], v[2:4], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D_ARRAY
image_get_resinfo v[14:17], v5, s[0:7] dmask:0xf dim:SQ_RSRC_IMG_2D_ARRAY unorm
image_sample_lz v[18:21], v[2:4], s[12:19], s[20:23] dmask:0xf dim:SQ_RSRC_IMG_CUBE
image_gather4 v[22:25], v[2:4], s[12:19], s[20:23] dmask:0x1 dim:SQ_RSRC_IMG_CUBE
image_get_resinfo v[26:29], v5, s[12:19] dmask:0xf dim:SQ_RSRC_IMG_CUBE unorm
s_waitcnt vmcnt(0)
exp mrt0, v6, v18, v10, v22 done vm
s_endpgm

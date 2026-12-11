// SPDX-License-Identifier: GPL-3.0-or-later
// Depth array t0 and depth cube t1 comparison at explicit level zero.
.text
v_mov_b32_e32 v2, 0.5
v_mov_b32_e32 v3, 0.5
v_mov_b32_e32 v4, 0.5
v_mov_b32_e32 v5, 1.0
v_mov_b32_e32 v6, 0
image_sample_c_l v7, v[2:6], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D_ARRAY
v_mov_b32_e32 v3, 1.0
v_mov_b32_e32 v4, 0
v_mov_b32_e32 v5, 0
image_sample_c_lz v8, v[2:5], s[12:19], s[20:23] dmask:0x1 dim:SQ_RSRC_IMG_CUBE
s_waitcnt vmcnt(0)
exp mrt0, v7, v8, v2, v3 done vm
s_endpgm

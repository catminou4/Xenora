// SPDX-License-Identifier: GPL-3.0-or-later
// Replace the input position Z with a sampled height at explicit LOD zero.
.text
v_mov_b32_e32 v6, 0
image_sample_l v2, v[4:6], s[0:7], s[8:11] dmask:0x1 dim:SQ_RSRC_IMG_2D
s_waitcnt vmcnt(0)
exp pos0, v0, v1, v2, v3 done
exp param0, v4, v5, v6, v7
s_endpgm

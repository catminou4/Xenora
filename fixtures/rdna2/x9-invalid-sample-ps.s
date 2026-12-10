// SPDX-License-Identifier: GPL-3.0-or-later
// Produce NaN bits from finite operands, then attempt a sample. The shader
// must compile, and the executed sample must fail in the reference and GPU.
.text
v_mov_b32_e32 v2, lit(0x7f000000)
v_mov_b32_e32 v4, lit(0x00c00000)
v_or_b32_e32 v2, v2, v4
v_interp_p1_f32_e32 v3, v0, attr0.y
v_interp_p2_f32_e32 v3, v1, attr0.y
image_sample_lz v[4:7], v[2:3], s[0:7], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D
s_waitcnt vmcnt(0)
exp mrt0, v4, v5, v6, v7 done vm
s_endpgm

// SPDX-License-Identifier: GPL-3.0-or-later
// Keep fragments whose interpolated attr0.x is at least one half.
// A null export terminates a fixed-function depth-only pixel stage.
.text
v_interp_p1_f32_e32 v2, v0, attr0.x
v_interp_p2_f32_e32 v2, v1, attr0.x
v_mov_b32_e32 v3, 0.5
v_cmpx_ge_f32_e32 v2, v3
exp null off, off, off, off done vm
s_endpgm

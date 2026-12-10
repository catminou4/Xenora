// SPDX-License-Identifier: GPL-3.0-or-later
// The ordered comparison mask can only shrink. Three constant comparisons
// keep all lanes; the final LT comparison uses an interpolated varying.
.text
v_interp_p1_f32_e32 v2, v0, attr0.x
v_interp_p2_f32_e32 v2, v1, attr0.x
v_mov_b32_e32 v3, 0.5
v_mov_b32_e32 v4, 1.0
v_cmpx_eq_f32_e32 v3, v3
v_cmpx_le_f32_e32 v3, v4
v_cmpx_gt_f32_e32 v4, v3
v_cmpx_lt_f32_e32 v2, v3
exp mrt0, v3, v4, v3, v4 done vm
s_endpgm

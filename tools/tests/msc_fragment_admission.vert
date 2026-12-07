#version 450
// SPDX-License-Identifier: MIT.
// One triangle with slanted edges, so MSAA edge pixels get partial coverage.
const vec2 positions[3] = vec2[](vec2(-0.9, -0.8), vec2(0.85, -0.95), vec2(-0.2, 0.9));
void main() { gl_Position = vec4(positions[gl_VertexIndex % 3], 0.0, 1.0); }

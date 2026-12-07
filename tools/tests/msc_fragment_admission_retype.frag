#version 450
// SPDX-License-Identifier: MIT.
// A float output bound to an R32_UINT attachment; the stored bits are compared.
layout(location = 0) out vec4 color;
void main() {
    color = vec4(gl_FragCoord.x * 0.25 + gl_FragCoord.y, -gl_FragCoord.y, 1.5, 0.0);
}

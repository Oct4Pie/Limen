#version 450
// SPDX-License-Identifier: MIT.
// Per-sample shading reading SampleId and the sample-shifted FragCoord.
layout(location = 0) out vec4 color;
void main() {
    vec2 f = fract(gl_FragCoord.xy);
    color = vec4(f.x, f.y, float(gl_SampleID) * 0.5 + 0.25, gl_FragCoord.x / 16.0);
}

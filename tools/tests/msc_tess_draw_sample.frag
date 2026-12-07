#version 450
layout(location = 0) in vec4 ecolor;
layout(location = 0) out vec4 o;
void main() {
   float s = 0.7 + 0.1 * float(gl_SampleID);
   o = vec4(ecolor.rgb * s + vec3(fract(gl_FragCoord.xy * 0.37), 0.0) * 0.1, 1.0);
}

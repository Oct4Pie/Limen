#version 450
layout(vertices = 3) out;
layout(location = 0) in vec4 vcolor[];
layout(location = 0) out vec4 ccolor[];
layout(push_constant) uniform Levels { float inner; float outer; } pc;
void main() {
   gl_out[gl_InvocationID].gl_Position = gl_in[gl_InvocationID].gl_Position;
   ccolor[gl_InvocationID] = vcolor[gl_InvocationID];
   barrier();
   if (gl_InvocationID == 0) {
      gl_TessLevelInner[0] = pc.inner;
      gl_TessLevelOuter[0] = pc.outer;
      gl_TessLevelOuter[1] = pc.outer + ccolor[1].g;
      gl_TessLevelOuter[2] = pc.outer + 2.0 * gl_out[2].gl_Position.w;
   }
}

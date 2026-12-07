#version 450
layout(vertices = 4) out;
layout(location = 0) in vec4 vcolor[];
layout(location = 0) out vec4 ccolor[];
layout(location = 1) patch out vec4 tint;
layout(push_constant) uniform Levels { float inner; float outer; } pc;
void main() {
   gl_out[gl_InvocationID].gl_Position = gl_in[gl_InvocationID].gl_Position;
   ccolor[gl_InvocationID] = vcolor[gl_InvocationID];
   if (gl_InvocationID == 0) {
      gl_TessLevelInner[0] = pc.inner;
      gl_TessLevelInner[1] = pc.inner + 1.0;
      gl_TessLevelOuter[0] = pc.outer;
      gl_TessLevelOuter[1] = pc.outer + 1.0;
      gl_TessLevelOuter[2] = pc.outer + 2.0;
      tint = vec4(0.1 * float(gl_PrimitiveID), 0.0, 0.2, 0.0);
   }
   barrier();
   if (gl_InvocationID == 0)
      gl_TessLevelOuter[3] = pc.outer + 2.0 + tint.z * 5.0;
}

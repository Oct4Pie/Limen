#version 450
layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 0) out vec3 POSITION;
layout(location = 1) out vec3 NORMAL;
void main() {
    POSITION = position;
    NORMAL = normal;
    gl_Position = vec4(position, 1.0);
}

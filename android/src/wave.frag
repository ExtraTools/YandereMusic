precision highp float;

uniform float vTime;
uniform float vAlpha;
uniform float vBlobsAlpha;
uniform vec2 vScreenSize;
uniform float vSceneOffsetY;
uniform vec3 vColor[6];

// Рассеянный свет вокруг двух лент. При неподвижной волне используем
// готовую текстуру из wave_gl, не пересчитывая фон при перемотке.
float light(vec2 point) {
    return exp2(-dot(point, point));
}

void main() {
    vec2 uv = gl_FragCoord.xy / vScreenSize;
    float aspect = vScreenSize.x / vScreenSize.y;
    vec2 p = vec2((uv.x - 0.5) * max(0.52, aspect), uv.y - 0.5 + vSceneOffsetY);
    float t = vTime * 0.56;
    float phase = sin(t);
    float x = p.x + 0.035 * phase;
    float y = p.y + 0.024 * cos(t * 0.83);
    float crest = 0.065 * sin(13.0 * x + t) + 0.04 * sin(7.0 * x - t);
    float echo = 0.08 * cos(10.0 * x + t * 1.24);
    float a = y - crest * 0.85 - 0.02;
    float b = y + echo;
    float focus = exp2(-x * x * 25.0);
    float side = smoothstep(-0.2, 0.21, x);
    vec3 warm = mix(vColor[2], vColor[5], side);
    vec3 rose = mix(vColor[3], vColor[1], side);
    vec3 violet = mix(vColor[4], vColor[0], side);
    vec3 col = 0.45 * rose * light(vec2(x * 4.7, y * 5.3));
    col += 1.12 * violet * light(vec2((x + 0.14) * 6.4, (b - 0.02) * 10.0));
    col += 1.65 * warm * light(vec2((x - 0.055) * 7.5, (a - 0.025) * 14.0));
    col += focus * (1.66 * rose * exp2(-abs(b) * 75.0)
         + (warm + vec3(0.34)) * 2.3 * exp2(-abs(a) * 140.0));
    // Затемняем поля под шапкой и именем исполнителя.
    col *= smoothstep(0.49, 0.75, uv.y) * (1.0 - smoothstep(0.82, 0.985, uv.y));
    col += mix(rose, violet, uv.x) * (0.018 + 0.09 * (1.0 - smoothstep(0.0, 0.43, uv.y)));
    gl_FragColor = vec4((1.0 - exp(-col)) * vBlobsAlpha * vAlpha, 1.0);
}

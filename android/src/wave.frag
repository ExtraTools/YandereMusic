precision highp float;

uniform float vTime;
uniform float vAlpha;
uniform float vBlobsAlpha;
uniform vec2 vScreenSize;
uniform float vSceneOffsetY;
uniform vec3 vColor[6];

vec3 spot(vec2 uv) {
    // Ниже начала smoothstep вклад пятна строго нулевой, остаётся только фон.
    if (uv.y <= 0.36) {
        return vec3(0.0);
    }
    float t = vTime;
    vec2 p = vec2((uv.x - 0.5) * vScreenSize.x / vScreenSize.y, uv.y - 0.5 + vSceneOffsetY);
    p *= vec2(3.72, 4.48);

    // Два изгиба общего поля вместо трёх независимых вращающихся пятен.
    vec2 drift = vec2(sin(t * 0.73), cos(t * 0.58));
    vec2 q = p - 0.12 * drift;
    q.y += 0.17 * sin(q.x * 4.8 + t * 1.18 + p.y * 1.1);
    q.x += 0.18 * sin(q.y * 4.3 - t * 1.37 + p.x);
    float fold = sin(5.2 * q.x - 3.5 * q.y + 0.9 * t);
    float crest = dot(p, p) + 0.26 * fold + 0.08 * sin(p.x * 9.0 + p.y * 6.0 - t);
    float d = dot(q, q);
    float light = exp2(-1.65 * d - 0.44 * dot(p, p));
    float inner = 1.0 - smoothstep(-0.13, 0.45, d + 0.19 * fold);
    float side = smoothstep(-0.74, 0.78, q.x - q.y * 0.52 + 0.38 * fold);

    // Оттенки задаёт настроение трека. У перемещающегося края мягкий блик.
    vec3 outer = mix(vColor[4], vColor[1], side);
    vec3 middle = mix(vColor[3], vColor[0], side);
    vec3 core = mix(vColor[2], vColor[5], side);
    vec3 tint = mix(outer, middle, smoothstep(0.41, 1.05, light));
    tint = mix(tint, core, inner);
    float rim = 1.0 - smoothstep(0.0, 0.146, abs(crest - 0.46));
    rim *= smoothstep(0.24, 0.85, light) * smoothstep(-0.2, 0.6, q.y - 0.35 * fold);
    vec3 color = tint * (light * 1.1 + 0.18 * inner) + rim * vec3(0.29, 0.24, 0.18);
    color *= smoothstep(0.0, 0.16, 1.0 - uv.y) * smoothstep(0.36, 0.725, uv.y);
    return color;
}

void main() {
    vec2 uv = gl_FragCoord.xy / vScreenSize;
    vec3 color = spot(uv);
    color += mix(vColor[1], vColor[3], uv.x) * (0.127 * (1.0 - smoothstep(0.0, 0.53, uv.y)));
    gl_FragColor = vec4(color * vBlobsAlpha * vAlpha, 1.0);
}

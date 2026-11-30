@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> parts: array<Particle>;
@group(1) @binding(0) var accum: texture_2d<f32>;
// floating HUD layer (text + icons, premultiplied) and its quarter-res glow
@group(1) @binding(1) var hud: texture_2d<f32>;
@group(1) @binding(2) var glow: texture_2d<f32>;
@group(1) @binding(3) var samp: sampler;

fn to_clip(p: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(p.x / P.res.x * 2.0 - 1.0, 1.0 - p.y / P.res.y * 2.0, 0.0, 1.0);
}

// ---- particle trails: one line segment per particle per frame, additive ----
struct LineOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_line(@builtin(vertex_index) vi: u32) -> LineOut {
    let i = vi / 2u;
    let p = parts[i].a;
    var o: LineOut;
    o.pos = to_clip(select(p.zw, p.xy, (vi & 1u) == 1u));
    o.color = P.palette[i % 3u].rgb * P.alpha;
    return o;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 0.0);
}

// ---- fullscreen triangle ----
@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Trail decay: blended as dst * (1 - fade).
@fragment
fn fs_fade() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, P.fade);
}

// ---- composite to the screen ----
const BG: vec3<f32> = vec3<f32>(0.012, 0.020, 0.027);

@fragment
fn fs_composite(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let acc = textureLoad(accum, vec2<i32>(frag.xy), 0).rgb;
    // soft-saturating tonemap; dense crossings burn towards white like additive canvas
    var c = vec3<f32>(1.0) - exp(-acc * P.gain);
    let lum = dot(acc, vec3<f32>(0.3, 0.5, 0.2)) * P.gain;
    c += vec3<f32>(smoothstep(1.4, 4.0, lum) * 0.45);
    c = BG + c * (1.0 - BG);

    // soft dark band behind the numbers so they read from across the room
    let q = (frag.xy - P.center) / (vec2<f32>(820.0, 190.0) * P.scale);
    let t = length(q);
    c = mix(c, BG, (1.0 - smoothstep(0.35, 1.0, t)) * 0.72);

    // gentle edge vignette
    let uv = frag.xy / P.res - 0.5;
    c *= 1.0 - dot(uv, uv) * 0.35;

    // HUD layer, only inside the band that holds the clock, icons and numbers (plus glow)
    let d = (frag.xy - P.center) / P.scale;
    if (abs(d.x) < 900.0 && d.y > -470.0 && d.y < 170.0) {
        // slow domain warp, a few sines in design px: the text drifts like it floats
        let q = d;
        let t = P.time;
        let warp = vec2<f32>(
            sin(q.y * 0.021 + t * 1.10) + 0.55 * sin(q.y * 0.043 + q.x * 0.009 - t * 1.70),
            sin(q.x * 0.016 + t * 0.90) + 0.55 * sin(q.x * 0.037 - q.y * 0.011 + t * 1.45)
                + 0.8 * sin(q.x * 0.0021 + t * 0.55)
        ) * (2.4 * P.scale);
        let h = textureSampleLevel(hud, samp, (frag.xy + warp) / P.res, 0.0);
        // the glow lags a bit behind the letters
        let g0 = textureSampleLevel(glow, samp, (frag.xy + warp * 1.7) / P.res, 0.0).rgb;
        // soft-saturating gain: a wide halo that never burns out
        let pulse = 0.88 + 0.12 * sin(t * 0.8);
        let g = (vec3<f32>(1.0) - exp(-g0 * 5.0 * pulse)) * 0.55;
        let tint = dot(g, vec3<f32>(0.3, 0.5, 0.2)) * P.palette[0].rgb * 1.4;
        c += mix(g, tint, 0.45);
        // text was blended onto a clear layer: colour is premultiplied, alpha is coverage²
        c = c * (1.0 - sqrt(h.a)) + h.rgb;
    }
    return vec4<f32>(c, 1.0);
}

// Antialiased glowing strokes. Each segment is a capsule: solid core plus a gaussian glow
// measured as the true distance to the segment, so joints and ends stay round.
struct Screen { res: vec2<f32>, _pad: vec2<f32> };
@group(0) @binding(0) var<uniform> S: Screen;

struct VIn {
    @location(0) pos: vec2<f32>,
    @location(1) local: vec2<f32>,
    @location(2) len: f32,
    @location(3) core: f32,
    @location(4) reach: f32,
    @location(5) glow: f32,
    @location(6) color: vec4<f32>,
};

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) len: f32,
    @location(2) core: f32,
    @location(3) reach: f32,
    @location(4) glow: f32,
    @location(5) color: vec4<f32>,
};

@vertex
fn vs_main(v: VIn) -> VOut {
    var o: VOut;
    o.clip = vec4<f32>(v.pos.x / S.res.x * 2.0 - 1.0, 1.0 - v.pos.y / S.res.y * 2.0, 0.0, 1.0);
    o.local = v.local;
    o.len = v.len;
    o.core = v.core;
    o.reach = v.reach;
    o.glow = v.glow;
    o.color = v.color;
    return o;
}

@fragment
fn fs_main(v: VOut) -> @location(0) vec4<f32> {
    let along = max(max(-v.local.x, v.local.x - v.len), 0.0);
    let d = length(vec2<f32>(along, v.local.y));
    let solid = 1.0 - smoothstep(v.core - 0.6, v.core + 0.6, d);
    let e = max(d - v.core, 0.0);
    let sigma = max(v.reach, 0.5);
    let g = select(0.0, v.glow * exp(-0.5 * (e * e) / (sigma * sigma)), v.reach > 0.0);
    let a = solid * v.color.a;
    // premultiplied: the glow adds light without hiding what is behind it
    return vec4<f32>(v.color.rgb * (a + g * v.color.a * (1.0 - solid)), a);
}

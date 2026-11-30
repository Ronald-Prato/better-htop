@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read_write> parts: array<Particle>;

// ---- 3D simplex noise (Ashima Arts / Stefan Gustavson, MIT) ----
fn mod289_3(x: vec3<f32>) -> vec3<f32> { return x - floor(x * (1.0 / 289.0)) * 289.0; }
fn mod289_4(x: vec4<f32>) -> vec4<f32> { return x - floor(x * (1.0 / 289.0)) * 289.0; }
fn permute4(x: vec4<f32>) -> vec4<f32> { return mod289_4(((x * 34.0) + 10.0) * x); }
fn taylor_inv_sqrt4(r: vec4<f32>) -> vec4<f32> { return 1.79284291400159 - 0.85373472095314 * r; }

fn snoise(v: vec3<f32>) -> f32 {
    let C = vec2<f32>(1.0 / 6.0, 1.0 / 3.0);
    let D = vec4<f32>(0.0, 0.5, 1.0, 2.0);
    var i = floor(v + dot(v, C.yyy));
    let x0 = v - i + dot(i, C.xxx);
    let g = step(x0.yzx, x0.xyz);
    let l = 1.0 - g;
    let i1 = min(g.xyz, l.zxy);
    let i2 = max(g.xyz, l.zxy);
    let x1 = x0 - i1 + C.xxx;
    let x2 = x0 - i2 + C.yyy;
    let x3 = x0 - D.yyy;
    i = mod289_3(i);
    let p = permute4(permute4(permute4(
        i.z + vec4<f32>(0.0, i1.z, i2.z, 1.0))
        + i.y + vec4<f32>(0.0, i1.y, i2.y, 1.0))
        + i.x + vec4<f32>(0.0, i1.x, i2.x, 1.0));
    let n_ = 0.142857142857;
    let ns = n_ * D.wyz - D.xzx;
    let j = p - 49.0 * floor(p * ns.z * ns.z);
    let x_ = floor(j * ns.z);
    let y_ = floor(j - 7.0 * x_);
    let x = x_ * ns.x + ns.yyyy;
    let y = y_ * ns.x + ns.yyyy;
    let h = 1.0 - abs(x) - abs(y);
    let b0 = vec4<f32>(x.xy, y.xy);
    let b1 = vec4<f32>(x.zw, y.zw);
    let s0 = floor(b0) * 2.0 + 1.0;
    let s1 = floor(b1) * 2.0 + 1.0;
    let sh = -step(h, vec4<f32>(0.0));
    let a0 = b0.xzyw + s0.xzyw * sh.xxyy;
    let a1 = b1.xzyw + s1.xzyw * sh.zzww;
    var p0 = vec3<f32>(a0.xy, h.x);
    var p1 = vec3<f32>(a0.zw, h.y);
    var p2 = vec3<f32>(a1.xy, h.z);
    var p3 = vec3<f32>(a1.zw, h.w);
    let norm = taylor_inv_sqrt4(vec4<f32>(dot(p0, p0), dot(p1, p1), dot(p2, p2), dot(p3, p3)));
    p0 *= norm.x; p1 *= norm.y; p2 *= norm.z; p3 *= norm.w;
    var m = max(0.5 - vec4<f32>(dot(x0, x0), dot(x1, x1), dot(x2, x2), dot(x3, x3)), vec4<f32>(0.0));
    m = m * m;
    return 105.0 * dot(m * m, vec4<f32>(dot(p0, x0), dot(p1, x1), dot(p2, x2), dot(p3, x3)));
}

// ---- random ----
fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}
fn rnd(s: ptr<function, u32>) -> f32 {
    *s = pcg(*s);
    return f32(*s) * (1.0 / 4294967296.0);
}

// ---- the field ----
fn vel(p: vec2<f32>) -> vec2<f32> {
    // the noise scale changes with load, so measure from the centre: the field zooms in place
    let q = (p - P.center) * P.noise_f;
    var a = snoise(vec3<f32>(q, P.time_z)) * TAU * P.curl;
    // chaos: a finer, faster octave bends the streams into eddies
    if (P.chaos.x > 0.0) {
        a += snoise(vec3<f32>(q * 3.3 + vec2<f32>(31.7, -12.9), P.time_z * 1.9 + 5.1)) * TAU * P.chaos.x;
    }
    var v = vec2<f32>(cos(a), sin(a));
    // I/O vortex: tasks stuck waiting become particles spiralling into a sink
    if (P.vortex.w > 0.0) {
        let e0 = p - P.vortex.xy;
        let e = length(e0) + 1e-4;
        if (e < P.vortex.z) {
            let ue = e0 / e;
            let k = 1.0 - e / P.vortex.z;
            let w = k * k * P.vortex.w * 9.0;
            v += (vec2<f32>(-ue.y, ue.x) - ue * 0.45) * w;
        }
    }
    let m = length(v);
    if (m < 1e-5) { return vec2<f32>(1.0, 0.0); }
    return v / m;
}

fn spawn(s: ptr<function, u32>) -> vec2<f32> {
    return vec2<f32>(rnd(s) * P.res.x, rnd(s) * P.res.y);
}

@compute @workgroup_size(256)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&parts)) { return; }
    if (i >= P.n_particles) {
        // resting: when it comes back it respawns somewhere new instead of jumping
        parts[i].b.x = 0.0;
        return;
    }
    var s = pcg(i * 1664525u + P.seed * 1013904223u);
    var pt = parts[i];
    var pos = pt.a.xy;
    var life = pt.b.x;

    if (life <= 0.0) {
        // first frame or recycled: start somewhere new, with no trail
        pos = spawn(&s);
        parts[i].a = vec4<f32>(pos, pos);
        parts[i].b = vec4<f32>((90.0 + rnd(&s) * 170.0) * P.chaos.y, 0.0, 0.0, 0.0);
        return;
    }

    let prev = pos;
    let h = P.step * 0.5;
    pos += vel(pos) * h;
    pos += vel(pos) * h;
    life -= P.dt60;

    var dead = pos.x < -2.0 || pos.y < -2.0 || pos.x > P.res.x + 2.0 || pos.y > P.res.y + 2.0;
    if (P.vortex.w > 0.0 && distance(pos, P.vortex.xy) < 6.0 * P.scale) { dead = true; }
    if (dead) { life = 0.0; pos = prev; }

    parts[i].a = vec4<f32>(pos, prev);
    parts[i].b = vec4<f32>(life, 0.0, 0.0, 0.0);
}

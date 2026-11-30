// Glow for the floating HUD layer (text and icons). Runs only when the layer changes:
// a horizontal blur that also shrinks the layer to a quarter, then a vertical blur.
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Full-res layer -> quarter-res target. Each tap sits on a texel corner, so the bilinear
// fetch averages 2x2 texels; taps 2 px apart in x and two rows of taps in y cover every
// texel of the 4x4 block (no aliasing of thin strokes).
@fragment
fn fs_blur_h(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(src));
    let p = floor(frag.xy) * 4.0 + 2.0;
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = -12; k <= 12; k++) {
        let w = exp(-0.5 * f32(k * k) / 25.0);
        let x = p.x + f32(k) * 2.0;
        acc += w * (textureSampleLevel(src, samp, vec2<f32>(x, p.y - 1.0) / full, 0.0)
                  + textureSampleLevel(src, samp, vec2<f32>(x, p.y + 1.0) / full, 0.0));
        wsum += 2.0 * w;
    }
    return acc / wsum;
}

@fragment
fn fs_blur_v(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let dim = vec2<f32>(textureDimensions(src));
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = -7; k <= 7; k++) {
        let w = exp(-0.5 * f32(k * k) / 6.25);
        acc += w * textureSampleLevel(src, samp, (frag.xy + vec2<f32>(0.0, f32(k))) / dim, 0.0);
        wsum += w;
    }
    return acc / wsum;
}

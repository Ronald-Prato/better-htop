// Shared between the simulation and draw shaders. Must match `FieldParams` in render.rs.
struct Params {
    res: vec2<f32>,
    scale: f32,
    time_z: f32,
    center: vec2<f32>,   // centre of the numbers
    step: f32,           // px each particle travels this frame
    curl: f32,
    vortex: vec4<f32>,   // x, y, radius, strength (0 = off)
    noise_f: f32,
    seed: u32,
    n_particles: u32,    // how many particles move this frame (the rest wait, dead)
    alpha: f32,
    dt60: f32,           // frame time in 1/60 s units
    fade: f32,
    gain: f32,
    time: f32,
    palette: array<vec4<f32>, 3>,
    chaos: vec4<f32>,    // x = turbulence (second octave), y = stroke length factor
};

struct Particle {
    a: vec4<f32>, // xy = position, zw = position last frame
    b: vec4<f32>, // x = life left (frames)
};

const TAU: f32 = 6.283185307;

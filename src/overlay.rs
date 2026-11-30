//! CPU-side geometry for the HUD: corner brackets, the separators between numbers and the
//! line icons above them, rendered as antialiased strokes by `overlay.wgsl`.

use crate::theme::{Rgb, INK};
use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vert {
    pub pos: [f32; 2],
    /// Position in the segment's frame: x along from its start, y across, px.
    pub local: [f32; 2],
    pub len: f32,
    pub core: f32,
    pub reach: f32,
    pub glow: f32,
    pub color: [f32; 4],
}

impl Vert {
    pub const ATTRS: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
        0 => Float32x2, 1 => Float32x2, 2 => Float32, 3 => Float32, 4 => Float32, 5 => Float32, 6 => Float32x4
    ];
}

#[derive(Clone, Copy)]
pub struct Stroke {
    /// Solid width in px.
    pub width: f32,
    /// Glow spread (gaussian sigma) past the solid part, px; 0 = no glow.
    pub reach: f32,
    pub glow: f32,
    pub color: [f32; 4],
}

impl Stroke {
    pub fn hair(alpha: f32, width: f32) -> Self {
        Stroke { width, reach: 0.0, glow: 0.0, color: rgba(INK, alpha) }
    }
}

pub fn rgba(c: Rgb, a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], a]
}

/// Maps the 1920×1080 design onto the actual surface, centred and uniformly scaled.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub s: f32,
    pub ox: f32,
    pub oy: f32,
}

impl Layout {
    pub fn new(w: f32, h: f32) -> Self {
        let s = (w / 1920.0).min(h / 1080.0);
        Layout { s, ox: (w - 1920.0 * s) * 0.5, oy: (h - 1080.0 * s) * 0.5 }
    }
    pub fn p(&self, x: f32, y: f32) -> [f32; 2] {
        [self.ox + x * self.s, self.oy + y * self.s]
    }
}

// Design constants (1920×1080 space).
pub const CENTER: [f32; 2] = [960.0, 540.0];
pub const VORTEX: [f32; 3] = [1500.0, 300.0, 340.0];

#[derive(Default)]
pub struct Geometry {
    pub verts: Vec<Vert>,
}

impl Geometry {
    pub fn clear(&mut self) {
        self.verts.clear();
    }

    /// One capsule-shaped stroke: round ends, glow measured from the segment itself.
    pub fn line(&mut self, a: [f32; 2], b: [f32; 2], st: &Stroke) {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dy * dy).sqrt();
        let (ux, uy) = if len > 1e-4 { (dx / len, dy / len) } else { (1.0, 0.0) };
        let core = st.width * 0.5;
        let hw = core + st.reach * 2.5 + 1.0;
        let (nx, ny) = (-uy, ux);
        let v = |along: f32, across: f32| Vert {
            pos: [a[0] + ux * along + nx * across, a[1] + uy * along + ny * across],
            local: [along, across],
            len,
            core,
            reach: st.reach,
            glow: st.glow,
            color: st.color,
        };
        let (p0, p1, p2, p3) = (v(-hw, hw), v(-hw, -hw), v(len + hw, hw), v(len + hw, -hw));
        self.verts.extend_from_slice(&[p0, p1, p2, p2, p1, p3]);
    }

    pub fn polyline(&mut self, pts: &[[f32; 2]], st: &Stroke) {
        for w in pts.windows(2) {
            self.line(w[0], w[1], st);
        }
    }
}

/// The HUD never changes unless the window is resized. Returns how many vertices belong to
/// the frame (brackets and separators, drawn straight to the screen); the icons after them go
/// into the floating HUD layer with the text.
pub fn build_static(g: &mut Geometry, l: &Layout) -> usize {
    let hair = Stroke::hair(0.16, l.s.max(1.0));
    // corner brackets
    let (i, k) = (48.0, 34.0);
    for (x, y, sx, sy) in [(i, i, 1.0, 1.0), (1920.0 - i, i, -1.0, 1.0), (i, 1080.0 - i, 1.0, -1.0), (1920.0 - i, 1080.0 - i, -1.0, -1.0)] {
        g.polyline(&[l.p(x, y + k * sy), l.p(x, y), l.p(x + k * sx, y)], &hair);
    }
    // separators between the three numbers
    for x in [700.0, 1220.0] {
        g.line(l.p(x, 490.0), l.p(x, 590.0), &hair);
    }
    let frame = g.verts.len();
    // what each number is: chip, thermometer, memory module
    let ink = Stroke::hair(0.55, (2.8 * l.s).max(1.0));
    let mut ic = Icons { g, l, st: &ink, y: ICON_Y, k: ICON_SCALE };
    ic.cpu(440.0);
    ic.thermometer(960.0);
    ic.ram(1480.0);
    frame
}

/// Vertical centre of the icons, above the numbers (design space).
const ICON_Y: f32 = 412.0;
/// Icon size relative to the ~44 px drawings below.
const ICON_SCALE: f32 = 1.6;

/// Line icons about 44 design px tall (times `k`), drawn relative to (cx, y).
struct Icons<'a> {
    g: &'a mut Geometry,
    l: &'a Layout,
    st: &'a Stroke,
    y: f32,
    k: f32,
}

impl Icons<'_> {
    fn at(&self, cx: f32, p: [f32; 2]) -> [f32; 2] {
        self.l.p(cx + p[0] * self.k, self.y + p[1] * self.k)
    }

    fn path(&mut self, cx: f32, pts: &[[f32; 2]]) {
        let pts: Vec<[f32; 2]> = pts.iter().map(|&p| self.at(cx, p)).collect();
        self.g.polyline(&pts, self.st);
    }

    fn rect(&mut self, cx: f32, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.path(cx, &[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]);
    }

    /// Arc around (ox, oy), angles in degrees (0 = right, 90 = down).
    fn arc(ox: f32, oy: f32, r: f32, a0: f32, a1: f32) -> impl Iterator<Item = [f32; 2]> {
        let n = 16;
        (0..=n).map(move |i| {
            let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
            [ox + r * a.cos(), oy + r * a.sin()]
        })
    }

    /// Processor: package with pins on every side and the die in the middle.
    fn cpu(&mut self, cx: f32) {
        let (h, pin) = (15.0, 6.0);
        self.rect(cx, -h, -h, h, h);
        self.rect(cx, -6.0, -6.0, 6.0, 6.0);
        for t in [-8.0, 0.0, 8.0] {
            self.path(cx, &[[t, -h - pin], [t, -h]]);
            self.path(cx, &[[t, h], [t, h + pin]]);
            self.path(cx, &[[-h - pin, t], [-h, t]]);
            self.path(cx, &[[h, t], [h + pin, t]]);
        }
    }

    /// Temperature: tube with a round top and a bulb, plus the column inside.
    fn thermometer(&mut self, cx: f32) {
        let (w, top, bulb_y, bulb_r) = (5.0_f32, -16.0, 12.0, 9.0);
        // where the tube walls meet the bulb
        let join = (bulb_r * bulb_r - w * w).sqrt();
        let a = (w / bulb_r).acos().to_degrees();
        let mut outline = vec![[-w, bulb_y - join], [-w, top]];
        outline.extend(Self::arc(0.0, top, w, 180.0, 360.0));
        outline.push([w, bulb_y - join]);
        outline.extend(Self::arc(0.0, bulb_y, bulb_r, -90.0 + (90.0 - a), 270.0 - (90.0 - a)));
        self.path(cx, &outline);
        // the column and the filled bulb
        let px = self.l.s * self.k;
        let fill = Stroke { width: (4.0 * px).max(2.0), ..*self.st };
        let (col, c) = (self.at(cx, [0.0, -8.0]), self.at(cx, [0.0, bulb_y]));
        self.g.line(col, c, &fill);
        let dot = Stroke { width: (9.0 * px).max(3.0), ..*self.st };
        self.g.line(c, c, &dot);
    }

    /// Memory: a module with three chips and the contact row along the bottom.
    fn ram(&mut self, cx: f32) {
        let (hw, top, bot) = (24.0, -12.0, 6.0);
        self.rect(cx, -hw, top, hw, bot);
        for x in [-14.0, 0.0, 14.0] {
            self.rect(cx, x - 5.0, -7.0, x + 5.0, 1.0);
        }
        for i in 0..9 {
            let x = -20.0 + i as f32 * 5.0;
            if i == 4 {
                continue; // the key notch
            }
            self.path(cx, &[[x, bot], [x, bot + 6.0]]);
        }
    }
}

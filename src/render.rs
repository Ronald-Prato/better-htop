//! GPU side: particle simulation (compute), trail accumulation (HDR texture),
//! composite to screen, glowing HUD strokes, and a floating text layer: text and icons are
//! drawn into their own texture (and blurred into a glow) only when they change; the composite
//! pass warps and glows it every frame for a few texture reads.

use crate::overlay::{self, Geometry, Layout, Vert};
use crate::theme::Rgb;
use bytemuck::{Pod, Zeroable};
use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache, TextArea,
    TextAtlas, TextBounds, TextRenderer, Viewport, Weight,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;
use winit::window::Window;

/// Must match `Params` in common.wgsl (144 bytes, std140-compatible).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct FieldParams {
    pub res: [f32; 2],
    pub scale: f32,
    pub time_z: f32,
    pub center: [f32; 2],
    pub step: f32,
    pub curl: f32,
    pub vortex: [f32; 4],
    pub noise_f: f32,
    pub seed: u32,
    pub n_particles: u32,
    pub alpha: f32,
    pub dt60: f32,
    pub fade: f32,
    pub gain: f32,
    pub time: f32,
    pub palette: [[f32; 4]; 3],
    /// x = turbulence (second noise octave), y = stroke length factor, zw unused.
    pub chaos: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<FieldParams>() == 144);

const ACCUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const GLOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const PARTICLE_BYTES: u64 = 32;
const VERT_BYTES: u64 = std::mem::size_of::<Vert>() as u64;
/// The three numbers, centred on the screen (design space).
const LABEL_SIZE: f32 = 150.0;
const LABEL_TOP: f32 = 540.0 - LABEL_SIZE * 0.5;
/// Local date and time, centred at the top (design space).
const CLOCK_SIZE: f32 = 60.0;
const CLOCK_TOP: f32 = 140.0;
/// Index of the clock in `Renderer::labels`, after the three numbers.
pub const CLOCK: usize = 3;
const OXANIUM: &[u8] = include_bytes!("../assets/fonts/Oxanium.ttf");

/// A number with a smaller unit after it, e.g. "67" + "°C" (or plain text when `unit` is empty).
pub struct Label {
    buf: Buffer,
    shown: String,
    pub value: String,
    pub unit: &'static str,
    /// Design-space position: centre x and top y.
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: Rgb,
    width: f32,
}

impl Label {
    fn new(fs: &mut FontSystem, unit: &'static str, x: f32, y: f32, size: f32) -> Self {
        Label {
            buf: Buffer::new(fs, Metrics::new(size, size)),
            shown: String::from("\u{0}"),
            value: String::new(),
            unit,
            x,
            y,
            size,
            color: [1.0; 3],
            width: 0.0,
        }
    }

    fn reshape(&mut self, fs: &mut FontSystem, s: f32) {
        if self.shown == self.value {
            return;
        }
        let big = Metrics::new(self.size * s, self.size * s);
        let base = Attrs::new().family(Family::Name("Oxanium")).weight(Weight(300));
        let unit_attrs = base
            .clone()
            .metrics(Metrics::new(self.size * 0.42 * s, self.size * 0.42 * s))
            .color(Color::rgba(238, 246, 248, 133));
        self.buf.set_metrics(big);
        self.buf.set_size(Some(4000.0), Some(self.size * 2.0 * s));
        let unit = if self.unit.is_empty() { String::new() } else { format!("\u{2009}{}", self.unit) };
        self.buf.set_rich_text(
            [(self.value.as_str(), base.clone().metrics(big)), (unit.as_str(), unit_attrs)],
            &base,
            Shaping::Advanced,
            None,
        );
        self.buf.shape_until_scroll(fs, false);
        self.width = self.buf.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        self.shown.clone_from(&self.value);
    }
}

/// Times each frame's GPU work with timestamp queries, reading one result back whenever the
/// previous readback has landed (never stalls), and turns it into the share of wall time
/// the viewer keeps the GPU busy.
struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    /// 0 = idle, 1 = readback in flight, 2 = readback mapped.
    state: Arc<AtomicU8>,
    period_ns: f64,
    sample_ns: f64,
    samples: u32,
    frames: u32,
    since: Instant,
    frac: f32,
}

impl GpuTimer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let buf = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 16, usage, mapped_at_creation: false })
        };
        GpuTimer {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("frame time"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolve: buf("ts resolve", wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            readback: buf("ts readback", wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
            state: Arc::new(AtomicU8::new(0)),
            period_ns: queue.get_timestamp_period() as f64,
            sample_ns: 0.0,
            samples: 0,
            frames: 0,
            since: Instant::now(),
            frac: 0.0,
        }
    }

    /// Collects a finished readback, if any, and updates the busy share once a second.
    fn collect(&mut self) {
        if self.state.load(Ordering::Acquire) == 2 {
            {
                let data = self.readback.get_mapped_range(..).expect("mapped");
                let t: &[u64] = bytemuck::cast_slice(&data);
                if t[1] > t[0] {
                    self.sample_ns += (t[1] - t[0]) as f64 * self.period_ns;
                    self.samples += 1;
                }
            }
            self.readback.unmap();
            self.state.store(0, Ordering::Release);
        }
        self.frames += 1;
        let wall = self.since.elapsed().as_secs_f64();
        if wall >= 1.0 && self.samples > 0 {
            let per_frame = self.sample_ns / self.samples as f64;
            self.frac = (per_frame * self.frames as f64 / (wall * 1e9)).clamp(0.0, 1.0) as f32;
            (self.sample_ns, self.samples, self.frames, self.since) = (0.0, 0, 0, Instant::now());
        }
    }

    fn wants_readback(&self) -> bool {
        self.state.load(Ordering::Acquire) == 0
    }

    fn encode_readback(&self, enc: &mut wgpu::CommandEncoder) {
        enc.resolve_query_set(&self.set, 0..2, &self.resolve, 0);
        enc.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, 16);
    }

    fn start_readback(&self) {
        self.state.store(1, Ordering::Release);
        let state = self.state.clone();
        self.readback.map_async(wgpu::MapMode::Read, .., move |r| {
            state.store(if r.is_ok() { 2 } else { 0 }, Ordering::Release);
        });
    }
}

/// A render pass that clears `view` to transparent.
fn clear_pass<'a>(enc: &'a mut wgpu::CommandEncoder, label: &str, view: &'a wgpu::TextureView) -> wgpu::RenderPass<'a> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Size-dependent render targets and the bind groups that read them.
struct Targets {
    accum: wgpu::TextureView,
    /// Text + icons at full resolution, premultiplied, cleared to transparent.
    hud: wgpu::TextureView,
    /// Quarter-resolution glow: horizontal pass into `glow_a`, vertical into `glow_b`.
    glow_a: wgpu::TextureView,
    glow_b: wgpu::TextureView,
    composite_bg1: wgpu::BindGroup,
    blur_h_bg: wgpu::BindGroup,
    blur_v_bg: wgpu::BindGroup,
}

struct Text {
    font_system: FontSystem,
    swash: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    renderer: TextRenderer,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    instance: wgpu::Instance,

    params_buf: wgpu::Buffer,
    /// Particles in the buffer; `FieldParams::n_particles` says how many of them move this frame.
    pub max_particles: u32,

    sim_pipeline: wgpu::ComputePipeline,
    sim_bg: wgpu::BindGroup,
    line_pipeline: wgpu::RenderPipeline,
    line_bg: wgpu::BindGroup,
    fade_pipeline: wgpu::RenderPipeline,
    fade_bg: wgpu::BindGroup,
    composite_pipeline: wgpu::RenderPipeline,
    composite_bg0: wgpu::BindGroup,
    blur_h_pipeline: wgpu::RenderPipeline,
    blur_v_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    targets: Targets,
    accum_clear: bool,
    /// The HUD layer and its glow must be redrawn this frame.
    hud_dirty: bool,

    overlay_pipeline: wgpu::RenderPipeline,
    screen_buf: wgpu::Buffer,
    overlay_bg: wgpu::BindGroup,
    overlay_vbuf: wgpu::Buffer,
    overlay_cap: u64,
    static_geo: Geometry,
    /// Vertices of `static_geo` drawn straight to the screen; the rest are icons in the HUD layer.
    frame_verts: u32,

    pub layout: Layout,
    text: Text,
    timer: Option<GpuTimer>,
    pub labels: Vec<Label>,
    text_dirty: bool,

    // Dropped last: the surface must go before the window.
    window: Arc<Window>,
}

impl Renderer {
    pub async fn new(window: Arc<Window>, display: winit::event_loop::OwnedDisplayHandle, n_particles: u32) -> Self {
        let size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display)));
        let surface = instance.create_surface(window.clone()).expect("create surface");
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
            .expect("no GPU adapter");
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("ambiente"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                ..Default::default()
            })
            .await
            .expect("request device");

        // Work in gamma space like the canvas mockup: pick a non-sRGB swapchain format.
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let common = include_str!("shaders/common.wgsl");
        let sim_src = format!("{common}\n{}", include_str!("shaders/sim.wgsl"));
        let draw_src = format!("{common}\n{}", include_str!("shaders/draw.wgsl"));
        let sim_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sim"),
            source: wgpu::ShaderSource::Wgsl(sim_src.into()),
        });
        let draw_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("draw"),
            source: wgpu::ShaderSource::Wgsl(draw_src.into()),
        });
        let glow_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glow"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/glow.wgsl").into()),
        });
        let overlay_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/overlay.wgsl").into()),
        });

        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: std::mem::size_of::<FieldParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Zeroed particles have life 0, so the first compute pass spawns them all.
        let particles_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("particles"),
            size: n_particles as u64 * PARTICLE_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let sim_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("sim"),
            layout: None,
            module: &sim_mod,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let sim_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sim"),
            layout: &sim_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: particles_buf.as_entire_binding() },
            ],
        });

        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let decay = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let fullscreen_pipeline = |label: &str, fs: &str, format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &draw_mod,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &draw_mod,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let fade_pipeline =
            fullscreen_pipeline("fade", "fs_fade", ACCUM_FORMAT, Some(wgpu::BlendState { color: decay, alpha: decay }));
        let composite_pipeline = fullscreen_pipeline("composite", "fs_composite", format, None);

        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lines"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &draw_mod,
                entry_point: Some("vs_line"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &draw_mod,
                entry_point: Some("fs_line"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: ACCUM_FORMAT,
                    blend: Some(wgpu::BlendState { color: additive, alpha: additive }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let line_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lines"),
            layout: &line_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: particles_buf.as_entire_binding() },
            ],
        });
        let params_only = |p: &wgpu::RenderPipeline| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &p.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: params_buf.as_entire_binding() }],
            })
        };
        let fade_bg = params_only(&fade_pipeline);
        let composite_bg0 = params_only(&composite_pipeline);
        let blur_pipeline = |fs: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &glow_mod,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &glow_mod,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: GLOW_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let blur_h_pipeline = blur_pipeline("fs_blur_h");
        let blur_v_pipeline = blur_pipeline("fs_blur_v");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let targets = Self::make_targets(
            &device,
            config.width,
            config.height,
            format,
            &sampler,
            [&composite_pipeline, &blur_h_pipeline, &blur_v_pipeline],
        );

        let screen_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screen"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Lighten (max): light strokes on a dark field, and overlapping glows at joints
        // don't pile up into bright beads.
        let premul = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Max,
        };
        let overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &overlay_mod,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERT_BYTES,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &Vert::ATTRS,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &overlay_mod,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState { color: premul, alpha: premul }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let overlay_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlay"),
            layout: &overlay_pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: screen_buf.as_entire_binding() }],
        });
        let overlay_cap = 4 * 1024;
        let overlay_vbuf = Self::make_vbuf(&device, overlay_cap);

        // Only our own fonts: no system font scan at startup.
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(OXANIUM.to_vec());
        let mut font_system = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::with_color_mode(&device, &queue, &cache, format, ColorMode::Web);
        let renderer = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let labels = vec![
            Label::new(&mut font_system, "%", 440.0, LABEL_TOP, LABEL_SIZE),
            Label::new(&mut font_system, "°C", 960.0, LABEL_TOP, LABEL_SIZE),
            Label::new(&mut font_system, "GiB", 1480.0, LABEL_TOP, LABEL_SIZE),
            Label::new(&mut font_system, "", 960.0, CLOCK_TOP, CLOCK_SIZE),
        ];

        let timer = device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| GpuTimer::new(&device, &queue));
        let mut r = Renderer {
            device,
            queue,
            surface,
            config,
            instance,
            params_buf,
            max_particles: n_particles,
            sim_pipeline,
            sim_bg,
            line_pipeline,
            line_bg,
            fade_pipeline,
            fade_bg,
            composite_pipeline,
            composite_bg0,
            blur_h_pipeline,
            blur_v_pipeline,
            sampler,
            targets,
            accum_clear: true,
            hud_dirty: true,
            overlay_pipeline,
            screen_buf,
            overlay_bg,
            overlay_vbuf,
            overlay_cap,
            static_geo: Geometry::default(),
            frame_verts: 0,
            layout: Layout::new(1920.0, 1080.0),
            text: Text { font_system, swash: SwashCache::new(), viewport, atlas, renderer },
            timer: None,
            labels,
            text_dirty: true,
            window,
        };
        r.timer = timer;
        r.on_resize();
        r
    }

    /// Share of wall time (0–1) this viewer keeps the GPU busy, if timestamps are supported.
    pub fn own_gpu_frac(&self) -> Option<f32> {
        self.timer.as_ref().map(|t| t.frac)
    }

    fn make_target(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    }

    /// `pipes`: composite, horizontal blur, vertical blur.
    fn make_targets(
        device: &wgpu::Device,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
        sampler: &wgpu::Sampler,
        pipes: [&wgpu::RenderPipeline; 3],
    ) -> Targets {
        let accum = Self::make_target(device, "accum", w, h, ACCUM_FORMAT);
        let hud = Self::make_target(device, "hud", w, h, format);
        let glow_a = Self::make_target(device, "glow a", w / 4, h / 4, GLOW_FORMAT);
        let glow_b = Self::make_target(device, "glow b", w / 4, h / 4, GLOW_FORMAT);
        let composite_bg1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite inputs"),
            layout: &pipes[0].get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&accum) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&hud) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&glow_b) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        });
        let blur_bg = |p: &wgpu::RenderPipeline, src: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("blur"),
                layout: &p.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        };
        let blur_h_bg = blur_bg(pipes[1], &hud);
        let blur_v_bg = blur_bg(pipes[2], &glow_a);
        Targets { accum, hud, glow_a, glow_b, composite_bg1, blur_h_bg, blur_v_bg }
    }

    fn make_vbuf(device: &wgpu::Device, verts: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay verts"),
            size: verts * VERT_BYTES,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w, h) == self.size() {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.device, &self.config);
        self.targets = Self::make_targets(
            &self.device,
            w,
            h,
            self.config.format,
            &self.sampler,
            [&self.composite_pipeline, &self.blur_h_pipeline, &self.blur_v_pipeline],
        );
        self.accum_clear = true;
        self.on_resize();
    }

    fn on_resize(&mut self) {
        let (w, h) = (self.config.width as f32, self.config.height as f32);
        self.layout = Layout::new(w, h);
        self.queue.write_buffer(&self.screen_buf, 0, bytemuck::cast_slice(&[w, h, 0.0, 0.0]));
        self.static_geo.clear();
        self.frame_verts = overlay::build_static(&mut self.static_geo, &self.layout) as u32;
        self.ensure_vbuf(self.static_geo.verts.len() as u64);
        self.queue.write_buffer(&self.overlay_vbuf, 0, bytemuck::cast_slice(&self.static_geo.verts));
        for l in &mut self.labels {
            l.shown.clear();
            l.shown.push('\u{0}');
        }
        self.text_dirty = true;
    }

    fn ensure_vbuf(&mut self, verts: u64) {
        if verts <= self.overlay_cap {
            return;
        }
        self.overlay_cap = verts.next_power_of_two();
        self.overlay_vbuf = Self::make_vbuf(&self.device, self.overlay_cap);
        self.queue.write_buffer(&self.overlay_vbuf, 0, bytemuck::cast_slice(&self.static_geo.verts));
    }

    pub fn mark_text_dirty(&mut self) {
        self.text_dirty = true;
    }

    fn prepare_text(&mut self) {
        let s = self.layout.s;
        let Text { font_system, swash, viewport, atlas, renderer } = &mut self.text;
        for l in &mut self.labels {
            l.reshape(font_system, s);
        }
        viewport.update(&self.queue, Resolution { width: self.config.width, height: self.config.height });
        let (w, h) = (self.config.width as i32, self.config.height as i32);
        let lay = self.layout;
        let areas = self.labels.iter().map(|l| {
            let [x, y] = lay.p(l.x, l.y);
            let left = x - l.width * 0.5;
            let c = l.color;
            TextArea {
                buffer: &l.buf,
                left,
                top: y,
                scale: 1.0,
                bounds: TextBounds { left: 0, top: 0, right: w, bottom: h },
                default_color: Color::rgba(
                    (c[0] * 255.0) as u8,
                    (c[1] * 255.0) as u8,
                    (c[2] * 255.0) as u8,
                    255,
                ),
                custom_glyphs: &[],
            }
        });
        if let Err(e) = renderer.prepare(&self.device, &self.queue, font_system, atlas, viewport, areas, swash) {
            eprintln!("text: {e}");
        }
        atlas.trim();
    }

    /// Redraws the floating layer (icons + text) and its glow. Only when something in it changed.
    fn encode_hud(&self, enc: &mut wgpu::CommandEncoder) {
        {
            let mut rp = clear_pass(enc, "hud", &self.targets.hud);
            let n = self.static_geo.verts.len() as u32;
            if n > self.frame_verts {
                rp.set_pipeline(&self.overlay_pipeline);
                rp.set_bind_group(0, &self.overlay_bg, &[]);
                rp.set_vertex_buffer(0, self.overlay_vbuf.slice(..));
                rp.draw(self.frame_verts..n, 0..1);
            }
            if let Err(e) = self.text.renderer.render(&self.text.atlas, &self.text.viewport, &mut rp) {
                eprintln!("text render: {e}");
            }
        }
        for (label, pipe, bg, view) in [
            ("glow h", &self.blur_h_pipeline, &self.targets.blur_h_bg, &self.targets.glow_a),
            ("glow v", &self.blur_v_pipeline, &self.targets.blur_v_bg, &self.targets.glow_b),
        ] {
            let mut rp = clear_pass(enc, label, view);
            rp.set_pipeline(pipe);
            rp.set_bind_group(0, bg, &[]);
            rp.draw(0..3, 0..1);
        }
    }

    pub fn render(&mut self, params: &FieldParams) {
        if let Some(t) = self.timer.as_mut() {
            let _ = self.device.poll(wgpu::PollType::Poll);
            t.collect();
        }
        self.queue.write_buffer(&self.params_buf, 0, bytemuck::bytes_of(params));
        if self.text_dirty {
            self.prepare_text();
            self.text_dirty = false;
            self.hud_dirty = true;
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = self.instance.create_surface(self.window.clone()).expect("recreate surface");
                self.surface.configure(&self.device, &self.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => panic!("surface validation error"),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });

        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sim"),
                timestamp_writes: self.timer.as_ref().map(|t| wgpu::ComputePassTimestampWrites {
                    query_set: &t.set,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: None,
                }),
            });
            cp.set_pipeline(&self.sim_pipeline);
            cp.set_bind_group(0, &self.sim_bg, &[]);
            cp.dispatch_workgroups(self.max_particles.div_ceil(256), 1, 1);
        }
        {
            let load = if self.accum_clear { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load };
            self.accum_clear = false;
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("trails"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.accum,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.fade_pipeline);
            rp.set_bind_group(0, &self.fade_bg, &[]);
            rp.draw(0..3, 0..1);
            rp.set_pipeline(&self.line_pipeline);
            rp.set_bind_group(0, &self.line_bg, &[]);
            rp.draw(0..params.n_particles.min(self.max_particles) * 2, 0..1);
        }
        if self.hud_dirty {
            self.hud_dirty = false;
            self.encode_hud(&mut enc);
        }
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("screen"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: self.timer.as_ref().map(|t| wgpu::RenderPassTimestampWrites {
                    query_set: &t.set,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: Some(1),
                }),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.composite_pipeline);
            rp.set_bind_group(0, &self.composite_bg0, &[]);
            rp.set_bind_group(1, &self.targets.composite_bg1, &[]);
            rp.draw(0..3, 0..1);

            if self.frame_verts > 0 {
                rp.set_pipeline(&self.overlay_pipeline);
                rp.set_bind_group(0, &self.overlay_bg, &[]);
                rp.set_vertex_buffer(0, self.overlay_vbuf.slice(..));
                rp.draw(0..self.frame_verts, 0..1);
            }
        }
        let readback = self.timer.as_ref().filter(|t| t.wants_readback());
        if let Some(t) = readback {
            t.encode_readback(&mut enc);
        }
        self.queue.submit(Some(enc.finish()));
        if let Some(t) = readback {
            t.start_readback();
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
    }
}

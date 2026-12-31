//! Lucent-Obsidian-inspired pure-Rust GPU renderer (`wgpu` 24 + WGSL + `glyphon` 0.8).
//!
//! Pipeline per frame:
//!   1. Ambient mesh gradient canvas -> `bg_tex` (half-res)
//!   2. Separable 13-tap Gaussian blur (H+V x2) -> `blur_tex` (real GPU backdrop-filter blur!)
//!   3. Instanced SDF rounded Liquid Glass rects, drop shadows, specular rims & thin-stroke vector icons
//!   4. Rounded brand icon quad (`app_icon.png`)
//!   5. `glyphon` / `cosmic-text` multi-weight ClearType-grade text (Microsoft YaHei Regular + Bold)

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glyphon::{
    Attrs, Buffer, Cache, Color as GColor, Family, FontSystem, Metrics, Resolution, Shaping,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight,
};
use wgpu::util::DeviceExt;
use winit::window::Window;

const APP_ICON_PNG: &[u8] = include_bytes!("../../src/disk_cleaner/ui/app_icon.png");

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Globals {
    pub viewport: [f32; 2],
    pub tex_inv: [f32; 2],
    pub dark_mode: f32,
    pub time: f32,
    pub blur_dir_x: f32,
    pub blur_dir_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GlassInstance {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub glass: [f32; 4],  // glass_mix, border_w, shadow_blur, shadow_alpha
    pub meta: [f32; 4],   // kind, shadow_off_y, stroke_w, sat_boost
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct IconUniform {
    rect: [f32; 4],
    radius: f32,
    _pad: [f32; 3],
}

pub struct TextItem {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub max_w: f32,
    pub size: f32,
    pub line_h: f32,
    pub bold: bool,
    pub color: [u8; 4],
    pub align_right: bool,
}

struct BlurTargets {
    width: u32,
    height: u32,
    bg_view: wgpu::TextureView,
    tmp_view: wgpu::TextureView,
    out_view: wgpu::TextureView,
    out_bind: wgpu::BindGroup,
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct ShapeKey {
    text: String,
    max_w_q: u32,
    size_q: u32,
    line_h_q: u32,
    bold: bool,
    scale_q: u32,
}

struct InstBuf {
    buf: wgpu::Buffer,
    cap_bytes: usize,
}

impl InstBuf {
    fn new(device: &wgpu::Device, label: &str, init_cap_instances: usize) -> Self {
        let cap_bytes = (init_cap_instances * std::mem::size_of::<GlassInstance>()).max(256);
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: cap_bytes as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { buf, cap_bytes }
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str, data: &[GlassInstance]) {
        if data.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(data);
        if bytes.len() > self.cap_bytes {
            let new_cap = (bytes.len() * 2).next_power_of_two();
            self.buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: new_cap as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.cap_bytes = new_cap;
        }
        queue.write_buffer(&self.buf, 0, bytes);
    }
}

pub struct GlassRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    target_format: wgpu::TextureFormat,
    adapter_name: String,

    globals_buf: wgpu::Buffer,
    icon_u_buf: wgpu::Buffer,
    sampler: wgpu::Sampler,
    bind_layout: wgpu::BindGroupLayout,
    icon_bind: wgpu::BindGroup,

    bg_pipeline: wgpu::RenderPipeline,
    bg_screen_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    rect_pipeline: wgpu::RenderPipeline,
    icon_pipeline: wgpu::RenderPipeline,

    blur: BlurTargets,
    blur_cache_key: Option<(u32, u32, bool)>,
    blur_globals: [wgpu::Buffer; 4],
    blur_binds: [wgpu::BindGroup; 4],

    base_vbuf: InstBuf,
    list_vbuf: InstBuf,
    ov_vbuf: InstBuf,

    // Text engine (`glyphon` + `cosmic-text`) + layout cache (slashes scroll CPU cost ~20x)
    font_system: FontSystem,
    font_family_name: String,
    shape_cache: HashMap<ShapeKey, (u64, Buffer)>,
    frame_seq: u64,
    swash_cache: SwashCache,
    _glyph_cache: Cache,
    viewport: Viewport,
    atlas: TextAtlas,
    text_renderer: TextRenderer,
    list_text_renderer: TextRenderer,
    ov_text_renderer: TextRenderer,
}

fn make_rt(device: &wgpu::Device, w: u32, h: u32, label: &str) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w.max(1),
            height: h.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn make_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals_buf: &wgpu::Buffer,
    tex_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    icon_u_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("glass_bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(tex_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: icon_u_buf.as_entire_binding() },
        ],
    })
}

fn make_blur_binds(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals: &[wgpu::Buffer; 4],
    blur: &BlurTargets,
    sampler: &wgpu::Sampler,
    icon_u_buf: &wgpu::Buffer,
) -> [wgpu::BindGroup; 4] {
    [
        make_bind(device, layout, &globals[0], &blur.bg_view, sampler, icon_u_buf),
        make_bind(device, layout, &globals[1], &blur.tmp_view, sampler, icon_u_buf),
        make_bind(device, layout, &globals[2], &blur.out_view, sampler, icon_u_buf),
        make_bind(device, layout, &globals[3], &blur.tmp_view, sampler, icon_u_buf),
    ]
}

fn make_blur_globals(device: &wgpu::Device, log_w: f32, log_h: f32, blur_w: u32, blur_h: u32, dark: bool) -> [wgpu::Buffer; 4] {
    let dirs = [(1.35, 0.0), (0.0, 1.35), (1.85, 0.0), (0.0, 1.85)];
    dirs.map(|(dx, dy)| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("blur_g_buf"),
            contents: bytemuck::bytes_of(&Globals {
                viewport: [log_w, log_h],
                tex_inv: [1.0 / blur_w as f32, 1.0 / blur_h as f32],
                dark_mode: if dark { 1.0 } else { 0.0 },
                time: 0.0,
                blur_dir_x: dx,
                blur_dir_y: dy,
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    })
}

fn create_blur_targets(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals_buf: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    icon_u_buf: &wgpu::Buffer,
    surf_w: u32,
    surf_h: u32,
) -> BlurTargets {
    let w = (surf_w / 2).max(16);
    let h = (surf_h / 2).max(16);
    let (_, bg_view) = make_rt(device, w, h, "bg_tex");
    let (_, tmp_view) = make_rt(device, w, h, "blur_tmp");
    let (_, out_view) = make_rt(device, w, h, "blur_out");
    let out_bind = make_bind(device, layout, globals_buf, &out_view, sampler, icon_u_buf);
    BlurTargets {
        width: w,
        height: h,
        bg_view,
        tmp_view,
        out_view,
        out_bind,
    }
}

impl GlassRenderer {
    pub fn try_new(window: Arc<Window>) -> Result<Self, String> {
        let t_all = std::time::Instant::now();
        // Overlap ~37 MB font reads & FontSystem DB parsing with DX12 adapter/pipeline init!
        let font_handle = std::thread::spawn(|| {
            let t_font = std::time::Instant::now();
            let mut db = glyphon::fontdb::Database::new();
            let mut font_family_name = "sans-serif".to_string();
            for p in [r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\msyhbd.ttc"] {
                if let Ok(bytes) = std::fs::read(p) {
                    db.load_font_data(bytes);
                    font_family_name = "Microsoft YaHei".to_string();
                }
            }
            if font_family_name == "sans-serif" {
                if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\simhei.ttf") {
                    db.load_font_data(bytes);
                    font_family_name = "SimHei".to_string();
                } else {
                    db.load_system_fonts();
                }
            }
            if let Ok(sym) = std::fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
                db.load_font_data(sym);
            }
            let fs = FontSystem::new_with_locale_and_db("zh-CN".to_string(), db);
            (fs, font_family_name, t_font.elapsed().as_secs_f64() * 1000.0)
        });
        let size = window.inner_size();
        // Strictly load ONLY DX12 by default so Windows never loads vulkan-1.dll / dGPU Vulkan ICDs (~250-500ms saved!).
        // Optional diagnostic override: TIDYDRIVE_GPU_BACKEND=vulkan|dx12
        let force_backend = std::env::var("TIDYDRIVE_GPU_BACKEND").unwrap_or_default().to_lowercase();
        let primary_backend = if force_backend == "vulkan" { wgpu::Backends::VULKAN } else { wgpu::Backends::DX12 };
        let mut instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: primary_backend,
            ..Default::default()
        });
        let mut surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("无法创建图形渲染窗口表面（请检查显卡驱动或远程桌面环境）：{e}"))?;
        let mut all_adapters = instance.enumerate_adapters(primary_backend);
        if !all_adapters.iter().any(|a| a.is_surface_supported(&surface)) {
            let fallback = if force_backend == "vulkan" { wgpu::Backends::DX12 } else { wgpu::Backends::VULKAN };
            instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: fallback,
                ..Default::default()
            });
            surface = instance
                .create_surface(window)
                .map_err(|e| format!("无法创建图形渲染窗口表面（请检查显卡驱动或远程桌面环境）：{e}"))?;
            all_adapters = instance.enumerate_adapters(fallback);
        }
        let adapter = all_adapters
            .iter()
            .filter(|a| a.is_surface_supported(&surface))
            .min_by_key(|a| {
                let info = a.get_info();
                let gpu_rank = match info.device_type {
                    wgpu::DeviceType::IntegratedGpu => 0,
                    wgpu::DeviceType::DiscreteGpu => 1,
                    wgpu::DeviceType::VirtualGpu => 2,
                    _ => 3,
                };
                let api_rank = match info.backend {
                    wgpu::Backend::Dx12 => 0,
                    wgpu::Backend::Vulkan => 1,
                    _ => 2,
                };
                (gpu_rank, api_rank)
            })
            .cloned()
            .or_else(|| {
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                }))
            })
            .ok_or_else(|| "未找到支持 DX12 或 Vulkan 的显卡适配器，请更新显卡驱动后重试。".to_string())?;

        let info = adapter.get_info();
        let supports_pso_cache = adapter.features().contains(wgpu::Features::PIPELINE_CACHE);
        let adapter_name = format!(
            "{} ({:?}, pso={})",
            info.name,
            info.backend,
            if supports_pso_cache { "on" } else { "off" }
        );
        let req_features = if supports_pso_cache {
            wgpu::Features::PIPELINE_CACHE
        } else {
            wgpu::Features::empty()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("tidydrive_device"),
                required_features: req_features,
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .map_err(|e| format!("初始化显卡渲染设备失败：{e}"))?;

        let pso_cache_path = std::env::var("LOCALAPPDATA")
            .ok()
            .map(|b| std::path::PathBuf::from(b).join("TidyDrive").join("pso.bin"));
        let (pso_cache, pso_init_data) = if supports_pso_cache {
            let init_data = pso_cache_path.as_ref().and_then(|p| std::fs::read(p).ok());
            let cache = Some(unsafe {
                device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                    label: Some("tidydrive_pso_cache"),
                    data: init_data.as_deref(),
                    fallback: true,
                })
            });
            (cache, init_data)
        } else {
            (None, None)
        };

        let caps = surface.get_capabilities(&adapter);
        // Prefer non-sRGB Bgra8Unorm/Rgba8Unorm so CSS hex colors map 1:1 with exact perceptual values!
        let target_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .unwrap_or(caps.formats[0]);

        let alpha_mode = caps
            .alpha_modes
            .iter()
            .copied()
            .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
            .unwrap_or(caps.alpha_modes[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: target_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glass_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("glass.wgsl").into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let globals_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("globals_buf"),
            contents: bytemuck::bytes_of(&Globals {
                viewport: [config.width as f32, config.height as f32],
                tex_inv: [1.0 / config.width as f32, 1.0 / config.height as f32],
                dark_mode: 0.0,
                time: 0.0,
                blur_dir_x: 1.0,
                blur_dir_y: 0.0,
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let icon_u_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("icon_u_buf"),
            contents: bytemuck::bytes_of(&IconUniform {
                rect: [20.0, 20.0, 36.0, 36.0],
                radius: 9.0,
                _pad: [0.0; 3],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let icon_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("icon_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Upload app_icon.png (safe fallback if decode ever fails)
        let img = image::load_from_memory(APP_ICON_PNG)
            .map(|i| i.into_rgba8())
            .unwrap_or_else(|_| image::RgbaImage::new(1, 1));
        let (iw, ih) = img.dimensions();
        let icon_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("app_icon_tex"),
            size: wgpu::Extent3d { width: iw, height: ih, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &icon_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &img,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * iw),
                rows_per_image: Some(ih),
            },
            wgpu::Extent3d { width: iw, height: ih, depth_or_array_layers: 1 },
        );
        let icon_view = icon_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let icon_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("icon_bind"),
            layout: &icon_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&icon_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });

        let fs_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fs_pipe_layout"),
            bind_group_layouts: &[&bind_layout],
            push_constant_ranges: &[],
        });
        let icon_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("icon_pipe_layout"),
            bind_group_layouts: &[&bind_layout, &icon_layout],
            push_constant_ranges: &[],
        });

        let make_fs_pipe = |label: &str, entry: &str, fmt: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&fs_pipe_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: fmt,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: pso_cache.as_ref(),
            })
        };

        let bg_pipeline = make_fs_pipe("bg_pipeline", "fs_bg", wgpu::TextureFormat::Rgba8Unorm);
        let bg_screen_pipeline = make_fs_pipe("bg_screen_pipeline", "fs_bg", target_format);
        let blur_pipeline = make_fs_pipe("blur_pipeline", "fs_blur", wgpu::TextureFormat::Rgba8Unorm);

        let inst_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GlassInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 16, shader_location: 1, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 32, shader_location: 2, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 48, shader_location: 3, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 64, shader_location: 4, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 80, shader_location: 5, format: wgpu::VertexFormat::Float32x4 },
            ],
        };

        let rect_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rect_pipeline"),
            layout: Some(&fs_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_rect"),
                buffers: &[inst_layout],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_rect"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: pso_cache.as_ref(),
        });

        let icon_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("icon_pipeline"),
            layout: Some(&icon_pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_icon"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_icon"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: pso_cache.as_ref(),
        });

        if let (Some(ref c), Some(ref p)) = (&pso_cache, &pso_cache_path) {
            if let Some(bytes) = c.get_data() {
                if !bytes.is_empty() && pso_init_data.as_deref() != Some(bytes.as_slice()) {
                    if let Some(parent) = p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(p, bytes);
                }
            }
        }

        let blur = create_blur_targets(&device, &bind_layout, &globals_buf, &sampler, &icon_u_buf, config.width, config.height);
        let blur_globals = make_blur_globals(&device, config.width as f32, config.height as f32, blur.width, blur.height, false);
        let blur_binds = make_blur_binds(&device, &bind_layout, &blur_globals, &blur, &sampler, &icon_u_buf);

        let gpu_only_ms = t_all.elapsed().as_secs_f64() * 1000.0;
        let (font_system, font_family_name, font_ms) = font_handle.join().unwrap_or_else(|_| {
            let mut db = glyphon::fontdb::Database::new();
            db.load_system_fonts();
            (FontSystem::new_with_locale_and_db("zh-CN".to_string(), db), "sans-serif".to_string(), 0.0)
        });
        let total_init_ms = t_all.elapsed().as_secs_f64() * 1000.0;
        let adapter_name = format!("{adapter_name} [gpu={gpu_only_ms:.0}ms font={font_ms:.0}ms total={total_init_ms:.0}ms]");

        let swash_cache = SwashCache::new();
        let glyph_cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &glyph_cache);
        let mut atlas = TextAtlas::with_color_mode(&device, &queue, &glyph_cache, target_format, glyphon::ColorMode::Web);
        let text_renderer = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let list_text_renderer = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let ov_text_renderer = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);

        let base_vbuf = InstBuf::new(&device, "base_inst_buf", 512);
        let list_vbuf = InstBuf::new(&device, "list_inst_buf", 1024);
        let ov_vbuf = InstBuf::new(&device, "ov_inst_buf", 128);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            target_format,
            adapter_name,
            globals_buf,
            icon_u_buf,
            sampler,
            bind_layout,
            icon_bind,
            bg_pipeline,
            bg_screen_pipeline,
            blur_pipeline,
            rect_pipeline,
            icon_pipeline,
            blur,
            blur_cache_key: None,
            blur_globals,
            blur_binds,
            base_vbuf,
            list_vbuf,
            ov_vbuf,
            font_system,
            font_family_name,
            shape_cache: HashMap::with_capacity(512),
            frame_seq: 0,
            swash_cache,
            _glyph_cache: glyph_cache,
            viewport,
            atlas,
            text_renderer,
            list_text_renderer,
            ov_text_renderer,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn measure_text_w(&mut self, text: &str, size: f32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut b = Buffer::new(&mut self.font_system, Metrics::new(size, size + 5.0));
        b.set_size(&mut self.font_system, None, None);
        let attrs = Attrs::new()
            .family(Family::Name(&self.font_family_name))
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
        b.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        b.shape_until_scroll(&mut self.font_system, false);
        b.layout_runs().map(|r| r.line_w).fold(0.0_f32, f32::max)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.blur = create_blur_targets(
            &self.device,
            &self.bind_layout,
            &self.globals_buf,
            &self.sampler,
            &self.icon_u_buf,
            width,
            height,
        );
        self.blur_binds = make_blur_binds(&self.device, &self.bind_layout, &self.blur_globals, &self.blur, &self.sampler, &self.icon_u_buf);
        self.blur_cache_key = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        window: Option<&Window>,
        scale_factor: f32,
        dark_mode: bool,
        time: f32,
        base_instances: &[GlassInstance],
        base_texts: &[TextItem],
        list_clip: [f32; 4], // logical x, y, w, h
        list_instances: &[GlassInstance],
        list_texts: &[TextItem],
        overlay_instances: &[GlassInstance],
        overlay_texts: &[TextItem],
        icon_rect: [f32; 4],
        capture_path: Option<&Path>,
        trim_atlas: bool,
    ) {
        self.frame_seq = self.frame_seq.wrapping_add(1);
        let phys_w = self.config.width;
        let phys_h = self.config.height;
        let log_w = phys_w as f32 / scale_factor;
        let log_h = phys_h as f32 / scale_factor;

        let write_globals = |queue: &wgpu::Queue, buf: &wgpu::Buffer, dx: f32, dy: f32, blur_w: u32, blur_h: u32| {
            queue.write_buffer(
                buf,
                0,
                bytemuck::bytes_of(&Globals {
                    viewport: [log_w, log_h],
                    tex_inv: [1.0 / blur_w as f32, 1.0 / blur_h as f32],
                    dark_mode: if dark_mode { 1.0 } else { 0.0 },
                    time,
                    blur_dir_x: dx,
                    blur_dir_y: dy,
                }),
            );
        };

        self.queue.write_buffer(
            &self.icon_u_buf,
            0,
            bytemuck::bytes_of(&IconUniform {
                rect: icon_rect,
                radius: 9.0,
                _pad: [0.0; 3],
            }),
        );

        self.base_vbuf.upload(&self.device, &self.queue, "base_inst_buf", base_instances);
        self.list_vbuf.upload(&self.device, &self.queue, "list_inst_buf", list_instances);
        self.ov_vbuf.upload(&self.device, &self.queue, "ov_inst_buf", overlay_instances);

        // Compute scissor clip in physical pixels clamped cleanly to viewport
        let cx = (list_clip[0] * scale_factor).round().max(0.0) as u32;
        let cy = (list_clip[1] * scale_factor).round().max(0.0) as u32;
        let cw = ((list_clip[2] * scale_factor).round().max(0.0) as u32).min(phys_w.saturating_sub(cx));
        let ch = ((list_clip[3] * scale_factor).round().max(0.0) as u32).min(phys_h.saturating_sub(cy));
        let list_bounds = TextBounds {
            left: cx as i32,
            top: cy as i32,
            right: (cx + cw) as i32,
            bottom: (cy + ch) as i32,
        };
        let full_bounds = TextBounds {
            left: 0,
            top: 0,
            right: phys_w as i32,
            bottom: phys_h as i32,
        };

        let scale_q = (scale_factor * 100.0).round() as u32;
        let seq = self.frame_seq;
        let ensure_cached = |cache: &mut HashMap<ShapeKey, (u64, Buffer)>,
                             font_system: &mut FontSystem,
                             family: &str,
                             items: &[TextItem]| -> Vec<(ShapeKey, f32, f32, [u8; 4], bool, f32)> {
            let mut refs = Vec::with_capacity(items.len());
            for t in items {
                let phys_size = (t.size * scale_factor).round().max(11.0);
                let phys_lh = (t.line_h * scale_factor).round().max(phys_size + 4.0);
                // Small CJK strokes clump severely with synthetic/heavy swash bold below ~16.5 physical px.
                let has_cjk = t.text.chars().any(|c| matches!(c as u32, 0x3400..=0x9FFF | 0xF900..=0xFAFF));
                let eff_bold = t.bold && !(has_cjk && phys_size <= 16.0 && t.text.chars().count() >= 7);
                let key = ShapeKey {
                    text: t.text.clone(),
                    max_w_q: (t.max_w * 4.0).round().max(40.0) as u32,
                    size_q: (phys_size * 10.0).round() as u32,
                    line_h_q: (phys_lh * 10.0).round() as u32,
                    bold: eff_bold,
                    scale_q,
                };
                if let Some((last_used, _)) = cache.get_mut(&key) {
                    *last_used = seq;
                } else {
                    let mut b = Buffer::new(
                        font_system,
                        Metrics::new(phys_size, phys_lh),
                    );
                    let max_w_phys = (t.max_w * scale_factor).max(10.0);
                    b.set_size(font_system, Some(max_w_phys), None);
                    let attrs = Attrs::new()
                        .family(Family::Name(family))
                        .weight(if eff_bold { Weight::BOLD } else { Weight::NORMAL });
                    b.set_text(font_system, &t.text, attrs, Shaping::Advanced);
                    b.shape_until_scroll(font_system, false);
                    cache.insert(key.clone(), (seq, b));
                }
                refs.push((
                    key,
                    (t.x * scale_factor).round(),
                    (t.y * scale_factor).round(),
                    t.color,
                    t.align_right,
                    t.max_w * scale_factor,
                ));
            }
            refs
        };

        self.viewport.update(&self.queue, Resolution { width: phys_w, height: phys_h });
        let base_refs = ensure_cached(&mut self.shape_cache, &mut self.font_system, &self.font_family_name, base_texts);
        let list_refs = ensure_cached(&mut self.shape_cache, &mut self.font_system, &self.font_family_name, list_texts);
        let ov_refs = ensure_cached(&mut self.shape_cache, &mut self.font_system, &self.font_family_name, overlay_texts);

        fn build_areas<'a>(
            cache: &'a HashMap<ShapeKey, (u64, Buffer)>,
            refs: &'a [(ShapeKey, f32, f32, [u8; 4], bool, f32)],
            bounds: TextBounds,
        ) -> Vec<TextArea<'a>> {
            refs.iter()
                .filter_map(|(k, x, y, col, align_right, max_w)| {
                    let (_, b) = cache.get(k)?;
                    let left = if *align_right {
                        let measured = b.layout_runs().map(|r| r.line_w).fold(0.0_f32, f32::max);
                        ((*x + *max_w - measured).max(*x)).round()
                    } else {
                        *x
                    };
                    Some(TextArea {
                        buffer: b,
                        left,
                        top: *y,
                        scale: 1.0,
                        bounds,
                        default_color: GColor::rgba(col[0], col[1], col[2], col[3]),
                        custom_glyphs: &[],
                    })
                })
                .collect()
        }

        let base_areas = build_areas(&self.shape_cache, &base_refs, full_bounds);
        let list_areas = build_areas(&self.shape_cache, &list_refs, list_bounds);
        let ov_areas = build_areas(&self.shape_cache, &ov_refs, full_bounds);

        let r1 = self.text_renderer.prepare(
            &self.device,
            &self.queue,
            &mut self.font_system,
            &mut self.atlas,
            &self.viewport,
            base_areas,
            &mut self.swash_cache,
        );
        let r2 = self.list_text_renderer.prepare(
            &self.device,
            &self.queue,
            &mut self.font_system,
            &mut self.atlas,
            &self.viewport,
            list_areas,
            &mut self.swash_cache,
        );
        let r3 = self.ov_text_renderer.prepare(
            &self.device,
            &self.queue,
            &mut self.font_system,
            &mut self.atlas,
            &self.viewport,
            ov_areas,
            &mut self.swash_cache,
        );
        let need_trim = trim_atlas || r1.is_err() || r2.is_err() || r3.is_err() || (self.frame_seq % 360 == 0);

        // Prune shape cache tighter to keep RAM lean across page switches
        if self.shape_cache.len() > 600 {
            let cutoff = seq.saturating_sub(90);
            self.shape_cache.retain(|_, (last, _)| *last >= cutoff);
        }

        let bw = self.blur.width;
        let bh = self.blur.height;
        let want_key = (phys_w, phys_h, dark_mode);

        // Cache ambient mesh + 4 Gaussian blur passes! Only re-run on resize or theme switch.
        if self.blur_cache_key != Some(want_key) {
            let dirs = [(1.35, 0.0), (0.0, 1.35), (1.85, 0.0), (0.0, 1.85)];
            for (i, (dx, dy)) in dirs.iter().enumerate() {
                self.queue.write_buffer(
                    &self.blur_globals[i],
                    0,
                    bytemuck::bytes_of(&Globals {
                        viewport: [log_w, log_h],
                        tex_inv: [1.0 / bw as f32, 1.0 / bh as f32],
                        dark_mode: if dark_mode { 1.0 } else { 0.0 },
                        time: 0.0,
                        blur_dir_x: *dx,
                        blur_dir_y: *dy,
                    }),
                );
            }
            write_globals(&self.queue, &self.globals_buf, 1.0, 0.0, bw, bh);

            let mut enc = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("bg_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.blur.bg_view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.bg_pipeline);
                pass.set_bind_group(0, &self.blur.out_bind, &[]);
                pass.draw(0..3, 0..1);
            }
            for (i, dst_view) in [
                &self.blur.tmp_view,
                &self.blur.out_view,
                &self.blur.tmp_view,
                &self.blur.out_view,
            ]
            .into_iter()
            .enumerate()
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("blur_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: dst_view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.blur_pipeline);
                pass.set_bind_group(0, &self.blur_binds[i], &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit(Some(enc.finish()));
            self.blur_cache_key = Some(want_key);
        }

        self.queue.write_buffer(
            &self.globals_buf,
            0,
            bytemuck::bytes_of(&Globals {
                viewport: [log_w, log_h],
                tex_inv: [1.0 / bw as f32, 1.0 / bh as f32],
                dark_mode: if dark_mode { 1.0 } else { 0.0 },
                time: 0.0,
                blur_dir_x: 1.0,
                blur_dir_y: 0.0,
            }),
        );
        let _ = time;

        let clear_col = if dark_mode {
            wgpu::Color { r: 0.043, g: 0.055, b: 0.088, a: 1.0 }
        } else {
            wgpu::Color { r: 0.918, g: 0.945, b: 0.980, a: 1.0 }
        };

        let record_main_pass = |enc: &mut wgpu::CommandEncoder, target_view: &wgpu::TextureView| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear_col), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            // Layer 0: Crisp full-res ambient mesh canvas
            pass.set_pipeline(&self.bg_screen_pipeline);
            pass.set_bind_group(0, &self.blur.out_bind, &[]);
            pass.draw(0..3, 0..1);

            // Layer 1: Base unclipped glass UI
            if !base_instances.is_empty() {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_bind_group(0, &self.blur.out_bind, &[]);
                pass.set_vertex_buffer(0, self.base_vbuf.buf.slice(..));
                pass.draw(0..6, 0..base_instances.len() as u32);
            }

            // Layer 2: Rounded brand icon
            pass.set_pipeline(&self.icon_pipeline);
            pass.set_bind_group(0, &self.blur.out_bind, &[]);
            pass.set_bind_group(1, &self.icon_bind, &[]);
            pass.draw(0..6, 0..1);

            // Layer 3: Unclipped base text
            let _ = self.text_renderer.render(&self.atlas, &self.viewport, &mut pass);

            // Layer 4: Smoothly GPU-scissor-clipped scrollable folder list!
            if cw > 0 && ch > 0 {
                pass.set_scissor_rect(cx, cy, cw, ch);
                if !list_instances.is_empty() {
                    pass.set_pipeline(&self.rect_pipeline);
                    pass.set_bind_group(0, &self.blur.out_bind, &[]);
                    pass.set_vertex_buffer(0, self.list_vbuf.buf.slice(..));
                    pass.draw(0..6, 0..list_instances.len() as u32);
                }
                if !list_texts.is_empty() {
                    let _ = self.list_text_renderer.render(&self.atlas, &self.viewport, &mut pass);
                }
                pass.set_scissor_rect(0, 0, phys_w, phys_h);
            }

            // Layer 5: Floating scrollbar thumb, toast & confirmation modal
            if !overlay_instances.is_empty() {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_bind_group(0, &self.blur.out_bind, &[]);
                pass.set_vertex_buffer(0, self.ov_vbuf.buf.slice(..));
                pass.draw(0..6, 0..overlay_instances.len() as u32);
            }
            if !overlay_texts.is_empty() {
                let _ = self.ov_text_renderer.render(&self.atlas, &self.viewport, &mut pass);
            }
        };

        // Optional exact GPU readback screenshot
        if let Some(out_path) = capture_path {
            let cap_tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("cap_tex"),
                size: wgpu::Extent3d { width: phys_w, height: phys_h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let cap_view = cap_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let mut enc = self.device.create_command_encoder(&Default::default());
            record_main_pass(&mut enc, &cap_view);

            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let raw_bpr = phys_w * 4;
            let padded_bpr = raw_bpr.div_ceil(align) * align;
            let read_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("read_buf"),
                size: (padded_bpr * phys_h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &cap_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &read_buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_bpr),
                        rows_per_image: Some(phys_h),
                    },
                },
                wgpu::Extent3d { width: phys_w, height: phys_h, depth_or_array_layers: 1 },
            );
            self.queue.submit(Some(enc.finish()));
            let slice = read_buf.slice(..);
            let (s_tx, s_rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| { let _ = s_tx.send(r); });
            self.device.poll(wgpu::Maintain::Wait);
            if matches!(s_rx.recv(), Ok(Ok(()))) {
                let data = slice.get_mapped_range();
                let mut rgba = Vec::with_capacity((phys_w * phys_h * 4) as usize);
                let is_bgra = matches!(self.target_format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
                for row in 0..phys_h {
                    let start = (row * padded_bpr) as usize;
                    let chunk = &data[start..start + raw_bpr as usize];
                    if is_bgra {
                        for px in chunk.chunks_exact(4) {
                            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                        }
                    } else {
                        rgba.extend_from_slice(chunk);
                    }
                }
                let _ = image::save_buffer(out_path, &rgba, phys_w, phys_h, image::ColorType::Rgba8);
            }
            return;
        }

        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(_) => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        record_main_pass(&mut enc, &view);
        self.queue.submit(Some(enc.finish()));
        if let Some(win) = window {
            win.pre_present_notify();
        }
        frame.present();
        if need_trim {
            self.atlas.trim();
        }
    }
}

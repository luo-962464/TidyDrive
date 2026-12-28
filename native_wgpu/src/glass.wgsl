// TidyDrive Liquid Glass WGSL Shader Suite (Lucent-Obsidian inspired)
// Passes:
// 1. Ambient radial glow mesh canvas (with micro-dither to prevent 8-bit banding)
// 2. Separable 13-tap GPU Gaussian blur (horizontal + vertical, called 2x for silky frosted glass)
// 3. Instanced SDF rounded glass cards, glossy buttons, shadows, specular rims & thin-stroke vector icons
// 4. Rounded textured quad for the sidebar app icon

struct Globals {
    viewport: vec2<f32>,
    tex_inv: vec2<f32>,
    dark_mode: f32,
    time: f32,
    blur_dir_x: f32,
    blur_dir_y: f32,
};

@group(0) @binding(0)
var<uniform> globals: Globals;

@group(0) @binding(1)
var blur_tex: texture_2d<f32>;

@group(0) @binding(2)
var blur_samp: sampler;

struct FsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> FsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[vid];
    var out: FsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn hash12(p: vec2<f32>) -> f32 {
    let h = dot(p, vec2<f32>(127.1, 311.7));
    return fract(sin(h) * 43758.5453123);
}

fn radial_blob(uv: vec2<f32>, aspect: f32, center: vec2<f32>, radius: vec2<f32>) -> f32 {
    let d = (uv - center) / radius;
    let dist2 = dot(vec2<f32>(d.x * aspect * 0.72, d.y), vec2<f32>(d.x * aspect * 0.72, d.y));
    let w = max(1.0 - dist2, 0.0);
    return w * w * (3.0 - 2.0 * w);
}

// Pass 1: Vibrant Apple Liquid Glass ambient mesh canvas
@fragment
fn fs_bg(in: FsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let aspect = max(globals.viewport.x / max(globals.viewport.y, 1.0), 0.5);
    let drift = sin(globals.time * 0.25) * 0.015;

    var col: vec3<f32>;
    if (globals.dark_mode > 0.5) {
        // Deep obsidian canvas with vivid luminous orbs behind frosted glass
        col = vec3<f32>(0.043, 0.055, 0.088);
        let b1 = radial_blob(uv, aspect, vec2<f32>(0.13 + drift, 0.14), vec2<f32>(0.58, 0.62));
        let b2 = radial_blob(uv, aspect, vec2<f32>(0.84 - drift, 0.18), vec2<f32>(0.52, 0.56));
        let b3 = radial_blob(uv, aspect, vec2<f32>(0.70, 0.86 - drift), vec2<f32>(0.58, 0.56));
        let b4 = radial_blob(uv, aspect, vec2<f32>(0.22, 0.82), vec2<f32>(0.48, 0.50));
        col = mix(col, vec3<f32>(0.039, 0.44, 0.98), b1 * 0.46);
        col = mix(col, vec3<f32>(0.49, 0.26, 0.96), b2 * 0.40);
        col = mix(col, vec3<f32>(0.06, 0.66, 0.52), b3 * 0.30);
        col = mix(col, vec3<f32>(0.14, 0.56, 0.90), b4 * 0.22);
    } else {
        // Crisp porcelain light canvas with vibrant sky-blue / lavender / mint orbs
        // Rich enough that true frosted-glass blur visibly refracts color behind every card!
        col = vec3<f32>(0.918, 0.945, 0.980);
        let b1 = radial_blob(uv, aspect, vec2<f32>(0.10 + drift, 0.10), vec2<f32>(0.56, 0.60));
        let b2 = radial_blob(uv, aspect, vec2<f32>(0.88 - drift, 0.14), vec2<f32>(0.50, 0.54));
        let b3 = radial_blob(uv, aspect, vec2<f32>(0.74, 0.86 - drift), vec2<f32>(0.58, 0.56));
        let b4 = radial_blob(uv, aspect, vec2<f32>(0.16, 0.84), vec2<f32>(0.46, 0.50));
        let b5 = radial_blob(uv, aspect, vec2<f32>(0.50, 0.46), vec2<f32>(0.46, 0.46));
        col = mix(col, vec3<f32>(0.24, 0.62, 1.00), b1 * 0.42);
        col = mix(col, vec3<f32>(0.62, 0.46, 0.98), b2 * 0.34);
        col = mix(col, vec3<f32>(0.18, 0.80, 0.62), b3 * 0.28);
        col = mix(col, vec3<f32>(0.22, 0.72, 0.98), b4 * 0.28);
        col = mix(col, vec3<f32>(0.98, 0.99, 1.00), b5 * 0.26);
    }

    // Subtle film dither to eliminate 8-bit gradient banding
    let n = (hash12(in.pos.xy) - 0.5) * (1.2 / 255.0);
    col = clamp(col + vec3<f32>(n), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(col, 1.0);
}

// Pass 2: Separable 13-tap Gaussian blur (run H+V twice for buttery frosted blur)
@fragment
fn fs_blur(in: FsOut) -> @location(0) vec4<f32> {
    let dir = vec2<f32>(globals.blur_dir_x, globals.blur_dir_y) * globals.tex_inv;
    let w0 = 0.1456;
    let w1 = 0.1328;
    let w2 = 0.1008;
    let w3 = 0.0637;
    let w4 = 0.0335;
    let w5 = 0.0147;
    let w6 = 0.0054;
    var acc = textureSample(blur_tex, blur_samp, in.uv) * w0;
    acc += (textureSample(blur_tex, blur_samp, in.uv + dir * 1.5) + textureSample(blur_tex, blur_samp, in.uv - dir * 1.5)) * w1;
    acc += (textureSample(blur_tex, blur_samp, in.uv + dir * 3.0) + textureSample(blur_tex, blur_samp, in.uv - dir * 3.0)) * w2;
    acc += (textureSample(blur_tex, blur_samp, in.uv + dir * 4.5) + textureSample(blur_tex, blur_samp, in.uv - dir * 4.5)) * w3;
    acc += (textureSample(blur_tex, blur_samp, in.uv + dir * 6.0) + textureSample(blur_tex, blur_samp, in.uv - dir * 6.0)) * w4;
    acc += (textureSample(blur_tex, blur_samp, in.uv + dir * 7.5) + textureSample(blur_tex, blur_samp, in.uv - dir * 7.5)) * w5;
    acc += (textureSample(blur_tex, blur_samp, in.uv + dir * 9.0) + textureSample(blur_tex, blur_samp, in.uv - dir * 9.0)) * w6;
    return acc / 0.8474; // exact sum normalization (w0 + 2*(w1..w6))
}

// Pass 3: Instanced SDF Liquid Glass Shapes + Vector Stroke Primitives
struct RectInst {
    @location(0) rect: vec4<f32>,         // x, y, w, h (for line kind=3: x1, y1, x2, y2)
    @location(1) radii: vec4<f32>,        // tl, tr, br, bl
    @location(2) fill: vec4<f32>,
    @location(3) border: vec4<f32>,
    @location(4) glass: vec4<f32>,        // x=glass_mix, y=border_w, z=shadow_blur, w=shadow_alpha
    @location(5) params: vec4<f32>,       // x=kind, y=shadow_off_y, z=stroke_w, w=saturation_boost
};

struct RectVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_px: vec2<f32>,
    @location(1) quad_px: vec2<f32>,
    @location(2) rect: vec4<f32>,
    @location(3) radii: vec4<f32>,
    @location(4) fill: vec4<f32>,
    @location(5) border: vec4<f32>,
    @location(6) glass: vec4<f32>,
    @location(7) params: vec4<f32>,
};

@vertex
fn vs_rect(@builtin(vertex_index) vid: u32, inst: RectInst) -> RectVsOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
    );
    let q = quad[vid];
    let kind = i32(inst.params.x + 0.5);
    let pad = max(inst.glass.z * 1.35 + abs(inst.params.y) + 2.0, 2.0);

    var min_p: vec2<f32>;
    var max_p: vec2<f32>;
    if (kind == 3) {
        let p0 = inst.rect.xy;
        let p1 = inst.rect.zw;
        let stroke_pad = inst.params.z + 2.0;
        min_p = min(p0, p1) - vec2<f32>(stroke_pad);
        max_p = max(p0, p1) + vec2<f32>(stroke_pad);
    } else {
        min_p = inst.rect.xy - vec2<f32>(pad);
        max_p = inst.rect.xy + inst.rect.zw + vec2<f32>(pad);
    }

    let world_px = mix(min_p, max_p, q);
    let ndc = vec2<f32>(
        (world_px.x / globals.viewport.x) * 2.0 - 1.0,
        1.0 - (world_px.y / globals.viewport.y) * 2.0,
    );

    var out: RectVsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local_px = world_px;
    out.quad_px = max_p - min_p;
    out.rect = inst.rect;
    out.radii = inst.radii;
    out.fill = inst.fill;
    out.border = inst.border;
    out.glass = inst.glass;
    out.params = inst.params;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r_in: vec4<f32>) -> f32 {
    // r_in = (tl, tr, br, bl)
    var r = select(r_in.x, r_in.y, p.x > 0.0);
    if (p.y > 0.0) {
        r = select(r_in.w, r_in.z, p.x > 0.0);
    }
    let rr = min(r, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(rr);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rr;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 0.0001), 0.0, 1.0);
    return length(pa - ba * h);
}

fn saturate_color(c: vec3<f32>, sat: f32) -> vec3<f32> {
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    return clamp(mix(vec3<f32>(luma), c, sat), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_rect(in: RectVsOut) -> @location(0) vec4<f32> {
    let kind = i32(in.params.x + 0.5);

    // kind 3: Crisp anti-aliased line segment / capsule for Lucide vector icons
    if (kind == 3) {
        let d = sd_segment(in.local_px, in.rect.xy, in.rect.zw) - in.params.z * 0.5;
        let a = clamp(0.5 - d, 0.0, 1.0) * in.fill.a;
        if (a <= 0.002) { discard; }
        return vec4<f32>(in.fill.rgb, a);
    }

    let half_sz = in.rect.zw * 0.5;
    let center = in.rect.xy + half_sz;
    let p = in.local_px - center;
    let d = sd_rounded_box(p, half_sz, in.radii);

    // kind 4: Hollow rounded rect stroke (vector icons)
    if (kind == 4) {
        let sw = max(in.params.z * 0.5, 0.5);
        let ring = abs(d + sw) - sw;
        let a = clamp(0.5 - ring, 0.0, 1.0) * in.fill.a;
        if (a <= 0.002) { discard; }
        return vec4<f32>(in.fill.rgb, a);
    }

    // kind 5: Hollow circle stroke (vector icons)
    if (kind == 5) {
        let rad = min(half_sz.x, half_sz.y);
        let sw = max(in.params.z * 0.5, 0.5);
        let ring = abs(length(p) - rad + sw) - sw;
        let a = clamp(0.5 - ring, 0.0, 1.0) * in.fill.a;
        if (a <= 0.002) { discard; }
        return vec4<f32>(in.fill.rgb, a);
    }

    // kind 2: Solid crisp circle / dot
    if (kind == 2) {
        let rad = min(half_sz.x, half_sz.y);
        let cd = length(p) - rad;
        let a = clamp(0.5 - cd, 0.0, 1.0) * in.fill.a;
        if (a <= 0.002) { discard; }
        return vec4<f32>(in.fill.rgb, a);
    }

    // Soft analytical SDF outer drop shadow (Apple layered elevation)
    let shadow_blur = in.glass.z;
    let shadow_alpha = in.glass.w;
    var out_rgb = vec3<f32>(0.0);
    var out_a = 0.0;
    if (shadow_blur > 0.5 && shadow_alpha > 0.001) {
        let sp = p - vec2<f32>(0.0, in.params.y);
        let sd = sd_rounded_box(sp, half_sz, in.radii);
        if (sd > -1.0) {
            let t = clamp(1.0 - sd / shadow_blur, 0.0, 1.0);
            let soft = t * t * t * shadow_alpha;
            // Tinted slate shadow in light mode, pure deep shadow in dark mode
            out_rgb = select(vec3<f32>(0.08, 0.12, 0.24), vec3<f32>(0.0, 0.0, 0.0), globals.dark_mode > 0.5);
            out_a = soft;
        }
    }

    // Main rounded shape alpha
    let shape_a = clamp(0.5 - d, 0.0, 1.0);
    if (shape_a > 0.002) {
        var fill_rgb = in.fill.rgb;
        var fill_a = in.fill.a;
        let glass_mix = in.glass.x;

        if (glass_mix > 0.001) {
            // TRUE GPU Backdrop-Blurred Frosted Glass with subtle edge refraction!
            let screen_uv = in.local_px / globals.viewport;
            let edge_band = smoothstep(-24.0, 0.0, d);
            let n_dir = normalize(p / max(half_sz, vec2<f32>(1.0)) + vec2<f32>(0.0001));
            let refract_uv = clamp(screen_uv - n_dir * (edge_band * 0.0045 * glass_mix), vec2<f32>(0.0), vec2<f32>(1.0));
            let sampled = textureSample(blur_tex, blur_samp, refract_uv).rgb;
            let sat = max(in.params.w, 1.0);
            let boosted = saturate_color(sampled, sat);
            fill_rgb = mix(boosted, in.fill.rgb, in.fill.a);
            fill_a = 1.0;

            // Apple Liquid Glass diagonal sheen + top specular Fresnel highlight
            let norm_y = clamp((p.y + half_sz.y) / max(in.rect.w, 1.0), 0.0, 1.0);
            let norm_x = clamp((p.x + half_sz.x) / max(in.rect.z, 1.0), 0.0, 1.0);
            let top_rim = exp(-norm_y * 28.0) * select(0.52, 0.14, globals.dark_mode > 0.5);
            let edge_rim = exp(d * 0.65) * select(0.32, 0.12, globals.dark_mode > 0.5);
            let sheen = max(1.0 - abs(norm_x * 0.6 + norm_y - 0.35) * 2.4, 0.0) * select(0.08, 0.035, globals.dark_mode > 0.5);
            fill_rgb = clamp(fill_rgb + vec3<f32>(top_rim + edge_rim * 0.55 + sheen), vec3<f32>(0.0), vec3<f32>(1.0));
        } else if (kind == 1) {
            // Glossy Apple primary button vertical gradient + crisp top rim
            let norm_y = clamp((p.y + half_sz.y) / max(in.rect.w, 1.0), 0.0, 1.0);
            let hi = (1.0 - norm_y) * 0.14;
            let rim = exp(-norm_y * 18.0) * 0.18;
            fill_rgb = clamp(fill_rgb + vec3<f32>(hi + rim), vec3<f32>(0.0), vec3<f32>(1.0));
        }

        // Crisp inner hairline border (Liquid Glass double-edge feel)
        let bw = in.glass.y;
        if (bw > 0.01 && in.border.a > 0.001) {
            let b_mask = smoothstep(-bw - 0.6, -bw + 0.6, d);
            fill_rgb = mix(fill_rgb, in.border.rgb, b_mask * in.border.a);
            fill_a = max(fill_a, b_mask * in.border.a);
        }

        // Alpha-over blend main shape over its drop shadow
        let src_a = shape_a * fill_a;
        let final_a = src_a + out_a * (1.0 - src_a);
        if (final_a > 0.001) {
            out_rgb = (fill_rgb * src_a + out_rgb * out_a * (1.0 - src_a)) / final_a;
        }
        out_a = final_a;
    }

    if (out_a <= 0.002) { discard; }
    return vec4<f32>(out_rgb, out_a);
}

// Pass 4: Rounded brand icon texture
struct IconVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_px: vec2<f32>,
    @location(2) size: vec2<f32>,
    @location(3) radius: f32,
};

struct IconUniform {
    rect: vec4<f32>,
    radius: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(3)
var<uniform> icon_u: IconUniform;

@group(1) @binding(0)
var icon_tex: texture_2d<f32>;

@group(1) @binding(1)
var icon_samp: sampler;

@vertex
fn vs_icon(@builtin(vertex_index) vid: u32) -> IconVsOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
    );
    let q = quad[vid];
    let world_px = icon_u.rect.xy + q * icon_u.rect.zw;
    let ndc = vec2<f32>(
        (world_px.x / globals.viewport.x) * 2.0 - 1.0,
        1.0 - (world_px.y / globals.viewport.y) * 2.0,
    );
    var out: IconVsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = q;
    out.local_px = q * icon_u.rect.zw;
    out.size = icon_u.rect.zw;
    out.radius = icon_u.radius;
    return out;
}

@fragment
fn fs_icon(in: IconVsOut) -> @location(0) vec4<f32> {
    let half_sz = in.size * 0.5;
    let d = sd_rounded_box(in.local_px - half_sz, half_sz, vec4<f32>(in.radius));
    let a = clamp(0.5 - d, 0.0, 1.0);
    let c = textureSample(icon_tex, icon_samp, in.uv);
    return vec4<f32>(c.rgb, c.a * a);
}

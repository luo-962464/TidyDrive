//! Crisp Lucide-style thin-stroke GPU SDF vector icons (zero tofu boxes, DPI-sharp).

use crate::renderer::GlassInstance;

pub fn push_stroke_line(out: &mut Vec<GlassInstance>, x1: f32, y1: f32, x2: f32, y2: f32, w: f32, color: [f32; 4]) {
    out.push(GlassInstance {
        rect: [x1, y1, x2, y2],
        radii: [0.0; 4],
        fill: color,
        border: [0.0; 4],
        glass: [0.0; 4],
        meta: [3.0, 0.0, w, 1.0],
    });
}

pub fn push_stroke_rect(out: &mut Vec<GlassInstance>, x: f32, y: f32, w: f32, h: f32, r: f32, sw: f32, color: [f32; 4]) {
    out.push(GlassInstance {
        rect: [x, y, w, h],
        radii: [r; 4],
        fill: color,
        border: [0.0; 4],
        glass: [0.0; 4],
        meta: [4.0, 0.0, sw, 1.0],
    });
}

pub fn push_stroke_circle(out: &mut Vec<GlassInstance>, cx: f32, cy: f32, r: f32, sw: f32, color: [f32; 4]) {
    out.push(GlassInstance {
        rect: [cx - r, cy - r, r * 2.0, r * 2.0],
        radii: [r; 4],
        fill: color,
        border: [0.0; 4],
        glass: [0.0; 4],
        meta: [5.0, 0.0, sw, 1.0],
    });
}

pub fn draw_nav_icon(out: &mut Vec<GlassInstance>, idx: usize, x: f32, y: f32, color: [f32; 4]) {
    let sw = 1.65;
    match idx {
        // Storage overview: rounded drive box + middle line + status dot
        0 => {
            push_stroke_rect(out, x + 1.0, y + 2.5, 14.0, 11.0, 3.0, sw, color);
            push_stroke_line(out, x + 1.5, y + 8.0, x + 14.5, y + 8.0, 1.4, color);
            push_stroke_line(out, x + 11.0, y + 10.7, x + 11.8, y + 10.7, 1.8, color);
        }
        // Smart cleanup: four-point sparkle
        1 => {
            push_stroke_line(out, x + 8.0, y + 1.5, x + 9.8, y + 6.2, 1.45, color);
            push_stroke_line(out, x + 9.8, y + 6.2, x + 14.5, y + 8.0, 1.45, color);
            push_stroke_line(out, x + 14.5, y + 8.0, x + 9.8, y + 9.8, 1.45, color);
            push_stroke_line(out, x + 9.8, y + 9.8, x + 8.0, y + 14.5, 1.45, color);
            push_stroke_line(out, x + 8.0, y + 14.5, x + 6.2, y + 9.8, 1.45, color);
            push_stroke_line(out, x + 6.2, y + 9.8, x + 1.5, y + 8.0, 1.45, color);
            push_stroke_line(out, x + 1.5, y + 8.0, x + 6.2, y + 6.2, 1.45, color);
            push_stroke_line(out, x + 6.2, y + 6.2, x + 8.0, y + 1.5, 1.45, color);
        }
        // Explore & Dedup: magnifier glass
        2 => {
            push_stroke_circle(out, x + 6.8, y + 6.8, 5.2, sw, color);
            push_stroke_line(out, x + 10.8, y + 10.8, x + 14.4, y + 14.4, sw, color);
        }
        // Lossless migration: box + arrow
        3 => {
            push_stroke_rect(out, x + 1.5, y + 3.0, 13.0, 10.5, 2.5, sw, color);
            push_stroke_line(out, x + 5.0, y + 8.2, x + 11.0, y + 8.2, 1.45, color);
            push_stroke_line(out, x + 8.6, y + 5.8, x + 11.0, y + 8.2, 1.45, color);
            push_stroke_line(out, x + 8.6, y + 10.6, x + 11.0, y + 8.2, 1.45, color);
        }
        // Offline AI: double ring / node
        4 => {
            push_stroke_circle(out, x + 8.0, y + 8.0, 5.8, 1.45, color);
            push_stroke_circle(out, x + 8.0, y + 8.0, 2.2, 1.45, color);
        }
        // Settings: rounded sliders
        _ => {
            push_stroke_line(out, x + 2.0, y + 4.5, x + 14.0, y + 4.5, 1.4, color);
            push_stroke_line(out, x + 2.0, y + 8.0, x + 14.0, y + 8.0, 1.4, color);
            push_stroke_line(out, x + 2.0, y + 11.5, x + 14.0, y + 11.5, 1.4, color);
            push_stroke_circle(out, x + 5.5, y + 4.5, 1.9, 1.5, color);
            push_stroke_circle(out, x + 10.5, y + 8.0, 1.9, 1.5, color);
            push_stroke_circle(out, x + 6.5, y + 11.5, 1.9, 1.5, color);
        }
    }
}

pub fn draw_folder_icon(out: &mut Vec<GlassInstance>, x: f32, y: f32, color: [f32; 4]) {
    // Crisp solid rounded Apple-blue folder glyph
    out.push(GlassInstance {
        rect: [x, y + 1.5, 8.0, 4.5],
        radii: [2.0, 2.0, 0.0, 0.0],
        fill: color,
        border: [0.0; 4],
        glass: [0.0; 4],
        meta: [0.0, 0.0, 0.0, 1.0],
    });
    out.push(GlassInstance {
        rect: [x, y + 3.8, 18.0, 11.2],
        radii: [2.8, 3.0, 3.0, 3.0],
        fill: color,
        border: [1.0, 1.0, 1.0, 0.25],
        glass: [0.0, 0.8, 0.0, 0.0],
        meta: [0.0, 0.0, 0.0, 1.0],
    });
}

pub fn draw_file_icon(out: &mut Vec<GlassInstance>, x: f32, y: f32, color: [f32; 4]) {
    push_stroke_rect(out, x + 2.5, y + 1.0, 12.0, 14.0, 2.5, 1.5, color);
    push_stroke_line(out, x + 5.5, y + 6.0, x + 11.5, y + 6.0, 1.2, color);
    push_stroke_line(out, x + 5.5, y + 9.2, x + 10.5, y + 9.2, 1.2, color);
}

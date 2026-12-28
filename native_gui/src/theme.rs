//! Apple Liquid Glass design system ported faithfully from `ui/index.html`.
//!
//! Renders the exact light/dark color tokens, ambient radial glow mesh canvas,
//! frosted glass cards with specular top highlights, segmented controls, and pill badges
//! purely via egui + GPU (zero HTML, zero WebView2).

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Pos2, Rect, Stroke,
    StrokeKind, Vec2,
};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub canvas: Color32,
    pub sidebar: Color32,
    pub card: Color32,
    pub card_strong: Color32,
    pub subtle: Color32,
    pub hover: Color32,
    pub fg_primary: Color32,
    pub fg_secondary: Color32,
    pub fg_tertiary: Color32,
    #[allow(dead_code)]
    pub hairline: Color32,
    pub hairline_inner: Color32,
    pub hairline_strong: Color32,
    pub specular_top: Color32,
    pub blue: Color32,
    pub blue_soft: Color32,
    pub green: Color32,
    pub green_soft: Color32,
    pub amber: Color32,
    pub amber_soft: Color32,
    pub red: Color32,
    pub red_soft: Color32,
    pub purple: Color32,
    pub slate: Color32,
    pub bar_free: Color32,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            canvas: Color32::from_rgb(0xee, 0xf3, 0xfa),
            sidebar: Color32::from_rgba_unmultiplied(255, 255, 255, 165),
            card: Color32::from_rgba_unmultiplied(255, 255, 255, 198),
            card_strong: Color32::from_rgba_unmultiplied(255, 255, 255, 232),
            subtle: Color32::from_rgba_unmultiplied(120, 130, 155, 28),
            hover: Color32::from_rgba_unmultiplied(0, 122, 255, 16),
            fg_primary: Color32::from_rgb(0x16, 0x18, 0x1d),
            fg_secondary: Color32::from_rgb(0x5a, 0x60, 0x6d),
            fg_tertiary: Color32::from_rgb(0x84, 0x8a, 0x98),
            hairline: Color32::from_rgba_unmultiplied(255, 255, 255, 160),
            hairline_inner: Color32::from_rgba_unmultiplied(15, 23, 42, 20),
            hairline_strong: Color32::from_rgba_unmultiplied(15, 23, 42, 36),
            specular_top: Color32::from_rgba_unmultiplied(255, 255, 255, 235),
            blue: Color32::from_rgb(0x00, 0x7a, 0xff),
            blue_soft: Color32::from_rgba_unmultiplied(0, 122, 255, 30),
            green: Color32::from_rgb(0x34, 0xc7, 0x59),
            green_soft: Color32::from_rgba_unmultiplied(52, 199, 89, 34),
            amber: Color32::from_rgb(0xe8, 0x89, 0x00),
            amber_soft: Color32::from_rgba_unmultiplied(255, 159, 10, 36),
            red: Color32::from_rgb(0xff, 0x3b, 0x30),
            red_soft: Color32::from_rgba_unmultiplied(255, 59, 48, 30),
            purple: Color32::from_rgb(0xaf, 0x52, 0xde),
            slate: Color32::from_rgb(0x64, 0x74, 0x8b),
            bar_free: Color32::from_rgb(0xe2, 0xe6, 0xee),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            canvas: Color32::from_rgb(0x0f, 0x11, 0x18),
            sidebar: Color32::from_rgba_unmultiplied(26, 28, 36, 196),
            card: Color32::from_rgba_unmultiplied(34, 36, 46, 200),
            card_strong: Color32::from_rgba_unmultiplied(40, 42, 54, 232),
            subtle: Color32::from_rgba_unmultiplied(255, 255, 255, 18),
            hover: Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            fg_primary: Color32::from_rgb(0xf5, 0xf5, 0xf7),
            fg_secondary: Color32::from_rgb(0xa8, 0xad, 0xb9),
            fg_tertiary: Color32::from_rgb(0x7e, 0x84, 0x94),
            hairline: Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            hairline_inner: Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            hairline_strong: Color32::from_rgba_unmultiplied(255, 255, 255, 44),
            specular_top: Color32::from_rgba_unmultiplied(255, 255, 255, 46),
            blue: Color32::from_rgb(0x0a, 0x84, 0xff),
            blue_soft: Color32::from_rgba_unmultiplied(10, 132, 255, 50),
            green: Color32::from_rgb(0x30, 0xd1, 0x58),
            green_soft: Color32::from_rgba_unmultiplied(48, 209, 88, 44),
            amber: Color32::from_rgb(0xff, 0x9f, 0x0a),
            amber_soft: Color32::from_rgba_unmultiplied(255, 159, 10, 48),
            red: Color32::from_rgb(0xff, 0x45, 0x3a),
            red_soft: Color32::from_rgba_unmultiplied(255, 69, 58, 44),
            purple: Color32::from_rgb(0xbf, 0x5a, 0xf2),
            slate: Color32::from_rgb(0x7b, 0x8a, 0x9f),
            bar_free: Color32::from_rgb(0x2c, 0x30, 0x3d),
        }
    }

    pub fn segment_color(&self, id: &str) -> Color32 {
        match id {
            "system_reserved" => self.slate,
            "apps_archives" => self.blue,
            "dev_ai" => self.purple,
            "media_video" => self.amber,
            "docs_office" => self.green,
            "cache_temp" => self.red,
            "free" => self.bar_free,
            _ => if self.dark {
                Color32::from_rgb(0x5c, 0x63, 0x73)
            } else {
                Color32::from_rgb(0x8e, 0x8e, 0x93)
            },
        }
    }
}

/// Loads Windows built-in Chinese UI font at runtime so the binary stays tiny (0 MB embedded font).
pub fn load_system_cjk_fonts(ctx: &egui::Context) -> String {
    let mut fonts = FontDefinitions::default();
    let candidates = [
        (r"C:\Windows\Fonts\msyh.ttc", "Microsoft YaHei (msyh.ttc)"),
        (r"C:\Windows\Fonts\msyhl.ttc", "Microsoft YaHei Light"),
        (r"C:\Windows\Fonts\simhei.ttf", "SimHei"),
        (r"C:\Windows\Fonts\simsun.ttc", "SimSun"),
    ];
    let mut loaded_label = "egui default (未找到系统 CJK 字体)".to_string();
    for (path, label) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk_primary".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk_primary".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("cjk_primary".to_owned());
            loaded_label = label.to_string();
            break;
        }
    }
    ctx.set_fonts(fonts);
    loaded_label
}

pub fn apply_visuals(ctx: &egui::Context, p: Palette) {
    let mut v = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = p.card_strong;
    v.window_corner_radius = CornerRadius::same(16);
    v.window_stroke = Stroke::new(1.0_f32, p.hairline_strong);
    v.faint_bg_color = p.subtle;
    v.extreme_bg_color = p.card_strong;
    v.override_text_color = Some(p.fg_primary);
    v.selection.bg_fill = p.blue;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    v.widgets.noninteractive.bg_fill = p.card;
    v.widgets.noninteractive.weak_bg_fill = p.card;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.hairline_inner);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(10);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.fg_primary);

    v.widgets.inactive.bg_fill = p.card_strong;
    v.widgets.inactive.weak_bg_fill = p.card_strong;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.hairline_strong);
    v.widgets.inactive.corner_radius = CornerRadius::same(10);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.fg_primary);

    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.weak_bg_fill = p.card_strong;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.blue);
    v.widgets.hovered.corner_radius = CornerRadius::same(10);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.fg_primary);

    v.widgets.active.bg_fill = p.blue_soft;
    v.widgets.active.weak_bg_fill = p.blue_soft;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.blue);
    v.widgets.active.corner_radius = CornerRadius::same(10);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.blue);

    ctx.set_visuals(v);
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(14);
    ctx.set_style(style);
}

/// Draws the soft iOS Liquid Glass ambient glow mesh matching `body::before` in `index.html`.
pub fn paint_ambient_canvas(painter: &egui::Painter, rect: Rect, p: Palette) {
    painter.rect_filled(rect, 0.0, p.canvas);
    let blobs = if p.dark {
        [
            (0.14, 0.10, 0.44, Color32::from_rgba_unmultiplied(10, 132, 255, 28)),
            (0.86, 0.14, 0.40, Color32::from_rgba_unmultiplied(139, 92, 246, 26)),
            (0.72, 0.88, 0.44, Color32::from_rgba_unmultiplied(16, 185, 129, 18)),
            (0.20, 0.86, 0.36, Color32::from_rgba_unmultiplied(56, 189, 248, 16)),
        ]
    } else {
        [
            (0.12, 0.10, 0.46, Color32::from_rgba_unmultiplied(72, 169, 255, 34)),
            (0.88, 0.12, 0.42, Color32::from_rgba_unmultiplied(167, 139, 250, 30)),
            (0.72, 0.88, 0.44, Color32::from_rgba_unmultiplied(52, 211, 153, 24)),
            (0.18, 0.84, 0.38, Color32::from_rgba_unmultiplied(56, 189, 248, 22)),
        ]
    };
    let max_dim = rect.width().max(rect.height());
    for (fx, fy, fr, base_col) in blobs {
        let center = Pos2::new(rect.left() + rect.width() * fx, rect.top() + rect.height() * fy);
        let r = max_dim * fr;
        for step in (1..=4).rev() {
            let t = step as f32 / 4.0;
            let a = ((base_col.a() as f32) * (1.0 - t * 0.52) * 0.55) as u8;
            let col = Color32::from_rgba_unmultiplied(base_col.r(), base_col.g(), base_col.b(), a);
            painter.circle_filled(center, r * t, col);
        }
    }
}

/// Frosted Liquid Glass card container with soft outer drop shadow + top specular highlight.
pub fn glass_card<R>(
    ui: &mut egui::Ui,
    p: Palette,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let target_w = (ui.available_width() - 36.0).max(120.0);
    let inner = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.hairline_inner))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(egui::Margin::symmetric(18, 16))
        .shadow(egui::Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: if p.dark {
                Color32::from_rgba_unmultiplied(0, 0, 0, 75)
            } else {
                Color32::from_rgba_unmultiplied(31, 41, 74, 18)
            },
        })
        .show(ui, |ui| {
            ui.set_min_width(target_w);
            add_contents(ui)
        });

    let r = inner.response.rect;
    let hi_left = Pos2::new(r.left() + 18.0, r.top() + 1.0);
    let hi_right = Pos2::new(r.right() - 18.0, r.top() + 1.0);
    if hi_right.x > hi_left.x {
        ui.painter()
            .line_segment([hi_left, hi_right], Stroke::new(1.0_f32, p.specular_top));
    }
    inner
}

/// Crisp vector mini folder / file icon (avoids missing glyph boxes in Windows CJK fonts).
pub fn draw_entry_icon(ui: &mut egui::Ui, is_dir: bool, p: Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(16.0, 14.0), egui::Sense::hover());
    if is_dir {
        let tab = Rect::from_min_max(
            Pos2::new(r.left() + 1.0, r.top() + 2.0),
            Pos2::new(r.left() + 7.5, r.top() + 5.0),
        );
        let body = Rect::from_min_max(
            Pos2::new(r.left() + 1.0, r.top() + 4.0),
            Pos2::new(r.right() - 1.0, r.bottom() - 1.0),
        );
        ui.painter().rect_filled(tab, CornerRadius::same(2), p.blue);
        ui.painter().rect_filled(body, CornerRadius::same(3), p.blue);
    } else {
        let doc = Rect::from_min_max(
            Pos2::new(r.left() + 3.0, r.top() + 1.0),
            Pos2::new(r.right() - 3.0, r.bottom() - 1.0),
        );
        ui.painter().rect_filled(doc, CornerRadius::same(2), p.subtle);
        ui.painter().rect_stroke(
            doc,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, p.hairline_strong),
            StrokeKind::Inside,
        );
    }
}

pub fn pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(255))
        .inner_margin(egui::Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.5).strong().color(fg));
        });
}

pub fn primary_button(ui: &mut egui::Ui, label: &str, p: Palette) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).color(Color32::WHITE).strong().size(13.0))
        .fill(p.blue)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(10))
        .min_size(Vec2::new(0.0, 32.0));
    ui.add(btn)
}

pub fn danger_button(ui: &mut egui::Ui, label: &str, p: Palette, enabled: bool) -> egui::Response {
    let fill = if enabled { p.red } else { p.subtle };
    let fg = if enabled { Color32::WHITE } else { p.fg_tertiary };
    let btn = egui::Button::new(egui::RichText::new(label).color(fg).strong().size(13.0))
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(10))
        .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn)
}

pub fn soft_button(ui: &mut egui::Ui, label: &str, p: Palette) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).color(p.fg_primary).size(12.5))
        .fill(p.card_strong)
        .stroke(Stroke::new(1.0_f32, p.hairline_strong))
        .corner_radius(CornerRadius::same(10))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn)
}

pub fn nav_item(ui: &mut egui::Ui, label: &str, active: bool, p: Palette) -> bool {
    let desired = Vec2::new(ui.available_width(), 36.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let bg = if active {
        p.blue
    } else if resp.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    let fg = if active { Color32::WHITE } else { p.fg_primary };
    ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
    ui.painter().text(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        fg,
    );
    resp.clicked()
}

pub fn seg_tab(ui: &mut egui::Ui, label: &str, active: bool, p: Palette) -> bool {
    let btn = egui::Button::new(
        egui::RichText::new(label)
            .size(12.5)
            .strong()
            .color(if active { p.fg_primary } else { p.fg_secondary }),
    )
    .fill(if active { p.card_strong } else { Color32::TRANSPARENT })
    .stroke(if active {
        Stroke::new(1.0_f32, p.hairline_strong)
    } else {
        Stroke::NONE
    })
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(0.0, 28.0));
    ui.add(btn).clicked()
}

pub fn draw_segmented_bar(ui: &mut egui::Ui, height: f32, segments: &[(&str, f32)], p: Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(8), p.bar_free);
    let mut x = rect.left();
    let total_w = rect.width();
    for (i, (id, pct)) in segments.iter().enumerate() {
        if *pct <= 0.25 {
            continue;
        }
        let w = (total_w * (*pct / 100.0)).max(4.0);
        let right = if i + 1 == segments.len() {
            rect.right()
        } else {
            (x + w).min(rect.right())
        };
        if right <= x {
            continue;
        }
        let seg_r = Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(right, rect.bottom()));
        let col = p.segment_color(id);
        let cr = if i == 0 && right >= rect.right() - 1.0 {
            CornerRadius::same(8)
        } else if i == 0 {
            CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }
        } else if right >= rect.right() - 1.0 {
            CornerRadius { nw: 0, sw: 0, ne: 8, se: 8 }
        } else {
            CornerRadius::same(0)
        };
        ui.painter().rect_filled(seg_r, cr, col);
        if right < rect.right() - 1.0 {
            ui.painter().line_segment(
                [Pos2::new(right, rect.top()), Pos2::new(right, rect.bottom())],
                Stroke::new(1.5_f32, p.card_strong),
            );
        }
        x = right;
    }
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, p.hairline_inner), StrokeKind::Inside);
}

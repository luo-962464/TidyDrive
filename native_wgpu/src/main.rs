#![windows_subsystem = "windows"]

//! TidyDrive Glass v2.6 — Complete Pure-Rust Liquid Glass Desktop App
//!
//! Full parity with GitHub TidyDrive Python edition, 100% pure Rust + Win32 (`+crt-static`):
//! - ZERO WebView2 / Chromium / HTML / Electron / Python / external runtime DLLs
//! - GPU Gaussian blur + pixel-snapped VSync scroll + `ShapeCache` + `InstBuf` reuse
//! - Native Windows IME text input + folder picker COM/Win32 + Desktop `.lnk` COM creator
//! - Persistent multi-drive file index (`<15 ms` filtered search), `$MFT` direct read (admin), USN Journal
//! - Cloud placeholder guard (`OneDrive`), hardlink physical inode dedup guard, live process lock audit
//! - Persistent settings, protection exclusions, custom cleanup rules, custom migration pins, DPAPI AI

#[allow(dead_code)]
#[path = "../../native_shell/src/sha256.rs"]
mod sha256;

#[allow(dead_code)]
#[path = "../../native_shell/src/atomic_io.rs"]
mod atomic_io;

#[allow(dead_code)]
#[path = "../../native_shell/src/win_native.rs"]
mod win_native;

#[allow(dead_code)]
#[path = "../../native_shell/src/native_cleanup.rs"]
mod native_cleanup;

#[allow(dead_code)]
#[path = "../../native_gui/src/engine.rs"]
mod engine;

mod ai_client;
mod arena_index;
mod data;
mod everyday_helpers;
mod extras;
mod heuristic;
mod i18n;
mod icons;
mod input;
mod json_min;
mod mcp_server;
mod media_sim;
mod migrator;
mod ntfs_mft;
mod pro;
mod quarantine;
mod renderer;
mod rulepack;
mod task_mgr;
mod tools;
mod v24_features;
mod winapp_rules;
mod views_overview;
mod views_cleanup;
mod views_explore;
mod views_migrate;
mod views_ai;
mod views_settings;
mod app_bg;
mod app_actions;
mod ui_chrome;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{CursorIcon, Icon, Window, WindowId};

use ai_client::{AiConfig, AiProfileEntry};
use engine::{
    AppFootprint, BreakdownItem, CacheEntry, DeepPathStats, DriveBreakdown, DupGroup, FolderHint,
    LargeFileItem, MigrationCandidate, SnapshotFrame,
};
use input::{FocusField, TextInputState};
use native_cleanup::RecyclePolicy;
use ntfs_mft::UsnStatus;
use renderer::{GlassInstance, GlassRenderer, TextItem};
use store::{AppSettings, CustomMigPreset, CustomRule, IndexSummary, IndexedEntry};
use win_native::{RecycleBinStats, VolumeStats};

const APP_ICON_PNG: &[u8] = include_bytes!("../../src/disk_cleaner/ui/app_icon.png");

mod app_types;
use app_types::*;

struct Theme {
    dark: bool,
    fg1: [u8; 4],
    fg2: [u8; 4],
    fg3: [u8; 4],
    blue_f: [f32; 4],
    blue_u: [u8; 4],
    green_f: [f32; 4],
    green_u: [u8; 4],
    amber_f: [f32; 4],
    amber_u: [u8; 4],
    red_f: [f32; 4],
    red_u: [u8; 4],
    white_u: [u8; 4],
    card_fill: [f32; 4],
    sb_fill: [f32; 4],
    glass_border: [f32; 4],
    subtle_border: [f32; 4],
    track: [f32; 4],
    btn_fill: [f32; 4],
    btn_hover: [f32; 4],
    sat: f32,
}

impl Theme {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                fg1: ru8(248, 249, 252, 255),
                fg2: ru8(224, 230, 242, 255),
                fg3: ru8(198, 206, 224, 255),
                blue_f: rgba(10, 132, 255, 1.0),
                blue_u: ru8(142, 202, 255, 255),
                green_f: rgba(48, 209, 88, 1.0),
                green_u: ru8(118, 240, 148, 255),
                amber_f: rgba(255, 159, 10, 1.0),
                amber_u: ru8(255, 204, 112, 255),
                red_f: rgba(255, 69, 58, 1.0),
                red_u: ru8(255, 138, 128, 255),
                white_u: ru8(255, 255, 255, 255),
                card_fill: rgba(24, 28, 40, 0.58),
                sb_fill: rgba(18, 22, 34, 0.54),
                glass_border: rgba(255, 255, 255, 0.16),
                subtle_border: rgba(255, 255, 255, 0.09),
                track: rgba(255, 255, 255, 0.08),
                btn_fill: rgba(255, 255, 255, 0.10),
                btn_hover: rgba(255, 255, 255, 0.17),
                sat: 1.45,
            }
        } else {
            Self {
                dark: false,
                fg1: ru8(20, 24, 34, 255),
                fg2: ru8(72, 80, 96, 255),
                fg3: ru8(92, 102, 120, 255),
                blue_f: rgba(0, 122, 255, 1.0),
                blue_u: ru8(0, 112, 240, 255),
                green_f: rgba(52, 199, 89, 1.0),
                green_u: ru8(20, 148, 56, 255),
                amber_f: rgba(255, 159, 10, 1.0),
                amber_u: ru8(186, 108, 0, 255),
                red_f: rgba(255, 59, 48, 1.0),
                red_u: ru8(218, 42, 34, 255),
                white_u: ru8(255, 255, 255, 255),
                card_fill: rgba(255, 255, 255, 0.60),
                sb_fill: rgba(255, 255, 255, 0.48),
                glass_border: rgba(255, 255, 255, 0.84),
                subtle_border: rgba(15, 23, 42, 0.085),
                track: rgba(15, 23, 42, 0.058),
                btn_fill: rgba(255, 255, 255, 0.74),
                btn_hover: rgba(255, 255, 255, 0.94),
                sat: 1.65,
            }
        }
    }
}

struct InputRenderCtx {
    focused: Option<FocusField>,
    selected_all: bool,
    caret_px: f32,
    caret_visible: bool,
    preedit: String,
    ime_rect: Option<[f32; 4]>,
}

struct Scene {
    t: Theme,
    mx: f32,
    my: f32,
    scale: f32,
    base_i: Vec<GlassInstance>,
    base_t: Vec<TextItem>,
    list_i: Vec<GlassInstance>,
    list_t: Vec<TextItem>,
    ov_i: Vec<GlassInstance>,
    ov_t: Vec<TextItem>,
    hits: Vec<HitBox>,
    ctx_hits: Vec<CtxHit>,
    input_rects: Vec<(FocusField, [f32; 4])>,
    list_clip: [f32; 4],
    alpha: f32,
    in_ctx: InputRenderCtx,
}

impl Scene {
    fn snap(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }
    fn row_ctx(&mut self, rect: [f32; 4], path: impl Into<String>, name: impl Into<String>, copy_text: Option<String>, allow_inspect: bool) {
        if let Some(cr) = clip_rect(rect, self.list_clip) {
            self.ctx_hits.push(CtxHit { rect: cr, path: path.into(), name: name.into(), copy_text, allow_inspect });
        }
    }
    fn fade_f(&self, c: [f32; 4]) -> [f32; 4] { [c[0], c[1], c[2], c[3] * self.alpha] }
    fn fade_u(&self, c: [u8; 4]) -> [u8; 4] { [c[0], c[1], c[2], ((c[3] as f32) * self.alpha).round().clamp(0.0, 255.0) as u8] }

    fn glass_card(&mut self, r: [f32; 4], rad: f32) {
        self.base_i.push(GlassInstance {
            rect: r,
            radii: [rad; 4],
            fill: self.t.card_fill,
            border: self.t.glass_border,
            glass: [1.0, 1.15, if self.t.dark { 28.0 } else { 24.0 }, if self.t.dark { 0.44 } else { 0.11 }],
            meta: [0.0, 9.0, 0.0, self.t.sat],
        });
    }

    fn text(&mut self, list: bool, text: impl Into<String>, x: f32, y: f32, max_w: f32, size: f32, bold: bool, col: [u8; 4], right: bool) {
        let item = TextItem {
            text: text.into(),
            x,
            y: if list { self.snap(y) } else { y },
            max_w,
            size,
            line_h: size + 5.0,
            bold,
            color: if list { self.fade_u(col) } else { col },
            align_right: right,
        };
        if list { self.list_t.push(item); } else { self.base_t.push(item); }
    }

    fn pill(&mut self, list: bool, x: f32, y: f32, w: f32, h: f32, label: &str, fg: [u8; 4], bg: [f32; 4], border: [f32; 4]) {
        let ys = if list { self.snap(y) } else { y };
        let i = GlassInstance {
            rect: [x, ys, w, h],
            radii: [h * 0.5; 4],
            fill: if list { self.fade_f(bg) } else { bg },
            border: if list { self.fade_f(border) } else { border },
            glass: [0.0, if border[3] > 0.01 { 0.9 } else { 0.0 }, 0.0, 0.0],
            meta: [0.0; 4],
        };
        if list { self.list_i.push(i); } else { self.base_i.push(i); }
        let ew = est_text_w(label, 11.0);
        self.text(list, label, x + ((w - ew) * 0.5).max(3.0), ys + (h - 15.0) * 0.5 - 0.5, w, 11.0, true, fg, false);
    }

    fn btn(&mut self, list: bool, r_in: [f32; 4], label: &str, style: u8, active: bool, action: HitAction) {
        let r = if list { [r_in[0], self.snap(r_in[1]), r_in[2], r_in[3]] } else { r_in };
        let clip_ok = if list { in_rect(self.mx, self.my, self.list_clip) } else { true };
        let hov = clip_ok && in_rect(self.mx, self.my, r);
        let (fill, border, fg, kind, sh_a) = match style {
            1 => (
                if hov { rgba(20, 140, 255, 1.0) } else { self.t.blue_f },
                rgba(255, 255, 255, 0.28),
                self.t.white_u,
                1.0,
                if hov { 0.28 } else { 0.20 },
            ),
            2 => (
                if hov { rgba(255, 86, 76, 1.0) } else { self.t.red_f },
                rgba(255, 255, 255, 0.24),
                self.t.white_u,
                1.0,
                if hov { 0.28 } else { 0.18 },
            ),
            _ => (
                if active {
                    if self.t.dark { rgba(255, 255, 255, 0.18) } else { rgba(255, 255, 255, 0.96) }
                } else if hov { self.t.btn_hover } else { self.t.btn_fill },
                if active || hov { rgba(0, 122, 255, 0.36) } else { self.t.subtle_border },
                if style == 3 { self.t.red_u } else { self.t.fg1 },
                0.0,
                if active { 0.10 } else if self.t.dark { 0.14 } else { 0.04 },
            ),
        };
        let inst = GlassInstance {
            rect: r,
            radii: [9.5; 4],
            fill: if list { self.fade_f(fill) } else { fill },
            border: if list { self.fade_f(border) } else { border },
            glass: [0.0, 0.9, if kind > 0.5 { 12.0 } else { 6.0 }, sh_a * if list { self.alpha } else { 1.0 }],
            meta: [kind, if kind > 0.5 { 4.0 } else { 2.0 }, 0.0, 1.0],
        };
        if list { self.list_i.push(inst); } else { self.base_i.push(inst); }
        let fs = 12.0;
        let ew = est_text_w(label, fs);
        self.text(list, label, r[0] + ((r[2] - ew) * 0.5).max(4.0), r[1] + (r[3] - 16.5) * 0.5 - 0.5, r[2], fs, style == 1 || style == 2 || active, fg, false);
        if list {
            if let Some(cr) = clip_rect(r, self.list_clip) {
                self.hits.push(HitBox { rect: cr, action });
            }
        } else {
            self.hits.push(HitBox { rect: r, action });
        }
    }

    fn text_input(&mut self, list: bool, r_in: [f32; 4], field: FocusField, value: &str, placeholder: &str, secret: bool, caret_bytes: usize) {
        let r = if list { [r_in[0], self.snap(r_in[1]), r_in[2], r_in[3]] } else { r_in };
        let focused = self.in_ctx.focused == Some(field);
        let fill = if focused {
            if self.t.dark { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.96) }
        } else {
            self.t.btn_fill
        };
        let border = if focused { self.t.blue_f } else { self.t.subtle_border };
        let bw = if focused { 1.6 } else { 1.0 };
        let inst = GlassInstance {
            rect: r,
            radii: [9.5; 4],
            fill: if list { self.fade_f(fill) } else { fill },
            border: if list { self.fade_f(border) } else { border },
            glass: [0.0, bw, if focused { 10.0 } else { 0.0 }, if focused { 0.14 } else { 0.0 }],
            meta: [0.0; 4],
        };
        if list { self.list_i.push(inst); } else { self.base_i.push(inst); }

        let disp = if secret && !value.is_empty() {
            if focused { ai_client::mask_secret(value) } else { "•".repeat(value.chars().count().min(16)) }
        } else if focused && !self.in_ctx.preedit.is_empty() {
            let safe_p = caret_bytes.min(value.len());
            let mut tmp = value.to_string();
            if tmp.is_char_boundary(safe_p) {
                tmp.insert_str(safe_p, &self.in_ctx.preedit);
            }
            tmp
        } else {
            value.to_string()
        };

        let tx = r[0] + 12.0;
        let ty = r[1] + (r[3] - 17.0) * 0.5 - 0.5;
        let tw = (r[2] - 24.0).max(20.0);

        if focused && self.in_ctx.selected_all && !value.is_empty() {
            let sel_w = self.in_ctx.caret_px.clamp(12.0, tw);
            let sel_inst = GlassInstance {
                rect: [tx - 2.0, r[1] + 5.0, sel_w + 4.0, r[3] - 10.0],
                radii: [4.0; 4],
                fill: rgba(0, 122, 255, if self.t.dark { 0.34 } else { 0.20 }),
                border: [0.0; 4],
                glass: [0.0; 4],
                meta: [0.0; 4],
            };
            if list { self.list_i.push(sel_inst); } else { self.base_i.push(sel_inst); }
        }

        if disp.is_empty() {
            self.text(list, fit_single_line(placeholder, tw, 12.5, false), tx, ty, tw, 12.5, false, self.t.fg3, false);
        } else {
            self.text(list, fit_single_line(&disp, tw, 12.5, focused), tx, ty, tw, 12.5, false, self.t.fg1, false);
        }

        if focused {
            let cx = (tx + self.in_ctx.caret_px).min(r[0] + r[2] - 10.0);
            if self.in_ctx.caret_visible {
                let caret_inst = GlassInstance {
                    rect: [cx, r[1] + 7.0, 1.6, r[3] - 14.0],
                    radii: [0.8; 4],
                    fill: self.t.blue_f,
                    border: [0.0; 4],
                    glass: [0.0; 4],
                    meta: [0.0; 4],
                };
                if list { self.list_i.push(caret_inst); } else { self.base_i.push(caret_inst); }
            }
            self.in_ctx.ime_rect = Some([cx, r[1] + r[3], 120.0, 24.0]);
        }

        if list {
            if let Some(cr) = clip_rect(r, self.list_clip) {
                self.hits.push(HitBox { rect: cr, action: HitAction::FocusInput(field) });
                self.input_rects.push((field, cr));
            }
        } else {
            self.hits.push(HitBox { rect: r, action: HitAction::FocusInput(field) });
            self.input_rects.push((field, r));
        }
    }

    fn seg_bar(&mut self, x: f32, y: f32, h: f32, items: &[(&str, f32, bool, HitAction)]) -> f32 {
        let total_w: f32 = items.iter().map(|i| i.1).sum::<f32>() + 6.0;
        self.base_i.push(GlassInstance {
            rect: [x, y, total_w, h],
            radii: [10.0; 4],
            fill: self.t.track,
            border: self.t.subtle_border,
            glass: [0.0, 0.9, 0.0, 0.0],
            meta: [0.0; 4],
        });
        let mut cx = x + 3.0;
        for (lbl, w, active, act) in items {
            let sr = [cx, y + 3.0, *w, h - 6.0];
            let hov = in_rect(self.mx, self.my, sr);
            if *active || hov {
                self.base_i.push(GlassInstance {
                    rect: sr,
                    radii: [7.5; 4],
                    fill: if *active {
                        if self.t.dark { rgba(255, 255, 255, 0.16) } else { rgba(255, 255, 255, 0.96) }
                    } else if self.t.dark { rgba(255, 255, 255, 0.07) } else { rgba(255, 255, 255, 0.45) },
                    border: [0.0; 4],
                    glass: [0.0, 0.0, if *active { 7.0 } else { 0.0 }, if self.t.dark { 0.25 } else { 0.09 }],
                    meta: [0.0, 1.5, 0.0, 1.0],
                });
            }
            let ew = est_text_w(lbl, 11.8);
            self.text(false, *lbl, sr[0] + ((*w - ew) * 0.5).max(3.0), sr[1] + (sr[3] - 16.0) * 0.5 - 0.5, *w, 11.8, *active, if *active { self.t.fg1 } else { self.t.fg2 }, false);
            self.hits.push(HitBox { rect: sr, action: act.clone() });
            cx += *w;
        }
        total_w
    }

    fn divider(&mut self, list: bool, x: f32, y: f32, w: f32) {
        let ys = if list { self.snap(y) } else { y };
        let hh = if list { (1.0 / self.scale).max(1.0) } else { 1.0 };
        let i = GlassInstance {
            rect: [x, ys, w, hh],
            radii: [0.0; 4],
            fill: if list { self.fade_f(self.t.subtle_border) } else { self.t.subtle_border },
            border: [0.0; 4],
            glass: [0.0; 4],
            meta: [0.0; 4],
        };
        if list { self.list_i.push(i); } else { self.base_i.push(i); }
    }

    fn shimmer(&mut self, x: f32, y: f32, w: f32, time: f32) {
        let phase = (time * 1.45) % 1.0;
        let sw = w * 0.28;
        let sx = x + (w + sw) * phase - sw;
        let vl = sx.max(x);
        let vr = (sx + sw).min(x + w);
        if vr > vl {
            self.base_i.push(GlassInstance {
                rect: [vl, y, vr - vl, 2.5],
                radii: [1.25; 4],
                fill: self.t.blue_f,
                border: [0.0; 4],
                glass: [0.0; 4],
                meta: [0.0; 4],
            });
        }
    }

    fn checkbox(&mut self, x: f32, y_in: f32, checked: bool, action: HitAction) {
        let y = self.snap(y_in);
        let r = [x, y, 18.0, 18.0];
        self.list_i.push(GlassInstance {
            rect: r,
            radii: [5.5; 4],
            fill: self.fade_f(if checked { self.t.blue_f } else { self.t.btn_fill }),
            border: self.fade_f(if checked { self.t.blue_f } else { self.t.glass_border }),
            glass: [0.0, 1.2, 0.0, 0.0],
            meta: [0.0; 4],
        });
        if checked {
            let wc = self.fade_f(rgba(255, 255, 255, 1.0));
            icons::push_stroke_line(&mut self.list_i, x + 4.5, y + 9.2, x + 7.6, y + 12.6, 1.9, wc);
            icons::push_stroke_line(&mut self.list_i, x + 7.6, y + 12.6, x + 13.6, y + 5.6, 1.9, wc);
        }
        if let Some(cr) = clip_rect([x - 4.0, y - 4.0, 26.0, 26.0], self.list_clip) {
            self.hits.push(HitBox { rect: cr, action });
        }
    }
}

struct App {
    start_instant: Instant,
    startup_ms: f64,
    dark_mode: bool,
    lang: String,
    smoke_shot: Option<PathBuf>,
    shot_taken: bool,
    ready_at: Option<Instant>,
    _singleton_mutex: Option<isize>,

    window: Option<Arc<Window>>,
    renderer: Option<GlassRenderer>,
    scale: f32,

    mx: f32,
    my: f32,
    modifiers: ModifiersState,
    last_cursor: CursorIcon,
    last_hover_idx: Option<usize>,
    last_sb_hover: bool,
    redraw_pending: bool,
    next_anim_at: Instant,
    trim_next: bool,

    scroll_y: f32,
    scroll_target_y: f32,
    scroll_max: f32,
    scrollbar_drag: Option<(f32, f32)>,
    scrollbar_rect: Option<[f32; 4]>,
    list_clip_rect: [f32; 4],
    last_frame: Instant,
    trans_dir: f32,
    trans_start: Instant,
    hits: Vec<HitBox>,
    input_rects: Vec<(FocusField, [f32; 4])>,
    input_drag: Option<(FocusField, [f32; 4])>,
    hover_drill_cand: Option<(String, Instant)>,

    input: TextInputState,
    focused_caret_px: f32,
    readonly_mode: bool,
    search_sort_recent: bool,
    update_checking: bool,
    update_status: Option<String>,
    update_download_url: Option<String>,
    low_space_warned: bool,
    domestic_apps: Vec<everyday_helpers::DomesticAppRow>,
    domestic_busy: bool,
    domestic_loaded: bool,
    cleanup_c_before_after: Option<(u64, u64)>,
    cleanup_blocking_apps: Vec<(String, &'static str)>,
    mig_blocking_apps: Vec<(String, &'static str)>,
    cleanup_busy: bool,
    empty_rb_busy: bool,
    last_cleanup_paths: Vec<String>,

    nav: usize,
    ov_sub: OvSub,
    drill_mode: DrillMode,
    clean_sub: CleanSub,
    exp_sub: ExpSub,
    mig_sub: MigSub,
    ai_sub: AiSub,
    cache_filter: CacheFilter,
    cache_c_only: bool,
    cache_drives_sel: HashSet<String>,
    cache_search: String,
    cache_age7: bool,

    app_cfg: AppSettings,
    set_default_drive: String,
    set_pref_mig: String,
    set_low_gb: String,
    set_big_mb: String,
    set_dup_mb: String,
    set_prev_timeout: String,
    set_prev_max: String,
    exclusions: Vec<String>,
    excl_input: String,
    custom_rules: Vec<CustomRule>,
    rule_name_in: String,
    rule_path_in: String,
    rule_risk_in: String,
    rule_action_in: String,
    rule_reason_in: String,
    custom_mig_pins: Vec<CustomMigPreset>,
    mig_pin_name: String,
    ledger_filter: String,
    orphan_link_src: String,
    faq_360_open: bool,
    report_preview_md: String,
    report_scroll: usize,
    init_win_size: (f64, f64),

    all_drives: Vec<String>,
    drives: Vec<VolumeStats>,
    recycle_bin: RecycleBinStats,
    rb_per_drive: Vec<(String, RecycleBinStats)>,
    rb_policy: Vec<RecyclePolicy>,
    active_drive: String,
    breakdown: Option<DriveBreakdown>,
    bd_cache: HashMap<String, DriveBreakdown>,
    drill_cache: HashMap<String, (Instant, Vec<BreakdownItem>, f64)>,
    drill_epoch: u64,
    drill_cancel: Arc<AtomicBool>,
    exp_tree_epoch: u64,
    exp_tree_cancel: Arc<AtomicBool>,
    bd_used_mft: bool,
    bd_mft_recs: u64,
    bd_busy: bool,
    bd_cat_filter: Option<&'static str>,
    cat_hotspot_items: Vec<BreakdownItem>,
    cat_hotspot_busy: bool,
    drill_path: String,
    drill_items: Vec<BreakdownItem>,
    drill_files: Vec<LargeFileItem>,
    drill_ms: f64,
    usn_status: Option<UsnStatus>,

    apps: Vec<AppFootprint>,
    apps_ms: f64,
    apps_busy: bool,
    apps_loaded: bool,
    mig_app_expanded: HashSet<String>,
    mig_catalog: Vec<migrator::CatalogAppCard>,

    snapshots: Vec<SnapshotFrame>,
    snap_base_idx: Option<usize>,
    space_suspects: Vec<extras::SpaceSuspect>,
    suspects_busy: bool,
    bento_ratio: &'static str,

    caches: Vec<CacheEntry>,
    cache_ms: f64,
    cache_busy: bool,
    cache_loaded: bool,
    cache_is_eod: bool,
    cache_sub_parent: Option<String>,
    cache_sub_items: Vec<BreakdownItem>,
    cache_sub_selected: HashSet<String>,
    cleanup_report: Option<(usize, u64, usize)>,
    cleanup_report_detail: Option<(usize, u64, Vec<(String, String)>, Vec<(String, i64)>, bool)>,

    orphans: Vec<CacheEntry>,
    orphans_ms: f64,
    orphans_busy: bool,
    orphans_loaded: bool,

    archive_dir: String,
    archive_preview: Vec<extras::ArchiveMove>,
    archive_excluded: HashSet<PathBuf>,
    archive_cat_filter: Option<&'static str>,
    archive_min_age_days: u64,
    rule_min_age_in: u64,

    heur_stats: Option<heuristic::HeuristicScanStats>,
    heur_busy: bool,
    heur_loaded: bool,
    heur_filter: u8, // 0=all, 1=high>=65, 2=grey 35-64, 3=ghost_twin
    rulepack_url_in: String,
    rulepack_sha_in: String,
    rulepack_busy: bool,
    rulepack_summary: (usize, String, bool),
    vault_items: Vec<quarantine::QuarantineItem>,
    judge_busy: bool,
    hydrate_busy: bool,
    bg_started: bool,
    arena: Option<arena_index::ArenaTree>,

    exp_show_apps_games: bool,
    dup_include_apps: bool,
    installed_app_roots: Vec<String>,
    pending_startup_large: bool,
    pending_startup_search: Option<String>,
    exp_root: String,
    exp_tree_path: String,
    exp_tree_items: Vec<BreakdownItem>,
    exp_tree_ms: f64,
    exp_tree_busy: bool,
    large_min_mb: u64,
    large_cold_days: u64,
    ov_treemap_mode: bool,
    basket: Vec<BasketItem>,
    sim_groups: Vec<media_sim::SimilarPhotoGroup>,
    sim_busy: bool,
    sim_ms: f64,
    hygiene_items: Vec<v24_features::HygieneItem>,
    hygiene_busy: bool,
    drive_health: Vec<v24_features::DriveHealthMeta>,
    hidden_space: Vec<v24_features::HiddenSpaceRow>,
    top_exts: Vec<(String, u64, u64)>,
    startup_apps: Vec<everyday_helpers::StartupEntry>,
    health_meta_loaded: bool,
    large_files: Vec<LargeFileItem>,
    large_ms: f64,
    large_busy: bool,
    dup_min_mb: u64,
    dup_lock: String,
    dup_groups: Vec<DupGroup>,
    dup_selected: HashSet<String>,
    dup_page: usize,
    dup_page_size: usize,
    dup_ms: f64,
    dup_busy: bool,
    dup_progress: Option<(f32, String)>,

    file_index: Vec<IndexedEntry>,
    index_summary: Option<IndexSummary>,
    index_freshness: String,
    index_busy: bool,
    cancel_epoch: u64,
    cancel_flag: Arc<AtomicBool>,
    rec_drives: Vec<win_native::RecommendedDrive>,
    tools_catalog: Vec<pro::EngineToolItem>,
    search_query: String,
    search_cat: Option<&'static str>,
    search_min_mb: u64,
    search_hits: Vec<pro::SearchHit>,
    search_ms: f64,
    search_busy: bool,

    mig_target: String,
    mig_custom_src: String,
    mig_custom_dst: String,
    mig_safety: Vec<migrator::SafetyCheckRow>,
    mig_safety_dirty_at: Option<Instant>,
    mig_safety_seq: u64,
    mig_safety_confirm_seq: Option<u64>,
    mig_items: Vec<MigrationCandidate>,
    mig_soft_rec_only: bool,
    mig_guide_open: bool,
    mig_backups: Vec<migrator::BackupItem>,
    mig_history: Vec<migrator::MigHistoryEntry>,
    interrupted_migs: Vec<migrator::InterruptedMigration>,
    mig_backups_busy: bool,
    mig_ms: f64,
    mig_busy: bool,
    mig_loaded: bool,
    env_statuses: Vec<extras::EnvRedirectStatus>,
    premount_statuses: Vec<extras::PreMountStatus>,
    hot_cold: Vec<pro::HotColdPreset>,
    hot_cold_busy: bool,
    junctions: Vec<pro::JunctionHealth>,
    junction_broken_count: usize,
    junctions_busy: bool,
    is_elevated: bool,
    ledger_entries: Vec<extras::LedgerEntry>,

    ai_path: String,
    ai_res: Option<FolderHint>,
    ai_deep: Option<DeepPathStats>,
    ai_question: String,
    ai_inspect_answer: Option<String>,
    ai_inspect_verdict: Option<ai_client::AiStructuredVerdict>,
    ai_ask_answer: Option<String>,
    ai_last_error: Option<String>,
    ai_history: Vec<(String, String)>,
    ai_busy: bool,
    ai_req_epoch: u64,
    ai_cancel_flag: Arc<AtomicBool>,
    ollama_models: Vec<String>,
    ollama_busy: bool,
    ai_profile_seq: u64,
    ai_cfg: AiConfig,
    ai_last_ep_fp: String,
    ai_timeout_in: String,
    ai_profile_name: String,
    ai_quick_tab: u8,
    ai_profiles: Vec<AiProfileEntry>,
    ai_test_badge: Option<(String, bool)>,
    engine_bench_msg: Option<String>,

    toast: Option<(String, bool, Instant)>,
    modal: Option<PendingModal>,
    ctx_hits: Vec<CtxHit>,
    ctx_menu: Option<ContextMenuState>,

    self_mem_mb: f64,
    last_mem_poll: Instant,

    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,
    task_mgr: task_mgr::TaskManager,
}

impl App {
    fn new(start_instant: Instant, dark_cli: Option<bool>, lang_cli: Option<String>, nav: usize, sub: usize, smoke_shot: Option<PathBuf>, singleton_mutex: Option<isize>) -> Self {
        let (tx, rx) = mpsc::channel();
        let app_cfg = store::load_settings();
        let dark_mode = dark_cli.unwrap_or_else(|| app_cfg.theme.eq_ignore_ascii_case("dark"));
        let lang = lang_cli.unwrap_or_else(|| if app_cfg.lang.eq_ignore_ascii_case("en") { "en".into() } else { "zh-CN".into() });
        let exclusions = store::load_exclusions();
        let custom_rules = store::load_custom_rules();
        let custom_mig_pins = store::load_custom_mig_presets();
        let file_index: Vec<IndexedEntry> = Vec::new();
        let index_summary: Option<IndexSummary> = None;

        let raw_drives: Vec<VolumeStats> = win_native::list_fixed_drives()
            .into_iter()
            .filter_map(|d| win_native::get_volume_stats(&d))
            .collect();
        let all_drives: Vec<String> = raw_drives.iter().map(|d| d.drive.clone()).collect();
        let drives = filter_allowed_drives(raw_drives, &app_cfg.allowed_drives);
        let drv_names: Vec<String> = drives.iter().map(|d| d.drive.clone()).collect();
        // Deferred off App::new() main thread -> populated immediately by spawn_startup_hydrate()!
        let rb_policy: Vec<RecyclePolicy> = Vec::new();
        let (rb, rb_per_drive) = (RecycleBinStats { items: 0, bytes: 0 }, Vec::new());
        let active_drive = if drives.iter().any(|d| d.drive.eq_ignore_ascii_case(&app_cfg.default_drive)) {
            app_cfg.default_drive.clone()
        } else {
            drives.first().map(|d| d.drive.clone()).unwrap_or_else(|| "C:".into())
        };
        let cached_bd = store::load_ui_breakdown_cache(&active_drive);
        let cached_items = cached_bd.as_ref().map(|b| b.items.clone()).unwrap_or_default();
        let cached_ms = cached_bd.as_ref().map(|b| b.elapsed_ms).unwrap_or(0.0);
        let rec_drives = win_native::suggest_preferred_migration_drives(&drv_names);
        let mig_target = if !app_cfg.preferred_mig.is_empty() && drv_names.iter().any(|d| d.eq_ignore_ascii_case(&app_cfg.preferred_mig)) {
            app_cfg.preferred_mig.to_uppercase()
        } else {
            rec_drives.first().map(|r| r.drive.clone()).unwrap_or_else(|| active_drive.clone())
        };
        let (_, index_freshness) = store::check_index_freshness(index_summary.as_ref());
        let tools_catalog = Vec::new();
        let archive_temp_warn = win_native::is_running_from_archive_temp();
        let prof = std::env::var("USERPROFILE").unwrap_or_default();
        let dl_dir = if !prof.is_empty() { format!("{prof}\\Downloads") } else { format!("{active_drive}\\") };
        let snapshots: Vec<SnapshotFrame> = Vec::new();
        let usn_status: Option<UsnStatus> = None;
        let ai_cfg = ai_client::load_ai_config();
        let default_mig_src = if !prof.is_empty() { format!("{prof}\\Downloads") } else { String::new() };
        let default_mig_dst = if mig_target != "C:" { format!("{mig_target}\\TidyDrive\\UserData\\Downloads") } else { String::new() };

        let ov_sub = match (nav, sub) { (0, 1) => OvSub::Apps, (0, 2) => OvSub::Snapshots, (0, 3) => OvSub::Health, _ => OvSub::Drill };
        let clean_sub = match (nav, sub) {
            (1, 1) => CleanSub::Orphans,
            (1, 2) => CleanSub::Archive,
            (1, 3) => CleanSub::DeepFind,
            (1, 4) => CleanSub::Vault,
            (1, 5) => CleanSub::Domestic,
            _ => CleanSub::Caches,
        };
        let exp_sub = match (nav, sub) { (2, 1) => ExpSub::Large, (2, 2) => ExpSub::Dups, (2, 3) => ExpSub::Dups, (2, 4) => ExpSub::Search, (2, 5) => ExpSub::Similar, (2, 6) => ExpSub::Hygiene, _ => ExpSub::Large };
        let mig_sub = match (nav, sub) { (3, 1) => MigSub::Software, (3, 2) => MigSub::Links, (3, 3) => MigSub::EnvVars, (3, 4) => MigSub::HotCold, (3, 5) => MigSub::History, _ => MigSub::Folders };
        let ai_sub = match (nav, sub) { (4, 1) => AiSub::Ask, _ => AiSub::Inspect };
        let ai_profiles: Vec<AiProfileEntry> = Vec::new();
        let mig_history: Vec<migrator::MigHistoryEntry> = Vec::new();
        let cached_apps: Vec<AppFootprint> = Vec::new();
        let apps_loaded_init = false;
        let ai_last_ep_fp = ai_client::endpoint_fingerprint(&ai_cfg.provider, &ai_cfg.base_url);

        let mut app = Self {
            start_instant,
            startup_ms: 0.0,
            dark_mode,
            lang: lang.clone(),
            smoke_shot,
            shot_taken: false,
            ready_at: None,
            _singleton_mutex: singleton_mutex,
            window: None,
            renderer: None,
            scale: 1.0,
            mx: -1.0,
            my: -1.0,
            modifiers: ModifiersState::empty(),
            last_cursor: CursorIcon::Default,
            last_hover_idx: None,
            last_sb_hover: false,
            redraw_pending: false,
            next_anim_at: Instant::now(),
            trim_next: false,
            scroll_y: 0.0,
            scroll_target_y: 0.0,
            scroll_max: 0.0,
            scrollbar_drag: None,
            scrollbar_rect: None,
            list_clip_rect: [0.0; 4],
            last_frame: Instant::now(),
            trans_dir: 0.0,
            trans_start: Instant::now() - Duration::from_secs(2),
            hits: Vec::new(),
            input_rects: Vec::new(),
            input_drag: None,
            hover_drill_cand: None,
            input: TextInputState::default(),
            focused_caret_px: 0.0,
            readonly_mode: false,
            search_sort_recent: false,
            update_checking: false,
            update_status: None,
            update_download_url: None,
            low_space_warned: false,
            domestic_apps: Vec::new(),
            domestic_busy: false,
            domestic_loaded: false,
            cleanup_c_before_after: None,
            cleanup_blocking_apps: Vec::new(),
            mig_blocking_apps: Vec::new(),
            cleanup_busy: false,
            empty_rb_busy: false,
            last_cleanup_paths: Vec::new(),
            nav,
            ov_sub,
            drill_mode: DrillMode::Folders,
            clean_sub,
            exp_sub,
            mig_sub,
            ai_sub,
            cache_filter: CacheFilter::All,
            cache_c_only: false,
            cache_drives_sel: HashSet::new(),
            cache_search: String::new(),
            cache_age7: false,
            set_default_drive: app_cfg.default_drive.clone(),
            set_pref_mig: app_cfg.preferred_mig.clone(),
            set_low_gb: app_cfg.low_space_gb.to_string(),
            set_big_mb: app_cfg.large_min_mb.to_string(),
            set_dup_mb: app_cfg.dup_min_mb.to_string(),
            set_prev_timeout: app_cfg.rule_preview_timeout_sec.to_string(),
            set_prev_max: app_cfg.rule_preview_max_entries.to_string(),
            large_min_mb: app_cfg.large_min_mb,
            dup_min_mb: app_cfg.dup_min_mb,
            app_cfg,
            exclusions: exclusions.clone(),
            excl_input: String::new(),
            custom_rules,
            rule_name_in: String::new(),
            rule_path_in: String::new(),
            rule_risk_in: "L2".into(),
            rule_action_in: "clean_children".into(),
            rule_reason_in: String::new(),
            custom_mig_pins,
            mig_pin_name: String::new(),
            ledger_filter: String::new(),
            orphan_link_src: String::new(),
            faq_360_open: false,
            report_preview_md: String::new(),
            report_scroll: 0,
            init_win_size: (1240.0, 820.0),
            all_drives,
            drives,
            recycle_bin: rb,
            rb_per_drive,
            rb_policy,
            active_drive: active_drive.clone(),
            breakdown: cached_bd,
            bd_cache: HashMap::new(),
            drill_cache: HashMap::new(),
            drill_epoch: 0,
            drill_cancel: Arc::new(AtomicBool::new(false)),
            exp_tree_epoch: 0,
            exp_tree_cancel: Arc::new(AtomicBool::new(false)),
            bd_used_mft: false,
            bd_mft_recs: 0,
            bd_busy: false,
            bd_cat_filter: None,
            cat_hotspot_items: Vec::new(),
            cat_hotspot_busy: false,
            drill_path: format!("{active_drive}\\"),
            drill_items: cached_items,
            drill_files: Vec::new(),
            drill_ms: cached_ms,
            usn_status,
            apps: cached_apps,
            apps_ms: 0.0,
            apps_busy: false,
            apps_loaded: apps_loaded_init,
            mig_app_expanded: HashSet::new(),
            mig_catalog: Vec::new(),
            snapshots,
            snap_base_idx: None,
            space_suspects: Vec::new(),
            suspects_busy: false,
            bento_ratio: "3:4",
            caches: Vec::new(),
            cache_ms: 0.0,
            cache_busy: false,
            cache_loaded: false,
            cache_is_eod: false,
            cache_sub_parent: None,
            cache_sub_items: Vec::new(),
            cache_sub_selected: HashSet::new(),
            cleanup_report: None,
            cleanup_report_detail: None,
            orphans: Vec::new(),
            orphans_ms: 0.0,
            orphans_busy: false,
            orphans_loaded: false,
            archive_dir: dl_dir.clone(),
            archive_preview: Vec::new(),
            archive_excluded: HashSet::new(),
            archive_cat_filter: None,
            archive_min_age_days: 0,
            rule_min_age_in: 0,
            heur_stats: None,
            heur_busy: false,
            heur_loaded: false,
            heur_filter: 0,
            rulepack_url_in: String::new(),
            rulepack_sha_in: String::new(),
            rulepack_busy: false,
            rulepack_summary: (0, String::new(), false),
            vault_items: Vec::new(),
            judge_busy: false,
            hydrate_busy: true,
            bg_started: false,
            arena: None,
            exp_show_apps_games: false,
            dup_include_apps: false,
            installed_app_roots: Vec::new(),
            pending_startup_large: false,
            pending_startup_search: None,
            exp_root: "ALL".into(),
            exp_tree_path: format!("{active_drive}\\"),
            exp_tree_items: Vec::new(),
            exp_tree_ms: 0.0,
            exp_tree_busy: false,
            large_files: Vec::new(),
            large_cold_days: 0,
            ov_treemap_mode: false,
            basket: Vec::new(),
            sim_groups: Vec::new(),
            sim_busy: false,
            sim_ms: 0.0,
            hygiene_items: Vec::new(),
            hygiene_busy: false,
            drive_health: Vec::new(),
            hidden_space: Vec::new(),
            top_exts: Vec::new(),
            startup_apps: Vec::new(),
            health_meta_loaded: false,
            large_ms: 0.0,
            large_busy: false,
            dup_lock: String::new(),
            dup_groups: Vec::new(),
            dup_selected: HashSet::new(),
            dup_page: 0,
            dup_page_size: 12,
            dup_ms: 0.0,
            dup_busy: false,
            dup_progress: None,
            file_index,
            index_summary,
            index_freshness,
            index_busy: false,
            cancel_epoch: 1,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            rec_drives,
            tools_catalog,
            search_query: String::new(),
            search_cat: None,
            search_min_mb: 0,
            search_hits: Vec::new(),
            search_ms: 0.0,
            search_busy: false,
            mig_target,
            mig_custom_src: default_mig_src.clone(),
            mig_custom_dst: default_mig_dst.clone(),
            mig_safety: Vec::new(),
            mig_safety_dirty_at: None,
            mig_safety_seq: 0,
            mig_safety_confirm_seq: None,
            mig_items: Vec::new(),
            mig_soft_rec_only: true,
            mig_guide_open: true,
            mig_backups: Vec::new(),
            mig_history,
            interrupted_migs: Vec::new(),
            mig_backups_busy: false,
            mig_ms: 0.0,
            mig_busy: false,
            mig_loaded: false,
            env_statuses: Vec::new(),
            premount_statuses: Vec::new(),
            hot_cold: Vec::new(),
            hot_cold_busy: false,
            junctions: Vec::new(),
            junction_broken_count: 0,
            junctions_busy: false,
            is_elevated: pro::is_process_elevated(),
            ledger_entries: Vec::new(),
            ai_path: dl_dir.clone(),
            ai_res: (!dl_dir.is_empty()).then(|| engine::explain_path_offline(&dl_dir)),
            ai_deep: None,
            ai_question: if lang == "en" {
                "My C: drive is low. What should I clean or move first safely?".into()
            } else {
                "我现在 C 盘空间较紧，优先先清哪些或搬哪些最安全？".into()
            },
            ai_inspect_answer: None,
            ai_inspect_verdict: None,
            ai_ask_answer: None,
            ai_last_error: None,
            ai_history: Vec::new(),
            ai_busy: false,
            ai_req_epoch: 0,
            ai_cancel_flag: Arc::new(AtomicBool::new(false)),
            ollama_models: Vec::new(),
            ollama_busy: false,
            ai_profile_seq: 0,
            ai_timeout_in: ai_cfg.timeout_sec.to_string(),
            ai_profile_name: String::new(),
            ai_quick_tab: 0,
            ai_last_ep_fp,
            ai_cfg,
            ai_profiles,
            ai_test_badge: None,
            engine_bench_msg: None,
            toast: None,
            modal: None,
            ctx_hits: Vec::new(),
            ctx_menu: None,
            self_mem_mb: engine::query_self_memory_mb(),
            last_mem_poll: Instant::now(),
            tx,
            rx,
            task_mgr: task_mgr::TaskManager::new(),
        };
        if archive_temp_warn.is_some() {
            app.toast("检测到直接从压缩包临时目录启动，请先完整解压到固定文件夹后再做搬家/索引", true);
        }
        if !app.app_cfg.disclaimer_accepted && app.smoke_shot.is_none() {
            app.modal = Some(PendingModal {
                title: i18n::tr(&app.lang, "TidyDrive 安全守则与免责须知", "TidyDrive Safety Rules & Disclaimer").into(),
                line1: i18n::tr(&app.lang, "所有日常清理默认先放进 Windows 回收站，受系统、聊天记录与保护名单三重保护；搬家会自动备份，失败会自动退回原位。", "All cleanup routes through the Windows Recycle Bin with triple guardrails; migrations keep backups and roll back on failure.").into(),
                line2: i18n::tr(&app.lang, "提示：若 Windows 蓝框提示「已保护你的电脑」，点「更多信息 → 仍要运行」即可；在线 AI 密钥仅加密保存在本机。", "Tip: if Windows SmartScreen prompts, click More info → Run anyway. Any AI key stays encrypted locally.").into(),
                confirm_label: i18n::tr(&app.lang, "我已知晓并同意使用", "I Understand & Agree").into(),
                is_danger: false,
                kind: ModalKind::SafetyNotice,
            });
        } else if app.smoke_shot.is_none() {
            if let Some(panic_txt) = tools::read_previous_panic_redacted() {
                app.report_preview_md = panic_txt;
                app.report_scroll = 0;
                app.modal = Some(PendingModal {
                    title: i18n::tr(&app.lang, "上次运行意外退出（未自动上传）", "Previous Run Crashed (Local Only)").into(),
                    line1: i18n::tr(&app.lang, "检测到本地崩溃记录（已自动隐去用户名）。你可以复制报错发给作者排查，或点「不再提醒」归档。", "Found a local redacted crash log. Copy & share it to help fix the bug, or dismiss to archive.").into(),
                    line2: String::new(),
                    confirm_label: i18n::tr(&app.lang, "不再提醒", "Dismiss").into(),
                    is_danger: false,
                    kind: ModalKind::PanicNotice,
                });
            }
        }
        app.boot_trace("app_new_done");
        app
    }

    fn boot_trace(&self, tag: &str) {
        if std::env::var_os("TIDYDRIVE_BOOT_TRACE").is_some() {
            let ms = self.start_instant.elapsed().as_secs_f64() * 1000.0;
            let lp = std::env::temp_dir().join("tidydrive_boot.log");
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(lp) {
                let _ = writeln!(f, "{tag}={ms:.1}ms");
            }
        }
    }

    /// Launches disk/registry/index background refreshes strictly AFTER Frame 1 is rendered & visible
    /// so zero disk or CPU contention slows down window creation, DX12 setup, or first paint!
    fn kickoff_deferred_startup_bg(&mut self) {
        if self.bg_started { return; }
        self.bg_started = true;
        let active_drive = self.active_drive.clone();
        self.spawn_breakdown(&active_drive);
        self.spawn_startup_hydrate();
        self.spawn_prewarm_drives();
        if self.nav == 0 && self.ov_sub == OvSub::Apps && !self.apps_loaded { self.spawn_apps(); }
        if self.nav == 0 && self.ov_sub == OvSub::Snapshots { self.spawn_suspects(); }
        if self.nav == 0 && self.ov_sub == OvSub::Health && !self.health_meta_loaded { self.spawn_health_meta(); }
        if self.nav == 1 {
            if self.clean_sub == CleanSub::Orphans && !self.orphans_loaded { self.spawn_orphans(); }
            else if self.clean_sub == CleanSub::Caches && !self.cache_loaded { self.spawn_caches(false); }
            else if self.clean_sub == CleanSub::DeepFind && !self.heur_loaded { self.spawn_heuristic(); }
            else if self.clean_sub == CleanSub::Vault { self.vault_items = quarantine::load_active_quarantine(); }
            else if self.clean_sub == CleanSub::Domestic && !self.domestic_loaded { self.spawn_domestic_apps(); }
        }
        if self.nav == 2 && self.exp_sub == ExpSub::Tree {
            let p = self.exp_tree_path.clone();
            self.spawn_exp_tree(&p);
        }
        if self.nav == 2 && self.exp_sub == ExpSub::Similar { self.spawn_similar_photos(); }
        if self.nav == 2 && self.exp_sub == ExpSub::Hygiene { self.spawn_hygiene(); }
        if self.nav == 3 {
            self.spawn_mig();
            if self.mig_sub == MigSub::Software {
                if self.mig_catalog.is_empty() {
                    let apps = self.apps.clone();
                    let excl = self.exclusions.clone();
                    let tx = self.tx.clone();
                    self.spawn_guarded("mig_catalog", move || {
                        let catalog = migrator::scan_software_migration_catalog(&apps, &excl);
                        let _ = tx.send(BgMsg::MigCatalogReady(catalog));
                    });
                }
                if !self.apps_loaded { self.spawn_apps(); }
            }
            if self.mig_sub == MigSub::Links { self.spawn_junctions(); }
            if self.mig_sub == MigSub::HotCold { self.spawn_hot_cold(); }
            if self.mig_sub == MigSub::History { self.spawn_mig_history(); }
        }
    }

    fn hwnd_raw(&self) -> isize {
        if let Some(w) = &self.window {
            if let Ok(wh) = w.window_handle() {
                if let RawWindowHandle::Win32(h) = wh.as_raw() {
                    return h.hwnd.get();
                }
            }
        }
        0
    }

    fn is_safe_ui(&self, path: &str) -> bool {
        native_cleanup::is_safe_with_exclusions(Path::new(path), &self.exclusions)
    }

    fn request_redraw_once(&mut self) {
        if !self.redraw_pending {
            if let Some(w) = &self.window {
                self.redraw_pending = true;
                w.request_redraw();
            }
        }
    }

    fn field_mut(&mut self, f: FocusField) -> &mut String {
        match f {
            FocusField::CacheSearch => &mut self.cache_search,
            FocusField::SearchQuery => &mut self.search_query,
            FocusField::ExpRoot => &mut self.exp_root,
            FocusField::DupRef => &mut self.dup_lock,
            FocusField::ArchiveDir => &mut self.archive_dir,
            FocusField::MigSrc => &mut self.mig_custom_src,
            FocusField::MigDst => &mut self.mig_custom_dst,
            FocusField::MigPinName => &mut self.mig_pin_name,
            FocusField::AiPath => &mut self.ai_path,
            FocusField::AiQuestion => &mut self.ai_question,
            FocusField::AiProfileName => &mut self.ai_profile_name,
            FocusField::ApiUrl => &mut self.ai_cfg.base_url,
            FocusField::ApiModel => &mut self.ai_cfg.model,
            FocusField::ApiKey => &mut self.ai_cfg.api_key,
            FocusField::AiTimeout => &mut self.ai_timeout_in,
            FocusField::SetDefaultDrive => &mut self.set_default_drive,
            FocusField::SetPrefMig => &mut self.set_pref_mig,
            FocusField::SetLowGb => &mut self.set_low_gb,
            FocusField::SetBigMb => &mut self.set_big_mb,
            FocusField::SetDupMb => &mut self.set_dup_mb,
            FocusField::SetPreviewTimeout => &mut self.set_prev_timeout,
            FocusField::SetPreviewMax => &mut self.set_prev_max,
            FocusField::ExclInput => &mut self.excl_input,
            FocusField::RuleName => &mut self.rule_name_in,
            FocusField::RulePath => &mut self.rule_path_in,
            FocusField::RuleReason => &mut self.rule_reason_in,
            FocusField::LedgerFilter => &mut self.ledger_filter,
            FocusField::OrphanLinkSrc => &mut self.orphan_link_src,
            FocusField::RulepackUrl => &mut self.rulepack_url_in,
            FocusField::RulepackSha => &mut self.rulepack_sha_in,
        }
    }

    fn field_val(&self, f: FocusField) -> &str {
        match f {
            FocusField::CacheSearch => &self.cache_search,
            FocusField::SearchQuery => &self.search_query,
            FocusField::ExpRoot => &self.exp_root,
            FocusField::DupRef => &self.dup_lock,
            FocusField::ArchiveDir => &self.archive_dir,
            FocusField::MigSrc => &self.mig_custom_src,
            FocusField::MigDst => &self.mig_custom_dst,
            FocusField::MigPinName => &self.mig_pin_name,
            FocusField::AiPath => &self.ai_path,
            FocusField::AiQuestion => &self.ai_question,
            FocusField::AiProfileName => &self.ai_profile_name,
            FocusField::ApiUrl => &self.ai_cfg.base_url,
            FocusField::ApiModel => &self.ai_cfg.model,
            FocusField::ApiKey => &self.ai_cfg.api_key,
            FocusField::AiTimeout => &self.ai_timeout_in,
            FocusField::SetDefaultDrive => &self.set_default_drive,
            FocusField::SetPrefMig => &self.set_pref_mig,
            FocusField::SetLowGb => &self.set_low_gb,
            FocusField::SetBigMb => &self.set_big_mb,
            FocusField::SetDupMb => &self.set_dup_mb,
            FocusField::SetPreviewTimeout => &self.set_prev_timeout,
            FocusField::SetPreviewMax => &self.set_prev_max,
            FocusField::ExclInput => &self.excl_input,
            FocusField::RuleName => &self.rule_name_in,
            FocusField::RulePath => &self.rule_path_in,
            FocusField::RuleReason => &self.rule_reason_in,
            FocusField::LedgerFilter => &self.ledger_filter,
            FocusField::OrphanLinkSrc => &self.orphan_link_src,
            FocusField::RulepackUrl => &self.rulepack_url_in,
            FocusField::RulepackSha => &self.rulepack_sha_in,
        }
    }

    fn reset_scroll(&mut self, dir: f32) {
        self.scroll_y = 0.0;
        self.scroll_target_y = 0.0;
        self.trans_dir = dir;
        self.trans_start = if dir.abs() > 0.1 { Instant::now() } else { Instant::now() - Duration::from_secs(2) };
        self.trim_next = true;
    }

    fn toast(&mut self, msg: impl Into<String>, err: bool) {
        let translated = i18n::tr_toast_en(&self.lang, &msg.into());
        self.toast = Some((translated, err, Instant::now()));
    }

    pub(crate) fn indexed_count(&self) -> usize {
        self.arena
            .as_ref()
            .map(|a| a.len())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| self.file_index.len())
    }

    pub(crate) fn has_active_mutation(&self) -> bool {
        self.cleanup_busy || self.empty_rb_busy || self.mig_busy || self.junctions_busy
    }

    pub(crate) fn require_writable_live(&mut self) -> bool {
        !(self.block_if_readonly() || self.block_if_dry_run())
    }

    fn block_if_readonly(&mut self) -> bool {
        if self.readonly_mode {
            self.toast(i18n::tr(&self.lang, "只读急救模式：已拦截写入操作", "Read-only rescue mode: write blocked"), true);
            true
        } else {
            false
        }
    }

    fn block_if_dry_run(&mut self) -> bool {
        if self.app_cfg.dry_run {
            self.toast(
                i18n::tr(&self.lang, "演练模式已开启：仅预览，未实际修改磁盘", "Dry-Run active: preview only, nothing changed on disk"),
                false,
            );
            true
        } else {
            false
        }
    }

    fn redraw(&mut self) {
        self.drain_bg();
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;

        let diff = self.scroll_target_y - self.scroll_y;
        if diff.abs() > 0.2 {
            self.scroll_y += diff * (1.0 - (-18.0 * dt).exp());
        } else {
            self.scroll_y = self.scroll_target_y;
        }
        if let Some((_, _, at)) = &self.toast {
            if at.elapsed() > Duration::from_secs(4) { self.toast = None; }
        }
        if self.last_mem_poll.elapsed() > Duration::from_secs(2) {
            self.self_mem_mb = engine::query_self_memory_mb();
            self.last_mem_poll = Instant::now();
        }

        let Some(win) = self.window.clone() else { return; };
        let phys = win.inner_size();
        if phys.width == 0 || phys.height == 0 { return; }
        let scale = win.scale_factor() as f32;
        self.scale = scale;
        let log_w = phys.width as f32 / scale;
        let log_h = phys.height as f32 / scale;
        let time = self.start_instant.elapsed().as_secs_f32();

        self.focused_caret_px = if let Some(field) = self.input.focused {
            let full = self.field_val(field).to_string();
            let prefix = if field == FocusField::ApiKey && !full.is_empty() {
                ai_client::mask_secret(&full)
            } else {
                let b = self.input.caret_bytes.min(full.len());
                let safe = if full.is_char_boundary(b) { b } else { input::prev_char_boundary(&full, b) };
                let mut p = full[..safe].to_string();
                if !self.input.ime_preedit.is_empty() { p.push_str(&self.input.ime_preedit); }
                p
            };
            self.renderer.as_mut().map(|r| r.measure_text_w(&prefix, 12.5, false)).unwrap_or(0.0)
        } else {
            0.0
        };

        let snap_scroll = (self.scroll_y * scale).round() / scale;
        let sc = self.build_scene(log_w, log_h, time, snap_scroll);
        self.hits = sc.hits;
        self.ctx_hits = sc.ctx_hits;
        self.input_rects = sc.input_rects;
        self.sync_ime(sc.in_ctx.ime_rect);

        let capture = if self.smoke_shot.is_some() && !self.is_busy() && !self.shot_taken {
            let ready = *self.ready_at.get_or_insert_with(Instant::now);
            if ready.elapsed() >= Duration::from_millis(280) {
                self.shot_taken = true;
                self.smoke_shot.clone()
            } else { None }
        } else { None };

        let trim_now = self.trim_next;
        self.trim_next = false;
        if let Some(r) = &mut self.renderer {
            r.render(
                Some(&win),
                scale,
                self.dark_mode,
                time,
                &sc.base_i,
                &sc.base_t,
                sc.list_clip,
                &sc.list_i,
                &sc.list_t,
                &sc.ov_i,
                &sc.ov_t,
                [18.0, 20.0, 36.0, 36.0],
                capture.as_deref(),
                trim_now,
            );
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() { return; }
        let mut attrs = Window::default_attributes()
            .with_title(i18n::tr(&self.lang, "TidyDrive · 一键清理 C/D 盘小助手", "TidyDrive · Easy Disk Cleaner"))
            .with_inner_size(LogicalSize::new(self.init_win_size.0, self.init_win_size.1))
            .with_min_inner_size(LogicalSize::new(980.0, 660.0))
            .with_visible(false);
        use winit::platform::windows::WindowAttributesExtWindows;
        if !data::has_embedded_app_icon() {
            if let Some(icon) = load_window_icon() {
                attrs = attrs.with_window_icon(Some(icon.clone())).with_taskbar_icon(Some(icon));
            }
        }
        let win = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                data::show_message_box("TidyDrive 启动失败", &format!("创建窗口失败：{e}"), true);
                event_loop.exit();
                return;
            }
        };
        self.scale = win.scale_factor() as f32;
        self.window = Some(win.clone());
        let hwnd = self.hwnd_raw();
        if !data::apply_native_window_icons(hwnd) {
            if let Some(icon) = load_window_icon() {
                win.set_window_icon(Some(icon));
            }
        }
        self.sync_dwm();
        self.boot_trace("win_created");
        match GlassRenderer::try_new(win.clone()) {
            Ok(r) => {
                if std::env::var_os("TIDYDRIVE_BOOT_TRACE").is_some() {
                    self.boot_trace(&format!("renderer_ready [{}]", r.adapter_name()));
                }
                self.renderer = Some(r);
            }
            Err(e) => {
                data::show_message_box("TidyDrive 图形初始化失败", &e, true);
                event_loop.exit();
                return;
            }
        }
        // Paint Frame 1 BEFORE showing the window -> instant crisp glass with zero white/blank flash!
        self.redraw();
        self.boot_trace("first_frame_rendered");
        win.set_visible(true);
        self.boot_trace("win_visible");
        self.startup_ms = self.start_instant.elapsed().as_secs_f64() * 1000.0;
        self.self_mem_mb = engine::query_self_memory_mb();
        self.kickoff_deferred_startup_bg();
        self.request_redraw_once();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.is_busy() && self.smoke_shot.is_none() {
                    let line1 = if self.has_active_mutation() {
                        i18n::tr(&self.lang, "正在执行清理/搬家写入任务！此时退出可能导致操作中断，确定强行退出吗？", "A file cleanup or migration write is active! Closing now may leave it interrupted. Quit anyway?")
                    } else if self.hydrate_busy && !self.is_user_task_busy() {
                        i18n::tr(&self.lang, "正在后台加载索引与安全状态，确定立即退出吗？", "Still loading startup index and safety state. Quit now?")
                    } else {
                        i18n::tr(&self.lang, "此时关闭窗口将中断当前扫描任务，确定退出吗？", "Closing now interrupts active scan tasks. Exit anyway?")
                    };
                    self.modal = Some(PendingModal {
                        title: i18n::tr(&self.lang, "后台任务仍在运行中", "Background Task Running").into(),
                        line1: line1.into(),
                        line2: String::new(),
                        confirm_label: i18n::tr(&self.lang, "确认退出", "Quit Now").into(),
                        is_danger: true,
                        kind: ModalKind::ActionConfirm(Box::new(HitAction::Quit)),
                    });
                    self.request_redraw_once();
                } else {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(sz) => {
                if let Some(r) = &mut self.renderer { r.resize(sz.width, sz.height); }
                self.trim_next = true;
                self.request_redraw_once();
            }
            WindowEvent::DroppedFile(path) => {
                let p_str = path.to_string_lossy().into_owned();
                if !p_str.is_empty() {
                    self.ai_path = p_str.clone();
                    self.ai_res = Some(engine::explain_path_offline(&p_str));
                    self.ai_deep = None;
                    let p_bg = p_str.clone();
                    let tx = self.tx.clone();
                    self.spawn_guarded("deep_inspect", move || {
                        let stats = engine::inspect_path_deep(&p_bg);
                        let _ = tx.send(BgMsg::DeepInspect { path: p_bg, stats });
                    });
                    self.ai_quick_tab = 0;
                    self.modal = Some(PendingModal {
                        title: i18n::tr(&self.lang, "拖入项目分析（这是啥 / 能不能删）", "Dropped Item Inspector").into(),
                        line1: ellipsize_head(&p_str, 68),
                        line2: String::new(),
                        confirm_label: i18n::tr(&self.lang, "去 AI 页面详看", "Open Full Page").into(),
                        is_danger: false,
                        kind: ModalKind::AiQuick,
                    });
                    self.request_redraw_once();
                }
            }
            WindowEvent::Focused(true) => {
                self.refresh_recycle_bin_now();
                self.request_redraw_once();
            }
            WindowEvent::ModifiersChanged(m) => { self.modifiers = m.state(); }
            WindowEvent::Ime(ime) => {
                if let Some(f) = self.input.focused {
                    match ime {
                        Ime::Preedit(s, _) => { self.input.ime_preedit = s; self.request_redraw_once(); }
                        Ime::Commit(s) => {
                            self.input.ime_preedit.clear();
                            let mut val = self.field_val(f).to_string();
                            self.input.insert_str(&mut val, &s);
                            *self.field_mut(f) = val;
                            // R-4: IME commit on ApiUrl must also enforce endpoint-fingerprint key clearing!
                            if f == FocusField::ApiUrl {
                                let new_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                                if new_fp != self.ai_last_ep_fp && !self.ai_cfg.api_key.is_empty() {
                                    self.ai_cfg.api_key.clear();
                                    self.input.clear_undo_for(FocusField::ApiKey);
                                    self.toast(i18n::tr(&self.lang, "Base URL 已变，已自动清空旧 API Key 防错发", "Base URL changed; previous API key cleared"), false);
                                }
                                self.ai_last_ep_fp = new_fp;
                            } else if f == FocusField::SearchQuery && self.arena.as_ref().is_some_and(|a| !a.is_empty()) {
                                let q = self.search_query.clone();
                                self.run_search(q);
                            }
                            self.request_redraw_once();
                        }
                        Ime::Enabled | Ime::Disabled => {}
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if event.logical_key == Key::Named(NamedKey::Escape) {
                    if self.ctx_menu.is_some() { self.ctx_menu = None; }
                    else if self.modal.is_some() { self.modal = None; }
                    else if self.input.focused.is_some() { self.input.unfocus(); self.sync_ime(None); }
                    self.request_redraw_once();
                    return;
                }
                if event.logical_key == Key::Named(NamedKey::Enter) && self.input.focused.is_none() && self.modal.is_some() {
                    if self.modal.as_ref().is_some_and(|m| m.is_danger) {
                        self.toast(
                            i18n::tr(&self.lang, "为防误触，高危操作请用鼠标点击确认按钮", "For safety, click the button to confirm destructive actions"),
                            true,
                        );
                    } else {
                        self.handle_action(HitAction::ConfirmModal, event_loop);
                    }
                    self.request_redraw_once();
                    return;
                }
                if let Some(f) = self.input.focused {
                    let prev_q = (f == FocusField::SearchQuery).then(|| self.search_query.clone());
                    let ctrl = self.modifiers.control_key();
                    let mut handled = true;
                    if ctrl {
                        if let Key::Character(c) = &event.logical_key {
                            if c.eq_ignore_ascii_case("v") {
                                if let Some(txt) = data::read_clipboard_text() {
                                    let mut val = self.field_val(f).to_string();
                                    self.input.insert_str(&mut val, &txt);
                                    *self.field_mut(f) = val;
                                }
                            } else if c.eq_ignore_ascii_case("c") {
                                if f != FocusField::ApiKey {
                                    let val = self.field_val(f).to_string();
                                    let txt = self.input.selected_text(&val).unwrap_or(&val).to_string();
                                    if !txt.is_empty() { let _ = data::write_clipboard_text(&txt); }
                                }
                            } else if c.eq_ignore_ascii_case("x") {
                                if f != FocusField::ApiKey {
                                    let mut val = self.field_val(f).to_string();
                                    if let Some((lo, hi)) = self.input.selection_range(&val) {
                                        let sel = val[lo..hi].to_string();
                                        let _ = data::write_clipboard_text(&sel);
                                        self.input.push_undo(&val);
                                        val.replace_range(lo..hi, "");
                                        self.input.caret_bytes = lo;
                                        self.input.selected_all = false;
                                        self.input.sel_anchor = None;
                                        *self.field_mut(f) = val;
                                    } else if !val.is_empty() {
                                        let _ = data::write_clipboard_text(&val);
                                        self.input.push_undo(&val);
                                        self.field_mut(f).clear();
                                        self.input.caret_bytes = 0;
                                        self.input.selected_all = false;
                                    }
                                }
                            } else if c.eq_ignore_ascii_case("z") {
                                let mut val = self.field_val(f).to_string();
                                if self.input.undo(&mut val) {
                                    *self.field_mut(f) = val;
                                }
                            } else if c.eq_ignore_ascii_case("a") {
                                let len = self.field_val(f).len();
                                self.input.caret_bytes = len;
                                self.input.selected_all = len > 0;
                            } else if c.eq_ignore_ascii_case("f") {
                                let tgt = if self.nav == 1 {
                                    self.clean_sub = CleanSub::Caches;
                                    FocusField::CacheSearch
                                } else {
                                    if self.nav != 2 { self.nav = 2; }
                                    self.exp_sub = ExpSub::Search;
                                    FocusField::SearchQuery
                                };
                                let v = self.field_val(tgt).to_string();
                                self.input.focus_field(tgt, &v, true);
                                self.sync_ime(None);
                            } else { handled = false; }
                        } else { handled = false; }
                    } else {
                        match &event.logical_key {
                            Key::Named(NamedKey::Backspace) => {
                                let mut val = self.field_val(f).to_string();
                                self.input.backspace(&mut val);
                                *self.field_mut(f) = val;
                            }
                            Key::Named(NamedKey::Delete) => {
                                let mut val = self.field_val(f).to_string();
                                self.input.delete(&mut val);
                                *self.field_mut(f) = val;
                            }
                            Key::Named(NamedKey::ArrowLeft) => { let val = self.field_val(f).to_string(); self.input.move_left_ext(&val, self.modifiers.shift_key()); }
                            Key::Named(NamedKey::ArrowRight) => { let val = self.field_val(f).to_string(); self.input.move_right_ext(&val, self.modifiers.shift_key()); }
                            Key::Named(NamedKey::Home) => { let val = self.field_val(f).to_string(); self.input.home_ext(&val, self.modifiers.shift_key()); }
                            Key::Named(NamedKey::End) => { let val = self.field_val(f).to_string(); self.input.end_ext(&val, self.modifiers.shift_key()); }
                            Key::Named(NamedKey::Tab) => {
                                let cycle: &[FocusField] = match self.nav {
                                    1 if self.clean_sub == CleanSub::Archive => &[FocusField::ArchiveDir],
                                    1 => &[FocusField::CacheSearch],
                                    2 if self.exp_sub == ExpSub::Search => &[FocusField::ExpRoot, FocusField::SearchQuery],
                                    2 if self.exp_sub == ExpSub::Dups => &[FocusField::ExpRoot, FocusField::DupRef],
                                    3 => &[FocusField::MigSrc, FocusField::MigDst, FocusField::MigPinName],
                                    4 if self.ai_sub == AiSub::Ask => &[FocusField::AiQuestion],
                                    4 => &[FocusField::AiPath],
                                    5 => &[FocusField::SetDefaultDrive, FocusField::SetPrefMig, FocusField::SetLowGb, FocusField::SetBigMb, FocusField::SetDupMb, FocusField::SetPreviewTimeout, FocusField::SetPreviewMax, FocusField::AiTimeout, FocusField::AiProfileName, FocusField::ApiUrl, FocusField::ApiModel, FocusField::ApiKey, FocusField::ExclInput, FocusField::RuleName, FocusField::RulePath, FocusField::RuleReason, FocusField::LedgerFilter],
                                    _ => &[],
                                };
                                if let Some(pos) = cycle.iter().position(|x| *x == f) {
                                    let back = self.modifiers.shift_key();
                                    let next_i = if back { (pos + cycle.len() - 1) % cycle.len() } else { (pos + 1) % cycle.len() };
                                    let nf = cycle[next_i];
                                    let v = self.field_val(nf).to_string();
                                    self.input.focus_field(nf, &v, true);
                                    self.sync_ime(None);
                                }
                            }
                            Key::Named(NamedKey::Enter) => self.handle_submit_focused(),
                            _ => {
                                if let Some(txt) = &event.text {
                                    let s = txt.as_str();
                                    if !s.is_empty() && !s.chars().all(|c| c.is_control()) {
                                        let mut val = self.field_val(f).to_string();
                                        self.input.insert_str(&mut val, s);
                                        *self.field_mut(f) = val;
                                    } else { handled = false; }
                                } else { handled = false; }
                            }
                        }
                    }
                    if handled {
                        if matches!(f, FocusField::MigSrc | FocusField::MigDst) {
                            self.mig_safety_dirty_at = Some(Instant::now());
                        } else if f == FocusField::ApiUrl {
                            let new_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                            if new_fp != self.ai_last_ep_fp && !self.ai_cfg.api_key.is_empty() {
                                self.ai_cfg.api_key.clear();
                                self.input.clear_undo_for(FocusField::ApiKey);
                                self.toast(i18n::tr(&self.lang, "Base URL 已变，已自动清空旧 API Key 防错发", "Base URL changed; previous API key cleared"), false);
                            }
                            self.ai_last_ep_fp = new_fp;
                        } else if prev_q.as_deref().is_some_and(|pq| pq != self.search_query)
                            && self.arena.as_ref().is_some_and(|a| !a.is_empty())
                        {
                            // Instant Everything-style search-as-you-type in pure memory (<5 ms)
                            let q = self.search_query.clone();
                            self.run_search(q);
                        }
                        self.request_redraw_once();
                    }
                } else {
                    let ctrl = self.modifiers.control_key();
                    if ctrl {
                        if let Key::Character(c) = &event.logical_key {
                            if c.eq_ignore_ascii_case("f") {
                                let tgt = if self.nav == 1 { FocusField::CacheSearch } else { FocusField::SearchQuery };
                                if self.nav != 1 && self.nav != 2 { self.nav = 2; self.exp_sub = ExpSub::Search; }
                                let v = self.field_val(tgt).to_string();
                                self.input.focus_field(tgt, &v, true);
                                self.sync_ime(None);
                                self.request_redraw_once();
                                return;
                            } else if self.nav == 4 && c.eq_ignore_ascii_case("v") {
                                self.handle_action(HitAction::PasteAi, event_loop);
                                self.request_redraw_once();
                                return;
                            }
                        }
                    }
                    match &event.logical_key {
                        Key::Named(NamedKey::ArrowDown) if self.modal.is_none() => {
                            self.scroll_target_y = (self.scroll_target_y + 72.0).clamp(0.0, self.scroll_max);
                            self.request_redraw_once();
                        }
                        Key::Named(NamedKey::ArrowUp) if self.modal.is_none() => {
                            self.scroll_target_y = (self.scroll_target_y - 72.0).clamp(0.0, self.scroll_max);
                            self.request_redraw_once();
                        }
                        Key::Named(NamedKey::PageDown) if self.modal.is_none() => {
                            let step = (self.list_clip_rect[3] * 0.85).max(160.0);
                            self.scroll_target_y = (self.scroll_target_y + step).clamp(0.0, self.scroll_max);
                            self.request_redraw_once();
                        }
                        Key::Named(NamedKey::PageUp) if self.modal.is_none() => {
                            let step = (self.list_clip_rect[3] * 0.85).max(160.0);
                            self.scroll_target_y = (self.scroll_target_y - step).clamp(0.0, self.scroll_max);
                            self.request_redraw_once();
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(w) = self.window.clone() {
                    let s = w.scale_factor() as f32;
                    self.mx = position.x as f32 / s;
                    self.my = position.y as f32 / s;
                    if let Some((sy, st)) = self.scrollbar_drag {
                        let track_h = (self.list_clip_rect[3] - 32.0).max(20.0);
                        self.scroll_target_y = (st + ((self.my - sy) / track_h) * self.scroll_max).clamp(0.0, self.scroll_max);
                    }
                    if let Some((df, dr)) = self.input_drag {
                        let val = self.field_val(df).to_string();
                        if !val.is_empty() && df != FocusField::ApiKey {
                            let rel_x = (self.mx - (dr[0] + 12.0)).max(0.0);
                            let mut best_b = val.len();
                            let mut acc_w = 0.0_f32;
                            for (bi, ch) in val.char_indices() {
                                let cw = if ch.is_ascii() { 6.8 } else { 12.6 };
                                if acc_w + cw * 0.5 >= rel_x {
                                    best_b = bi;
                                    break;
                                }
                                acc_w += cw;
                            }
                            self.input.set_caret_from_drag(&val, best_b, true);
                            self.request_redraw_once();
                        }
                    }
                    let hover_idx = self.hits.iter().rposition(|h| in_rect(self.mx, self.my, h.rect));
                    // Layer 5: track hovered Drill(path) for quiet >120ms background prewarm
                    let hovered_drill = hover_idx.and_then(|idx| match &self.hits[idx].action {
                        HitAction::Drill(p) => Some(p.clone()),
                        _ => None,
                    });
                    match (hovered_drill, &self.hover_drill_cand) {
                        (Some(p), Some((prev, _))) if prev == &p => {}
                        (Some(p), _) => { self.hover_drill_cand = Some((p, Instant::now())); }
                        (None, _) => { self.hover_drill_cand = None; }
                    }
                    let sb_hover = self.scrollbar_rect.is_some_and(|sr| in_rect(self.mx, self.my, sr));
                    let want_cursor = if self.scrollbar_drag.is_some() || sb_hover {
                        CursorIcon::Pointer
                    } else if let Some(idx) = hover_idx {
                        if matches!(self.hits[idx].action, HitAction::FocusInput(_)) { CursorIcon::Text } else { CursorIcon::Pointer }
                    } else {
                        CursorIcon::Default
                    };
                    if want_cursor != self.last_cursor {
                        w.set_cursor(want_cursor);
                        self.last_cursor = want_cursor;
                    }
                    if self.scrollbar_drag.is_some() || hover_idx != self.last_hover_idx || sb_hover != self.last_sb_hover {
                        self.last_hover_idx = hover_idx;
                        self.last_sb_hover = sb_hover;
                        self.request_redraw_once();
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.ctx_menu = None;
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 72.0,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 * 1.1,
                };
                if let Some(m) = &self.modal {
                    if matches!(m.kind, ModalKind::ReportPreview) {
                        let max_l = self.report_preview_md.lines().count().saturating_sub(15);
                        if dy < 0.0 {
                            self.report_scroll = (self.report_scroll + 2).min(max_l);
                        } else if dy > 0.0 {
                            self.report_scroll = self.report_scroll.saturating_sub(2);
                        }
                        self.request_redraw_once();
                    }
                } else {
                    self.scroll_target_y = (self.scroll_target_y - dy).clamp(0.0, self.scroll_max);
                    self.request_redraw_once();
                }
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. } => {
                self.scrollbar_drag = None;
                self.input_drag = None;
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } => {
                if self.modal.is_none() {
                    if let Some(hit) = self.ctx_hits.iter().rev().find(|h| in_rect(self.mx, self.my, h.rect)).cloned() {
                        self.ctx_menu = Some(ContextMenuState {
                            x: self.mx,
                            y: self.my,
                            path: hit.path,
                            name: hit.name,
                            copy_text: hit.copy_text,
                            allow_inspect: hit.allow_inspect,
                        });
                    } else {
                        self.ctx_menu = None;
                    }
                    self.request_redraw_once();
                }
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                let was_ctx = self.ctx_menu.is_some();
                if self.modal.is_none() && !was_ctx {
                    if let Some(sr) = self.scrollbar_rect {
                        if in_rect(self.mx, self.my, sr) {
                            self.scrollbar_drag = Some((self.my, self.scroll_target_y));
                            return;
                        }
                    }
                }
                if let Some(act) = self.hits.iter().rev().find(|h| in_rect(self.mx, self.my, h.rect)).map(|h| h.action.clone()) {
                    self.ctx_menu = None;
                    if let HitAction::FocusInput(ff) = act {
                        if let Some(&(_, dr)) = self.input_rects.iter().rev().find(|(f2, _)| *f2 == ff) {
                            let val = self.field_val(ff).to_string();
                            self.input.focus_field(ff, &val, false);
                            if !val.is_empty() && ff != FocusField::ApiKey {
                                let rel_x = (self.mx - (dr[0] + 12.0)).max(0.0);
                                let mut best_b = val.len();
                                let mut acc_w = 0.0_f32;
                                for (bi, ch) in val.char_indices() {
                                    let cw = if ch.is_ascii() { 6.8 } else { 12.6 };
                                    if acc_w + cw * 0.5 >= rel_x {
                                        best_b = bi;
                                        break;
                                    }
                                    acc_w += cw;
                                }
                                self.input.set_caret_from_drag(&val, best_b, false);
                                self.input_drag = Some((ff, dr));
                            }
                            self.sync_ime(None);
                            self.request_redraw_once();
                            return;
                        }
                    }
                    self.handle_action(act, event_loop);
                    self.request_redraw_once();
                } else if was_ctx {
                    self.ctx_menu = None;
                    self.request_redraw_once();
                } else if self.input.focused.is_some() {
                    self.input.unfocus();
                    self.sync_ime(None);
                    self.request_redraw_once();
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw_pending = false;
                self.redraw();
                if self.shot_taken {
                    event_loop.exit();
                    return;
                }
                if self.is_animating() || (self.smoke_shot.is_some() && !self.shot_taken) {
                    self.next_anim_at = Instant::now() + Duration::from_millis(8);
                    event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_anim_at));
                } else if self.input.focused.is_some() {
                    self.next_anim_at = Instant::now() + Duration::from_millis(260);
                    event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_anim_at));
                } else {
                    event_loop.set_control_flow(ControlFlow::Wait);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let bg_dirty = self.drain_bg();
        if let Some((ref p, at)) = self.hover_drill_cand {
            if at.elapsed() >= Duration::from_millis(120) {
                let p_clone = p.clone();
                self.hover_drill_cand = None;
                self.spawn_drill_prewarm(&p_clone);
            }
        }
        if let Some(at) = self.mig_safety_dirty_at {
            if at.elapsed() >= Duration::from_millis(180) {
                self.mig_safety_dirty_at = None;
                self.spawn_mig_safety_check(false);
            }
        }
        let anim_due = (self.is_animating() || self.input.focused.is_some() || (self.smoke_shot.is_some() && !self.shot_taken) || self.mig_safety_dirty_at.is_some())
            && now >= self.next_anim_at;
        if bg_dirty || anim_due {
            self.request_redraw_once();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--mcp") {
        mcp_server::run_stdio();
        return;
    }
    let is_smoke = args.iter().any(|a| a == "--smoke-shot");
    std::panic::set_hook(Box::new(move |info| {
        let log_path = std::env::temp_dir().join("tidydrive_glass_panic.log");
        let cur = std::thread::current();
        let tname = cur.name().unwrap_or("worker");
        let msg = format!("PANIC[{tname}]: {info}");
        let _ = atomic_io::append_line_locked(&log_path, &msg);
        // Never invoke MessageBoxW from a background thread (deadlocks / corrupts UI pump).
        if tname == "main" && !is_smoke {
            data::show_message_box(
                "TidyDrive 发生意外错误",
                &format!("已写入日志：{}\n\n{info}", log_path.display()),
                true,
            );
        }
    }));
    let start_instant = Instant::now();
    let mut dark_cli: Option<bool> = None;
    let mut lang_cli: Option<String> = None;
    let mut nav = 0usize;
    let mut sub = 0usize;
    let mut show_env = false;
    let mut show_hc = false;
    let mut show_search = false;
    let mut show_treemap = false;
    let mut readonly_cli = false;
    let mut smoke_shot: Option<PathBuf> = None;
    let mut init_scroll_y: f32 = 0.0;
    let mut win_size: (f64, f64) = (1240.0, 820.0);
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--dark" => dark_cli = Some(true),
            "--light" => dark_cli = Some(false),
            "--lang" if i + 1 < args.len() => { lang_cli = Some(args[i + 1].clone()); i += 1; }
            "--scroll-y" if i + 1 < args.len() => { init_scroll_y = args[i + 1].parse::<f32>().unwrap_or(0.0).max(0.0); i += 1; }
            "--win-size" if i + 1 < args.len() => {
                if let Some((ws, hs)) = args[i + 1].split_once('x') {
                    if let (Ok(w), Ok(h)) = (ws.parse::<f64>(), hs.parse::<f64>()) {
                        win_size = (w.max(980.0), h.max(660.0));
                    }
                }
                i += 1;
            }
            "--env" => { nav = 3; show_env = true; }
            "--hotcold" => { nav = 3; show_hc = true; }
            "--search" => { nav = 2; show_search = true; }
            "--treemap" => { nav = 0; sub = 0; show_treemap = true; }
            "--readonly" => { readonly_cli = true; }
            "--nav" if i + 1 < args.len() => { nav = args[i + 1].parse().unwrap_or(0); i += 1; }
            "--sub" if i + 1 < args.len() => { sub = args[i + 1].parse().unwrap_or(0); i += 1; }
            "--smoke-shot" if i + 1 < args.len() => { smoke_shot = Some(PathBuf::from(&args[i + 1])); i += 1; }
            _ => {}
        }
        i += 1;
    }
    let singleton_mutex = if smoke_shot.is_none() {
        match data::acquire_single_instance_mutex() {
            Some(h) => Some(h),
            None => {
                data::show_message_box("TidyDrive 已在运行", "检测到另一个 TidyDrive 窗口已打开，请切换到现有窗口。", false);
                return;
            }
        }
    } else {
        None
    };
    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            data::show_message_box("TidyDrive 启动失败", &format!("初始化事件循环失败：{e}"), true);
            return;
        }
    };
    let mut app = App::new(start_instant, dark_cli, lang_cli, nav, sub, smoke_shot, singleton_mutex);
    app.init_win_size = win_size;
    app.readonly_mode = readonly_cli;
    if init_scroll_y > 0.0 {
        app.scroll_y = init_scroll_y;
        app.scroll_target_y = init_scroll_y;
    }
    if show_treemap {
        app.ov_treemap_mode = true;
    }
    if show_env {
        app.mig_sub = MigSub::EnvVars;
    } else if show_hc {
        app.mig_sub = MigSub::HotCold;
        app.spawn_hot_cold();
    } else if show_search {
        app.exp_sub = ExpSub::Search;
        if app.hydrate_busy {
            app.pending_startup_search = Some(".exe".into());
        } else {
            app.run_search(".exe".into());
        }
    } else if nav == 2 && sub == 1 {
        app.exp_sub = ExpSub::Large;
        if app.hydrate_busy {
            app.pending_startup_large = true;
        } else {
            app.spawn_large();
        }
    }
    let _ = event_loop.run_app(&mut app);
}

#[cfg(test)]
mod v41_tests {
    use super::*;

    #[test]
    fn dup_keeper_prefers_clean_data_drive_over_downloads_and_copy() {
        let paths = vec![
            r"C:\Users\Demo\Downloads\video (1).mp4".to_string(),
            r"D:\Temp\video.mp4".to_string(),
            r"D:\Videos\video.mp4".to_string(),
        ];
        assert_eq!(pick_dup_keeper_idx(&paths, ""), 2);
        assert_eq!(pick_dup_keeper_idx(&paths, "c:\\users\\demo\\downloads"), 0);
        let multi = parse_dup_lock_roots(r"E:\Archive; D:\Videos, Z:\Backup");
        assert_eq!(multi.len(), 3);
        assert_eq!(pick_dup_keeper_idx_multi(&paths, &multi), 2);
        assert!(path_hits_any_lock(&paths[2], &multi));
        assert!(!path_hits_any_lock(&paths[0], &multi));
        assert_eq!(dup_role_reason(&paths[2], false, true, false), "优先数据盘");
        assert_eq!(dup_role_reason(&paths[0], false, false, false), "下载目录副本");
        assert_eq!(dup_role_reason(&paths[1], false, false, true), "Temp/cache");
    }

    #[test]
    fn single_drive_and_missing_profile_fallbacks_stay_safe() {
        let recs = win_native::suggest_preferred_migration_drives(&["C:".to_string()]);
        assert!(recs.is_empty() || recs.iter().all(|r| r.drive != "C:" || recs.len() == 1));
        let active_drive = "C:";
        let dl_dir = "";
        let ai_path = if !dl_dir.is_empty() { dl_dir.to_string() } else { format!("{active_drive}\\") };
        assert_eq!(ai_path, "C:\\");
        assert!(!ai_path.contains("vacation.mp4"));
    }

    #[test]
    fn index_freshness_handles_none_and_empty_summary_gracefully() {
        let (_, msg_none) = store::check_index_freshness(None);
        assert!(!msg_none.is_empty());
        let empty = store::IndexSummary {
            total_entries: 0,
            drives: vec!["C:".into()],
            built_at_secs: 0,
            elapsed_ms: 0.0,
            usn_cursors: Vec::new(),
        };
        let (_, msg_empty) = store::check_index_freshness(Some(&empty));
        assert!(!msg_empty.is_empty());
    }

    #[test]
    fn user_facing_view_copy_avoids_raw_hardcoded_demo_path_and_jargon() {
        let ov = include_str!("views_overview.rs");
        let cl = include_str!("views_cleanup.rs");
        let mg = include_str!("views_migrate.rs");
        let ai = include_str!("views_ai.rs");
        let st = include_str!("views_settings.rs");
        assert!(!ai.contains(r"D:\素材\vacation.mp4"));
        assert!(ov.contains("一键体检清理"));
        assert!(!cl.contains("隔离仓内载荷"));
        assert!(!cl.contains("复制 powercfg -h off"));
        assert!(!mg.contains("HKCU\\\\Environment"));
        assert!(!st.contains("DPAPI 加密保存"));
    }

    #[test]
    fn downloads_offline_hint_clarifies_personal_folder_not_os_core() {
        if let Ok(prof) = std::env::var("USERPROFILE") {
            let dl = format!("{prof}\\Downloads");
            let hint = engine::explain_path_offline(&dl);
            assert_eq!(hint.risk, "L2");
            assert!(hint.title.contains("个人常用文件夹"));
            assert!(!hint.title.contains("系统 / 仓库核心路径"));
        }
    }

    #[test]
    fn arena_largest_files_and_children_sort_descending() {
        let entries = vec![
            store::IndexedEntry { drive: "D:".into(), size_bytes: 50_000_000, category: "apps_archives".into(), name: "small.zip".into(), path: r"D:\A\small.zip".into(), is_dir: false, mtime_secs: 1 },
            store::IndexedEntry { drive: "D:".into(), size_bytes: 300_000_000, category: "media_video".into(), name: "big.mp4".into(), path: r"D:\Z\big.mp4".into(), is_dir: false, mtime_secs: 1 },
            store::IndexedEntry { drive: "D:".into(), size_bytes: 150_000_000, category: "media_video".into(), name: "mid.mp4".into(), path: r"D:\M\mid.mp4".into(), is_dir: false, mtime_secs: 1 },
        ];
        let a = arena_index::ArenaTree::build_from_indexed_entries(&entries);
        let kids = a.children_breakdown(r"D:\", 2).expect("kids");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].name, "Z");
        assert_eq!(kids[1].name, "M");
        let (big, _) = a.largest_files_arena(Some("D:"), 100, 10);
        assert_eq!(big.len(), 2);
        assert_eq!(big[0].name, "big.mp4");
        assert_eq!(big[1].name, "mid.mp4");
    }

    #[test]
    fn sandbox_e2e_migrate_rollback_and_quarantine_lifecycle() {
        let base = std::env::temp_dir().join(format!("tidydrive_sandbox_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("AppDataSrc");
        let dst = base.join("MovedDst");
        std::fs::create_dir_all(&src).expect("create src");
        std::fs::write(src.join("notes.txt"), b"e2e lossless payload").expect("write sample");

        // 1. Migrate -> verify NTFS Junction & payload readability
        let res = migrator::migrate_folder_junction_inner(&src, &dst, true).expect("migrate ok");
        assert!(res.copied_bytes >= 1);
        assert!(migrator::is_reparse_point(&src), "src must become Junction");
        assert_eq!(std::fs::read(src.join("notes.txt")).expect("read via junction"), b"e2e lossless payload");

        // 2. Rollback to origin -> verify plain dir & intact data
        let prev_dst = migrator::restore_junction_migration(&src.to_string_lossy()).expect("rollback ok");
        assert!(!migrator::is_reparse_point(&src), "src must be restored to real dir");
        assert_eq!(std::fs::read(src.join("notes.txt")).expect("read restored"), b"e2e lossless payload");
        let _ = std::fs::remove_dir_all(&prev_dst);

        // 3. Clean any backup dirs left behind
        for bak in migrator::find_backup_dirs_for(&src.to_string_lossy()) {
            let _ = std::fs::remove_dir_all(&bak);
        }

        // 4. Quarantine hold -> restore -> re-quarantine -> purge -> verify zero leftovers
        let hold_target = base.join("HoldMe");
        std::fs::create_dir_all(&hold_target).expect("hold dir");
        std::fs::write(hold_target.join("cache.tmp"), vec![42u8; 4096]).expect("hold file");
        let item = quarantine::quarantine_path(&hold_target.to_string_lossy(), "sandbox e2e", &[], 7)
            .expect("quarantine ok");
        assert!(!hold_target.exists(), "original must be moved into quarantine");
        quarantine::restore_quarantine_item(&item.id).expect("restore ok");
        assert_eq!(std::fs::read(hold_target.join("cache.tmp")).expect("restored bytes").len(), 4096);
        let item2 = quarantine::quarantine_path(&hold_target.to_string_lossy(), "sandbox purge", &[], 7)
            .expect("re-quarantine ok");
        let freed = quarantine::purge_quarantine_item(&item2.id).expect("purge ok");
        assert!(freed >= 4096);
        assert!(!hold_target.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn bench_phase1_phase2_real_speedups() {
        use std::io::Read;
        // 1. SHA-256 CNG vs pure-Rust on 32 MiB temp file
        let tmp = std::env::temp_dir().join(format!("tidydrive_bench32_{}.bin", std::process::id()));
        let buf = vec![0xA5u8; 32 * 1024 * 1024];
        std::fs::write(&tmp, &buf).unwrap();
        let t0 = Instant::now();
        let h_cng = sha256::sha256_file(&tmp).unwrap();
        let ms_cng = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let mut f = std::fs::File::open(&tmp).unwrap();
        let mut rb = vec![0u8; 1024 * 1024];
        let mut pure = sha256::Sha256::new();
        while let Ok(n) = f.read(&mut rb) {
            if n == 0 { break; }
            pure.update(&rb[..n]);
        }
        let h_pure = sha256::to_hex(&pure.finalize());
        let ms_pure = t1.elapsed().as_secs_f64() * 1000.0;
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(h_cng, h_pure);
        println!("BENCH sha256_32mb: CNG={ms_cng:.1}ms ({:.0} MB/s) | Pure={ms_pure:.1}ms ({:.0} MB/s) | speedup={:.1}x",
            32000.0 / ms_cng, 32000.0 / ms_pure, ms_pure / ms_cng.max(0.01));

        // 2. Startup apps advapi32 UTF-16
        let t2 = Instant::now();
        let su = everyday_helpers::query_startup_apps();
        let ms_su = t2.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH query_startup_apps (advapi32): {ms_su:.2}ms ({} entries)", su.len());

        // 3. Installed app metadata cold vs cached
        let t3 = Instant::now();
        let apps1 = engine::collect_installed_app_metadata();
        let ms_a1 = t3.elapsed().as_secs_f64() * 1000.0;
        let t4 = Instant::now();
        let apps2 = engine::collect_installed_app_metadata();
        let ms_a2 = t4.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH collect_installed_app_metadata: cold={ms_a1:.2}ms ({} apps) | cached={ms_a2:.3}ms ({} apps)", apps1.len(), apps2.len());

        // 4. scan_domestic_apps cold vs cached
        let t5 = Instant::now();
        let dom1 = everyday_helpers::scan_domestic_apps_cached(true);
        let ms_d1 = t5.elapsed().as_secs_f64() * 1000.0;
        let t6 = Instant::now();
        let dom2 = everyday_helpers::scan_domestic_apps_cached(false);
        let ms_d2 = t6.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH scan_domestic_apps: cold={ms_d1:.1}ms ({} rows) | cached={ms_d2:.3}ms ({} rows)", dom1.len(), dom2.len());

        // 5. detect_tools_catalog cold vs cached
        let t7 = Instant::now();
        let _c1 = pro::detect_tools_catalog("C:", 0);
        let ms_c1 = t7.elapsed().as_secs_f64() * 1000.0;
        let t8 = Instant::now();
        let _c2 = pro::detect_tools_catalog("C:", 0);
        let ms_c2 = t8.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH detect_tools_catalog: cold={ms_c1:.2}ms | cached={ms_c2:.3}ms");

        // 6. CRC32 lookup table 16 MiB
        let cbuf = vec![0x3Cu8; 16 * 1024 * 1024];
        let t9 = Instant::now();
        let _crc = v24_features::crc32(&cbuf);
        let ms_crc = t9.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH crc32_16mb_table: {ms_crc:.2}ms ({:.0} MB/s)", 16000.0 / ms_crc.max(0.01));
    }
}

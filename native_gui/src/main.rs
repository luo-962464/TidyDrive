#![windows_subsystem = "windows"]

//! TidyDrive 纯原生桌面版 (Rust + egui/eframe + glow)
//!
//! - 零 WebView2 / 零 Chromium / 零 HTML / 零 Python / 零 VC++ 外部运行库 (+crt-static)
//! - 复刻原版 Apple Liquid Glass 浅色/深色毛玻璃界面、左侧导览栏、多盘分段条与各模块交互
//! - 所有扫描任务均在后台线程执行，界面绝不卡死；删除操作始终经过不可变保护名单 + 回收站

#[allow(dead_code)]
#[path = "../../native_wgpu/src/json_min.rs"]
mod json_min;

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

mod engine;
mod theme;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Margin, Rect, RichText, ScrollArea, Stroke,
    TextureHandle, TextureOptions, Vec2,
};

use engine::{
    AppFootprint, BreakdownItem, CacheEntry, DriveBreakdown, DupGroup, FolderHint, LargeFileItem,
    MigrationCandidate, SnapshotFrame,
};
use theme::Palette;
use win_native::{RecycleBinStats, VolumeStats};

const APP_ICON_PNG: &[u8] = include_bytes!("../../src/disk_cleaner/ui/app_icon.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Overview,
    Cleanup,
    Explore,
    Migrate,
    Ai,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OvSubTab {
    Drill,
    Apps,
    Timeline,
    Health,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpSubTab {
    Tree,
    LargeFiles,
    Duplicates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheFilter {
    All,
    L1,
    L2,
    System,
    App,
    Dev,
}

enum WorkerMsg {
    Overview {
        drives: Vec<VolumeStats>,
        rb: RecycleBinStats,
    },
    Breakdown(DriveBreakdown),
    Children {
        path: String,
        items: Vec<BreakdownItem>,
        elapsed_ms: f64,
    },
    Caches {
        items: Vec<CacheEntry>,
        elapsed_ms: f64,
        is_eod: bool,
    },
    Apps {
        apps: Vec<AppFootprint>,
        elapsed_ms: f64,
    },
    LargeFiles {
        items: Vec<LargeFileItem>,
        elapsed_ms: f64,
    },
    Duplicates {
        groups: Vec<DupGroup>,
        elapsed_ms: f64,
    },
    Migration {
        items: Vec<MigrationCandidate>,
        elapsed_ms: f64,
    },
    CleanupDone {
        moved: usize,
        recycled_bytes: u64,
        skipped: Vec<(String, String)>,
        source_tag: &'static str,
    },
}

struct PendingConfirm {
    title: String,
    summary: String,
    items: Vec<native_cleanup::CleanupItem>,
    source_tag: &'static str,
}

struct TidyDriveApp {
    dark_mode: bool,
    active_tab: MainTab,
    ov_sub: OvSubTab,
    exp_sub: ExpSubTab,
    cache_filter: CacheFilter,
    cache_search: String,

    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,
    logo_tex: Option<TextureHandle>,
    font_label: String,
    startup_ms: f64,
    self_mem_mb: f64,
    last_mem_poll: Instant,

    drives: Vec<VolumeStats>,
    recycle_bin: RecycleBinStats,
    active_drive: String,
    breakdown: Option<DriveBreakdown>,
    breakdown_busy: bool,

    // Drill-down path in Overview
    drill_path: String,
    drill_items: Vec<BreakdownItem>,
    drill_elapsed_ms: f64,
    drill_busy: bool,

    // Apps map
    apps: Vec<AppFootprint>,
    apps_elapsed_ms: f64,
    apps_busy: bool,
    apps_loaded: bool,

    // Snapshots
    snapshots: Vec<SnapshotFrame>,

    // Cleanup & EOD
    caches: Vec<CacheEntry>,
    cache_elapsed_ms: f64,
    cache_busy: bool,
    cache_loaded: bool,
    eod_items: Vec<CacheEntry>,
    eod_busy: bool,
    last_cleanup_banner: Option<(String, bool)>,

    // Explore
    exp_path: String,
    exp_tree_items: Vec<BreakdownItem>,
    exp_tree_ms: f64,
    exp_tree_busy: bool,
    large_min_mb: u64,
    large_files: Vec<LargeFileItem>,
    large_ms: f64,
    large_busy: bool,
    dup_min_mb: u64,
    dup_groups: Vec<DupGroup>,
    dup_ms: f64,
    dup_busy: bool,

    // Migrate
    mig_target_drive: String,
    mig_candidates: Vec<MigrationCandidate>,
    mig_ms: f64,
    mig_busy: bool,
    mig_loaded: bool,

    // Offline AI inspector
    ai_input: String,
    ai_result: Option<FolderHint>,

    // Toast & confirm modal
    toast: Option<(String, bool, Instant)>,
    pending_confirm: Option<PendingConfirm>,

    // Optional automated screenshot capture (`--smoke-shot <path>`)
    smoke_shot_path: Option<PathBuf>,
    smoke_shot_sent: bool,
    smoke_ready_at: Option<Instant>,
}

fn load_logo_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let pixels = img.into_raw();
    let color_image = ColorImage::from_rgba_unmultiplied(size, &pixels);
    Some(ctx.load_texture("tidydrive_logo", color_image, TextureOptions::LINEAR))
}

fn load_window_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

impl TidyDriveApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        start_instant: Instant,
        smoke_shot_path: Option<PathBuf>,
        start_dark: bool,
        start_tab: MainTab,
    ) -> Self {
        let font_label = theme::load_system_cjk_fonts(&cc.egui_ctx);
        let p = if start_dark { Palette::dark() } else { Palette::light() };
        theme::apply_visuals(&cc.egui_ctx, p);
        let logo_tex = load_logo_texture(&cc.egui_ctx);

        let (tx, rx) = mpsc::channel();
        let drives = win_native::list_fixed_drives()
            .into_iter()
            .filter_map(|d| win_native::get_volume_stats(&d))
            .collect::<Vec<_>>();
        let rb = {
            let mut items = 0u64;
            let mut bytes = 0u64;
            for d in &drives {
                if let Some(r) = win_native::query_recycle_bin(Some(&d.drive)) {
                    items += r.items;
                    bytes += r.bytes;
                }
            }
            RecycleBinStats { items, bytes }
        };
        let active_drive = drives
            .first()
            .map(|d| d.drive.clone())
            .unwrap_or_else(|| "C:".to_string());
        let mig_target_drive = drives
            .iter()
            .filter(|d| d.drive != "C:")
            .max_by_key(|d| d.free_bytes)
            .map(|d| d.drive.clone())
            .unwrap_or_else(|| active_drive.clone());

        let snapshots = engine::load_snapshots(&active_drive);
        let exp_path = std::env::var("USERPROFILE").unwrap_or_else(|_| format!("{active_drive}\\"));

        let mut app = Self {
            dark_mode: start_dark,
            active_tab: start_tab,
            ov_sub: OvSubTab::Drill,
            exp_sub: ExpSubTab::Tree,
            cache_filter: CacheFilter::All,
            cache_search: String::new(),
            tx,
            rx,
            logo_tex,
            font_label,
            startup_ms: start_instant.elapsed().as_secs_f64() * 1000.0,
            self_mem_mb: engine::query_self_memory_mb(),
            last_mem_poll: Instant::now(),
            drives,
            recycle_bin: rb,
            active_drive: active_drive.clone(),
            breakdown: None,
            breakdown_busy: false,
            drill_path: format!("{active_drive}\\"),
            drill_items: Vec::new(),
            drill_elapsed_ms: 0.0,
            drill_busy: false,
            apps: Vec::new(),
            apps_elapsed_ms: 0.0,
            apps_busy: false,
            apps_loaded: false,
            snapshots,
            caches: Vec::new(),
            cache_elapsed_ms: 0.0,
            cache_busy: false,
            cache_loaded: false,
            eod_items: Vec::new(),
            eod_busy: false,
            last_cleanup_banner: None,
            exp_path,
            exp_tree_items: Vec::new(),
            exp_tree_ms: 0.0,
            exp_tree_busy: false,
            large_min_mb: 100,
            large_files: Vec::new(),
            large_ms: 0.0,
            large_busy: false,
            dup_min_mb: 20,
            dup_groups: Vec::new(),
            dup_ms: 0.0,
            dup_busy: false,
            mig_target_drive,
            mig_candidates: Vec::new(),
            mig_ms: 0.0,
            mig_busy: false,
            mig_loaded: false,
            ai_input: String::new(),
            ai_result: None,
            toast: None,
            pending_confirm: None,
            smoke_shot_path,
            smoke_shot_sent: false,
            smoke_ready_at: None,
        };
        app.spawn_breakdown(&active_drive);
        if start_tab == MainTab::Cleanup {
            app.spawn_caches(false);
        } else if start_tab == MainTab::Explore {
            let root = app.exp_path.clone();
            app.spawn_children(&root, true);
        } else if start_tab == MainTab::Migrate {
            app.spawn_migration();
        }
        app
    }

    fn show_toast(&mut self, msg: impl Into<String>, is_err: bool) {
        self.toast = Some((msg.into(), is_err, Instant::now()));
    }

    fn spawn_overview_refresh(&self) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let drives: Vec<VolumeStats> = win_native::list_fixed_drives()
                .into_iter()
                .filter_map(|d| win_native::get_volume_stats(&d))
                .collect();
            let mut items = 0u64;
            let mut bytes = 0u64;
            for d in &drives {
                if let Some(r) = win_native::query_recycle_bin(Some(&d.drive)) {
                    items += r.items;
                    bytes += r.bytes;
                }
            }
            let _ = tx.send(WorkerMsg::Overview {
                drives,
                rb: RecycleBinStats { items, bytes },
            });
        });
    }

    fn spawn_breakdown(&mut self, drive: &str) {
        let drv = drive.to_string();
        self.active_drive = drv.clone();
        self.drill_path = format!("{drv}\\");
        self.breakdown_busy = true;
        self.snapshots = engine::load_snapshots(&drv);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let bd = engine::scan_drive_breakdown(&drv);
            let _ = tx.send(WorkerMsg::Breakdown(bd));
        });
    }

    fn spawn_children(&mut self, path: &str, for_explore: bool) {
        let p = path.to_string();
        if for_explore {
            self.exp_path = p.clone();
            self.exp_tree_busy = true;
        } else {
            self.drill_path = p.clone();
            self.drill_busy = true;
        }
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (items, elapsed_ms) = engine::list_children_measured(std::path::Path::new(&p), 10_000, 40);
            let _ = tx.send(WorkerMsg::Children {
                path: p,
                items,
                elapsed_ms,
            });
        });
    }

    fn spawn_caches(&mut self, is_eod: bool) {
        if is_eod {
            self.eod_busy = true;
        } else {
            self.cache_busy = true;
            self.cache_loaded = true;
        }
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (items, elapsed_ms) = engine::scan_caches(is_eod);
            let _ = tx.send(WorkerMsg::Caches {
                items,
                elapsed_ms,
                is_eod,
            });
        });
    }

    fn spawn_apps(&mut self) {
        self.apps_busy = true;
        self.apps_loaded = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (apps, elapsed_ms) = engine::scan_installed_apps_and_sizes();
            let _ = tx.send(WorkerMsg::Apps { apps, elapsed_ms });
        });
    }

    fn spawn_large_files(&mut self) {
        let root = self.exp_path.clone();
        let min_mb = self.large_min_mb;
        self.large_busy = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (items, elapsed_ms) =
                engine::scan_large_files(std::path::Path::new(&root), min_mb, 60);
            let _ = tx.send(WorkerMsg::LargeFiles { items, elapsed_ms });
        });
    }

    fn spawn_duplicates(&mut self) {
        let root = self.exp_path.clone();
        let min_mb = self.dup_min_mb;
        self.dup_busy = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (groups, elapsed_ms) = engine::scan_duplicates(std::path::Path::new(&root), min_mb);
            let _ = tx.send(WorkerMsg::Duplicates { groups, elapsed_ms });
        });
    }

    fn spawn_migration(&mut self) {
        self.mig_busy = true;
        self.mig_loaded = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (items, elapsed_ms) = engine::scan_migration_candidates();
            let _ = tx.send(WorkerMsg::Migration { items, elapsed_ms });
        });
    }

    fn spawn_cleanup(&mut self, items: Vec<native_cleanup::CleanupItem>, source_tag: &'static str) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let out = native_cleanup::execute_cleanup_items(&items, false);
            let _ = tx.send(WorkerMsg::CleanupDone {
                moved: out.moved_count,
                recycled_bytes: out.recycled_bytes,
                skipped: out.skipped,
                source_tag,
            });
        });
    }

    fn open_ai_inspect(&mut self, path: &str) {
        self.ai_input = path.to_string();
        self.ai_result = Some(engine::explain_path_offline(path));
        self.active_tab = MainTab::Ai;
    }

    fn ask_recycle_single(&mut self, path: &str, action: &str, label: &str) {
        self.pending_confirm = Some(PendingConfirm {
            title: "确认移入 Windows 回收站".to_string(),
            summary: format!("将把「{label}」安全移入回收站（随时可还原）：\n{path}"),
            items: vec![native_cleanup::CleanupItem {
                path: path.to_string(),
                action: action.to_string(),
            }],
            source_tag: "single",
        });
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMsg::Overview { drives, rb } => {
                    self.drives = drives;
                    self.recycle_bin = rb;
                }
                WorkerMsg::Breakdown(bd) => {
                    if bd.volume.drive == self.active_drive {
                        self.drill_items = bd.items.clone();
                        self.drill_elapsed_ms = bd.elapsed_ms;
                        self.drill_path = format!("{}\\", bd.volume.drive);
                        self.breakdown = Some(bd);
                        self.breakdown_busy = false;
                    }
                }
                WorkerMsg::Children {
                    path,
                    items,
                    elapsed_ms,
                } => {
                    if self.active_tab == MainTab::Explore {
                        self.exp_path = path;
                        self.exp_tree_items = items;
                        self.exp_tree_ms = elapsed_ms;
                        self.exp_tree_busy = false;
                    } else {
                        self.drill_path = path;
                        self.drill_items = items;
                        self.drill_elapsed_ms = elapsed_ms;
                        self.drill_busy = false;
                    }
                }
                WorkerMsg::Caches {
                    items,
                    elapsed_ms,
                    is_eod,
                } => {
                    if is_eod {
                        self.eod_items = items;
                        self.eod_busy = false;
                        self.show_toast(format!("收工体检完成，耗时 {:.0} ms", elapsed_ms), false);
                    } else {
                        self.caches = items;
                        self.cache_elapsed_ms = elapsed_ms;
                        self.cache_busy = false;
                    }
                }
                WorkerMsg::Apps { apps, elapsed_ms } => {
                    self.apps = apps;
                    self.apps_elapsed_ms = elapsed_ms;
                    self.apps_busy = false;
                }
                WorkerMsg::LargeFiles { items, elapsed_ms } => {
                    self.large_files = items;
                    self.large_ms = elapsed_ms;
                    self.large_busy = false;
                }
                WorkerMsg::Duplicates { groups, elapsed_ms } => {
                    self.dup_groups = groups;
                    self.dup_ms = elapsed_ms;
                    self.dup_busy = false;
                }
                WorkerMsg::Migration { items, elapsed_ms } => {
                    self.mig_candidates = items;
                    self.mig_ms = elapsed_ms;
                    self.mig_busy = false;
                }
                WorkerMsg::CleanupDone {
                    moved,
                    recycled_bytes,
                    skipped,
                    source_tag,
                } => {
                    let msg = if skipped.is_empty() {
                        format!("已移入回收站 {moved} 项（{}）", engine::fmt_bytes(recycled_bytes))
                    } else if moved > 0 {
                        format!(
                            "已移入回收站 {moved} 项（{}），另有 {} 项被占用或受保护跳过：{}",
                            engine::fmt_bytes(recycled_bytes),
                            skipped.len(),
                            skipped[0].1
                        )
                    } else {
                        format!("未能移入回收站：{}（共 {} 项跳过）", skipped[0].1, skipped.len())
                    };
                    let is_err = moved == 0 && !skipped.is_empty();
                    self.last_cleanup_banner = Some((msg.clone(), is_err));
                    self.show_toast(msg, is_err);
                    self.spawn_overview_refresh();
                    if source_tag == "caches" {
                        self.spawn_caches(false);
                    } else if source_tag == "eod" {
                        self.eod_items.clear();
                        self.spawn_caches(true);
                    } else if self.active_tab == MainTab::Overview {
                        let drv = self.active_drive.clone();
                        self.spawn_breakdown(&drv);
                    }
                }
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, p: Palette) {
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(236.0)
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .stroke(Stroke::new(1.0_f32, p.hairline_inner))
                    .inner_margin(Margin::symmetric(14, 16)),
            )
            .show(ctx, |ui| {
                // Brand
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        let img = egui::Image::new(tex)
                            .fit_to_exact_size(Vec2::new(36.0, 36.0))
                            .corner_radius(CornerRadius::same(9));
                        ui.add(img);
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(36.0, 36.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(9), p.blue);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new("TidyDrive").size(15.5).strong().color(p.fg_primary));
                        ui.label(RichText::new("磁盘轻收纳 · 纯原生版").size(11.0).color(p.fg_secondary));
                    });
                });

                ui.add_space(16.0);
                ui.label(RichText::new("储存空间").size(11.0).strong().color(p.fg_tertiary));
                ui.add_space(4.0);
                if theme::nav_item(ui, "存储概览", self.active_tab == MainTab::Overview, p) {
                    self.active_tab = MainTab::Overview;
                }
                if theme::nav_item(ui, "智能瘦身", self.active_tab == MainTab::Cleanup, p) {
                    self.active_tab = MainTab::Cleanup;
                    if !self.cache_loaded {
                        self.spawn_caches(false);
                    }
                }
                if theme::nav_item(ui, "大文件与去重", self.active_tab == MainTab::Explore, p) {
                    self.active_tab = MainTab::Explore;
                    if self.exp_tree_items.is_empty() && !self.exp_tree_busy {
                        let root = self.exp_path.clone();
                        self.spawn_children(&root, true);
                    }
                }
                if theme::nav_item(ui, "无损搬家", self.active_tab == MainTab::Migrate, p) {
                    self.active_tab = MainTab::Migrate;
                    if !self.mig_loaded {
                        self.spawn_migration();
                    }
                }

                ui.add_space(14.0);
                ui.label(RichText::new("系统").size(11.0).strong().color(p.fg_tertiary));
                ui.add_space(4.0);
                if theme::nav_item(ui, "随手 AI 识别", self.active_tab == MainTab::Ai, p) {
                    self.active_tab = MainTab::Ai;
                }
                if theme::nav_item(ui, "系统设置与自检", self.active_tab == MainTab::Settings, p) {
                    self.active_tab = MainTab::Settings;
                    self.self_mem_mb = engine::query_self_memory_mb();
                }

                // Push footer to bottom dynamically so all drive cards show without clipping
                let drive_card_h = (self.drives.len() as f32 * 52.0).clamp(80.0, 260.0);
                let footer_h = drive_card_h + 62.0;
                let rem = (ui.available_height() - footer_h).max(12.0);
                ui.add_space(rem);

                ui.separator();
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("sidebar_drives")
                    .max_height(drive_card_h)
                    .show(ui, |ui| {
                        for d in &self.drives {
                            let low = d.free_bytes <= 20 * 1024 * 1024 * 1024;
                            egui::Frame::new()
                                .fill(p.card)
                                .stroke(Stroke::new(1.0_f32, p.hairline_inner))
                                .corner_radius(CornerRadius::same(9))
                                .inner_margin(Margin::symmetric(9, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&d.drive).size(12.0).strong().color(p.fg_primary));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.label(
                                                RichText::new(format!("剩 {}", engine::fmt_bytes(d.free_bytes)))
                                                    .size(11.0)
                                                    .color(if low { p.red } else { p.fg_secondary }),
                                            );
                                        });
                                    });
                                    let (bar_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.5), egui::Sense::hover());
                                    ui.painter().rect_filled(bar_r, CornerRadius::same(4), p.subtle);
                                    let fill_w = bar_r.width() * (d.used_pct as f32 / 100.0).clamp(0.02, 1.0);
                                    let fill_r = Rect::from_min_size(bar_r.min, Vec2::new(fill_w, bar_r.height()));
                                    ui.painter().rect_filled(fill_r, CornerRadius::same(4), if low { p.red } else { p.blue });
                                });
                            ui.add_space(4.0);
                        }
                    });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    egui::Frame::new()
                        .fill(p.subtle)
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::same(2))
                        .show(ui, |ui| {
                            if theme::seg_tab(ui, "浅色", !self.dark_mode, p) {
                                self.dark_mode = false;
                                theme::apply_visuals(ctx, Palette::light());
                            }
                            if theme::seg_tab(ui, "深色", self.dark_mode, p) {
                                self.dark_mode = true;
                                theme::apply_visuals(ctx, Palette::dark());
                            }
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("退出").size(11.5).color(p.red))
                                    .fill(p.card_strong)
                                    .stroke(Stroke::new(1.0_f32, p.hairline_strong))
                                    .corner_radius(CornerRadius::same(8)),
                            )
                            .clicked()
                        {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("刷新").size(11.5).color(p.fg_primary))
                                    .fill(p.card_strong)
                                    .stroke(Stroke::new(1.0_f32, p.hairline_strong))
                                    .corner_radius(CornerRadius::same(8)),
                            )
                            .clicked()
                        {
                            self.spawn_overview_refresh();
                            let drv = self.active_drive.clone();
                            self.spawn_breakdown(&drv);
                            self.show_toast("已触发全盘刷新", false);
                        }
                    });
                });
            });
    }

    fn render_overview(&mut self, ui: &mut egui::Ui, p: Palette) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("储存空间").size(24.0).strong().color(p.fg_primary));
                ui.label(
                    RichText::new("查看本机各硬盘健康度与占用分类 · 所有删除均先进入回收站")
                        .size(12.5)
                        .color(p.fg_secondary),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::soft_button(ui, "脱敏体检单", p).clicked() {
                    match engine::export_redacted_report() {
                        Ok(out) => self.show_toast(format!("已导出体检单：{}", out.display()), false),
                        Err(e) => self.show_toast(e, true),
                    }
                }
                theme::pill(ui, "零 WebView", p.blue, p.blue_soft);
                theme::pill(ui, "纯原生 Win32", p.green, p.green_soft);
            });
        });

        ui.add_space(12.0);
        // Main breakdown card
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!("{} 占用分析", self.active_drive))
                            .size(15.5)
                            .strong()
                            .color(p.fg_primary),
                    );
                    if let Some(bd) = &self.breakdown {
                        ui.label(
                            RichText::new(format!(
                                "已用 {} / {} ({:.1}%) · 可用 {} · 扫描耗时 {:.0} ms",
                                engine::fmt_bytes(bd.volume.used_bytes),
                                engine::fmt_bytes(bd.volume.total_bytes),
                                bd.volume.used_pct,
                                engine::fmt_bytes(bd.volume.free_bytes),
                                bd.elapsed_ms
                            ))
                            .size(12.0)
                            .color(p.fg_secondary),
                        );
                    } else {
                        ui.label(RichText::new("正在多线程测算储存空间分布...").size(12.0).color(p.fg_secondary));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::soft_button(ui, if self.breakdown_busy { "扫描中..." } else { "重测" }, p).clicked()
                        && !self.breakdown_busy
                    {
                        let drv = self.active_drive.clone();
                        self.spawn_breakdown(&drv);
                    }
                    egui::Frame::new()
                        .fill(p.subtle)
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(3))
                        .show(ui, |ui| {
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let drive_ids: Vec<String> = self.drives.iter().map(|d| d.drive.clone()).collect();
                                for d in drive_ids {
                                    let label = format!("{} 盘", d.trim_end_matches(':'));
                                    if theme::seg_tab(ui, &label, self.active_drive == d, p) {
                                        self.spawn_breakdown(&d);
                                    }
                                }
                            });
                        });
                });
            });

            ui.add_space(12.0);
            if let Some(bd) = &self.breakdown {
                let seg_pairs: Vec<(&str, f32)> = bd.segments.iter().map(|s| (s.id, s.pct)).collect();
                theme::draw_segmented_bar(ui, 26.0, &seg_pairs, p);
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
                    for s in &bd.segments {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (dot_r, _) = ui.allocate_exact_size(Vec2::new(9.0, 9.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 4.2, p.segment_color(s.id));
                            ui.label(
                                RichText::new(format!("{} {}", s.label, engine::fmt_bytes(s.bytes)))
                                    .size(11.5)
                                    .color(p.fg_secondary),
                            );
                        });
                    }
                });
            } else {
                ui.spinner();
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("点击「立即去清理」查看可安全释放的系统与软件缓存。")
                        .size(12.0)
                        .color(p.fg_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "立即去清理 ›", p).clicked() {
                        self.active_tab = MainTab::Cleanup;
                        if !self.cache_loaded {
                            self.spawn_caches(false);
                        }
                    }
                    if theme::soft_button(ui, "大文件夹搬家", p).clicked() {
                        self.active_tab = MainTab::Migrate;
                        if !self.mig_loaded {
                            self.spawn_migration();
                        }
                    }
                });
            });
        });

        ui.add_space(10.0);
        // Sub-tabs
        egui::Frame::new()
            .fill(p.subtle)
            .corner_radius(CornerRadius::same(11))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if theme::seg_tab(ui, "本盘占大头明细", self.ov_sub == OvSubTab::Drill, p) {
                        self.ov_sub = OvSubTab::Drill;
                    }
                    if theme::seg_tab(ui, "按软件看占用", self.ov_sub == OvSubTab::Apps, p) {
                        self.ov_sub = OvSubTab::Apps;
                        if !self.apps_loaded {
                            self.spawn_apps();
                        }
                    }
                    if theme::seg_tab(ui, "空间快照", self.ov_sub == OvSubTab::Timeline, p) {
                        self.ov_sub = OvSubTab::Timeline;
                        self.snapshots = engine::load_snapshots(&self.active_drive);
                    }
                    if theme::seg_tab(ui, "硬件与引擎", self.ov_sub == OvSubTab::Health, p) {
                        self.ov_sub = OvSubTab::Health;
                    }
                });
            });

        ui.add_space(10.0);
        match self.ov_sub {
            OvSubTab::Drill => self.render_ov_drill(ui, p),
            OvSubTab::Apps => self.render_ov_apps(ui, p),
            OvSubTab::Timeline => self.render_ov_timeline(ui, p),
            OvSubTab::Health => self.render_ov_health(ui, p),
        }
    }

    fn render_ov_drill(&mut self, ui: &mut egui::Ui, p: Palette) {
        let mut nav_into: Option<String> = None;
        let mut open_path: Option<String> = None;
        let mut inspect_path: Option<String> = None;
        let mut recycle_req: Option<(String, String, &'static str)> = None;
        let mut go_parent = false;
        let mut go_root = false;

        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!("当前位置：{}", self.drill_path))
                            .size(14.0)
                            .strong()
                            .color(p.fg_primary),
                    );
                    ui.label(
                        RichText::new(format!(
                            "展示前 {} 项（测算耗时 {:.0} ms）· 点击目录名可继续下钻",
                            self.drill_items.len(),
                            self.drill_elapsed_ms
                        ))
                        .size(11.5)
                        .color(p.fg_secondary),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let root_str = format!("{}\\", self.active_drive);
                    if self.drill_path.len() > root_str.len() {
                        if theme::soft_button(ui, "回根目录", p).clicked() {
                            go_root = true;
                        }
                        if theme::soft_button(ui, "‹ 上一层", p).clicked() {
                            go_parent = true;
                        }
                    }
                });
            });
            ui.add_space(8.0);
            if self.drill_busy || self.breakdown_busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("正在读取目录体积...").color(p.fg_secondary));
                });
            }
            let max_sz = self.drill_items.first().map(|i| i.size_bytes).unwrap_or(1).max(1);
            for it in &self.drill_items {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            theme::draw_entry_icon(ui, it.is_dir, p);
                            let resp = ui.add(
                                egui::Label::new(
                                    RichText::new(&it.name)
                                        .size(13.0)
                                        .strong()
                                        .color(if it.is_dir { p.blue } else { p.fg_primary }),
                                )
                                .sense(if it.is_dir {
                                    egui::Sense::click()
                                } else {
                                    egui::Sense::hover()
                                }),
                            );
                            if it.is_dir && resp.clicked() && !it.is_reparse {
                                nav_into = Some(it.path.clone());
                            }
                        });
                        ui.label(RichText::new(it.hint).size(11.0).color(p.fg_tertiary));
                        let frac = (it.size_bytes as f32 / max_sz as f32).clamp(0.01, 1.0);
                        let (br, _) = ui.allocate_exact_size(Vec2::new(240.0, 4.0), egui::Sense::hover());
                        ui.painter().rect_filled(br, CornerRadius::same(3), p.subtle);
                        ui.painter().rect_filled(
                            Rect::from_min_size(br.min, Vec2::new(br.width() * frac, br.height())),
                            CornerRadius::same(3),
                            p.segment_color(it.category),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(66.0, 30.0),
                            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                            |ui| {
                                if native_cleanup::is_safe_to_recycle(std::path::Path::new(&it.path)) {
                                    if theme::soft_button(ui, "回收站", p).clicked() {
                                        recycle_req = Some((
                                            it.path.clone(),
                                            it.name.clone(),
                                            if it.is_dir { "clean_children" } else { "clean_file" },
                                        ));
                                    }
                                } else {
                                    theme::pill(ui, "受保护", p.fg_tertiary, p.subtle);
                                }
                            },
                        );
                        if theme::soft_button(ui, "识别", p).clicked() {
                            inspect_path = Some(it.path.clone());
                        }
                        if theme::soft_button(ui, "打开", p).clicked() {
                            open_path = Some(it.path.clone());
                        }
                        ui.allocate_ui_with_layout(
                            Vec2::new(78.0, 24.0),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new(engine::fmt_bytes(it.size_bytes))
                                        .size(13.0)
                                        .strong()
                                        .color(p.fg_primary),
                                );
                            },
                        );
                        theme::pill(ui, engine::category_display(it.category), p.fg_secondary, p.subtle);
                    });
                });
            }
        });

        if go_root {
            let r = format!("{}\\", self.active_drive);
            self.spawn_children(&r, false);
        } else if go_parent {
            let cur = PathBuf::from(&self.drill_path);
            if let Some(parent) = cur.parent() {
                self.spawn_children(&parent.to_string_lossy(), false);
            }
        } else if let Some(next) = nav_into {
            self.spawn_children(&next, false);
        }
        if let Some(op) = open_path {
            engine::open_path_in_explorer(&op);
        }
        if let Some(ip) = inspect_path {
            self.open_ai_inspect(&ip);
        }
        if let Some((rp, label, act)) = recycle_req {
            self.ask_recycle_single(&rp, act, &label);
        }
    }

    fn render_ov_apps(&mut self, ui: &mut egui::Ui, p: Palette) {
        let mut open_path: Option<String> = None;
        let mut rescan = false;
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("C 盘软件占用地图").size(14.5).strong().color(p.fg_primary));
                    ui.label(
                        RichText::new("直读 Windows 卸载注册表与 AppData 常见目录，不卸载不乱删，看清谁占了哪")
                            .size(12.0)
                            .color(p.fg_secondary),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, if self.apps_busy { "扫描中..." } else { "重新扫描" }, p).clicked()
                        && !self.apps_busy
                    {
                        rescan = true;
                    }
                });
            });
            ui.add_space(6.0);
            if self.apps_busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("正在读取注册表与测算 AppData...").color(p.fg_secondary));
                });
            } else {
                ui.label(
                    RichText::new(format!(
                        "共发现 {} 个 ≥ 50 MB 的软件/数据目录（耗时 {:.0} ms）",
                        self.apps.len(),
                        self.apps_elapsed_ms
                    ))
                    .size(11.5)
                    .color(p.fg_secondary),
                );
            }
            for app in &self.apps {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&app.name).size(13.0).strong().color(p.fg_primary));
                            theme::pill(ui, app.source, p.blue, p.blue_soft);
                        });
                        if !app.publisher.is_empty() {
                            ui.label(RichText::new(&app.publisher).size(11.0).color(p.fg_tertiary));
                        }
                        if !app.install_path.is_empty() {
                            ui.label(RichText::new(&app.install_path).size(11.0).color(p.fg_secondary));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !app.install_path.is_empty() && theme::soft_button(ui, "打开", p).clicked() {
                            open_path = Some(app.install_path.clone());
                        }
                        ui.label(
                            RichText::new(engine::fmt_bytes(app.total_bytes))
                                .size(13.0)
                                .strong()
                                .color(p.fg_primary),
                        );
                    });
                });
            }
        });
        if rescan {
            self.spawn_apps();
        }
        if let Some(op) = open_path {
            engine::open_path_in_explorer(&op);
        }
    }

    fn render_ov_timeline(&mut self, ui: &mut egui::Ui, p: Palette) {
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!("空间快照（{}）", self.active_drive))
                            .size(14.5)
                            .strong()
                            .color(p.fg_primary),
                    );
                    ui.label(
                        RichText::new("本地轻量记录（%LOCALAPPDATA%\\TidyDrive\\native_snapshots.tsv），零 SQLite 依赖")
                            .size(11.5)
                            .color(p.fg_secondary),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::soft_button(ui, "清空旧帧", p).clicked() {
                        let rm = engine::clear_old_snapshots(&self.active_drive);
                        self.snapshots = engine::load_snapshots(&self.active_drive);
                        self.show_toast(format!("已清理 {rm} 个旧快照，保留最新 1 帧"), false);
                    }
                    if theme::soft_button(ui, "一键精简", p).clicked() {
                        let rm = engine::compact_snapshots(&self.active_drive);
                        self.snapshots = engine::load_snapshots(&self.active_drive);
                        self.show_toast(format!("智能精简完成，移除 {rm} 个冗余快照"), false);
                    }
                    if theme::primary_button(ui, "拍一帧", p).clicked() {
                        if let Some(bd) = &self.breakdown {
                            engine::save_snapshot_from_breakdown(bd);
                            self.snapshots = engine::load_snapshots(&self.active_drive);
                            self.show_toast("已保存当前盘空间快照", false);
                        }
                    }
                });
            });
            ui.add_space(10.0);
            if self.snapshots.is_empty() {
                ui.label(RichText::new("暂无历史快照，点击右上角「拍一帧」留存基准。").color(p.fg_secondary));
            } else {
                if self.snapshots.len() >= 2 {
                    let prev = &self.snapshots[self.snapshots.len() - 2];
                    let curr = &self.snapshots[self.snapshots.len() - 1];
                    let delta = curr.used_bytes as i128 - prev.used_bytes as i128;
                    let delta_txt = if delta >= 0 {
                        format!("较上一帧增长 +{}", engine::fmt_bytes(delta as u64))
                    } else {
                        format!("较上一帧释放 -{}", engine::fmt_bytes((-delta) as u64))
                    };
                    theme::pill(
                        ui,
                        &delta_txt,
                        if delta > 0 { p.amber } else { p.green },
                        if delta > 0 { p.amber_soft } else { p.green_soft },
                    );
                    ui.add_space(6.0);
                }
                for f in self.snapshots.iter().rev().take(12) {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(engine::format_ts_relative(f.ts_secs))
                                .size(12.5)
                                .strong()
                                .color(p.fg_primary),
                        );
                        ui.label(
                            RichText::new(format!(
                                "已用 {} / {} · 可用 {}",
                                engine::fmt_bytes(f.used_bytes),
                                engine::fmt_bytes(f.total_bytes),
                                engine::fmt_bytes(f.free_bytes)
                            ))
                            .size(12.0)
                            .color(p.fg_secondary),
                        );
                    });
                }
            }
        });
    }

    fn render_ov_health(&mut self, ui: &mut egui::Ui, p: Palette) {
        theme::glass_card(ui, p, |ui| {
            ui.label(RichText::new("全盘容量与纯原生引擎状态").size(14.5).strong().color(p.fg_primary));
            ui.add_space(8.0);
            for d in &self.drives {
                let low = d.free_bytes <= 20 * 1024 * 1024 * 1024;
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} 盘", d.drive.trim_end_matches(':'))).size(13.5).strong().color(p.fg_primary));
                    ui.label(
                        RichText::new(format!(
                            "总计 {} · 已用 {} ({:.1}%) · 可用 {}",
                            engine::fmt_bytes(d.total_bytes),
                            engine::fmt_bytes(d.used_bytes),
                            d.used_pct,
                            engine::fmt_bytes(d.free_bytes)
                        ))
                        .size(12.0)
                        .color(p.fg_secondary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if low {
                            theme::pill(ui, "空间偏低", p.red, p.red_soft);
                        } else {
                            theme::pill(ui, "健康", p.green, p.green_soft);
                        }
                    });
                });
            }
            ui.separator();
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "当前进程内存 Working Set：{:.1} MB · 冷启动至首帧：{:.0} ms · 无 WebView2 子进程",
                    self.self_mem_mb, self.startup_ms
                ))
                .size(12.0)
                .color(p.fg_secondary),
            );
        });
    }

    fn render_cleanup(&mut self, ui: &mut egui::Ui, p: Palette) {
        let selected_bytes: u64 = self
            .caches
            .iter()
            .filter(|c| c.selected)
            .map(|c| c.size_bytes)
            .sum();
        let l1_bytes: u64 = self.caches.iter().filter(|c| c.risk == "L1").map(|c| c.size_bytes).sum();
        let l2_bytes: u64 = self.caches.iter().filter(|c| c.risk != "L1").map(|c| c.size_bytes).sum();

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("智能瘦身").size(24.0).strong().color(p.fg_primary));
                ui.label(
                    RichText::new("先扫描看看能安全腾出多少空间，聊天记录与个人文档绝不会被自动删除")
                        .size(12.5)
                        .color(p.fg_secondary),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::danger_button(
                    ui,
                    &format!("移入回收站 ({})", engine::fmt_bytes(selected_bytes)),
                    p,
                    selected_bytes > 0,
                )
                .clicked()
                {
                    let items: Vec<native_cleanup::CleanupItem> = self
                        .caches
                        .iter()
                        .filter(|c| c.selected)
                        .map(|c| native_cleanup::CleanupItem {
                            path: c.path.clone(),
                            action: c.action.clone(),
                        })
                        .collect();
                    self.pending_confirm = Some(PendingConfirm {
                        title: "确认批量移入回收站".to_string(),
                        summary: format!(
                            "即将清理 {} 个勾选项（预计 {}），全部经由 Windows 回收站，随时可还原。",
                            items.len(),
                            engine::fmt_bytes(selected_bytes)
                        ),
                        items,
                        source_tag: "caches",
                    });
                }
                if theme::primary_button(ui, if self.cache_busy { "扫描中..." } else { "一键扫描垃圾" }, p).clicked()
                    && !self.cache_busy
                {
                    self.spawn_caches(false);
                }
            });
        });

        ui.add_space(10.0);
        // End-of-day quick sweep card
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("今日收工一键清场（3 秒极速模式）").size(14.5).strong().color(p.fg_primary));
                    ui.label(
                        RichText::new("直查系统/编译/渲染缓存及 7 天前过期安装包，全部走回收站可恢复")
                            .size(12.0)
                            .color(p.fg_secondary),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let eod_bytes: u64 = self.eod_items.iter().map(|i| i.size_bytes).sum();
                    if !self.eod_items.is_empty()
                        && theme::danger_button(ui, &format!("一键清场 ({})", engine::fmt_bytes(eod_bytes)), p, true).clicked()
                    {
                        let items: Vec<native_cleanup::CleanupItem> = self
                            .eod_items
                            .iter()
                            .map(|c| native_cleanup::CleanupItem {
                                path: c.path.clone(),
                                action: c.action.clone(),
                            })
                            .collect();
                        self.pending_confirm = Some(PendingConfirm {
                            title: "确认执行收工清场".to_string(),
                            summary: format!(
                                "共 {} 项（约 {}），移入回收站后可在需要时恢复。",
                                items.len(),
                                engine::fmt_bytes(eod_bytes)
                            ),
                            items,
                            source_tag: "eod",
                        });
                    }
                    if theme::soft_button(ui, if self.eod_busy { "体检中..." } else { "3 秒收工体检" }, p).clicked()
                        && !self.eod_busy
                    {
                        self.spawn_caches(true);
                    }
                });
            });
            if !self.eod_items.is_empty() {
                ui.add_space(6.0);
                for it in self.eod_items.iter().take(6) {
                    ui.horizontal(|ui| {
                        theme::pill(
                            ui,
                            &it.risk,
                            if it.risk == "L1" { p.green } else { p.amber },
                            if it.risk == "L1" { p.green_soft } else { p.amber_soft },
                        );
                        ui.label(RichText::new(&it.name).size(12.0).color(p.fg_primary));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(engine::fmt_bytes(it.size_bytes)).size(12.0).strong());
                        });
                    });
                }
            }
        });

        ui.add_space(8.0);
        // 3 KPI Cards (equal height)
        ui.columns(3, |cols| {
            theme::glass_card(&mut cols[0], p, |ui| {
                ui.set_min_height(84.0);
                ui.label(RichText::new("放心可清 (L1)").size(11.5).color(p.fg_secondary));
                ui.label(RichText::new(engine::fmt_bytes(l1_bytes)).size(22.0).strong().color(p.green));
                ui.add_space(6.0);
                ui.label(RichText::new("扫描后自动预选").size(11.0).color(p.fg_tertiary));
            });
            theme::glass_card(&mut cols[1], p, |ui| {
                ui.set_min_height(84.0);
                ui.label(RichText::new("需核对后清 (L2)").size(11.5).color(p.fg_secondary));
                ui.label(RichText::new(engine::fmt_bytes(l2_bytes)).size(22.0).strong().color(p.amber));
                ui.add_space(6.0);
                ui.label(RichText::new("包仓库 / 过期安装包").size(11.0).color(p.fg_tertiary));
            });
            theme::glass_card(&mut cols[2], p, |ui| {
                ui.set_min_height(84.0);
                ui.label(RichText::new("Windows 回收站").size(11.5).color(p.fg_secondary));
                ui.label(
                    RichText::new(engine::fmt_bytes(self.recycle_bin.bytes))
                        .size(22.0)
                        .strong()
                        .color(p.fg_primary),
                );
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} 项", self.recycle_bin.items)).size(11.0).color(p.fg_tertiary));
                    if theme::soft_button(ui, "打开回收站", p).clicked() {
                        engine::open_recycle_bin();
                    }
                });
            });
        });

        if let Some((msg, is_err)) = &self.last_cleanup_banner {
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(if *is_err { p.amber_soft } else { p.green_soft })
                .stroke(Stroke::new(1.0_f32, if *is_err { p.amber } else { p.green }))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.label(RichText::new(msg).size(12.5).color(p.fg_primary));
                });
        }

        ui.add_space(10.0);
        // Filters + table
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                egui::Frame::new()
                    .fill(p.subtle)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(3))
                    .show(ui, |ui| {
                        for (f, lbl) in [
                            (CacheFilter::All, "全部"),
                            (CacheFilter::L1, "放心清"),
                            (CacheFilter::L2, "核对后清"),
                            (CacheFilter::System, "系统显卡"),
                            (CacheFilter::App, "常用软件"),
                            (CacheFilter::Dev, "开发 AI"),
                        ] {
                            if theme::seg_tab(ui, lbl, self.cache_filter == f, p) {
                                self.cache_filter = f;
                            }
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut self.cache_search)
                        .desired_width(140.0)
                        .hint_text("搜索名称或路径..."),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::soft_button(ui, "全不选", p).clicked() {
                        for c in &mut self.caches {
                            c.selected = false;
                        }
                    }
                    if theme::soft_button(ui, "只选 L1", p).clicked() {
                        for c in &mut self.caches {
                            c.selected = c.risk == "L1";
                        }
                    }
                });
            });

            if self.cache_busy {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("正在并行扫描缓存目录...").color(p.fg_secondary));
                });
            } else if self.caches.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("未发现可清理缓存，或点击「一键扫描垃圾」开始。").color(p.fg_secondary));
            } else {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("共发现 {} 项（扫描耗时 {:.0} ms）", self.caches.len(), self.cache_elapsed_ms))
                        .size(11.5)
                        .color(p.fg_secondary),
                );
            }

            let q = self.cache_search.to_lowercase();
            let mut open_path: Option<String> = None;
            for c in &mut self.caches {
                let pass_filter = match self.cache_filter {
                    CacheFilter::All => true,
                    CacheFilter::L1 => c.risk == "L1",
                    CacheFilter::L2 => c.risk != "L1",
                    CacheFilter::System => c.category == "system",
                    CacheFilter::App => c.category == "app",
                    CacheFilter::Dev => c.category == "dev",
                };
                if !pass_filter {
                    continue;
                }
                if !q.is_empty()
                    && !c.name.to_lowercase().contains(&q)
                    && !c.path.to_lowercase().contains(&q)
                {
                    continue;
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.selected, "");
                    theme::pill(
                        ui,
                        &c.risk,
                        if c.risk == "L1" { p.green } else { p.amber },
                        if c.risk == "L1" { p.green_soft } else { p.amber_soft },
                    );
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&c.name).size(13.0).strong().color(p.fg_primary));
                        ui.label(RichText::new(format!("{} · {}", c.reason, c.path)).size(11.0).color(p.fg_tertiary));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::soft_button(ui, "打开", p).clicked() {
                            open_path = Some(c.path.clone());
                        }
                        ui.label(RichText::new(engine::fmt_bytes(c.size_bytes)).size(13.0).strong());
                    });
                });
            }
            if let Some(op) = open_path {
                engine::open_path_in_explorer(&op);
            }
        });
    }

    fn render_explore(&mut self, ui: &mut egui::Ui, p: Palette) {
        ui.label(RichText::new("大文件与重复文件").size(24.0).strong().color(p.fg_primary));
        ui.label(
            RichText::new("文件夹占用透视、超大文件排查与零误报字节级去重")
                .size(12.5)
                .color(p.fg_secondary),
        );
        ui.add_space(10.0);

        // Path toolbar
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("目标目录：").size(12.5).strong().color(p.fg_primary));
                ui.add(egui::TextEdit::singleline(&mut self.exp_path).desired_width(360.0));
                if let Ok(prof) = std::env::var("USERPROFILE") {
                    if theme::soft_button(ui, "下载", p).clicked() {
                        self.exp_path = format!("{prof}\\Downloads");
                    }
                    if theme::soft_button(ui, "桌面", p).clicked() {
                        self.exp_path = format!("{prof}\\Desktop");
                    }
                }
                if theme::soft_button(ui, "C:\\", p).clicked() {
                    self.exp_path = "C:\\".to_string();
                }
                if theme::soft_button(ui, "D:\\", p).clicked() {
                    self.exp_path = "D:\\".to_string();
                }
            });
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(p.subtle)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if theme::seg_tab(ui, "文件夹占用透视", self.exp_sub == ExpSubTab::Tree, p) {
                            self.exp_sub = ExpSubTab::Tree;
                        }
                        if theme::seg_tab(ui, "超大文件查找", self.exp_sub == ExpSubTab::LargeFiles, p) {
                            self.exp_sub = ExpSubTab::LargeFiles;
                        }
                        if theme::seg_tab(ui, "重复文件扫描", self.exp_sub == ExpSubTab::Duplicates, p) {
                            self.exp_sub = ExpSubTab::Duplicates;
                        }
                    });
                });
        });

        ui.add_space(10.0);
        match self.exp_sub {
            ExpSubTab::Tree => {
                let mut open_p = None;
                let mut nav_p = None;
                let mut rec_req = None;
                let mut rescan = false;
                theme::glass_card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("共 {} 项 · {:.0} ms", self.exp_tree_items.len(), self.exp_tree_ms))
                                .size(12.0)
                                .color(p.fg_secondary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::primary_button(ui, if self.exp_tree_busy { "扫描中..." } else { "开始透视" }, p).clicked()
                                && !self.exp_tree_busy
                            {
                                rescan = true;
                            }
                            if let Some(parent) = PathBuf::from(&self.exp_path).parent() {
                                if theme::soft_button(ui, "‹ 上一层", p).clicked() {
                                    nav_p = Some(parent.to_string_lossy().into_owned());
                                }
                            }
                        });
                    });
                    if self.exp_tree_busy {
                        ui.spinner();
                    }
                    let max_sz = self.exp_tree_items.first().map(|i| i.size_bytes).unwrap_or(1).max(1);
                    for it in &self.exp_tree_items {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    theme::draw_entry_icon(ui, it.is_dir, p);
                                    let resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(&it.name)
                                                .size(13.0)
                                                .strong()
                                                .color(if it.is_dir { p.blue } else { p.fg_primary }),
                                        )
                                        .sense(if it.is_dir { egui::Sense::click() } else { egui::Sense::hover() }),
                                    );
                                    if it.is_dir && resp.clicked() {
                                        nav_p = Some(it.path.clone());
                                    }
                                });
                                let frac = (it.size_bytes as f32 / max_sz as f32).clamp(0.01, 1.0);
                                let (br, _) = ui.allocate_exact_size(Vec2::new(260.0, 4.0), egui::Sense::hover());
                                ui.painter().rect_filled(br, CornerRadius::same(3), p.subtle);
                                ui.painter().rect_filled(
                                    Rect::from_min_size(br.min, Vec2::new(br.width() * frac, br.height())),
                                    CornerRadius::same(3),
                                    p.segment_color(it.category),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if native_cleanup::is_safe_to_recycle(std::path::Path::new(&it.path))
                                    && theme::soft_button(ui, "回收站", p).clicked()
                                {
                                    rec_req = Some((
                                        it.path.clone(),
                                        it.name.clone(),
                                        if it.is_dir { "clean_children" } else { "clean_file" },
                                    ));
                                }
                                if theme::soft_button(ui, "打开", p).clicked() {
                                    open_p = Some(it.path.clone());
                                }
                                ui.label(RichText::new(engine::fmt_bytes(it.size_bytes)).strong());
                            });
                        });
                    }
                });
                if rescan {
                    let root = self.exp_path.clone();
                    self.spawn_children(&root, true);
                } else if let Some(np) = nav_p {
                    self.spawn_children(&np, true);
                }
                if let Some(op) = open_p {
                    engine::open_path_in_explorer(&op);
                }
                if let Some((rp, lbl, act)) = rec_req {
                    self.ask_recycle_single(&rp, act, &lbl);
                }
            }
            ExpSubTab::LargeFiles => {
                let mut open_p = None;
                let mut rec_req = None;
                let mut inspect_p = None;
                let mut scan = false;
                theme::glass_card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("最小阈值：").size(12.5).color(p.fg_secondary));
                        for mb in [50u64, 100, 200, 500] {
                            if theme::seg_tab(ui, &format!("{mb} MB"), self.large_min_mb == mb, p) {
                                self.large_min_mb = mb;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::primary_button(ui, if self.large_busy { "扫描中..." } else { "扫描大文件" }, p).clicked()
                                && !self.large_busy
                            {
                                scan = true;
                            }
                        });
                    });
                    if self.large_busy {
                        ui.spinner();
                    } else if !self.large_files.is_empty() {
                        ui.label(
                            RichText::new(format!("找到 {} 个大文件（耗时 {:.0} ms）", self.large_files.len(), self.large_ms))
                                .size(11.5)
                                .color(p.fg_secondary),
                        );
                    }
                    for it in &self.large_files {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&it.name).size(13.0).strong().color(p.fg_primary));
                                ui.label(RichText::new(&it.path).size(11.0).color(p.fg_tertiary));
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if native_cleanup::is_safe_to_recycle(std::path::Path::new(&it.path))
                                    && theme::soft_button(ui, "回收站", p).clicked()
                                {
                                    rec_req = Some((it.path.clone(), it.name.clone()));
                                }
                                if theme::soft_button(ui, "识别", p).clicked() {
                                    inspect_p = Some(it.path.clone());
                                }
                                if theme::soft_button(ui, "打开", p).clicked() {
                                    open_p = Some(it.path.clone());
                                }
                                ui.label(RichText::new(engine::fmt_bytes(it.size_bytes)).strong());
                                theme::pill(ui, it.category_label, p.fg_secondary, p.subtle);
                            });
                        });
                    }
                });
                if scan {
                    self.spawn_large_files();
                }
                if let Some(op) = open_p {
                    engine::open_path_in_explorer(&op);
                }
                if let Some(ip) = inspect_p {
                    self.open_ai_inspect(&ip);
                }
                if let Some((rp, lbl)) = rec_req {
                    self.ask_recycle_single(&rp, "clean_file", &lbl);
                }
            }
            ExpSubTab::Duplicates => {
                let mut open_p = None;
                let mut rec_req = None;
                let mut scan = false;
                theme::glass_card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("最小单文件：").size(12.5).color(p.fg_secondary));
                        for mb in [5u64, 20, 50, 100] {
                            if theme::seg_tab(ui, &format!("{mb} MB"), self.dup_min_mb == mb, p) {
                                self.dup_min_mb = mb;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::primary_button(ui, if self.dup_busy { "比对中..." } else { "开始去重扫描" }, p).clicked()
                                && !self.dup_busy
                            {
                                scan = true;
                            }
                        });
                    });
                    ui.label(
                        RichText::new("三段精确校验：同体积分桶 -> 头尾 64KB 哈希 -> 全文件逐字节核对（零误判）")
                            .size(11.5)
                            .color(p.fg_tertiary),
                    );
                    if self.dup_busy {
                        ui.spinner();
                    } else if !self.dup_groups.is_empty() {
                        let waste: u64 = self.dup_groups.iter().map(|g| g.wasted_bytes).sum();
                        ui.label(
                            RichText::new(format!(
                                "共 {} 组完全相同文件 · 可释放 {}（耗时 {:.0} ms）",
                                self.dup_groups.len(),
                                engine::fmt_bytes(waste),
                                self.dup_ms
                            ))
                            .size(12.0)
                            .strong()
                            .color(p.blue),
                        );
                    }
                    for (gi, g) in self.dup_groups.iter().enumerate() {
                        ui.separator();
                        ui.horizontal(|ui| {
                            theme::pill(ui, &format!("组 {}", gi + 1), p.blue, p.blue_soft);
                            ui.label(
                                RichText::new(format!(
                                    "每份 {} · {} 份 · 冗余 {}",
                                    engine::fmt_bytes(g.size_bytes),
                                    g.paths.len(),
                                    engine::fmt_bytes(g.wasted_bytes)
                                ))
                                .size(12.0)
                                .strong(),
                            );
                        });
                        for (pi, path) in g.paths.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if pi == 0 {
                                    theme::pill(ui, "建议保留", p.green, p.green_soft);
                                } else {
                                    theme::pill(ui, "多余副本", p.amber, p.amber_soft);
                                }
                                ui.label(RichText::new(path).size(11.5).color(p.fg_secondary));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if pi > 0
                                        && native_cleanup::is_safe_to_recycle(std::path::Path::new(path))
                                        && theme::soft_button(ui, "回收副本", p).clicked()
                                    {
                                        rec_req = Some((path.clone(), format!("副本 #{}", pi + 1)));
                                    }
                                    if theme::soft_button(ui, "打开", p).clicked() {
                                        open_p = Some(path.clone());
                                    }
                                });
                            });
                        }
                    }
                });
                if scan {
                    self.spawn_duplicates();
                }
                if let Some(op) = open_p {
                    engine::open_path_in_explorer(&op);
                }
                if let Some((rp, lbl)) = rec_req {
                    self.ask_recycle_single(&rp, "clean_file", &lbl);
                }
            }
        }
    }

    fn render_migrate(&mut self, ui: &mut egui::Ui, p: Palette) {
        ui.label(RichText::new("无损搬家建议与扫描").size(24.0).strong().color(p.fg_primary));
        ui.label(
            RichText::new("自动找出 C 盘高频膨胀的用户/软件/开发目录；优先用官方设置迁出，避免盲目硬搬")
                .size(12.5)
                .color(p.fg_secondary),
        );
        ui.add_space(10.0);

        let mut open_p = None;
        let mut rescan = false;
        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("推荐目标盘：").size(12.5).strong());
                let targets: Vec<String> = self
                    .drives
                    .iter()
                    .filter(|d| d.drive != "C:")
                    .map(|d| d.drive.clone())
                    .collect();
                if targets.is_empty() {
                    theme::pill(ui, "单盘设备", p.amber, p.amber_soft);
                } else {
                    for t in targets {
                        if theme::seg_tab(ui, &format!("{t}\\TidyDrive"), self.mig_target_drive == t, p) {
                            self.mig_target_drive = t;
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, if self.mig_busy { "扫描中..." } else { "重新扫描" }, p).clicked()
                        && !self.mig_busy
                    {
                        rescan = true;
                    }
                });
            });
            ui.add_space(6.0);
            if self.mig_busy {
                ui.spinner();
            } else {
                ui.label(
                    RichText::new(format!(
                        "检测到 {} 个可关注目录（耗时 {:.0} ms）· 自动 Junction 搬家执行引擎将在下一迭代迁入纯原生版",
                        self.mig_candidates.len(),
                        self.mig_ms
                    ))
                    .size(11.5)
                    .color(p.fg_secondary),
                );
            }
            for c in &self.mig_candidates {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&c.name).size(13.5).strong().color(p.fg_primary));
                        ui.label(RichText::new(&c.path).size(11.0).color(p.fg_tertiary));
                        ui.label(
                            RichText::new(format!("建议目标：{}\\{} · {}", self.mig_target_drive, c.suggested_rel, c.safety_note))
                                .size(11.5)
                                .color(p.fg_secondary),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::soft_button(ui, "打开源目录", p).clicked() {
                            open_p = Some(c.path.clone());
                        }
                        ui.label(RichText::new(engine::fmt_bytes(c.size_bytes)).size(13.5).strong());
                    });
                });
            }
        });
        if rescan {
            self.spawn_migration();
        }
        if let Some(op) = open_p {
            engine::open_path_in_explorer(&op);
        }
    }

    fn render_ai(&mut self, ui: &mut egui::Ui, p: Palette) {
        ui.label(RichText::new("随手 AI 识别（离线规则引擎）").size(24.0).strong().color(p.fg_primary));
        ui.label(
            RichText::new("零联网、零隐私上传；粘贴任意文件夹或文件名，立即给出用途判断与删除建议")
                .size(12.5)
                .color(p.fg_secondary),
        );
        ui.add_space(10.0);

        theme::glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_input)
                        .desired_width(ui.available_width() - 120.0)
                        .hint_text("粘贴路径，例如 C:\\Users\\...\\AppData\\Local\\Temp"),
                );
                if theme::primary_button(ui, "立即识别", p).clicked() && !self.ai_input.trim().is_empty() {
                    self.ai_result = Some(engine::explain_path_offline(&self.ai_input));
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for sample in [
                    r"C:\Windows\System32",
                    r"C:\Users\Demo\AppData\Local\Temp",
                    r"C:\Users\Demo\.ollama\models",
                    r"C:\Users\Demo\Documents\WeChat Files",
                    r"D:\SteamLibrary\steamapps",
                ] {
                    if theme::soft_button(ui, sample, p).clicked() {
                        self.ai_input = sample.to_string();
                        self.ai_result = Some(engine::explain_path_offline(sample));
                    }
                }
            });
        });

        if let Some(res) = &self.ai_result {
            ui.add_space(10.0);
            theme::glass_card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    let (fg, bg) = match res.risk {
                        "L1" => (p.green, p.green_soft),
                        "L3" => (p.red, p.red_soft),
                        _ => (p.amber, p.amber_soft),
                    };
                    theme::pill(ui, res.badge_label, fg, bg);
                    theme::pill(ui, res.category_label, p.blue, p.blue_soft);
                });
                ui.add_space(8.0);
                ui.label(RichText::new(res.title).size(16.0).strong().color(p.fg_primary));
                ui.add_space(6.0);
                ui.label(RichText::new("这是什么").size(12.0).strong().color(p.fg_secondary));
                ui.label(RichText::new(&res.what_is_it).size(13.0).color(p.fg_primary));
                ui.add_space(6.0);
                ui.label(RichText::new("能不能删 / 建议操作").size(12.0).strong().color(p.fg_secondary));
                ui.label(RichText::new(res.can_delete).size(13.0).color(p.fg_primary));
            });
        }
    }

    fn render_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: Palette) {
        ui.label(RichText::new("系统设置与运行自检").size(24.0).strong().color(p.fg_primary));
        ui.label(
            RichText::new("纯 Rust 原生 GUI · 无需浏览器内核、无需 Python、无需 VC++ 运行库")
                .size(12.5)
                .color(p.fg_secondary),
        );
        ui.add_space(10.0);

        theme::glass_card(ui, p, |ui| {
            ui.label(RichText::new("外观主题").size(14.5).strong().color(p.fg_primary));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::seg_tab(ui, "浅色玻璃", !self.dark_mode, p) {
                    self.dark_mode = false;
                    theme::apply_visuals(ctx, Palette::light());
                }
                if theme::seg_tab(ui, "深色玻璃", self.dark_mode, p) {
                    self.dark_mode = true;
                    theme::apply_visuals(ctx, Palette::dark());
                }
            });
        });

        ui.add_space(10.0);
        theme::glass_card(ui, p, |ui| {
            ui.label(RichText::new("纯原生引擎实时自检").size(14.5).strong().color(p.fg_primary));
            ui.add_space(6.0);
            let rows = [
                ("渲染内核", "Rust + egui/eframe (OpenGL glow) · 零 WebView2 / 零 HTML"),
                ("运行库", "静态链接 CRT (+crt-static) · 零 VCRUNTIME140.dll 依赖"),
                ("进程 PID", &std::process::id().to_string()),
                ("当前总内存 Working Set", &format!("{:.1} MB（单进程，无多开的浏览器子进程）", self.self_mem_mb)),
                ("冷启动至首帧耗时", &format!("{:.0} ms", self.startup_ms)),
                ("已加载中文字体", &self.font_label),
            ];
            for (k, v) in rows {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).size(12.5).color(p.fg_secondary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(v).size(12.5).strong().color(p.fg_primary));
                    });
                });
            }
        });

        ui.add_space(10.0);
        theme::glass_card(ui, p, |ui| {
            ui.label(RichText::new("不可变安全保护名单（硬阻断）").size(14.5).strong().color(p.fg_primary));
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "无论任何入口触发删除，以下路径都会被底层 Rust 拦截：\n\
                     • 盘符根目录（C:\\、D:\\ 等）与 Windows 核心目录（System32 / SysWOW64 / WinSxS / Boot / Servicing / Fonts / Installer / Inf）\n\
                     • Program Files / Program Files (x86) / ProgramData\\Microsoft / Recovery / $Recycle.Bin\n\
                     • 代码与密钥目录段（.git / .ssh / .gnupg）与个人根目录（Desktop / Documents / Downloads 本体）\n\
                     • 所有合法清理均强制经由 SHFileOperationW(FOF_ALLOWUNDO) 先进入 Windows 回收站。",
                )
                .size(12.5)
                .color(p.fg_secondary),
            );
        });
    }
}

impl eframe::App for TidyDriveApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();

        if self.last_mem_poll.elapsed() > Duration::from_secs(2) {
            self.self_mem_mb = engine::query_self_memory_mb();
            self.last_mem_poll = Instant::now();
        }
        if let Some((_, _, at)) = &self.toast {
            if at.elapsed() > Duration::from_secs(4) {
                self.toast = None;
            }
        }
        if self.breakdown_busy
            || self.drill_busy
            || self.cache_busy
            || self.eod_busy
            || self.apps_busy
            || self.exp_tree_busy
            || self.large_busy
            || self.dup_busy
            || self.mig_busy
        {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        let p = if self.dark_mode {
            Palette::dark()
        } else {
            Palette::light()
        };

        // Ambient liquid glass mesh canvas behind everything
        let screen_rect = ctx.screen_rect();
        theme::paint_ambient_canvas(
            &ctx.layer_painter(egui::LayerId::background()),
            screen_rect,
            p,
        );

        self.render_sidebar(ctx, p);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(Margin::symmetric(28, 22)))
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    match self.active_tab {
                        MainTab::Overview => self.render_overview(ui, p),
                        MainTab::Cleanup => self.render_cleanup(ui, p),
                        MainTab::Explore => self.render_explore(ui, p),
                        MainTab::Migrate => self.render_migrate(ui, p),
                        MainTab::Ai => self.render_ai(ui, p),
                        MainTab::Settings => self.render_settings(ui, ctx, p),
                    }
                    ui.add_space(28.0);
                });
            });

        // Toast notification overlay
        if let Some((msg, is_err, _)) = &self.toast {
            let fg = if *is_err { p.red } else { p.green };
            egui::Area::new(egui::Id::new("toast_area"))
                .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-22.0, -22.0))
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.card_strong)
                        .stroke(Stroke::new(1.2_f32, fg))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).size(12.5).strong().color(p.fg_primary));
                        });
                });
        }

        // Confirmation dialog modal
        if let Some(conf) = self.pending_confirm.take() {
            let mut keep_open = true;
            let mut confirmed = false;
            egui::Window::new(conf.title.clone())
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(420.0, 140.0))
                .show(ctx, |ui| {
                    ui.label(RichText::new(&conf.summary).size(13.0).color(p.fg_primary));
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::danger_button(ui, "确认移入回收站", p, true).clicked() {
                                confirmed = true;
                                keep_open = false;
                            }
                            if theme::soft_button(ui, "取消", p).clicked() {
                                keep_open = false;
                            }
                        });
                    });
                });
            if confirmed {
                self.spawn_cleanup(conf.items, conf.source_tag);
            } else if keep_open {
                self.pending_confirm = Some(conf);
            }
        }

        // Automated GPU-side screenshot verification (`--smoke-shot <path>`)
        if let Some(shot_path) = self.smoke_shot_path.clone() {
            let events = ctx.input(|i| i.events.clone());
            for ev in events {
                if let egui::Event::Screenshot { image, .. } = ev {
                    let [w, h] = image.size;
                    let raw: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                    let _ = image::save_buffer(
                        &shot_path,
                        &raw,
                        w as u32,
                        h as u32,
                        image::ColorType::Rgba8,
                    );
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
            if !self.breakdown_busy && !self.cache_busy && !self.smoke_shot_sent {
                let ready_at = *self.smoke_ready_at.get_or_insert_with(Instant::now);
                if ready_at.elapsed() >= Duration::from_millis(250) {
                    self.smoke_shot_sent = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    let start_instant = Instant::now();
    let args: Vec<String> = std::env::args().collect();
    let mut smoke_shot_path: Option<PathBuf> = None;
    let mut start_dark = false;
    let mut start_tab = MainTab::Overview;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--smoke-shot" if i + 1 < args.len() => {
                smoke_shot_path = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--dark" => start_dark = true,
            "--tab" if i + 1 < args.len() => {
                start_tab = match args[i + 1].as_str() {
                    "cleanup" => MainTab::Cleanup,
                    "explore" => MainTab::Explore,
                    "migrate" => MainTab::Migrate,
                    "ai" => MainTab::Ai,
                    "settings" => MainTab::Settings,
                    _ => MainTab::Overview,
                };
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let mut vp = egui::ViewportBuilder::default()
        .with_title("TidyDrive · 磁盘轻收纳（纯原生版）")
        .with_inner_size([1240.0, 820.0])
        .with_min_inner_size([960.0, 640.0]);
    if let Some(icon) = load_window_icon() {
        vp = vp.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport: vp,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "TidyDriveNative",
        options,
        Box::new(move |cc| {
            Ok(Box::new(TidyDriveApp::new(
                cc,
                start_instant,
                smoke_shot_path,
                start_dark,
                start_tab,
            )))
        }),
    )
}

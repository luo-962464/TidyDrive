//! Shell sidebar, floating toast, FAB, tooltips, modals & context menu.

use super::*;

impl App {
    pub(crate) fn build_scene(&mut self, log_w: f32, log_h: f32, time: f32, snap_scroll: f32) -> Scene {
        let ease = if self.trans_dir.abs() > 0.1 {
            let t_raw = (self.trans_start.elapsed().as_secs_f32() / 0.13).clamp(0.0, 1.0);
            1.0 - (1.0 - t_raw).powi(3)
        } else {
            1.0
        };
        let slide_x = self.trans_dir * 22.0 * (1.0 - ease);
        let alpha = if self.trans_dir.abs() > 0.1 { 0.88 + 0.12 * ease } else { 1.0 };

        let mut sc = Scene {
            t: Theme::new(self.dark_mode),
            mx: self.mx,
            my: self.my,
            scale: self.scale,
            base_i: Vec::with_capacity(200),
            base_t: Vec::with_capacity(100),
            list_i: Vec::with_capacity(240),
            list_t: Vec::with_capacity(150),
            ov_i: Vec::with_capacity(32),
            ov_t: Vec::with_capacity(16),
            hits: Vec::with_capacity(80),
            ctx_hits: Vec::with_capacity(64),
            input_rects: Vec::with_capacity(16),
            list_clip: [0.0; 4],
            alpha,
            in_ctx: InputRenderCtx {
                focused: self.input.focused,
                selected_all: self.input.selected_all,
                caret_px: self.focused_caret_px,
                caret_visible: self.input.caret_visible(),
                preedit: self.input.ime_preedit.clone(),
                ime_rect: None,
            },
        };

        // ─── SIDEBAR ───
        let sb_w = 236.0;
        sc.base_i.push(GlassInstance { rect: [0.0, 0.0, sb_w, log_h], radii: [0.0; 4], fill: sc.t.sb_fill, border: [0.0; 4], glass: [1.0, 0.0, 0.0, 0.0], meta: [0.0, 0.0, 0.0, sc.t.sat] });
        sc.base_i.push(GlassInstance { rect: [sb_w - 1.0, 0.0, 1.0, log_h], radii: [0.0; 4], fill: if sc.t.dark { rgba(255, 255, 255, 0.10) } else { rgba(255, 255, 255, 0.70) }, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
        let l = self.lang.as_str();
        if self.readonly_mode || self.app_cfg.dry_run {
            let b_lbl = if self.readonly_mode { i18n::tr(l, "只读急救", "READ-ONLY") } else { i18n::tr(l, "演练模式", "DRY-RUN") };
            let b_col = if self.readonly_mode { sc.t.amber_u } else { sc.t.blue_u };
            sc.pill(false, 148.0, 26.0, 74.0, 20.0, b_lbl, b_col, if self.readonly_mode { rgba(255, 159, 10, 0.16) } else { rgba(0, 122, 255, 0.14) }, [0.0; 4]);
        }
        sc.text(false, "TidyDrive", 64.0, 20.0, 156.0, 15.5, true, sc.t.fg1, false);
        sc.text(false, i18n::tr(l, "一键清理 C/D 盘小助手", "Easy Disk Cleaner"), 64.0, 41.0, 162.0, 11.2, false, sc.t.fg2, false);

        sc.text(false, i18n::tr(l, "储存空间", "STORAGE"), 20.0, 78.0, 180.0, 11.0, true, sc.t.fg3, false);
        for (idx, lbl, ny) in [
            (0, i18n::tr(l, "存储概览", "Overview"), 100.0),
            (1, i18n::tr(l, "智能瘦身", "Smart Clean"), 140.0),
            (2, i18n::tr(l, "文件整理", "Files & Dups"), 180.0),
            (3, i18n::tr(l, "无损搬家", "Migration"), 220.0),
        ] {
            self.draw_nav_row(&mut sc, idx, lbl, ny, sb_w);
        }
        sc.text(false, i18n::tr(l, "系统", "SYSTEM"), 20.0, 274.0, 180.0, 11.0, true, sc.t.fg3, false);
        for (idx, lbl, ny) in [
            (4, i18n::tr(l, "随手 AI 识别", "Quick AI"), 296.0),
            (5, i18n::tr(l, "系统设置", "Settings"), 336.0),
        ] {
            self.draw_nav_row(&mut sc, idx, lbl, ny, sb_w);
        }

        // Sidebar footer drives + theme switch
        let foot_top = log_h - 54.0;
        let d_h = 44.0;
        let d_gap = 7.0;
        let d_n = self.drives.len().min(4);
        let d_y0 = foot_top - 14.0 - (d_n as f32 * (d_h + d_gap));
        let low_thresh = self.app_cfg.low_space_gb * 1024 * 1024 * 1024;
        sc.divider(false, 14.0, d_y0 - 12.0, sb_w - 28.0);
        for (i, d) in self.drives.iter().take(4).enumerate() {
            let dy = d_y0 + i as f32 * (d_h + d_gap);
            let dr = [14.0, dy, sb_w - 28.0, d_h];
            let cur = d.drive == self.active_drive && self.nav == 0;
            let low = d.free_bytes <= low_thresh;
            sc.base_i.push(GlassInstance {
                rect: dr,
                radii: [10.0; 4],
                fill: if cur {
                    if sc.t.dark { rgba(255, 255, 255, 0.12) } else { rgba(255, 255, 255, 0.82) }
                } else if sc.t.dark { rgba(255, 255, 255, 0.05) } else { rgba(255, 255, 255, 0.45) },
                border: if cur { rgba(0, 122, 255, 0.42) } else { sc.t.glass_border },
                glass: [0.0, 1.0, 6.0, if sc.t.dark { 0.15 } else { 0.04 }],
                meta: [0.0, 2.0, 0.0, 1.0],
            });
            sc.text(false, d.drive.clone(), 24.0, dy + 8.0, 48.0, 12.0, true, sc.t.fg1, false);
            sc.text(false, format!("{} {}", i18n::tr(l, "剩", "Free"), engine::fmt_bytes(d.free_bytes)), 80.0, dy + 8.0, sb_w - 104.0, 11.0, false, if low { sc.t.red_u } else { sc.t.fg2 }, true);
            sc.base_i.push(GlassInstance { rect: [24.0, dy + 30.0, sb_w - 48.0, 4.5], radii: [2.25; 4], fill: sc.t.track, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
            let bw = ((sb_w - 48.0) * (d.used_pct as f32 / 100.0)).clamp(6.0, sb_w - 48.0);
            sc.base_i.push(GlassInstance { rect: [24.0, dy + 30.0, bw, 4.5], radii: [2.25; 4], fill: if low { sc.t.red_f } else { sc.t.blue_f }, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
            sc.hits.push(HitBox { rect: dr, action: HitAction::SwitchDrive(d.drive.clone()) });
        }

        sc.seg_bar(14.0, foot_top + 6.0, 30.0, &[
            (i18n::tr(l, "浅色", "Light"), 45.0, !self.dark_mode, HitAction::SetTheme(false)),
            (i18n::tr(l, "深色", "Dark"), 45.0, self.dark_mode, HitAction::SetTheme(true)),
        ]);
        sc.btn(false, [120.0, foot_top + 6.0, 48.0, 30.0], i18n::tr(l, "刷新", "Sync"), 0, false, HitAction::RefreshAll);
        sc.btn(false, [174.0, foot_top + 6.0, 48.0, 30.0], i18n::tr(l, "退出", "Quit"), 3, false, if self.is_user_task_busy() {
            HitAction::AskConfirm {
                title: i18n::tr(l, "后台扫描仍在进行中", "Background Scan Running").into(),
                line1: i18n::tr(l, "强制退出将中断当前扫描/迁移任务，是否确认退出？", "Exiting now interrupts active work. Quit anyway?").into(),
                line2: String::new(),
                label: i18n::tr(l, "确认退出", "Quit Now").into(),
                danger: true,
                action: Box::new(HitAction::Quit),
            }
        } else {
            HitAction::Quit
        });

        // ─── MAIN CONTENT ───
        let mx = sb_w + 30.0;
        let mw = (log_w - sb_w - 60.0).max(560.0);

        match self.nav {
            0 => self.view_overview(&mut sc, mx, mw, log_h, time, slide_x, snap_scroll),
            1 => self.view_cleanup(&mut sc, mx, mw, log_h, time, snap_scroll),
            2 => self.view_explore(&mut sc, mx, mw, log_h, time, snap_scroll),
            3 => self.view_migrate(&mut sc, mx, mw, log_h, time, snap_scroll),
            4 => self.view_ai(&mut sc, mx, mw, log_h, time, snap_scroll),
            _ => self.view_settings(&mut sc, mx, mw, log_h, snap_scroll),
        }

        // ─── FLOATING SCROLLBAR THUMB ───
        self.scrollbar_rect = None;
        if self.scroll_max > 1.0 && sc.list_clip[3] > 30.0 {
            let track_h = (sc.list_clip[3] - 8.0).max(20.0);
            let content_h = sc.list_clip[3] + self.scroll_max;
            let thumb_h = ((sc.list_clip[3] / content_h) * track_h).clamp(28.0, track_h);
            let ratio = (self.scroll_y / self.scroll_max).clamp(0.0, 1.0);
            let thumb_y = sc.snap(sc.list_clip[1] + 4.0 + ratio * (track_h - thumb_h));
            let thumb_r = [sc.list_clip[0] + sc.list_clip[2] - 5.0, thumb_y, 5.5, thumb_h];
            let hit_r = [thumb_r[0] - 5.0, thumb_r[1], 16.0, thumb_r[3]];
            let hov = self.scrollbar_drag.is_some() || in_rect(self.mx, self.my, hit_r);
            self.scrollbar_rect = Some(hit_r);
            sc.ov_i.push(GlassInstance {
                rect: thumb_r,
                radii: [2.75; 4],
                fill: if self.dark_mode { rgba(255, 255, 255, if hov { 0.46 } else { 0.24 }) } else { rgba(30, 40, 60, if hov { 0.36 } else { 0.18 }) },
                border: [0.0; 4],
                glass: [0.0; 4],
                meta: [0.0; 4],
            });
        }
        self.list_clip_rect = sc.list_clip;

        // ─── FLOATING LIQUID GLASS TOAST (sits cleanly in bottom dock strip, never brushes FAB) ───
        if let Some((msg, err, _)) = &self.toast {
            let fab_reserve = if self.nav != 4 && self.modal.is_none() { 138.0 } else { 24.0 };
            let avail_w = (log_w - sb_w - fab_reserve - 28.0).max(260.0);
            let tw = (est_text_w(msg, 11.6) * 1.18 + 56.0).clamp(200.0, avail_w.min(600.0));
            let tx = sb_w + 16.0 + ((avail_w - tw) * 0.5).max(0.0);
            let tr = [tx, log_h - 47.0, tw, 32.0];
            sc.ov_i.push(GlassInstance {
                rect: tr,
                radii: [16.0; 4],
                fill: if self.dark_mode { rgba(24, 28, 42, 0.96) } else { rgba(255, 255, 255, 0.98) },
                border: if *err { sc.t.amber_f } else { sc.t.green_f },
                glass: [0.0, 1.3, 18.0, if self.dark_mode { 0.44 } else { 0.22 }],
                meta: [0.0, 6.0, 0.0, 1.0],
            });
            sc.ov_t.push(TextItem { text: fit_single_line(msg, tw - 44.0, 11.6, false), x: tr[0] + 15.0, y: tr[1] + 8.0, max_w: tw - 44.0, size: 11.6, line_h: 16.0, bold: true, color: sc.t.fg1, align_right: false });
            let cls_r = [tr[0] + tr[2] - 26.0, tr[1] + 6.0, 20.0, 20.0];
            sc.ov_t.push(TextItem { text: "×".into(), x: cls_r[0] + 5.5, y: cls_r[1] + 1.5, max_w: 18.0, size: 13.0, line_h: 16.0, bold: false, color: sc.t.fg3, align_right: false });
            sc.hits.push(HitBox { rect: cls_r, action: HitAction::DismissToast });
        }

        // ─── FLOATING STAGING BASKET BAR (CROSS-PAGE) ───
        if !self.basket.is_empty() && self.modal.is_none() {
            let total_b: u64 = self.basket.iter().map(|b| b.bytes).sum();
            let fab_reserve = if self.nav != 4 { 138.0 } else { 24.0 };
            let bar_w = (log_w - sb_w - fab_reserve - 28.0).clamp(320.0, 520.0);
            let bar_y = if self.toast.is_some() { log_h - 88.0 } else { log_h - 49.0 };
            let bx = sb_w + 18.0 + ((log_w - sb_w - fab_reserve - 28.0 - bar_w).max(0.0) * 0.5);
            let br = [bx, bar_y, bar_w, 36.0];
            sc.ov_i.push(GlassInstance {
                rect: br,
                radii: [18.0; 4],
                fill: if self.dark_mode { rgba(22, 28, 44, 0.96) } else { rgba(255, 255, 255, 0.97) },
                border: sc.t.blue_f,
                glass: [1.0, 1.2, 22.0, if self.dark_mode { 0.48 } else { 0.22 }],
                meta: [0.0, 6.0, 0.0, 1.0],
            });
            let blbl = if i18n::is_en(&self.lang) {
                format!("Basket: {} · {}", self.basket.len(), engine::fmt_bytes(total_b))
            } else {
                format!("待处理篮子：{} 项 · {}", self.basket.len(), engine::fmt_bytes(total_b))
            };
            sc.ov_t.push(TextItem { text: fit_single_line(&blbl, bar_w - 236.0, 11.6, false), x: br[0] + 15.0, y: br[1] + 9.5, max_w: bar_w - 236.0, size: 11.6, line_h: 17.0, bold: true, color: sc.t.fg1, align_right: false });
            let clr_r = [br[0] + br[2] - 58.0, br[1] + 5.0, 48.0, 26.0];
            let hold_r = [clr_r[0] - 78.0, br[1] + 5.0, 72.0, 26.0];
            let rec_r = [hold_r[0] - 90.0, br[1] + 5.0, 84.0, 26.0];
            for (r, lbl, fill, fg, act) in [
                (clr_r, i18n::tr(&self.lang, "清空", "Clear"), sc.t.btn_fill, sc.t.fg1, HitAction::ClearBasket),
                (hold_r, i18n::tr(&self.lang, "先存 7 天", "Hold 7d"), sc.t.blue_f, sc.t.white_u, HitAction::BasketHoldAll),
                (rec_r, i18n::tr(&self.lang, "移入回收站", "Recycle"), sc.t.red_f, sc.t.white_u, HitAction::BasketRecycleAll),
            ] {
                sc.ov_i.push(GlassInstance { rect: r, radii: [8.0; 4], fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                let ew = est_text_w(lbl, 11.0);
                sc.ov_t.push(TextItem { text: lbl.into(), x: r[0] + (r[2] - ew) * 0.5, y: r[1] + 5.5, max_w: r[2], size: 11.0, line_h: 15.0, bold: true, color: fg, align_right: false });
                sc.hits.push(HitBox { rect: r, action: act });
            }
        }

        // ─── FLOATING AI QUICK FAB (BOTTOM-RIGHT, ALL PAGES EXCEPT AI) ───
        if self.nav != 4 && self.modal.is_none() {
            let fab_lbl = i18n::tr(&self.lang, "AI 助手", "AI Help");
            let fab_w = est_text_w(fab_lbl, 12.2) + 32.0;
            let fab_r = [log_w - fab_w - 22.0, log_h - 48.0, fab_w, 34.0];
            let hov = in_rect(self.mx, self.my, fab_r);
            sc.ov_i.push(GlassInstance {
                rect: fab_r,
                radii: [17.0; 4],
                fill: if hov { rgba(20, 140, 255, 0.98) } else { rgba(0, 122, 255, 0.92) },
                border: rgba(255, 255, 255, 0.42),
                glass: [1.0, 1.0, 18.0, 0.28],
                meta: [1.0, 6.0, 0.0, 1.0],
            });
            let ew = est_text_w(fab_lbl, 12.2);
            sc.ov_t.push(TextItem {
                text: fab_lbl.into(),
                x: fab_r[0] + (fab_w - ew) * 0.5,
                y: fab_r[1] + 8.5,
                max_w: fab_w - 10.0,
                size: 12.2,
                line_h: 17.0,
                bold: true,
                color: sc.t.white_u,
                align_right: false,
            });
            sc.hits.push(HitBox { rect: fab_r, action: HitAction::OpenAiFab });
        }

        // ─── HOVER TOOLTIP PILL ───
        if self.modal.is_none() {
            let tip = sc.hits.iter().rev().find(|h| in_rect(self.mx, self.my, h.rect)).and_then(|h| {
                let txt = match &h.action {
                    HitAction::ExportReport => i18n::tr(&self.lang, "预览并保存隐去隐私的清理报告", "Preview & save privacy-safe report"),
                    HitAction::OpenBentoStudio => i18n::tr(&self.lang, "生成一张可分享的清理战绩图", "Create a shareable cleanup card"),
                    HitAction::RunEngineBench => i18n::tr(&self.lang, "测试当前电脑扫描速度", "Test scan speed on this PC"),
                    HitAction::RelaunchAdminMft => i18n::tr(&self.lang, "以管理员重新打开，可看更多系统文件夹", "Relaunch as admin for restricted folders"),
                    HitAction::OpenAiFab => i18n::tr(&self.lang, "随时问我某个文件夹能不能删", "Ask if a folder is safe to delete"),
                    HitAction::RebuildFileIndex => i18n::tr(&self.lang, "重新整理全盘文件目录，搜文件更快", "Rebuild file index for instant search"),
                    HitAction::ApplyEnvRedirects => i18n::tr(&self.lang, "把开发工具缓存默认位置改到别的盘", "Point dev caches to data drive"),
                    HitAction::PremountJunctions => i18n::tr(&self.lang, "给还没创建的常用大目录提前指到数据盘", "Pre-route empty big dirs to data drive"),
                    HitAction::CopyMcpConfig => i18n::tr(&self.lang, "复制给外部 AI 工具用的连接配置", "Copy config for external AI tools"),
                    HitAction::HardlinkDup { .. } | HitAction::BatchHardlinkDups => i18n::tr(&self.lang, "省空间合并：两处都能打开，但只占 1 份空间（仅限同一块盘）", "Same disk only: both stay readable, 1x disk space"),
                    _ => "",
                };
                if txt.is_empty() { None } else { Some((txt.to_string(), h.rect)) }
            });
            if let Some((msg, hr)) = tip {
                let tw = (est_text_w(&msg, 11.0) + 20.0).min(300.0);
                let tx = (hr[0] + hr[2] * 0.5 - tw * 0.5).clamp(12.0, log_w - tw - 12.0);
                let ty = if hr[1] > 42.0 { hr[1] - 32.0 } else { hr[1] + hr[3] + 6.0 };
                sc.ov_i.push(GlassInstance {
                    rect: [tx, ty, tw, 26.0],
                    radii: [8.0; 4],
                    fill: if self.dark_mode { rgba(24, 28, 40, 0.94) } else { rgba(32, 38, 52, 0.90) },
                    border: rgba(255, 255, 255, 0.16),
                    glass: [0.0, 0.8, 10.0, 0.25],
                    meta: [0.0, 4.0, 0.0, 1.0],
                });
                sc.ov_t.push(TextItem { text: msg, x: tx + 10.0, y: ty + 5.5, max_w: tw - 16.0, size: 11.0, line_h: 15.0, bold: false, color: sc.t.white_u, align_right: false });
            }
        }

        // ─── CENTERED CONFIRMATION / BENTO STUDIO / AI QUICK / REPORT / RELINK MODAL ───
        if let Some(m) = &self.modal {
            sc.hits.clear();
            sc.ov_i.push(GlassInstance { rect: [0.0, 0.0, log_w, log_h], radii: [0.0; 4], fill: rgba(10, 14, 24, if self.dark_mode { 0.56 } else { 0.30 }), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
            let is_bento = matches!(m.kind, ModalKind::BentoStudio);
            let is_ai_quick = matches!(m.kind, ModalKind::AiQuick);
            let is_rb = matches!(m.kind, ModalKind::EmptyRecycleBin(_));
            let is_report = matches!(m.kind, ModalKind::ReportPreview | ModalKind::PanicNotice);
            let is_panic = matches!(m.kind, ModalKind::PanicNotice);
            let is_orphan = matches!(m.kind, ModalKind::OrphanRelink(_));
            let is_repair = matches!(m.kind, ModalKind::RepairJunction { .. });
            let is_rp = matches!(m.kind, ModalKind::RulepackSync);
            let single_ok = matches!(m.kind, ModalKind::SafetyNotice);
            let (mw2, mh2) = if is_bento { (632.0, 326.0) }
                else if is_report { (680.0, 420.0) }
                else if is_ai_quick { (640.0, 344.0) }
                else if is_rp { (610.0, 292.0) }
                else if is_orphan { (540.0, 224.0) }
                else if is_repair { (560.0, 240.0) }
                else if is_rb { (520.0, 238.0) }
                else { (500.0, 206.0) };
            let mr = [(log_w - mw2) * 0.5, (log_h - mh2) * 0.5, mw2, mh2];
            sc.ov_i.push(GlassInstance {
                rect: mr,
                radii: [20.0; 4],
                fill: if self.dark_mode { rgba(30, 34, 48, 0.94) } else { rgba(255, 255, 255, 0.95) },
                border: sc.t.glass_border,
                glass: [1.0, 1.2, 34.0, if self.dark_mode { 0.58 } else { 0.24 }],
                meta: [0.0, 14.0, 0.0, sc.t.sat],
            });
            sc.ov_t.push(TextItem { text: m.title.clone(), x: mr[0] + 24.0, y: mr[1] + 22.0, max_w: mw2 - 48.0, size: 16.5, line_h: 22.0, bold: true, color: sc.t.fg1, align_right: false });
            sc.ov_t.push(TextItem { text: m.line1.clone(), x: mr[0] + 24.0, y: mr[1] + 58.0, max_w: mw2 - 48.0, size: 12.2, line_h: 18.0, bold: false, color: sc.t.fg1, align_right: false });
            if !is_report {
                sc.ov_t.push(TextItem { text: m.line2.clone(), x: mr[0] + 24.0, y: mr[1] + 86.0, max_w: mw2 - 48.0, size: 11.4, line_h: 16.0, bold: false, color: sc.t.fg2, align_right: false });
            }
            if is_report {
                let box_r = [mr[0] + 24.0, mr[1] + 88.0, mw2 - 48.0, mh2 - 156.0];
                sc.ov_i.push(GlassInstance { rect: box_r, radii: [12.0; 4], fill: if self.dark_mode { rgba(16, 20, 30, 0.8) } else { rgba(244, 247, 252, 0.95) }, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                let all_lines: Vec<&str> = self.report_preview_md.lines().collect();
                let max_off = all_lines.len().saturating_sub(15);
                let off = self.report_scroll.min(max_off);
                for (li, line) in all_lines.iter().skip(off).take(15).enumerate() {
                    let lr = [box_r[0] + 6.0, box_r[1] + 8.0 + li as f32 * 15.6, box_r[2] - 12.0, 15.6];
                    if in_rect(self.mx, self.my, lr) && !line.trim().is_empty() {
                        sc.ov_i.push(GlassInstance { rect: lr, radii: [4.0; 4], fill: rgba(0, 122, 255, if self.dark_mode { 0.22 } else { 0.12 }), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    }
                    sc.ov_t.push(TextItem { text: fit_single_line(line, box_r[2] - 28.0, 10.8, false), x: box_r[0] + 14.0, y: lr[1] + 1.0, max_w: box_r[2] - 28.0, size: 10.8, line_h: 14.5, bold: false, color: sc.t.fg1, align_right: false });
                    if !line.trim().is_empty() {
                        sc.hits.push(HitBox { rect: lr, action: HitAction::CopyText((*line).to_string()) });
                    }
                }
                if all_lines.len() > 15 {
                    sc.ov_t.push(TextItem { text: format!("{} {}-{} / {} · {}", i18n::tr(&self.lang, "行", "Lines"), off + 1, (off + 15).min(all_lines.len()), all_lines.len(), i18n::tr(&self.lang, "点行可复制", "click line to copy")), x: box_r[0] + box_r[2] - 236.0, y: box_r[1] + box_r[3] - 20.0, max_w: 224.0, size: 10.0, line_h: 14.0, bold: false, color: sc.t.fg3, align_right: true });
                } else {
                    sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "点击任意一行可复制该行", "Click any line to copy").into(), x: box_r[0] + box_r[2] - 180.0, y: box_r[1] + box_r[3] - 20.0, max_w: 168.0, size: 10.0, line_h: 14.0, bold: false, color: sc.t.fg3, align_right: true });
                }
                let copy_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 118.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: copy_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                let clbl = if is_panic { i18n::tr(&self.lang, "复制报错", "Copy Error") } else { i18n::tr(&self.lang, "复制全文", "Copy Markdown") };
                sc.ov_t.push(TextItem { text: clbl.into(), x: copy_r[0] + 14.0, y: copy_r[1] + 7.5, max_w: 96.0, size: 11.8, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: copy_r, action: HitAction::CopyText(self.report_preview_md.clone()) });
                if is_panic {
                    let fb_r = [mr[0] + 150.0, mr[1] + mh2 - 52.0, 108.0, 32.0];
                    sc.ov_i.push(GlassInstance { rect: fb_r, radii: [9.5; 4], fill: sc.t.blue_f, border: rgba(255, 255, 255, 0.25), glass: [0.0; 4], meta: [0.0; 4] });
                    sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "反馈问题", "Report Bug").into(), x: fb_r[0] + 24.0, y: fb_r[1] + 7.5, max_w: 88.0, size: 11.8, line_h: 17.0, bold: true, color: sc.t.white_u, align_right: false });
                    sc.hits.push(HitBox { rect: fb_r, action: HitAction::ReportBug });
                }
            } else if is_rp {
                let u_r = [mr[0] + 24.0, mr[1] + 126.0, mw2 - 48.0, 32.0];
                let u_foc = self.input.focused == Some(FocusField::RulepackUrl);
                sc.ov_i.push(GlassInstance { rect: u_r, radii: [9.5; 4], fill: if u_foc { if self.dark_mode { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.96) } } else { sc.t.btn_fill }, border: if u_foc { sc.t.blue_f } else { sc.t.subtle_border }, glass: [0.0, if u_foc { 1.6 } else { 1.0 }, 0.0, 0.0], meta: [0.0; 4] });
                let u_disp = if self.rulepack_url_in.is_empty() { i18n::tr(&self.lang, "https://.../rulepack.json（订阅 URL，可选）", "https://.../rulepack.json (optional)").to_string() } else { ellipsize_end(&self.rulepack_url_in, 66) };
                sc.ov_t.push(TextItem { text: u_disp, x: u_r[0] + 12.0, y: u_r[1] + 7.5, max_w: u_r[2] - 24.0, size: 11.8, line_h: 17.0, bold: false, color: if self.rulepack_url_in.is_empty() { sc.t.fg3 } else { sc.t.fg1 }, align_right: false });
                sc.hits.push(HitBox { rect: u_r, action: HitAction::FocusInput(FocusField::RulepackUrl) });

                let s_r = [mr[0] + 24.0, mr[1] + 168.0, mw2 - 48.0, 32.0];
                let s_foc = self.input.focused == Some(FocusField::RulepackSha);
                sc.ov_i.push(GlassInstance { rect: s_r, radii: [9.5; 4], fill: if s_foc { if self.dark_mode { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.96) } } else { sc.t.btn_fill }, border: if s_foc { sc.t.blue_f } else { sc.t.subtle_border }, glass: [0.0, if s_foc { 1.6 } else { 1.0 }, 0.0, 0.0], meta: [0.0; 4] });
                let s_disp = if self.rulepack_sha_in.is_empty() { i18n::tr(&self.lang, "64 位 SHA-256 校验值（在线订阅必填，剪贴板导入可选）", "64-hex SHA-256 checksum (required for HTTPS)").to_string() } else { ellipsize_end(&self.rulepack_sha_in, 66) };
                sc.ov_t.push(TextItem { text: s_disp, x: s_r[0] + 12.0, y: s_r[1] + 7.5, max_w: s_r[2] - 24.0, size: 11.6, line_h: 17.0, bold: false, color: if self.rulepack_sha_in.is_empty() { sc.t.fg3 } else { sc.t.fg1 }, align_right: false });
                sc.hits.push(HitBox { rect: s_r, action: HitAction::FocusInput(FocusField::RulepackSha) });

                let exp_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 96.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: exp_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "导出模板", "Export").into(), x: exp_r[0] + 22.0, y: exp_r[1] + 7.5, max_w: 84.0, size: 11.6, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: exp_r, action: HitAction::ExportRulepack });

                let imp_r = [mr[0] + 128.0, mr[1] + mh2 - 52.0, 118.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: imp_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "剪贴板导入", "Import Clip").into(), x: imp_r[0] + 22.0, y: imp_r[1] + 7.5, max_w: 100.0, size: 11.6, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: imp_r, action: HitAction::ImportRulepackClipboard });
            } else if is_orphan {
                let in_r = [mr[0] + 24.0, mr[1] + 124.0, mw2 - 122.0, 32.0];
                let focused = self.input.focused == Some(FocusField::OrphanLinkSrc);
                sc.ov_i.push(GlassInstance { rect: in_r, radii: [9.5; 4], fill: if focused { if self.dark_mode { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.96) } } else { sc.t.btn_fill }, border: if focused { sc.t.blue_f } else { sc.t.subtle_border }, glass: [0.0, if focused { 1.6 } else { 1.0 }, 0.0, 0.0], meta: [0.0; 4] });
                let disp = if self.orphan_link_src.is_empty() {
                    i18n::tr(&self.lang, "输入原位路径（如 C:\\Users\\...\\WeChat Files）", "Original moved folder path...").to_string()
                } else if focused && !self.input.ime_preedit.is_empty() {
                    let mut tmp = self.orphan_link_src.clone();
                    let safe_p = self.input.caret_bytes.min(tmp.len());
                    if tmp.is_char_boundary(safe_p) { tmp.insert_str(safe_p, &self.input.ime_preedit); }
                    tmp
                } else { self.orphan_link_src.clone() };
                sc.ov_t.push(TextItem { text: disp, x: in_r[0] + 12.0, y: in_r[1] + 7.5, max_w: in_r[2] - 24.0, size: 12.0, line_h: 17.0, bold: false, color: if self.orphan_link_src.is_empty() { sc.t.fg3 } else { sc.t.fg1 }, align_right: false });
                if focused && self.input.caret_visible() {
                    let cx = (in_r[0] + 12.0 + self.focused_caret_px).min(in_r[0] + in_r[2] - 10.0);
                    sc.ov_i.push(GlassInstance { rect: [cx, in_r[1] + 7.0, 1.6, in_r[3] - 14.0], radii: [0.8; 4], fill: sc.t.blue_f, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    sc.in_ctx.ime_rect = Some([cx, in_r[1] + in_r[3], 120.0, 24.0]);
                }
                sc.hits.push(HitBox { rect: in_r, action: HitAction::FocusInput(FocusField::OrphanLinkSrc) });
                let br_r = [mr[0] + mw2 - 90.0, mr[1] + 124.0, 66.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: br_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "浏览", "Browse").into(), x: br_r[0] + 18.0, y: br_r[1] + 7.5, max_w: 50.0, size: 11.8, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: br_r, action: HitAction::BrowseInto(FocusField::OrphanLinkSrc) });
            } else if let ModalKind::RepairJunction { policy, .. } = m.kind {
                let mut rx = mr[0] + 24.0;
                for (pid, lbl) in [
                    ("abort", i18n::tr(&self.lang, "冲突中止", "Abort")),
                    ("keep_both", i18n::tr(&self.lang, "保留双份", "Keep Both")),
                    ("keep_newer", i18n::tr(&self.lang, "保留较新", "Keep Newer")),
                    ("overwrite_target", i18n::tr(&self.lang, "覆盖目标", "Overwrite Dst")),
                    ("keep_target", i18n::tr(&self.lang, "保留目标", "Keep Target")),
                ] {
                    let rw = est_text_w(lbl, 11.2) + 18.0;
                    let rr = [rx, mr[1] + 128.0, rw, 30.0];
                    let act = policy == pid;
                    sc.ov_i.push(GlassInstance { rect: rr, radii: [9.0; 4], fill: if act { sc.t.blue_f } else { sc.t.btn_fill }, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                    sc.ov_t.push(TextItem { text: lbl.into(), x: rr[0] + 9.0, y: rr[1] + 7.0, max_w: rw, size: 11.2, line_h: 16.0, bold: act, color: if act { sc.t.white_u } else { sc.t.fg1 }, align_right: false });
                    sc.hits.push(HitBox { rect: rr, action: HitAction::SetMigRepairPolicy(pid) });
                    rx += rw + 6.0;
                }
            } else if is_ai_quick {
                let mut tx = mr[0] + 24.0;
                for (tid, tlbl) in [(0u8, i18n::tr(&self.lang, "路径识别", "Inspect Path")), (1u8, i18n::tr(&self.lang, "问 AI 顾问", "Ask AI"))] {
                    let tw = est_text_w(tlbl, 11.5) + 26.0;
                    let tr = [tx, mr[1] + 114.0, tw, 26.0];
                    let act = self.ai_quick_tab == tid;
                    sc.ov_i.push(GlassInstance { rect: tr, radii: [8.0; 4], fill: if act { sc.t.blue_f } else { sc.t.track }, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    sc.ov_t.push(TextItem { text: tlbl.into(), x: tr[0] + 13.0, y: tr[1] + 5.0, max_w: tw, size: 11.5, line_h: 16.0, bold: act, color: if act { sc.t.white_u } else { sc.t.fg2 }, align_right: false });
                    sc.hits.push(HitBox { rect: tr, action: HitAction::SetAiQuickTab(tid) });
                    tx += tw + 8.0;
                }
                if self.ai_quick_tab == 1 {
                    let q_r = [mr[0] + 24.0, mr[1] + 150.0, mw2 - 150.0, 32.0];
                    let q_foc = self.input.focused == Some(FocusField::AiQuestion);
                    sc.ov_i.push(GlassInstance { rect: q_r, radii: [9.5; 4], fill: if q_foc { if self.dark_mode { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.96) } } else { sc.t.btn_fill }, border: if q_foc { sc.t.blue_f } else { sc.t.subtle_border }, glass: [0.0, if q_foc { 1.6 } else { 1.0 }, 0.0, 0.0], meta: [0.0; 4] });
                    let q_disp = if q_foc && !self.input.ime_preedit.is_empty() {
                        let mut tmp = self.ai_question.clone();
                        let safe_p = self.input.caret_bytes.min(tmp.len());
                        if tmp.is_char_boundary(safe_p) { tmp.insert_str(safe_p, &self.input.ime_preedit); }
                        ellipsize_end(&tmp, 52)
                    } else { ellipsize_end(&self.ai_question, 52) };
                    sc.ov_t.push(TextItem { text: q_disp, x: q_r[0] + 12.0, y: q_r[1] + 7.5, max_w: q_r[2] - 20.0, size: 11.8, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                    if q_foc && self.input.caret_visible() {
                        let cx = (q_r[0] + 12.0 + self.focused_caret_px).min(q_r[0] + q_r[2] - 10.0);
                        sc.ov_i.push(GlassInstance { rect: [cx, q_r[1] + 7.0, 1.6, q_r[3] - 14.0], radii: [0.8; 4], fill: sc.t.blue_f, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                        sc.in_ctx.ime_rect = Some([cx, q_r[1] + q_r[3], 120.0, 24.0]);
                    }
                    sc.hits.push(HitBox { rect: q_r, action: HitAction::FocusInput(FocusField::AiQuestion) });
                    let go_r = [mr[0] + mw2 - 118.0, mr[1] + 150.0, 94.0, 32.0];
                    if self.ai_busy {
                        sc.ov_i.push(GlassInstance { rect: go_r, radii: [9.5; 4], fill: sc.t.red_f, border: rgba(255, 255, 255, 0.25), glass: [0.0; 4], meta: [0.0; 4] });
                        let st_lbl = i18n::tr(&self.lang, "停止", "Stop");
                        let ew = est_text_w(st_lbl, 11.8);
                        sc.ov_t.push(TextItem { text: st_lbl.into(), x: go_r[0] + (go_r[2] - ew) * 0.5, y: go_r[1] + 7.5, max_w: 80.0, size: 11.8, line_h: 17.0, bold: true, color: sc.t.white_u, align_right: false });
                        sc.hits.push(HitBox { rect: go_r, action: HitAction::CancelAi });
                    } else {
                        sc.ov_i.push(GlassInstance { rect: go_r, radii: [9.5; 4], fill: sc.t.blue_f, border: rgba(255, 255, 255, 0.25), glass: [0.0; 4], meta: [0.0; 4] });
                        let ak_lbl = i18n::tr(&self.lang, "立即提问", "Ask Now");
                        let ew = est_text_w(ak_lbl, 11.8);
                        sc.ov_t.push(TextItem { text: ak_lbl.into(), x: go_r[0] + (go_r[2] - ew) * 0.5, y: go_r[1] + 7.5, max_w: 80.0, size: 11.8, line_h: 17.0, bold: true, color: sc.t.white_u, align_right: false });
                        sc.hits.push(HitBox { rect: go_r, action: HitAction::AskAi(self.ai_question.clone()) });
                    }
                    let raw_ans = self.ai_ask_answer.as_deref().unwrap_or(i18n::tr(&self.lang, "输入任何问题或点下方「去 AI 完整页」，未配 Key 自动启用离线建议。", "Ask anything — offline advisor runs automatically if no key is set."));
                    let truncated_note = if raw_ans.chars().count() > 420 {
                        format!("{}\n{}", ellipsize_end(raw_ans, 420), i18n::tr(&self.lang, "（点右下角「去 AI 完整页」查看全文）", "(Open Full AI Page for complete reply)"))
                    } else {
                        raw_ans.to_string()
                    };
                    sc.ov_t.push(TextItem { text: truncated_note, x: mr[0] + 24.0, y: mr[1] + 194.0, max_w: mw2 - 48.0, size: 11.4, line_h: 16.0, bold: false, color: sc.t.fg1, align_right: false });
                    if let Some(full_ans) = self.ai_ask_answer.clone().filter(|s| !s.is_empty()) {
                        let cp_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 96.0, 32.0];
                        sc.ov_i.push(GlassInstance { rect: cp_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                        sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "复制回复", "Copy Reply").into(), x: cp_r[0] + 18.0, y: cp_r[1] + 7.5, max_w: 84.0, size: 11.8, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                        sc.hits.push(HitBox { rect: cp_r, action: HitAction::CopyText(full_ans) });
                    }
                } else if let Some(res) = &self.ai_res {
                    let (fg, bg) = match res.risk {
                        "L1" => (sc.t.green_u, rgba(52, 199, 89, 0.16)),
                        "L3" => (sc.t.red_u, rgba(255, 59, 48, 0.16)),
                        _ => (sc.t.amber_u, rgba(255, 159, 10, 0.18)),
                    };
                    let b_lbl = i18n::tr_rule_text_en(&self.lang, res.badge_label);
                    let c_lbl = i18n::tr_rule_text_en(&self.lang, res.category_label);
                    let bw1 = est_text_w(&b_lbl, 11.0) + 20.0;
                    let pr1 = [mr[0] + 24.0, mr[1] + 148.0, bw1, 23.0];
                    sc.ov_i.push(GlassInstance { rect: pr1, radii: [11.5; 4], fill: bg, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    sc.ov_t.push(TextItem { text: b_lbl, x: pr1[0] + 10.0, y: pr1[1] + 4.5, max_w: bw1, size: 11.0, line_h: 15.0, bold: true, color: fg, align_right: false });
                    let bw2 = est_text_w(&c_lbl, 11.0) + 20.0;
                    let pr2 = [pr1[0] + bw1 + 8.0, mr[1] + 148.0, bw2, 23.0];
                    sc.ov_i.push(GlassInstance { rect: pr2, radii: [11.5; 4], fill: rgba(0, 122, 255, 0.14), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    sc.ov_t.push(TextItem { text: c_lbl, x: pr2[0] + 10.0, y: pr2[1] + 4.5, max_w: bw2, size: 11.0, line_h: 15.0, bold: true, color: sc.t.blue_u, align_right: false });
                    let cd_txt = i18n::tr_folder_hint_action_en(&self.lang, res.risk, res.can_delete);
                    sc.ov_t.push(TextItem { text: cd_txt, x: mr[0] + 24.0, y: mr[1] + 180.0, max_w: mw2 - 48.0, size: 12.0, line_h: 17.5, bold: false, color: sc.t.fg1, align_right: false });
                    if let Some(d) = &self.ai_deep {
                        let st = if !d.exists { i18n::tr(&self.lang, "实体状态：当前磁盘未找到或无权限", "Status: not found or no access").into() } else { format!("{} {} · {} {}", i18n::tr(&self.lang, "实盘扫描：", "On disk: "), engine::fmt_bytes(d.total_bytes), d.file_count, i18n::tr(&self.lang, "个文件", "files")) };
                        sc.ov_t.push(TextItem { text: st, x: mr[0] + 24.0, y: mr[1] + 216.0, max_w: mw2 - 48.0, size: 11.2, line_h: 16.0, bold: false, color: sc.t.fg2, align_right: false });
                    }
                    let p_cur = self.ai_path.trim().to_string();
                    let p_obj = Path::new(&p_cur);
                    let mut ax = mr[0] + 24.0;
                    let safe_ai = self.is_safe_ui(&p_cur);
                    let draw_mbtn = |sc_ov_i: &mut Vec<GlassInstance>, sc_ov_t: &mut Vec<TextItem>, hits: &mut Vec<HitBox>, mx: f32, my: f32, r: [f32; 4], lbl: &str, red: bool, act: HitAction| {
                        let hov = in_rect(mx, my, r);
                        sc_ov_i.push(GlassInstance { rect: r, radii: [9.0; 4], fill: if red { rgba(255, 59, 48, if hov { 0.24 } else { 0.14 }) } else if hov { sc.t.btn_hover } else { sc.t.btn_fill }, border: sc.t.subtle_border, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                        let ew = est_text_w(lbl, 11.5);
                        sc_ov_t.push(TextItem { text: lbl.into(), x: r[0] + (r[2] - ew) * 0.5, y: r[1] + 7.0, max_w: r[2], size: 11.5, line_h: 16.0, bold: false, color: if red { sc.t.red_u } else { sc.t.fg1 }, align_right: false });
                        hits.push(HitBox { rect: r, action: act });
                    };
                    if p_obj.exists() && safe_ai && res.risk != "L3" {
                        let act = if p_obj.is_dir() { "clean_children" } else { "clean_file" }.to_string();
                        let lbl = p_obj.file_name().and_then(|s| s.to_str()).unwrap_or("路径").to_string();
                        draw_mbtn(&mut sc.ov_i, &mut sc.ov_t, &mut sc.hits, self.mx, self.my, [ax, mr[1] + 246.0, 92.0, 29.0], i18n::tr(&self.lang, "放入回收站", "Recycle"), true, HitAction::AskRecycleSingle { path: p_cur.clone(), action: act, label: lbl, tag: "ai" });
                        ax += 100.0;
                    }
                    if res.risk != "L3" {
                        draw_mbtn(&mut sc.ov_i, &mut sc.ov_t, &mut sc.hits, self.mx, self.my, [ax, mr[1] + 246.0, 114.0, 29.0], i18n::tr(&self.lang, "+ 记住清理规则", "+ Save Rule"), false, HitAction::RememberAsRule);
                        ax += 122.0;
                        draw_mbtn(&mut sc.ov_i, &mut sc.ov_t, &mut sc.hits, self.mx, self.my, [ax, mr[1] + 246.0, 98.0, 29.0], i18n::tr(&self.lang, "加入保护名单", "Protect Path"), false, HitAction::AskConfirm {
                            title: i18n::tr(&self.lang, "确认加入永久保护名单", "Add to Protection Whitelist").into(),
                            line1: p_cur.clone(),
                            line2: i18n::tr(&self.lang, "加入后任何扫描与清理都将跳过此路径。", "Future scans & cleanups will skip this path.").into(),
                            label: i18n::tr(&self.lang, "加入保护", "Protect").into(),
                            danger: false,
                            action: Box::new(HitAction::AddProtectFromAi(p_cur.clone())),
                        });
                        ax += 106.0;
                    }
                    if p_obj.exists() {
                        draw_mbtn(&mut sc.ov_i, &mut sc.ov_t, &mut sc.hits, self.mx, self.my, [ax, mr[1] + 246.0, 82.0, 29.0], i18n::tr(&self.lang, "打开位置", "Open"), false, HitAction::Open(p_cur));
                    }
                }
            } else if is_bento {
                // Live GPU Mini-Card Preview
                let pv_r = [mr[0] + 24.0, mr[1] + 158.0, mw2 - 48.0, 102.0];
                sc.ov_i.push(GlassInstance { rect: pv_r, radii: [14.0; 4], fill: if self.dark_mode { rgba(16, 22, 38, 0.92) } else { rgba(240, 245, 255, 0.96) }, border: sc.t.subtle_border, glass: [0.0, 1.0, 10.0, 0.14], meta: [0.0; 4] });
                let (used_s, free_s, pct_f) = self.breakdown.as_ref().map(|b| (engine::fmt_bytes(b.volume.used_bytes), engine::fmt_bytes(b.volume.free_bytes), b.volume.used_pct as f32)).unwrap_or(("—".into(), "—".into(), 50.0));
                sc.ov_t.push(TextItem { text: format!("TIDYDRIVE · {} · {}", self.bento_ratio, if self.app_cfg.bento_hide_names { i18n::tr(&self.lang, "已隐藏细节", "REDACTED") } else { i18n::tr(&self.lang, "已隐藏隐私", "STANDARD") }), x: pv_r[0] + 18.0, y: pv_r[1] + 14.0, max_w: pv_r[2] - 36.0, size: 11.0, line_h: 15.0, bold: true, color: sc.t.blue_u, align_right: false });
                sc.ov_t.push(TextItem { text: format!("{} {used_s}  ·  {} {free_s}  ({pct_f:.1}%)", i18n::tr(&self.lang, "已用", "Used"), i18n::tr(&self.lang, "可用", "Free")), x: pv_r[0] + 18.0, y: pv_r[1] + 38.0, max_w: pv_r[2] - 36.0, size: 17.5, line_h: 22.0, bold: true, color: sc.t.fg1, align_right: false });
                sc.ov_i.push(GlassInstance { rect: [pv_r[0] + 18.0, pv_r[1] + 74.0, pv_r[2] - 36.0, 10.0], radii: [5.0; 4], fill: sc.t.track, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                let pbw = ((pv_r[2] - 36.0) * (pct_f / 100.0)).clamp(12.0, pv_r[2] - 36.0);
                sc.ov_i.push(GlassInstance { rect: [pv_r[0] + 18.0, pv_r[1] + 74.0, pbw, 10.0], radii: [5.0; 4], fill: sc.t.blue_f, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });

                let mut rx = mr[0] + 24.0;
                for (r_id, lbl, rw) in [
                    ("3:4", i18n::tr(&self.lang, "3:4 小红书", "3:4 Social"), 90.0),
                    ("9:16", i18n::tr(&self.lang, "9:16 竖屏", "9:16 Story"), 86.0),
                    ("16:9", i18n::tr(&self.lang, "16:9 宽屏", "16:9 Wide"), 90.0),
                    ("1:1", i18n::tr(&self.lang, "1:1 方形", "1:1 Square"), 84.0),
                ] {
                    let rr = [rx, mr[1] + 116.0, rw, 30.0];
                    let act = self.bento_ratio == r_id;
                    let hov = in_rect(self.mx, self.my, rr);
                    sc.ov_i.push(GlassInstance {
                        rect: rr,
                        radii: [9.0; 4],
                        fill: if act { sc.t.blue_f } else if hov { sc.t.btn_hover } else { sc.t.btn_fill },
                        border: if act { rgba(255, 255, 255, 0.3) } else { sc.t.subtle_border },
                        glass: [0.0, 1.0, 0.0, 0.0],
                        meta: [0.0; 4],
                    });
                    let ew = est_text_w(lbl, 11.5);
                    sc.ov_t.push(TextItem { text: lbl.into(), x: rr[0] + (rr[2] - ew) * 0.5, y: rr[1] + 7.0, max_w: rr[2], size: 11.5, line_h: 16.0, bold: act, color: if act { sc.t.white_u } else { sc.t.fg1 }, align_right: false });
                    sc.hits.push(HitBox { rect: rr, action: HitAction::SetBentoRatio(r_id) });
                    rx += rw + 6.0;
                }
                let priv_r = [rx + 6.0, mr[1] + 116.0, 188.0, 30.0];
                let pa = self.app_cfg.bento_hide_names;
                sc.ov_i.push(GlassInstance { rect: priv_r, radii: [9.0; 4], fill: if pa { rgba(52, 199, 89, 0.22) } else { sc.t.btn_fill }, border: if pa { sc.t.green_f } else { sc.t.subtle_border }, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                let plbl = if pa { i18n::tr(&self.lang, "✓ 已隐藏具体名称", "✓ Strict Redaction") } else { i18n::tr(&self.lang, "隐藏具体名称", "Strict Redaction") };
                let pew = est_text_w(plbl, 11.5);
                sc.ov_t.push(TextItem { text: plbl.into(), x: priv_r[0] + (priv_r[2] - pew) * 0.5, y: priv_r[1] + 7.0, max_w: priv_r[2], size: 11.5, line_h: 16.0, bold: pa, color: if pa { sc.t.green_u } else { sc.t.fg1 }, align_right: false });
                sc.hits.push(HitBox { rect: priv_r, action: HitAction::ToggleBentoPrivacy });

                let copy_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 116.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: copy_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0, 0.9, 6.0, 0.05], meta: [0.0; 4] });
                sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "复制战报文案", "Copy Caption").into(), x: copy_r[0] + 19.0, y: copy_r[1] + 7.5, max_w: 96.0, size: 12.0, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: copy_r, action: HitAction::CopyBentoCaption });
            } else if let ModalKind::EmptyRecycleBin(ref sel_drv) = m.kind {
                let mut rx = mr[0] + 24.0;
                let mut chips: Vec<(String, Option<String>)> = vec![(i18n::tr(&self.lang, "全部有文件盘", "All Non-Empty").into(), None)];
                for (d, q) in &self.rb_per_drive {
                    if q.items > 0 || q.bytes > 0 {
                        chips.push((format!("{d} {}", engine::fmt_bytes(q.bytes)), Some(d.clone())));
                    }
                }
                for (lbl, drv_opt) in chips {
                    let cw = est_text_w(&lbl, 11.5) + 20.0;
                    if rx + cw > mr[0] + mw2 - 24.0 { break; }
                    let cr = [rx, mr[1] + 132.0, cw, 28.0];
                    let act = *sel_drv == drv_opt;
                    let hov = in_rect(self.mx, self.my, cr);
                    sc.ov_i.push(GlassInstance {
                        rect: cr,
                        radii: [9.0; 4],
                        fill: if act { sc.t.blue_f } else if hov { sc.t.btn_hover } else { sc.t.btn_fill },
                        border: if act { rgba(255, 255, 255, 0.3) } else { sc.t.subtle_border },
                        glass: [0.0, 1.0, 0.0, 0.0],
                        meta: [0.0; 4],
                    });
                    let ew = est_text_w(&lbl, 11.5);
                    sc.ov_t.push(TextItem { text: lbl, x: cr[0] + (cr[2] - ew) * 0.5, y: cr[1] + 6.5, max_w: cr[2], size: 11.5, line_h: 16.0, bold: act, color: if act { sc.t.white_u } else { sc.t.fg1 }, align_right: false });
                    sc.hits.push(HitBox { rect: cr, action: HitAction::SelectEmptyRbDrive(drv_opt) });
                    rx += cw + 6.0;
                }
                let open_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 118.0, 32.0];
                let oh_b = in_rect(self.mx, self.my, open_r);
                sc.ov_i.push(GlassInstance { rect: open_r, radii: [9.5; 4], fill: if oh_b { sc.t.btn_hover } else { sc.t.btn_fill }, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "打开回收站查看", "Open Bin First").into(), x: open_r[0] + 16.0, y: open_r[1] + 7.5, max_w: 100.0, size: 11.6, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: open_r, action: HitAction::OpenRecycleBin });
            } else if matches!(m.kind, ModalKind::Migrate { .. }) && !self.mig_blocking_apps.is_empty() {
                let exes: Vec<String> = self.mig_blocking_apps.iter().map(|(e, _)| e.clone()).collect();
                let cl_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 116.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: cl_r, radii: [9.5; 4], fill: rgba(255, 159, 10, 0.22), border: sc.t.amber_f, glass: [0.0; 4], meta: [0.0; 4] });
                let cl_lbl = i18n::tr(&self.lang, "安全退出占用软件", "Safe Quit App");
                let cw_l = est_text_w(cl_lbl, 11.2);
                sc.ov_t.push(TextItem { text: cl_lbl.into(), x: cl_r[0] + (cl_r[2] - cw_l) * 0.5, y: cl_r[1] + 7.5, max_w: cl_r[2], size: 11.2, line_h: 16.0, bold: true, color: sc.t.amber_u, align_right: false });
                sc.hits.push(HitBox { rect: cl_r, action: HitAction::GracefulCloseApps(exes) });
                let tm_r = [mr[0] + 148.0, mr[1] + mh2 - 52.0, 96.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: tm_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                let tm_lbl = i18n::tr(&self.lang, "任务管理器", "Task Mgr");
                let tw_l = est_text_w(tm_lbl, 11.2);
                sc.ov_t.push(TextItem { text: tm_lbl.into(), x: tm_r[0] + (tm_r[2] - tw_l) * 0.5, y: tm_r[1] + 7.5, max_w: tm_r[2], size: 11.2, line_h: 16.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: tm_r, action: HitAction::OpenTaskManager });
            } else if single_ok {
                let sc_r = [mr[0] + 24.0, mr[1] + mh2 - 52.0, 146.0, 32.0];
                sc.ov_i.push(GlassInstance { rect: sc_r, radii: [9.5; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                let slbl = i18n::tr(&self.lang, "同时放桌面快捷方式", "Add Desktop Shortcut");
                let sw_l = est_text_w(slbl, 11.2);
                sc.ov_t.push(TextItem { text: slbl.into(), x: sc_r[0] + (sc_r[2] - sw_l) * 0.5, y: sc_r[1] + 7.5, max_w: sc_r[2], size: 11.2, line_h: 16.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: sc_r, action: HitAction::CreateDesktopShortcut });
            }

            let ok_r = [mr[0] + mw2 - 142.0, mr[1] + mh2 - 52.0, 118.0, 32.0];
            let oh = in_rect(self.mx, self.my, ok_r);
            let ok_fill = if m.is_danger {
                if oh { rgba(255, 86, 76, 1.0) } else { sc.t.red_f }
            } else if oh { rgba(20, 140, 255, 1.0) } else { sc.t.blue_f };
            if !single_ok {
                let cancel_r = [mr[0] + mw2 - 226.0, mr[1] + mh2 - 52.0, 74.0, 32.0];
                let ch = in_rect(self.mx, self.my, cancel_r);
                sc.ov_i.push(GlassInstance { rect: cancel_r, radii: [9.5; 4], fill: if ch { sc.t.btn_hover } else { sc.t.btn_fill }, border: sc.t.subtle_border, glass: [0.0, 0.9, 6.0, 0.05], meta: [0.0; 4] });
                sc.ov_t.push(TextItem { text: i18n::tr(&self.lang, "取消", "Cancel").into(), x: cancel_r[0] + 20.0, y: cancel_r[1] + 7.5, max_w: 58.0, size: 12.0, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                sc.hits.push(HitBox { rect: cancel_r, action: HitAction::CancelModal });
            }
            sc.ov_i.push(GlassInstance { rect: ok_r, radii: [9.5; 4], fill: ok_fill, border: rgba(255, 255, 255, 0.24), glass: [0.0, 0.9, 12.0, 0.22], meta: [1.0, 4.0, 0.0, 1.0] });
            let ok_ew = est_text_w(&m.confirm_label, 12.0);
            sc.ov_t.push(TextItem { text: m.confirm_label.clone(), x: ok_r[0] + ((ok_r[2] - ok_ew) * 0.5).max(4.0), y: ok_r[1] + 7.5, max_w: ok_r[2], size: 12.0, line_h: 17.0, bold: true, color: sc.t.white_u, align_right: false });
            sc.hits.push(HitBox { rect: ok_r, action: HitAction::ConfirmModal });
        }

        // ─── RIGHT-CLICK LIQUID GLASS CONTEXT MENU (friendly everyday copy) ───
        if self.modal.is_none() {
            if let Some(cm) = self.ctx_menu.clone() {
                let mut entries: Vec<(&str, HitAction)> = Vec::with_capacity(5);
                if !cm.path.is_empty() {
                    entries.push((i18n::tr(&self.lang, "复制位置", "Copy Path"), HitAction::CopyText(cm.path.clone())));
                }
                if !cm.name.is_empty() {
                    entries.push((i18n::tr(&self.lang, "复制名字", "Copy Name"), HitAction::CopyText(cm.name.clone())));
                }
                if let Some(txt) = cm.copy_text.clone() {
                    entries.push((i18n::tr(&self.lang, "复制详情", "Copy Details"), HitAction::CopyText(txt)));
                }
                if !cm.path.is_empty() {
                    entries.push((i18n::tr(&self.lang, "在文件夹里打开", "Show in Folder"), HitAction::Open(cm.path.clone())));
                    if cm.allow_inspect {
                        entries.push((i18n::tr(&self.lang, "帮我看看这是啥", "What is this?"), HitAction::InspectAi(cm.path.clone())));
                        entries.push((i18n::tr(&self.lang, "以后忽略此路径", "Ignore Forever"), HitAction::AskConfirm {
                            title: i18n::tr(&self.lang, "加入永久忽略白名单", "Ignore This Path Forever").into(),
                            line1: cm.path.clone(),
                            line2: i18n::tr(&self.lang, "加入后今后扫描与清理都会自动跳过它（可在系统设置里移除）。", "Future scans & cleanups will skip it (removable in Settings).").into(),
                            label: i18n::tr(&self.lang, "确认忽略", "Ignore").into(),
                            danger: false,
                            action: Box::new(HitAction::ExcludePathQuick(cm.path.clone())),
                        }));
                    }
                }
                if !entries.is_empty() {
                    let mw_c = 172.0_f32;
                    let ih = 30.0_f32;
                    let pad = 6.0_f32;
                    let mh_c = entries.len() as f32 * ih + pad * 2.0;
                    let mx_c = cm.x.clamp(8.0, (log_w - mw_c - 8.0).max(8.0));
                    let my_c = cm.y.clamp(8.0, (log_h - mh_c - 8.0).max(8.0));
                    sc.ov_i.push(GlassInstance {
                        rect: [mx_c, my_c, mw_c, mh_c],
                        radii: [12.0; 4],
                        fill: if self.dark_mode { rgba(32, 36, 52, 0.96) } else { rgba(255, 255, 255, 0.97) },
                        border: sc.t.glass_border,
                        glass: [1.0, 1.0, 22.0, if self.dark_mode { 0.54 } else { 0.22 }],
                        meta: [0.0, 8.0, 0.0, sc.t.sat],
                    });
                    for (ei, (lbl, act)) in entries.into_iter().enumerate() {
                        let ir = [mx_c + pad, my_c + pad + ei as f32 * ih, mw_c - pad * 2.0, ih];
                        if in_rect(self.mx, self.my, ir) {
                            sc.ov_i.push(GlassInstance {
                                rect: ir,
                                radii: [7.0; 4],
                                fill: sc.t.blue_f,
                                border: [0.0; 4],
                                glass: [0.0; 4],
                                meta: [0.0; 4],
                            });
                            sc.ov_t.push(TextItem { text: lbl.into(), x: ir[0] + 10.0, y: ir[1] + 6.5, max_w: ir[2] - 16.0, size: 12.0, line_h: 17.0, bold: true, color: sc.t.white_u, align_right: false });
                        } else {
                            sc.ov_t.push(TextItem { text: lbl.into(), x: ir[0] + 10.0, y: ir[1] + 6.5, max_w: ir[2] - 16.0, size: 12.0, line_h: 17.0, bold: false, color: sc.t.fg1, align_right: false });
                        }
                        sc.hits.push(HitBox { rect: ir, action: act });
                    }
                }
            }
        }

        sc
    }

    pub(crate) fn draw_nav_row(&self, sc: &mut Scene, idx: usize, lbl: &str, ny: f32, sb_w: f32) {
        let nr = [12.0, ny, sb_w - 24.0, 35.0];
        let active = self.nav == idx;
        let hov = in_rect(self.mx, self.my, nr);
        if active {
            sc.base_i.push(GlassInstance { rect: nr, radii: [10.0; 4], fill: sc.t.blue_f, border: rgba(255, 255, 255, 0.26), glass: [0.0, 0.8, 12.0, 0.22], meta: [1.0, 4.0, 0.0, 1.0] });
        } else if hov {
            sc.base_i.push(GlassInstance { rect: nr, radii: [10.0; 4], fill: if sc.t.dark { rgba(255, 255, 255, 0.08) } else { rgba(0, 122, 255, 0.08) }, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
        }
        let ic = if active { rgba(255, 255, 255, 1.0) } else if sc.t.dark { rgba(210, 218, 232, 0.92) } else { rgba(70, 78, 96, 0.92) };
        icons::draw_nav_icon(&mut sc.base_i, idx, 24.0, ny + 9.5, ic);
        sc.text(false, lbl, 49.0, ny + 8.5, 164.0, 13.0, active, if active { sc.t.white_u } else { sc.t.fg1 }, false);
        sc.hits.push(HitBox { rect: nr, action: HitAction::Nav(idx) });
    }

}

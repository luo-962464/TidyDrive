//! Overview & Disk Breakdown view module.

use super::*;

impl App {
    pub(crate) fn view_overview(&mut self, sc: &mut Scene, mx: f32, mw: f32, log_h: f32, time: f32, slide_x: f32, snap_scroll: f32) {
        let l = self.lang.as_str();
        sc.text(false, i18n::tr(l, "储存空间", "Storage Overview"), mx, 26.0, 260.0, 25.0, true, sc.t.fg1, false);
        sc.text(false, i18n::tr(l, "查看本机各硬盘健康度与占用分类 · 所有删除均先进入回收站（可点彩条过滤）", "Disk health & category breakdown · Cleanup always routes through Recycle Bin"), mx, 60.0, 560.0, 12.5, false, sc.t.fg2, false);
        sc.btn(false, [mx + mw - 102.0, 32.0, 102.0, 30.0], i18n::tr(l, "保存报告", "Save Report"), 0, false, HitAction::ExportReport);
        sc.btn(false, [mx + mw - 188.0, 32.0, 78.0, 30.0], i18n::tr(l, "分享战绩", "Share Card"), 0, false, HitAction::OpenBentoStudio);
        sc.btn(false, [mx + mw - 274.0, 32.0, 78.0, 30.0], i18n::tr(l, "安全说明", "Safety"), 0, false, HitAction::OpenSafetyNotice);
        let mem_r = [mx + mw - 418.0, 33.5, 136.0, 27.0];
        sc.pill(false, mem_r[0], mem_r[1], mem_r[2], mem_r[3], &format!("{} {:.0} MB", i18n::tr(l, "软件内存", "App RAM"), self.self_mem_mb), sc.t.green_u, if sc.t.dark { rgba(48, 209, 88, 0.22) } else { rgba(52, 199, 89, 0.16) }, if sc.t.dark { rgba(48, 209, 88, 0.42) } else { rgba(52, 199, 89, 0.28) });
        sc.hits.push(HitBox { rect: mem_r, action: HitAction::RunEngineBench });

        // Card 1: Apple storage bar
        let c1 = [mx, 96.0, mw, 206.0];
        sc.glass_card(c1, 18.0);
        let px = c1[0] + 22.0;
        let pw = c1[2] - 44.0;
        sc.text(false, format!("{} {}", self.active_drive, i18n::tr(l, "占用分析", "Usage Breakdown")), px, c1[1] + 17.0, 260.0, 16.0, true, sc.t.fg1, false);
        let sub = if let Some(bd) = &self.breakdown {
            let eng = if self.bd_used_mft { i18n::tr(l, "高速扫描", "Fast") } else { i18n::tr(l, "常规扫描", "Std") };
            if pw < 760.0 {
                let used_g = bd.volume.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let tot_g = bd.volume.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let free_g = bd.volume.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                if i18n::is_en(l) {
                    format!("{used_g:.1} / {tot_g:.1} GB ({:.1}%) · {free_g:.1} GB free", bd.volume.used_pct)
                } else {
                    format!("{used_g:.1}/{tot_g:.1} GB ({:.1}%) · 剩 {free_g:.1} GB · {:.0} ms", bd.volume.used_pct, bd.elapsed_ms)
                }
            } else {
                format!("{} {} / {} ({:.1}%) · {} {} · {:.0} ms ({eng})", i18n::tr(l, "本盘已用", "Disk Used"), engine::fmt_bytes(bd.volume.used_bytes), engine::fmt_bytes(bd.volume.total_bytes), bd.volume.used_pct, i18n::tr(l, "可用", "Free"), engine::fmt_bytes(bd.volume.free_bytes), bd.elapsed_ms)
            }
        } else { i18n::tr(l, "正在统计各盘空间分布…", "Measuring disk breakdown...").into() };
        let sub_w = (pw - 290.0).max(200.0);
        sc.text(false, fit_single_line(&sub, sub_w, 11.2, false), px, c1[1] + 42.0, sub_w, 11.2, false, sc.t.fg2, false);

        let d_items: Vec<(String, String)> = self.drives.iter().take(6).map(|d| (if i18n::is_en(l) { d.drive.clone() } else { format!("{} 盘", d.drive.trim_end_matches(':')) }, d.drive.clone())).collect();
        let seg_items: Vec<(&str, f32, bool, HitAction)> = d_items.iter().map(|(lbl, id)| (lbl.as_str(), 52.0, *id == self.active_drive, HitAction::SwitchDrive(id.clone()))).collect();
        let tw = seg_items.len() as f32 * 52.0 + 6.0;
        sc.btn(false, [c1[0] + c1[2] - 22.0 - 58.0, c1[1] + 21.0, 58.0, 30.0], if self.bd_busy { "..." } else { i18n::tr(l, "重测", "Scan") }, 0, false, HitAction::RescanBreakdown);
        sc.seg_bar(c1[0] + c1[2] - 22.0 - 58.0 - 10.0 - tw, c1[1] + 20.0, 32.0, &seg_items);

        let by = c1[1] + 74.0;
        sc.base_i.push(GlassInstance { rect: [px, by, pw, 25.0], radii: [8.5; 4], fill: seg_color("free", self.dark_mode), border: sc.t.subtle_border, glass: [0.0, 1.0, 5.0, 0.03], meta: [0.0; 4] });
        if let Some(bd) = &self.breakdown {
            let mut sx = px;
            let vis: Vec<_> = bd.segments.iter().filter(|s| s.id != "free" && s.pct > 0.2).collect();
            for (i, s) in vis.iter().enumerate() {
                let sw = ((pw * s.pct / 100.0).max(6.0)).min(px + pw - sx);
                if sw <= 1.0 { continue; }
                let tl = if i == 0 { 8.5 } else { 0.0 };
                let seg_r = [sx, by, sw - if i + 1 < vis.len() { 2.0 } else { 0.0 }, 25.0];
                let sel_c = self.bd_cat_filter == Some(s.id);
                sc.base_i.push(GlassInstance {
                    rect: seg_r,
                    radii: [tl, 0.0, 0.0, tl],
                    fill: seg_color(s.id, self.dark_mode),
                    border: if sel_c { rgba(255, 255, 255, 0.9) } else { [0.0; 4] },
                    glass: [0.0; 4],
                    meta: [1.0, 0.0, 0.0, 1.0],
                });
                sc.hits.push(HitBox { rect: seg_r, action: HitAction::SelectBdCat(s.id) });
                sx += sw;
            }
            let cw = pw / 4.0;
            for (i, s) in bd.segments.iter().enumerate() {
                let lx = px + (i % 4) as f32 * cw;
                let ly = by + 35.0 + (i / 4) as f32 * 21.0;
                let sel_c = self.bd_cat_filter == Some(s.id);
                let lr = [lx - 4.0, ly - 1.5, cw - 8.0, 19.0];
                if sel_c || (s.id != "free" && in_rect(sc.mx, sc.my, lr)) {
                    sc.base_i.push(GlassInstance { rect: lr, radii: [6.0; 4], fill: if sel_c { rgba(0, 122, 255, 0.14) } else { sc.t.track }, border: if sel_c { rgba(0, 122, 255, 0.35) } else { [0.0; 4] }, glass: [0.0; 4], meta: [0.0; 4] });
                }
                let dc = if s.id == "free" && !self.dark_mode { rgba(196, 206, 222, 1.0) } else { seg_color(s.id, self.dark_mode) };
                sc.base_i.push(GlassInstance { rect: [lx, ly + 4.0, 8.5, 8.5], radii: [4.25; 4], fill: dc, border: [0.0; 4], glass: [0.0; 4], meta: [2.0, 0.0, 0.0, 1.0] });
                let seg_lbl = if pw < 760.0 {
                    i18n::tr_seg_short(l, s.id, s.label)
                } else {
                    i18n::tr_seg(l, s.id, s.label)
                };
                let leg_fs = if pw < 760.0 { 10.6 } else { 11.0 };
                sc.text(false, fit_single_line(&format!("{seg_lbl} {}", engine::fmt_bytes(s.bytes)), (cw - 16.0).max(60.0), leg_fs, false), lx + 13.0, ly, (cw - 14.0).max(60.0), leg_fs, sel_c, if sel_c { sc.t.blue_u } else { sc.t.fg2 }, false);
                if s.id != "free" {
                    sc.hits.push(HitBox { rect: lr, action: HitAction::SelectBdCat(s.id) });
                }
            }
        }
        sc.divider(false, px, c1[1] + 153.0, pw);
        let safe_l1: u64 = self.caches.iter().filter(|c| c.risk == "L1").map(|c| c.size_bytes).sum();
        let hero_txt = if self.cache_loaded && safe_l1 > 0 {
            format!("✓ {} {} {}", i18n::tr(l, "发现", "Found"), engine::fmt_bytes(safe_l1), i18n::tr(l, "安全垃圾（不动微信聊天和照片）", "safe junk (chats & photos untouched)"))
        } else {
            i18n::tr(l, "第一次用？点右侧一键找出能放心删的垃圾（默认先放回收站）", "New here? One click finds safe junk (Recycle Bin first)").into()
        };
        let cta_lbl = if self.cache_loaded && safe_l1 > 0 {
            i18n::tr(l, "一键清理 ›", "Clean Now ›")
        } else {
            i18n::tr(l, "一键体检清理 ›", "Quick Scan ›")
        };
        let cta_act = if self.cache_loaded && safe_l1 > 0 { HitAction::Nav(1) } else { HitAction::OneClickClean };
        let hero_col = if self.cache_loaded && safe_l1 > 0 { sc.t.green_u } else { sc.t.fg2 };
        sc.text(false, hero_txt, px, c1[1] + 169.0, pw - 270.0, 11.6, self.cache_loaded && safe_l1 > 0, hero_col, false);
        sc.btn(false, [c1[0] + c1[2] - 146.0, c1[1] + 163.0, 124.0, 32.0], cta_lbl, 1, false, cta_act);
        sc.btn(false, [c1[0] + c1[2] - 258.0, c1[1] + 163.0, 104.0, 32.0], i18n::tr(l, "大文件夹搬家", "Move Big Dirs"), 0, false, HitAction::Nav(3));

        // 4 Sub-tabs with live count badges
        let apps_lbl = if self.apps.is_empty() { i18n::tr(l, "按软件看", "Apps").into() } else { format!("{} ({})", i18n::tr(l, "按软件", "Apps"), self.apps.len()) };
        let snaps_lbl = if self.snapshots.is_empty() { i18n::tr(l, "空间变化", "History").into() } else { format!("{} ({})", i18n::tr(l, "变化", "History"), self.snapshots.len()) };
        sc.seg_bar(mx, 314.0, 32.0, &[
            (i18n::tr(l, "查看文件夹", "Folders"), 102.0, self.ov_sub == OvSub::Drill, HitAction::OvSub(OvSub::Drill)),
            (apps_lbl.as_str(), 102.0, self.ov_sub == OvSub::Apps, HitAction::OvSub(OvSub::Apps)),
            (snaps_lbl.as_str(), 94.0, self.ov_sub == OvSub::Snapshots, HitAction::OvSub(OvSub::Snapshots)),
            (i18n::tr(l, "硬盘状态", "Disk Health"), 104.0, self.ov_sub == OvSub::Health, HitAction::OvSub(OvSub::Health)),
        ]);

        let c2 = [mx, 358.0, mw, (log_h - 418.0).max(180.0)];
        sc.glass_card(c2, 18.0);
        let list_top = c2[1] + 64.0;
        let list_bot = c2[1] + c2[3] - 12.0;
        sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
        sc.divider(false, px, list_top - 1.0, pw);
        if self.bd_busy || self.apps_busy { sc.shimmer(px, list_top - 2.0, pw, time); }

        match self.ov_sub {
            OvSub::Drill => {
                let clean = self.drill_path.trim_end_matches('\\');
                let parts: Vec<&str> = clean.split('\\').filter(|s| !s.is_empty()).collect();
                let mut bx = px;
                let mut acc = String::new();
                for (i, part) in parts.iter().enumerate() {
                    if i == 0 { acc = format!("{part}\\"); } else { acc.push_str(part); acc.push('\\'); }
                    let disp = if i == 0 { format!("{part}\\") } else { (*part).to_string() };
                    let ew = est_text_w(&disp, 14.0) + 12.0;
                    let last = i + 1 == parts.len();
                    let br = [bx - 4.0, c2[1] + 14.0, ew, 24.0];
                    if !last && in_rect(sc.mx, sc.my, br) {
                        sc.base_i.push(GlassInstance { rect: br, radii: [7.0; 4], fill: sc.t.track, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    }
                    sc.text(false, disp, bx, c2[1] + 16.0, ew + 16.0, 14.0, true, if last { sc.t.fg1 } else { sc.t.blue_u }, false);
                    if !last {
                        sc.hits.push(HitBox { rect: br, action: HitAction::Drill(acc.clone()) });
                        bx += ew - 4.0;
                        sc.text(false, "›", bx, c2[1] + 15.0, 16.0, 14.5, false, sc.t.fg3, false);
                        bx += 14.0;
                    }
                }
                let status_sub = if self.bd_busy {
                    i18n::tr(l, "正在测算子目录实际大小…", "Measuring subfolder sizes…").to_string()
                } else if let Some(cat) = self.bd_cat_filter {
                    format!("{}「{}」{}", i18n::tr(l, "已按", "Filtered: "), i18n::tr_seg(l, cat, engine::category_display(cat)), i18n::tr(l, "过滤 · 点击清除", " (click to clear)"))
                } else {
                    i18n::tr(l, "点文件夹看里面 · 右键可复制位置或打开", "Click folder to open · Right-click to copy or open").into()
                };
                sc.text(false, format!("{} {:.0} ms · {status_sub}", i18n::tr(l, "测算", "Scan"), self.drill_ms), px, c2[1] + 39.0, (pw - 220.0).max(160.0), 11.5, false, if self.bd_cat_filter.is_some() { sc.t.blue_u } else { sc.t.fg2 }, false);
                if let Some(cat) = self.bd_cat_filter {
                    sc.hits.push(HitBox { rect: [px, c2[1] + 36.0, 220.0, 20.0], action: HitAction::SelectBdCat(cat) });
                }
                let ex_r = c2[0] + c2[2] - 20.0;
                sc.btn(false, [ex_r - 46.0, c2[1] + 38.0, 46.0, 22.0], "JSON", 0, false, HitAction::ExportScanJson);
                sc.btn(false, [ex_r - 92.0, c2[1] + 38.0, 40.0, 22.0], "CSV", 0, false, HitAction::ExportScanCsv);
                sc.seg_bar(ex_r - 196.0, c2[1] + 37.0, 24.0, &[
                    (i18n::tr(l, "列表", "List"), 44.0, !self.ov_treemap_mode, HitAction::ToggleTreemapMode(false)),
                    (i18n::tr(l, "方块图", "Map"), 50.0, self.ov_treemap_mode, HitAction::ToggleTreemapMode(true)),
                ]);
                let mode_w = sc.seg_bar(ex_r - 252.0, c2[1] + 10.0, 26.0, &[
                    (i18n::tr(l, "大目录", "Dirs"), 58.0, self.drill_mode == DrillMode::Folders, HitAction::DrillMode(DrillMode::Folders)),
                    (i18n::tr(l, "大文件", "Files"), 58.0, self.drill_mode == DrillMode::Files, HitAction::DrillMode(DrillMode::Files)),
                    (i18n::tr(l, "影音图", "Media"), 64.0, self.drill_mode == DrillMode::MediaOnly, HitAction::DrillMode(DrillMode::MediaOnly)),
                    (i18n::tr(l, "开发AI", "Dev/AI"), 64.0, self.drill_mode == DrillMode::DevOnly, HitAction::DrillMode(DrillMode::DevOnly)),
                ]);
                if self.drill_path.len() > format!("{}\\", self.active_drive).len() {
                    sc.btn(false, [ex_r - mode_w - 84.0, c2[1] + 10.0, 76.0, 26.0], i18n::tr(l, "‹ 上一层", "‹ Up"), 0, false, HitAction::BackParent);
                    sc.btn(false, [ex_r - mode_w - 166.0, c2[1] + 10.0, 76.0, 26.0], i18n::tr(l, "回根目录", "Root"), 0, false, HitAction::DrillRoot);
                }

                if self.drill_mode == DrillMode::Files {
                    let row_h = 58.0;
                    self.scroll_max = (self.drill_files.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                    for (i, lf) in self.drill_files.iter().enumerate() {
                        let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                        if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                        if i > 0 { sc.divider(true, px, ry, pw); }
                        sc.text(true, lf.name.clone(), px, ry + 10.0, pw - 360.0, 13.0, true, sc.t.fg1, false);
                        sc.text(true, lf.path.clone(), px, ry + 31.0, pw - 360.0, 11.5, false, sc.t.fg3, false);
                        sc.row_ctx([px, ry, pw, row_h], lf.path.clone(), lf.name.clone(), Some(format!("{} · {}", lf.path, engine::fmt_bytes(lf.size_bytes))), true);
                        let bx_end = c2[0] + c2[2] - 28.0;
                        if self.is_safe_ui(&lf.path) {
                            sc.btn(true, [bx_end - 60.0, ry + 14.0, 60.0, 29.0], i18n::tr(l, "回收站", "Bin"), 3, false, HitAction::AskRecycleSingle { path: lf.path.clone(), action: "clean_file".into(), label: lf.name.clone(), tag: "drill" });
                        } else {
                            sc.pill(true, bx_end - 60.0, ry + 18.0, 60.0, 22.0, i18n::tr(l, "受保护", "Locked"), sc.t.fg3, sc.t.track, [0.0; 4]);
                        }
                        sc.btn(true, [bx_end - 116.0, ry + 14.0, 50.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(lf.path.clone()));
                        sc.btn(true, [bx_end - 172.0, ry + 14.0, 50.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(lf.path.clone()));
                        sc.text(true, engine::fmt_bytes(lf.size_bytes), bx_end - 266.0, ry + 20.0, 84.0, 13.0, true, sc.t.fg1, true);
                        sc.pill(true, bx_end - 362.0, ry + 18.0, 84.0, 22.0, lf.category_label, sc.t.fg2, sc.t.track, [0.0; 4]);
                    }
                    return;
                }

                let filtered: Vec<&BreakdownItem> = if self.bd_cat_filter.is_some() && !self.cat_hotspot_items.is_empty() {
                    self.cat_hotspot_items.iter().collect()
                } else {
                    self.drill_items.iter().filter(|it| {
                        let mode_ok = match self.drill_mode {
                            DrillMode::Folders => true,
                            DrillMode::MediaOnly => it.category == "media_video",
                            DrillMode::DevOnly => it.category == "dev_ai",
                            DrillMode::Files => true,
                        };
                        let cat_ok = self.bd_cat_filter.is_none_or(|c| it.category == c);
                        mode_ok && cat_ok
                    }).collect()
                };
                if let Some(cat) = self.bd_cat_filter {
                    let cn = i18n::tr_seg(l, cat, engine::category_display(cat));
                    if self.cat_hotspot_busy && filtered.is_empty() {
                        sc.text(true, format!("{}「{cn}」...", i18n::tr(l, "正在汇总占用大户", "Aggregating largest folders for")), px, list_top + 18.0, pw, 12.5, false, sc.t.fg2, false);
                    } else if !self.cat_hotspot_busy && filtered.is_empty() {
                        sc.text(true, format!("{}「{cn}」{}", i18n::tr(l, "当前盘没找到", "No big folders found for"), i18n::tr(l, "大文件夹，点上方标题可清除筛选。", " — click the header above to clear.")), px, list_top + 18.0, pw, 12.5, false, sc.t.fg2, false);
                    }
                }
                if self.ov_treemap_mode && !filtered.is_empty() {
                    self.scroll_max = 0.0;
                    let total_tm: u64 = filtered.iter().map(|it| it.size_bytes).sum::<u64>().max(1);
                    let sizes: Vec<(usize, u64)> = filtered.iter().enumerate().map(|(i, it)| (i, it.size_bytes)).collect();
                    let bounds = [px, list_top + 6.0, pw, (list_bot - list_top - 12.0).max(160.0)];
                    let rects = v24_features::compute_treemap_rects(&sizes, bounds);
                    let mut tm_hover: Option<(&BreakdownItem, [f32; 4])> = None;
                    for tr in rects {
                        let it = filtered[tr.idx];
                        let hov = in_rect(sc.mx, sc.my, sc.list_clip) && in_rect(sc.mx, sc.my, tr.rect);
                        if hov { tm_hover = Some((it, tr.rect)); }
                        let mut fill = seg_color(it.category, self.dark_mode);
                        fill[3] = if hov { 0.94 } else if self.dark_mode { 0.68 } else { 0.78 };
                        sc.list_i.push(GlassInstance {
                            rect: tr.rect,
                            radii: [8.0; 4],
                            fill,
                            border: if hov { rgba(255, 255, 255, 0.95) } else { rgba(255, 255, 255, 0.28) },
                            glass: [0.0, if hov { 1.8 } else { 0.8 }, 0.0, 0.0],
                            meta: [0.0; 4],
                        });
                        if tr.rect[2] >= 56.0 && tr.rect[3] >= 36.0 {
                            let tw_t = (tr.rect[2] - 12.0).max(20.0);
                            sc.text(true, fit_single_line(&it.name, tw_t, 11.4, false), tr.rect[0] + 6.0, tr.rect[1] + 6.0, tw_t, 11.4, true, sc.t.white_u, false);
                            sc.text(true, engine::fmt_bytes(it.size_bytes), tr.rect[0] + 6.0, tr.rect[1] + 22.0, tw_t, 10.6, false, sc.t.white_u, false);
                        } else if tr.rect[2] >= 32.0 && tr.rect[3] >= 20.0 {
                            let tw_t = (tr.rect[2] - 8.0).max(16.0);
                            sc.text(true, fit_single_line(&it.name, tw_t, 10.0, false), tr.rect[0] + 4.0, tr.rect[1] + 4.0, tw_t, 10.0, true, sc.t.white_u, false);
                        }
                        sc.row_ctx(tr.rect, it.path.clone(), it.name.clone(), Some(format!("{} · {}", it.path, engine::fmt_bytes(it.size_bytes))), true);
                        let act = if it.is_dir { HitAction::Drill(it.path.clone()) } else { HitAction::Open(it.path.clone()) };
                        if let Some(cr) = clip_rect(tr.rect, sc.list_clip) {
                            sc.hits.push(HitBox { rect: cr, action: act });
                        }
                    }
                    if let Some((it, _)) = tm_hover {
                        let pct = (it.size_bytes as f64 / total_tm as f64) * 100.0;
                        let action_tip = if it.is_dir {
                            i18n::tr(l, "点开查看 · 右键更多", "Click to open · Right-click for more")
                        } else {
                            i18n::tr(l, "点击打开 · 右键更多", "Click to reveal · Right-click for more")
                        };
                        let t1 = format!("{} · {} ({pct:.1}%)", it.name, engine::fmt_bytes(it.size_bytes));
                        let tip_w = ((est_text_w(&t1, 11.6) * 1.18).max(est_text_w(action_tip, 10.4)) + 30.0).clamp(160.0, 480.0);
                        let tip_h = 44.0;
                        let tx = (sc.mx + 14.0).clamp(bounds[0], (bounds[0] + bounds[2] - tip_w).max(bounds[0]));
                        let ty = if sc.my + 16.0 + tip_h <= bounds[1] + bounds[3] { sc.my + 16.0 } else { (sc.my - tip_h - 10.0).max(bounds[1]) };
                        sc.ov_i.push(GlassInstance {
                            rect: [tx, ty, tip_w, tip_h],
                            radii: [10.0; 4],
                            fill: if self.dark_mode { rgba(18, 22, 34, 0.96) } else { rgba(255, 255, 255, 0.97) },
                            border: sc.t.glass_border,
                            glass: [1.0, 1.0, 18.0, if self.dark_mode { 0.50 } else { 0.22 }],
                            meta: [0.0, 6.0, 0.0, sc.t.sat],
                        });
                        sc.ov_t.push(TextItem { text: fit_single_line(&t1, tip_w - 20.0, 11.6, false), x: tx + 11.0, y: ty + 7.0, max_w: tip_w - 20.0, size: 11.6, line_h: 15.0, bold: true, color: sc.t.fg1, align_right: false });
                        sc.ov_t.push(TextItem { text: action_tip.into(), x: tx + 11.0, y: ty + 24.5, max_w: tip_w - 20.0, size: 10.4, line_h: 14.0, bold: false, color: sc.t.fg3, align_right: false });
                    }
                    return;
                }
                let info_banner_h = if self.bd_cat_filter == Some("other_used") {
                    if let Some(bd) = &self.breakdown {
                        let other_b = bd.segments.iter().find(|s| s.id == "other_used").map(|s| s.bytes).unwrap_or(0);
                        let measured_b = bd.volume.used_bytes.saturating_sub(other_b);
                        let bh = 46.0_f32;
                        let br = [px, list_top + 6.0, pw, bh];
                        sc.list_i.push(GlassInstance {
                            rect: br,
                            radii: [11.0; 4],
                            fill: if sc.t.dark { rgba(255, 159, 10, 0.14) } else { rgba(255, 159, 10, 0.10) },
                            border: rgba(255, 159, 10, 0.34),
                            glass: [0.0; 4],
                            meta: [0.0; 4],
                        });
                        let msg = if i18n::is_en(l) {
                            format!(
                                "Why isn't {} all here? Fast scan sampled {} on disk; {} sits in deep folders, OS-protected zones, or hibernation/pagefile. Open Disk Health or elevate for a fuller scan.",
                                engine::fmt_bytes(bd.volume.used_bytes),
                                engine::fmt_bytes(measured_b),
                                engine::fmt_bytes(other_b)
                            )
                        } else {
                            format!(
                                "不是文件丢了：本盘已用 {}，快速抽样先测出 {}，其余 {} 分布在深层目录、系统保护区或休眠/虚拟内存里（未全部列出）。点右侧看系统大户，或切管理员模式扫得更全。",
                                engine::fmt_bytes(bd.volume.used_bytes),
                                engine::fmt_bytes(measured_b),
                                engine::fmt_bytes(other_b)
                            )
                        };
                        sc.text(true, fit_single_line(&msg, (pw - 134.0).max(160.0), 11.2, false), br[0] + 14.0, br[1] + 14.5, (pw - 134.0).max(160.0), 11.2, false, sc.t.fg1, false);
                        sc.btn(true, [br[0] + br[2] - 114.0, br[1] + 9.0, 102.0, 28.0], i18n::tr(l, "看硬盘状态 ›", "Disk Health ›"), 0, false, HitAction::OvSub(OvSub::Health));
                        56.0
                    } else { 0.0 }
                } else { 0.0 };
                let row_y0 = list_top + info_banner_h;
                let row_h = 62.0;
                self.scroll_max = (info_banner_h + filtered.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                let max_sz = filtered.first().map(|i| i.size_bytes).unwrap_or(1).max(1);
                let off_x = px + slide_x;
                let has_data_drv = self.drives.iter().any(|d| d.drive != "C:");
                for (i, it) in filtered.iter().enumerate() {
                    let ry = sc.snap(row_y0 + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, off_x, ry, pw); }
                    let rr = [c2[0] + 10.0 + slide_x, ry + 3.0, c2[2] - 28.0, row_h - 6.0];
                    if in_rect(sc.mx, sc.my, sc.list_clip) && in_rect(sc.mx, sc.my, rr) {
                        sc.list_i.push(GlassInstance { rect: rr, radii: [12.0; 4], fill: sc.fade_f(if sc.t.dark { rgba(255, 255, 255, 0.07) } else { rgba(0, 122, 255, 0.055) }), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    }
                    let iy = sc.snap(ry + 12.5);
                    if it.is_dir {
                        let fc = sc.fade_f(sc.t.blue_f);
                        icons::draw_folder_icon(&mut sc.list_i, off_x, iy, fc);
                    } else {
                        let fc = sc.fade_f(rgba(130, 140, 160, 0.9));
                        icons::draw_file_icon(&mut sc.list_i, off_x, iy, fc);
                    }
                    let safe = self.is_safe_ui(&it.path);
                    let show_mig = it.is_dir && self.active_drive == "C:" && safe && has_data_drv;
                    let text_cut = if show_mig { 460.0 } else { 404.0 };
                    sc.text(true, fit_single_line(&it.name, (pw - text_cut).max(120.0), 13.0, false), off_x + 26.0, ry + 10.0, (pw - text_cut).max(120.0), 13.0, true, if it.is_dir { sc.t.blue_u } else { sc.t.fg1 }, false);
                    sc.text(true, fit_single_line(i18n::tr_hint_en(l, it.hint), (pw - text_cut).max(120.0), 11.5, false), off_x + 26.0, ry + 31.0, (pw - text_cut).max(120.0), 11.5, false, sc.t.fg3, false);
                    let frac = (it.size_bytes as f32 / max_sz as f32).clamp(0.015, 1.0);
                    let bar_y = sc.snap(ry + 49.0);
                    sc.list_i.push(GlassInstance { rect: [off_x + 26.0, bar_y, 200.0, 4.0], radii: [2.0; 4], fill: sc.fade_f(sc.t.track), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    sc.list_i.push(GlassInstance { rect: [off_x + 26.0, bar_y, 200.0 * frac, 4.0], radii: [2.0; 4], fill: sc.fade_f(seg_color(it.category, self.dark_mode)), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });

                    let bx_end = c2[0] + c2[2] - 28.0 + slide_x;
                    if safe {
                        sc.btn(true, [bx_end - 60.0, ry + 16.0, 60.0, 29.0], i18n::tr(l, "回收站", "Recycle"), 3, false, HitAction::AskRecycleSingle { path: it.path.clone(), action: if it.is_dir { "clean_children" } else { "clean_file" }.into(), label: it.name.clone(), tag: "drill" });
                    } else {
                        sc.pill(true, bx_end - 68.0, ry + 19.0, 68.0, 22.0, i18n::tr(l, "受保护", "Protected"), sc.t.fg3, sc.t.track, [0.0; 4]);
                    }
                    sc.btn(true, [bx_end - 124.0, ry + 16.0, 50.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(it.path.clone()));
                    sc.btn(true, [bx_end - 180.0, ry + 16.0, 50.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                    let mut left_anchor = bx_end - 180.0;
                    if show_mig {
                        left_anchor -= 56.0;
                        sc.btn(true, [left_anchor, ry + 16.0, 50.0, 29.0], i18n::tr(l, "搬家", "Move"), 0, false, HitAction::SelectAppForMig { name: it.name.clone(), path: it.path.clone() });
                    }
                    sc.text(true, engine::fmt_bytes(it.size_bytes), left_anchor - 94.0, ry + 22.0, 84.0, 13.0, true, sc.t.fg1, true);
                    let cat_lbl = i18n::tr_seg(l, it.category, engine::category_display(it.category));
                    let cat_pw = (est_text_w(cat_lbl, 11.0) + 18.0).clamp(84.0, 118.0);
                    sc.pill(true, left_anchor - 106.0 - cat_pw, ry + 19.0, cat_pw, 23.0, cat_lbl, sc.t.fg2, sc.t.track, [0.0; 4]);

                    sc.row_ctx(rr, it.path.clone(), it.name.clone(), Some(format!("{} · {}", it.path, engine::fmt_bytes(it.size_bytes))), true);
                    if it.is_dir {
                        if let Some(cr) = clip_rect([rr[0], rr[1], (left_anchor - 114.0 - cat_pw - rr[0]).max(10.0), rr[3]], sc.list_clip) {
                            sc.hits.push(HitBox { rect: cr, action: HitAction::Drill(it.path.clone()) });
                        }
                    }
                }
            }
            OvSub::Apps => {
                sc.text(false, format!("{} ({})", i18n::tr(l, "各软件占用空间", "Installed Apps"), self.apps.len()), px, c2[1] + 16.0, 340.0, 14.5, true, sc.t.fg1, false);
                sc.text(false, format!("{} ({} · {:.0} ms)", i18n::tr(l, "已安装软件与常见数据目录（≥ 50 MB）", "Installed apps & data dirs (≥50 MB)"), self.apps.len(), self.apps_ms), px, c2[1] + 39.0, pw - 140.0, 11.2, false, sc.t.fg2, false);
                sc.btn(false, [c2[0] + c2[2] - 114.0, c2[1] + 18.0, 92.0, 30.0], if self.apps_busy { "..." } else { i18n::tr(l, "重新扫描", "Rescan") }, 1, false, HitAction::ScanApps);
                let row_h = 60.0;
                self.scroll_max = (self.apps.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                for (i, a) in self.apps.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    sc.row_ctx([px, ry, pw, row_h], a.install_path.clone(), a.name.clone(), Some(format!("{} · {}", a.name, engine::fmt_bytes(a.total_bytes))), !a.install_path.is_empty());
                    let mut rx = c2[0] + c2[2] - 28.0;
                    if !a.install_path.is_empty() {
                        let w_mv = if i18n::is_en(l) { 54.0 } else { 62.0 };
                        rx -= w_mv;
                        sc.btn(true, [rx, ry + 15.0, w_mv, 29.0], i18n::tr(l, "去搬家", "Move"), 0, false, HitAction::SelectAppForMig { name: a.name.clone(), path: a.install_path.clone() });
                        rx -= 6.0;
                        let w_op = 46.0;
                        rx -= w_op;
                        sc.btn(true, [rx, ry + 15.0, w_op, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(a.install_path.clone()));
                        rx -= 6.0;
                    }
                    let w_un = if i18n::is_en(l) { 64.0 } else { 46.0 };
                    rx -= w_un;
                    sc.btn(true, [rx, ry + 15.0, w_un, 29.0], i18n::tr(l, "卸载", "Uninstall"), 0, false, HitAction::OpenMsSettings("ms-settings:appsfeatures"));
                    rx -= 6.0;
                    let w_or = if i18n::is_en(l) { 68.0 } else { 54.0 };
                    rx -= w_or;
                    sc.btn(true, [rx, ry + 15.0, w_or, 29.0], i18n::tr(l, "搜残留", "Leftovers"), 0, false, HitAction::JumpOrphans);
                    rx -= 8.0;
                    let w_sz = 76.0;
                    rx -= w_sz;
                    sc.text(true, engine::fmt_bytes(a.total_bytes), rx, ry + 21.0, w_sz, 13.0, true, sc.t.fg1, true);
                    let src_lbl = match a.source {
                        "注册表" => i18n::tr(l, "注册表", "Registry"),
                        "建议清理" => i18n::tr(l, "建议清理", "Cache"),
                        other => other,
                    };
                    let pill_w = if i18n::is_en(l) { 58.0 } else { 54.0 };
                    rx -= pill_w + 8.0;
                    sc.pill(true, rx, ry + 18.0, pill_w, 23.0, src_lbl, sc.t.blue_u, if sc.t.dark { rgba(10, 132, 255, 0.22) } else { rgba(0, 122, 255, 0.12) }, [0.0; 4]);
                    let tw_a = (rx - px - 12.0).max(110.0);
                    sc.text(true, fit_single_line(&a.name, tw_a, 13.0, false), px, ry + 11.0, tw_a, 13.0, true, sc.t.fg1, false);
                    let sub_a = if !a.install_path.is_empty() { a.install_path.as_str() } else { a.publisher.as_str() };
                    sc.text(true, fit_single_line(sub_a, tw_a, 11.5, false), px, ry + 32.0, tw_a, 11.5, false, sc.t.fg3, false);
                }
            }
            OvSub::Snapshots => {
                sc.text(false, format!("{} ({})", i18n::tr(l, "空间变化记录", "Space History"), self.active_drive), px, c2[1] + 16.0, 260.0, 14.5, true, sc.t.fg1, false);
                sc.text(false, fit_single_line(i18n::tr(l, "存下至少 2 次记录，就能看出哪些文件夹变大了", "Save ≥2 checkpoints to diff"), (pw - 376.0).max(120.0), 11.2, false), px, c2[1] + 39.0, (pw - 376.0).max(120.0), 11.2, false, sc.t.fg2, false);
                let ex = c2[0] + c2[2] - 22.0;
                sc.btn(false, [ex - 76.0, c2[1] + 18.0, 76.0, 30.0], i18n::tr(l, "清空旧帧", "Clear Old"), 0, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "确认清空历史快照", "Clear Old Snapshots").into(),
                    line1: i18n::tr(l, "仅保留最新 1 帧基准快照，其余历史帧将被删除。", "Keep only the latest snapshot and delete older frames.").into(),
                    line2: String::new(),
                    label: i18n::tr(l, "确认清空", "Clear").into(),
                    danger: true,
                    action: Box::new(HitAction::ClearOldSnapshots),
                });
                sc.btn(false, [ex - 160.0, c2[1] + 18.0, 76.0, 30.0], i18n::tr(l, "一键精简", "Compact"), 0, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "确认智能精简快照", "Compact Snapshots").into(),
                    line1: i18n::tr(l, "将合并变化过小的冗余帧，保留关键对比节点。", "Merge redundant frames while keeping key checkpoints.").into(),
                    line2: String::new(),
                    label: i18n::tr(l, "开始精简", "Compact").into(),
                    danger: false,
                    action: Box::new(HitAction::CompactSnapshots),
                });
                sc.btn(false, [ex - 236.0, c2[1] + 18.0, 68.0, 30.0], i18n::tr(l, "记一次", "Save"), 0, false, HitAction::CaptureSnapshot);
                sc.btn(false, [ex - 362.0, c2[1] + 18.0, 118.0, 30.0], i18n::tr(l, "查是谁占空间", "Find Bloat"), 1, false, HitAction::RunSpaceThief);

                let n_snaps = self.snapshots.len();
                let base_idx = self.snap_base_idx.filter(|&b| b + 1 < n_snaps).unwrap_or_else(|| n_snaps.saturating_sub(2));
                let deltas = if n_snaps >= 2 {
                    extras::detect_space_thieves_between(&self.snapshots, base_idx, n_snaps - 1)
                } else {
                    Vec::new()
                };

                let mut yc = list_top - snap_scroll;
                let mut total_h = 0.0_f32;
                // GPU Trend Bar Chart for Snapshots
                if n_snaps >= 2 {
                    let chart_h = 84.0;
                    total_h += chart_h + 10.0;
                    if yc + chart_h >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        let ch_r = [px, yc + 6.0, pw, chart_h - 8.0];
                        sc.list_i.push(GlassInstance { rect: ch_r, radii: [12.0; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0; 4], meta: [0.0; 4] });
                        sc.text(true, i18n::tr(l, "已用空间趋势图（最近快照）", "Used Space Trend (Recent Snapshots)"), ch_r[0] + 14.0, ch_r[1] + 8.0, 280.0, 11.2, true, sc.t.fg2, false);
                        let slice_start = n_snaps.saturating_sub(14);
                        let pts = &self.snapshots[slice_start..];
                        let max_u = pts.iter().map(|f| f.used_bytes).max().unwrap_or(1).max(1);
                        let min_u = pts.iter().map(|f| f.used_bytes).min().unwrap_or(0);
                        let span = (max_u.saturating_sub(min_u)).max(1) as f32;
                        let n_pts = pts.len().max(1);
                        let gap_b = 6.0;
                        let bar_w = ((ch_r[2] - 28.0 - gap_b * (n_pts as f32 - 1.0)) / n_pts as f32).clamp(8.0, 38.0);
                        for (pi, f) in pts.iter().enumerate() {
                            let norm = ((f.used_bytes.saturating_sub(min_u)) as f32 / span).clamp(0.18, 1.0);
                            let bh = (ch_r[3] - 34.0) * norm;
                            let bx_i = ch_r[0] + 14.0 + pi as f32 * (bar_w + gap_b);
                            let by_i = ch_r[1] + ch_r[3] - 10.0 - bh;
                            let is_last = pi + 1 == n_pts;
                            sc.list_i.push(GlassInstance {
                                rect: [bx_i, by_i, bar_w, bh],
                                radii: [4.0, 4.0, 1.5, 1.5],
                                fill: if is_last { sc.t.blue_f } else { rgba(0, 122, 255, if self.dark_mode { 0.42 } else { 0.34 }) },
                                border: [0.0; 4],
                                glass: [0.0; 4],
                                meta: [0.0; 4],
                            });
                        }
                    }
                    yc += chart_h + 10.0;
                }
                if n_snaps >= 2 {
                    total_h += 58.0;
                    if yc + 54.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        sc.text(true, i18n::tr(l, "点击历史帧设为对比基准（对比最新帧净增量）：", "Select a baseline snapshot to diff against latest:"), px, yc + 8.0, pw, 11.5, true, sc.t.fg2, false);
                        let mut fx = px;
                        for (si, f) in self.snapshots.iter().enumerate() {
                            if si + 1 >= n_snaps { continue; }
                            let lbl = format!("#{} {}", si + 1, engine::format_ts_relative_lang(f.ts_secs, i18n::is_en(l)));
                            let fw = est_text_w(&lbl, 10.8) + 16.0;
                            if fx + fw < px + pw {
                                sc.btn(true, [fx, yc + 27.0, fw, 24.0], &lbl, 0, si == base_idx, HitAction::SelectSnapBaseline(si));
                                fx += fw + 6.0;
                            }
                        }
                    }
                    yc += 58.0;
                }
                if !deltas.is_empty() {
                    total_h += 30.0 + deltas.len() as f32 * 44.0 + 10.0;
                    if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        sc.text(true, format!("{} #{} → #{}", i18n::tr(l, "对比帧变化", "Folder Diff"), base_idx + 1, n_snaps), px, yc + 8.0, pw, 12.0, true, sc.t.blue_u, false);
                    }
                    yc += 30.0;
                    for (di, (dname, prev_b, curr_b, dlt)) in deltas.iter().enumerate() {
                        if yc + 44.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                            if di > 0 { sc.divider(true, px, yc, pw); }
                            let target_dir = if dname.len() >= 2 && dname.as_bytes()[1] == b':' {
                                dname.clone()
                            } else {
                                format!("{}\\{}", self.active_drive, dname)
                            };
                            let (diag_raw, hint_k) = extras::classify_bloat_culprit(&target_dir);
                            let diag = if *dlt < 0 {
                                i18n::tr(l, "变小了，已释放空间", "Shrank — space freed").to_string()
                            } else if *dlt == 0 {
                                i18n::tr(l, "大小基本没变", "No meaningful change").to_string()
                            } else if diag_raw.contains("显著增长") {
                                i18n::tr(l, "变大了，点开看看是什么", "Grew — click to check").to_string()
                            } else {
                                i18n::tr_rule_text_en(l, diag_raw)
                            };
                            let bx_end = c2[0] + c2[2] - 28.0;
                            let name_w = (pw - 430.0).clamp(150.0, 336.0);
                            sc.text(true, fit_single_line(&format!("{dname} · {diag}"), name_w, 12.0, false), px, yc + 13.0, name_w, 12.0, false, sc.t.fg1, false);
                            sc.row_ctx([px, yc, pw, 44.0], target_dir.clone(), dname.clone(), Some(format!("{dname} ({} → {})", engine::fmt_bytes(*prev_b), engine::fmt_bytes(*curr_b))), true);
                            let mid_x = px + name_w + 10.0;
                            let mid_w = (bx_end - 232.0 - mid_x).max(0.0);
                            if mid_w >= 88.0 {
                                sc.text(true, fit_single_line(&format!("{} → {}", engine::fmt_bytes(*prev_b), engine::fmt_bytes(*curr_b)), mid_w, 11.2, false), mid_x, yc + 14.0, mid_w, 11.2, false, sc.t.fg2, false);
                            }
                            sc.pill(true, bx_end - 224.0, yc + 10.0, 92.0, 22.0, &delta_fmt(*dlt), if *dlt > 0 { sc.t.amber_u } else if *dlt < 0 { sc.t.green_u } else { sc.t.fg3 }, if *dlt > 0 { rgba(255, 159, 10, 0.16) } else if *dlt < 0 { rgba(52, 199, 89, 0.16) } else { sc.t.track }, [0.0; 4]);
                            let act_lbl = if hint_k == "cleanup" { i18n::tr(l, "去清理 ›", "Clean ›") } else { i18n::tr(l, "打开看看 ›", "Open ›") };
                            let act = if hint_k == "cleanup" { HitAction::Nav(1) } else { HitAction::Drill(target_dir.clone()) };
                            sc.btn(true, [bx_end - 124.0, yc + 8.0, 68.0, 26.0], act_lbl, 0, false, act);
                            sc.btn(true, [bx_end - 50.0, yc + 8.0, 50.0, 26.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(target_dir));
                        }
                        yc += 44.0;
                    }
                    yc += 10.0;
                }
                if !self.space_suspects.is_empty() {
                    total_h += 30.0 + self.space_suspects.len() as f32 * 52.0 + 10.0;
                    if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        sc.text(true, i18n::tr(l, "本机常见空间暴涨大户实时巡检（即便无历史对比帧也可立即处置）", "Live space-bloat suspects (actionable even without history)"), px, yc + 8.0, pw, 12.0, true, sc.t.amber_u, false);
                    }
                    yc += 30.0;
                    for (si, sp) in self.space_suspects.iter().enumerate() {
                        if yc + 52.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                            if si > 0 { sc.divider(true, px, yc, pw); }
                            let (sev_fg, sev_bg) = match sp.severity {
                                "high" => (sc.t.red_u, rgba(255, 59, 48, 0.16)),
                                "medium" => (sc.t.amber_u, rgba(255, 159, 10, 0.18)),
                                _ => (sc.t.blue_u, rgba(0, 122, 255, 0.14)),
                            };
                            sc.pill(true, px, yc + 9.0, 44.0, 19.0, i18n::tr_bloat_severity(l, sp.severity), sev_fg, sev_bg, [0.0; 4]);
                            sc.text(true, i18n::tr_rule_text_en(l, sp.label), px + 52.0, yc + 8.0, pw - 322.0, 12.6, false, sc.t.fg1, false);
                            sc.text(true, format!("{} · {}", i18n::tr_rule_text_en(l, sp.diagnosis), ellipsize_head(&sp.path, 42)), px, yc + 29.0, pw - 270.0, 11.5, false, sc.t.fg3, false);
                            sc.row_ctx([px, yc, pw, 52.0], sp.path.clone(), sp.label.to_string(), Some(format!("{} · {}", sp.label, sp.diagnosis)), true);
                            let bx_end = c2[0] + c2[2] - 28.0;
                            let (btn_lbl, btn_act) = if sp.action_kind == "cleanup" {
                                (i18n::tr(l, "去清理", "Clean"), HitAction::Nav(1))
                            } else if sp.action_kind == "migrate" {
                                (i18n::tr(l, "去搬家", "Migrate"), HitAction::SelectAppForMig { name: sp.label.into(), path: sp.path.clone() })
                            } else {
                                (i18n::tr(l, "打开看看", "Inspect"), HitAction::Drill(sp.path.clone()))
                            };
                            sc.btn(true, [bx_end - 66.0, yc + 11.0, 66.0, 28.0], btn_lbl, if sp.action_kind == "inspect" { 0 } else { 1 }, false, btn_act);
                            sc.btn(true, [bx_end - 122.0, yc + 11.0, 50.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(sp.path.clone()));
                            sc.text(true, engine::fmt_bytes(sp.size_bytes), bx_end - 220.0, yc + 16.0, 88.0, 12.8, true, sc.t.amber_u, true);
                        }
                        yc += 52.0;
                    }
                    yc += 10.0;
                }
                if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                    sc.text(true, format!("{} ({})", i18n::tr(l, "历史变化记录", "Saved Checkpoints"), self.snapshots.len()), px, yc + 6.0, pw, 12.0, true, sc.t.fg2, false);
                }
                yc += 28.0;
                total_h += 28.0;
                if self.snapshots.is_empty() {
                    total_h += 48.0;
                    if yc + 44.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        sc.text(true, i18n::tr(l, "暂无记录，点右上「记一次」或「查是谁占空间」保存对比基准。", "No checkpoints yet. Click Save or Find Bloat to create one."), px, yc + 10.0, pw, 13.0, false, sc.t.fg2, false);
                    }
                } else {
                    for (i, f) in self.snapshots.iter().rev().enumerate() {
                        let orig_i = self.snapshots.len() - 1 - i;
                        total_h += 46.0;
                        if yc + 46.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                            if i > 0 { sc.divider(true, px, yc, pw); }
                            sc.text(true, format!("#{} · {}", orig_i + 1, engine::format_ts_relative_lang(f.ts_secs, i18n::is_en(l))), px, yc + 13.0, 150.0, 12.8, true, sc.t.fg1, false);
                            sc.text(true, format!("{} {} / {} · {} {}", i18n::tr(l, "已用", "Used"), engine::fmt_bytes(f.used_bytes), engine::fmt_bytes(f.total_bytes), i18n::tr(l, "可用", "Free"), engine::fmt_bytes(f.free_bytes)), px + 158.0, yc + 13.0, pw - 260.0, 12.2, false, sc.t.fg2, false);
                            if orig_i + 1 < self.snapshots.len() {
                                sc.btn(true, [c2[0] + c2[2] - 114.0, yc + 9.0, 86.0, 26.0], if orig_i == base_idx { i18n::tr(l, "✓ 对比基准", "✓ Base") } else { i18n::tr(l, "设为基准", "Set Base") }, 0, orig_i == base_idx, HitAction::SelectSnapBaseline(orig_i));
                            } else {
                                sc.pill(true, c2[0] + c2[2] - 96.0, yc + 11.0, 68.0, 22.0, i18n::tr(l, "最新", "Latest"), sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                            }
                        }
                        yc += 46.0;
                    }
                }
                self.scroll_max = (total_h + 44.0 - sc.list_clip[3]).max(0.0);
            }
            OvSub::Health => {
                sc.text(false, i18n::tr(l, "各硬盘剩余空间与健康状态", "Disk Space & Health"), px, c2[1] + 16.0, 380.0, 14.5, true, sc.t.fg1, false);
                sc.text(false, i18n::tr(l, "默认安全模式即可完整使用；遇到系统文件夹需要更高权限时可点右侧提权", "Works in standard mode; elevate only when scanning restricted system dirs"), px, c2[1] + 39.0, pw - 220.0, 11.5, false, sc.t.fg2, false);
                if !self.is_elevated {
                    sc.btn(false, [c2[0] + c2[2] - 186.0, c2[1] + 18.0, 164.0, 30.0], i18n::tr(l, "开启高速管理员模式", "Enable Fast Admin"), 1, false, HitAction::RelaunchAdminMft);
                } else {
                    sc.pill(false, c2[0] + c2[2] - 154.0, c2[1] + 21.0, 132.0, 24.0, i18n::tr(l, "已开启高速模式", "Fast Mode On"), sc.t.green_u, rgba(52, 199, 89, 0.16), [0.0; 4]);
                }

                let yc = list_top + 12.0 - snap_scroll;
                let cols = 2usize;
                let gap = 14.0;
                let cw = (pw - gap) / cols as f32;
                let ch = 96.0;
                let low_t = self.app_cfg.low_space_gb * 1024 * 1024 * 1024;
                for (i, d) in self.drives.iter().enumerate() {
                    let col = i % cols;
                    let row = i / cols;
                    let dx = px + col as f32 * (cw + gap);
                    let dy = sc.snap(yc + row as f32 * (ch + gap));
                    if dy + ch >= list_top - 4.0 && dy <= list_bot + 4.0 {
                        let low = d.free_bytes <= low_t;
                        sc.list_i.push(GlassInstance { rect: [dx, dy, cw, ch], radii: [14.0; 4], fill: sc.t.btn_fill, border: if low { rgba(255, 59, 48, 0.35) } else { sc.t.subtle_border }, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                        sc.text(true, if i18n::is_en(l) { d.drive.clone() } else { format!("{} 盘", d.drive.trim_end_matches(':')) }, dx + 16.0, dy + 11.0, 80.0, 14.5, true, sc.t.fg1, false);
                        if let Some(hm) = self.drive_health.iter().find(|h| h.drive.eq_ignore_ascii_case(&d.drive)) {
                            let kind = match hm.is_ssd { Some(true) => "SSD", Some(false) => "HDD", None => "Disk" };
                            let hw_tag = format!("{} · {kind}", hm.bus_type);
                            sc.pill(true, dx + 76.0, dy + 12.0, (est_text_w(&hw_tag, 10.2) + 14.0).clamp(58.0, 104.0), 19.0, &hw_tag, sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                            sc.text(true, fit_single_line(&hm.model, (cw - 32.0).max(120.0), 10.6, false), dx + 16.0, dy + 54.0, (cw - 32.0).max(120.0), 10.6, false, sc.t.fg3, false);
                        }
                        sc.pill(true, dx + cw - 92.0, dy + 12.0, 76.0, 21.0, if low { i18n::tr(l, "空间偏低", "Low Space") } else { i18n::tr(l, "健康正常", "Healthy") }, if low { sc.t.red_u } else { sc.t.green_u }, if low { rgba(255, 59, 48, 0.16) } else { rgba(52, 199, 89, 0.16) }, [0.0; 4]);
                        sc.text(true, format!("{} {} / {} ({:.1}%) · {} {}", i18n::tr(l, "已用", "Used"), engine::fmt_bytes(d.used_bytes), engine::fmt_bytes(d.total_bytes), d.used_pct, i18n::tr(l, "可用", "Free"), engine::fmt_bytes(d.free_bytes)), dx + 16.0, dy + 35.0, cw - 32.0, 11.4, false, sc.t.fg2, false);
                        sc.list_i.push(GlassInstance { rect: [dx + 16.0, dy + 76.0, cw - 32.0, 6.0], radii: [3.0; 4], fill: sc.t.track, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                        let bw = ((cw - 32.0) * (d.used_pct as f32 / 100.0)).clamp(6.0, cw - 32.0);
                        sc.list_i.push(GlassInstance { rect: [dx + 16.0, dy + 76.0, bw, 6.0], radii: [3.0; 4], fill: if low { sc.t.red_f } else { sc.t.blue_f }, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    }
                }
                let grid_rows = self.drives.len().div_ceil(cols);
                let info_y = sc.snap(yc + grid_rows as f32 * (ch + gap) + 8.0);
                let any_nuke = self.rb_policy.iter().any(|p| p.nuke_on_delete);
                let rb_note = if any_nuke { i18n::tr(l, "⚠ 检测到部分盘开启了“删除不进回收站”，清理大文件夹前请先核对！", "⚠ Some drives bypass the Recycle Bin — review large cleanups carefully!").into() }
                    else { format!("✅ {} {} MB)", i18n::tr(l, "回收站正常启用（删除后可找回，上限约", "Recycle Bin active (restorable, limit ~"), self.rb_policy.first().map(|p| p.max_capacity_mb).unwrap_or(0)) };
                if info_y + 124.0 >= list_top - 4.0 && info_y <= list_bot + 4.0 {
                    sc.list_i.push(GlassInstance { rect: [px, info_y, pw, 114.0], radii: [14.0; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                    sc.text(true, format!("{} ({}): {}", i18n::tr(l, "当前盘运行状态", "Drive Mode"), self.active_drive, if self.is_elevated { i18n::tr(l, "高速管理员模式已开启", "Elevated Fast Mode") } else { i18n::tr(l, "普通安全模式（日常清理完全够用）", "Standard Safe Mode (enough for daily cleanup)") }), px + 16.0, info_y + 14.0, pw - 32.0, 13.0, true, sc.t.fg1, false);
                    sc.text(true, rb_note, px + 16.0, info_y + 39.0, pw - 32.0, 11.8, false, if any_nuke { sc.t.amber_u } else { sc.t.green_u }, false);
                    sc.text(true, i18n::tr(l, "• 普通模式即可安全清理和搬家；如果某些系统文件夹打不开，可点右上开启高速管理员模式。", "• Standard mode covers daily cleanup & moves; elevate only for locked system dirs."), px + 16.0, info_y + 62.0, pw - 32.0, 11.8, false, sc.t.fg2, false);
                    sc.text(true, i18n::tr(l, "• 已自动保护云盘未下载文件，也不会把同一份文件的快捷链接误删。", "• Cloud placeholders and hard-linked files are automatically protected."), px + 16.0, info_y + 84.0, pw - 32.0, 11.8, false, sc.t.fg2, false);
                }
                // Card: Top File Extensions (instant in-memory Arena breakdown, click any pill to search!)
                let ext_y = sc.snap(info_y + 124.0);
                let ext_cols = if pw < 760.0 { 3usize } else { 4usize };
                let ext_rows = if self.top_exts.is_empty() { 0usize } else { self.top_exts.len().div_ceil(ext_cols) };
                let ext_h = if self.top_exts.is_empty() { 54.0 } else { 46.0 + ext_rows as f32 * 36.0 };
                if ext_y + ext_h >= list_top - 4.0 && ext_y <= list_bot + 4.0 {
                    sc.list_i.push(GlassInstance { rect: [px, ext_y, pw, ext_h], radii: [14.0; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                    if self.top_exts.is_empty() {
                        sc.text(true, format!("{} ({})", i18n::tr(l, "按后缀看占用：尚未建立索引，建好后点一下就能秒搜", "Top File Types: build index once to browse & click to search"), self.active_drive), px + 16.0, ext_y + 18.0, (pw - 180.0).max(160.0), 12.2, false, sc.t.fg2, false);
                        sc.btn(true, [px + pw - 144.0, ext_y + 13.0, 128.0, 28.0], i18n::tr(l, "去搜文件建索引 ›", "Open Search ›"), 0, false, HitAction::Nav(2));
                    } else {
                        sc.text(true, format!("{} ({})", i18n::tr(l, "按文件后缀看占用（点任意标签立即搜索）", "Top File Types (click any pill to search instantly)"), self.active_drive), px + 16.0, ext_y + 12.0, pw - 32.0, 12.8, true, sc.t.fg1, false);
                        let pgap = 10.0_f32;
                        let cell_w = (pw - 32.0 - pgap * (ext_cols as f32 - 1.0)) / ext_cols as f32;
                        for (ei, (ext, bytes, cnt)) in self.top_exts.iter().enumerate() {
                            let col = ei % ext_cols;
                            let row = ei / ext_cols;
                            let ex_x = px + 16.0 + col as f32 * (cell_w + pgap);
                            let ex_y = ext_y + 38.0 + row as f32 * 36.0;
                            let lbl = format!("{ext} · {} ({cnt})", engine::fmt_bytes(*bytes));
                            sc.btn(true, [ex_x, ex_y, cell_w, 28.0], &fit_single_line(&lbl, cell_w - 10.0, 11.2, false), 0, false, HitAction::JumpSearchExt(ext.clone()));
                        }
                    }
                }
                // Card: Startup Apps (read-only HKCU/HKLM Run inspection + official Settings shortcut)
                let su_y = sc.snap(ext_y + ext_h + 10.0);
                let su_shown = self.startup_apps.len().min(12);
                let su_extra_h = if self.startup_apps.len() > 12 { 26.0 } else { 0.0 };
                let su_h = 48.0 + if su_shown == 0 { 26.0 } else { su_shown as f32 * 32.0 } + su_extra_h;
                if su_y + su_h >= list_top - 4.0 && su_y <= list_bot + 4.0 {
                    sc.list_i.push(GlassInstance { rect: [px, su_y, pw, su_h], radii: [14.0; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                    sc.text(true, format!("{} ({})", i18n::tr(l, "开机自启项（只读检查，想关请点右侧去系统设置）", "Startup Apps (read-only · toggle safely in Windows Settings)"), self.startup_apps.len()), px + 16.0, su_y + 13.0, (pw - 200.0).max(160.0), 12.8, true, sc.t.fg1, false);
                    sc.btn(true, [px + pw - 166.0, su_y + 9.0, 150.0, 27.0], i18n::tr(l, "打开开机启动设置", "Startup Settings"), 0, false, HitAction::OpenMsSettings("ms-settings:startupapps"));
                    if su_shown == 0 {
                        sc.text(true, i18n::tr(l, "暂未发现常规开机启动项（或正在读取中）", "No classic Run startup entries found (or loading…)"), px + 16.0, su_y + 42.0, pw - 32.0, 11.4, false, sc.t.fg3, false);
                    } else {
                        for (si, ent) in self.startup_apps.iter().take(12).enumerate() {
                            let sy = su_y + 44.0 + si as f32 * 32.0;
                            sc.divider(true, px + 14.0, sy - 2.0, pw - 28.0);
                            let sc_lbl = if i18n::is_en(l) {
                                if ent.scope == "当前用户" { "User" } else { "System" }
                            } else { ent.scope };
                            let sc_bg = if ent.scope == "当前用户" { rgba(0, 122, 255, 0.14) } else { rgba(255, 159, 10, 0.14) };
                            let sc_fg = if ent.scope == "当前用户" { sc.t.blue_u } else { sc.t.amber_u };
                            sc.pill(true, px + 16.0, sy + 5.0, 62.0, 20.0, sc_lbl, sc_fg, sc_bg, [0.0; 4]);
                            sc.text(true, fit_single_line(&ent.name, 190.0, 12.0, false), px + 88.0, sy + 6.0, 190.0, 12.0, true, sc.t.fg1, false);
                            let cmd_w = (pw - 306.0).max(120.0);
                            sc.text(true, fit_single_line(&ent.command, cmd_w, 10.8, false), px + 288.0, sy + 7.5, cmd_w, 10.8, false, sc.t.fg3, false);
                            sc.row_ctx([px, sy, pw, 32.0], ent.command.clone(), ent.name.clone(), Some(format!("{} · {}", ent.name, ent.command)), false);
                        }
                        if self.startup_apps.len() > 12 {
                            sc.text(true, format!("+{} {}", self.startup_apps.len() - 12, i18n::tr(l, "项未展开，请点右上「打开开机启动设置」查看全部", "more — click Startup Settings to manage all")), px + 16.0, su_y + 46.0 + su_shown as f32 * 32.0, pw - 32.0, 10.8, false, sc.t.fg3, false);
                        }
                    }
                }
                let hidden_y = sc.snap(su_y + su_h + 10.0);
                let hidden_h = if self.hidden_space.is_empty() { 0.0 } else { 44.0 + self.hidden_space.len() as f32 * 44.0 };
                if !self.hidden_space.is_empty() && hidden_y + hidden_h >= list_top - 4.0 && hidden_y <= list_bot + 4.0 {
                    sc.list_i.push(GlassInstance { rect: [px, hidden_y, pw, hidden_h], radii: [14.0; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                    sc.text(true, i18n::tr(l, "隐藏系统空间大户（只读顾问 · 严禁手删，可点右侧复制官方命令）", "Hidden System Space Advisor (read-only · copy official command)"), px + 16.0, hidden_y + 12.0, pw - 32.0, 12.8, true, sc.t.amber_u, false);
                    for (hi, row) in self.hidden_space.iter().enumerate() {
                        let ry = hidden_y + 40.0 + hi as f32 * 44.0;
                        sc.divider(true, px + 14.0, ry - 2.0, pw - 28.0);
                        let lbl = if i18n::is_en(l) { row.label_en } else { row.label_zh };
                        let note = if i18n::is_en(l) { row.note_en } else { row.note_zh };
                        sc.text(true, fit_single_line(lbl, (pw - 240.0).max(150.0), 12.0, false), px + 16.0, ry + 5.0, (pw - 240.0).max(150.0), 12.0, true, sc.t.fg1, false);
                        sc.text(true, fit_single_line(note, (pw - 240.0).max(150.0), 10.6, false), px + 16.0, ry + 23.0, (pw - 240.0).max(150.0), 10.6, false, sc.t.fg3, false);
                        sc.text(true, engine::fmt_bytes(row.bytes), px + pw - 194.0, ry + 13.0, 82.0, 12.0, true, sc.t.fg1, true);
                        sc.row_ctx([px, ry, pw - 110.0, 44.0], row.path.clone(), lbl.to_string(), Some(row.cmd.to_string()), false);
                        sc.btn(true, [px + pw - 102.0, ry + 9.0, 86.0, 26.0], i18n::tr(l, "复制命令", "Copy Cmd"), 0, false, HitAction::CopyText(row.cmd.into()));
                    }
                }
                let tools_y = sc.snap(hidden_y + hidden_h + if hidden_h > 0.0 { 10.0 } else { 0.0 });
                let tools_h = 44.0 + self.tools_catalog.len() as f32 * 30.0;
                if tools_y + tools_h >= list_top - 4.0 && tools_y <= list_bot + 4.0 {
                    sc.list_i.push(GlassInstance { rect: [px, tools_y, pw, tools_h], radii: [14.0; 4], fill: sc.t.btn_fill, border: sc.t.subtle_border, glass: [0.0, 1.0, 0.0, 0.0], meta: [0.0; 4] });
                    sc.text(true, i18n::tr(l, "内置扫描功能（开箱即用，不用额外装软件）", "Built-in Engines (ready out of the box)"), px + 16.0, tools_y + 12.0, pw - 32.0, 13.0, true, sc.t.fg1, false);
                    for (ti, tl) in self.tools_catalog.iter().enumerate() {
                        let ty = tools_y + 40.0 + ti as f32 * 30.0;
                        sc.divider(true, px + 14.0, ty - 2.0, pw - 28.0);
                        let (pc, pbg) = if tl.available { (sc.t.green_u, rgba(52, 199, 89, 0.16)) } else if tl.builtin { (sc.t.blue_u, rgba(0, 122, 255, 0.14)) } else { (sc.t.fg3, sc.t.track) };
                        sc.pill(true, px + 16.0, ty + 4.0, 134.0, 20.0, tl.status_label, pc, pbg, [0.0; 4]);
                        sc.text(true, tl.name, px + 160.0, ty + 5.0, 230.0, 12.0, true, sc.t.fg1, false);
                        sc.text(true, ellipsize_end(&tl.detail, 58), px + 394.0, ty + 6.0, pw - 410.0, 11.2, false, sc.t.fg2, false);
                    }
                }
                self.scroll_max = (tools_y + tools_h + 16.0 - (list_top - snap_scroll) - sc.list_clip[3]).max(0.0);
            }
        }
    }

}

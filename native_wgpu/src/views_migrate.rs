//! Migration, Software Catalog, Links, Defaults, Hot/Cold & History view module.

use super::*;

impl App {
    pub(crate) fn view_migrate(&mut self, sc: &mut Scene, mx: f32, mw: f32, log_h: f32, time: f32, snap_scroll: f32) {
        let l = self.lang.as_str();
        sc.text(false, i18n::tr(l, "大文件夹搬家", "Move Big Folders"), mx, 26.0, 420.0, 25.0, true, sc.t.fg1, false);
        let rec_hint = if self.drives.len() < 2 {
            i18n::tr(l, "⚠ 这台电脑只有一个盘符：请先插上移动硬盘或分出 D 盘，再把大文件夹搬过去", "⚠ Only one drive detected: connect or create a data drive before moving").into()
        } else {
            self.rec_drives.first().map(|r| {
                let sep = if r.is_separate_physical { i18n::tr(l, "独立硬盘", "Physical Disk") } else { i18n::tr(l, "同盘分区", "Data Partition") };
                format!("{} {} ({sep} · {} {})", i18n::tr(l, "把占 C 盘的大文件夹挪到别的盘，软件照常打开 · 推荐：", "Move big C: folders elsewhere, apps keep working · Best: "), r.drive, i18n::tr(l, "剩", "Free"), engine::fmt_bytes(r.free_bytes))
            }).unwrap_or_else(|| i18n::tr(l, "把占 C 盘的大文件夹挪到 D/E 盘，搬前自动检查，搬后软件照常使用", "Move big C: folders to D:/E: safely; apps keep working").into())
        };
        sc.text(false, rec_hint, mx, 60.0, 680.0, 12.2, false, if self.drives.len() < 2 { sc.t.amber_u } else { sc.t.fg2 }, false);

        let targets: Vec<String> = self.drives.iter().filter(|d| d.drive != "C:").map(|d| d.drive.clone()).collect();
        let t_lbls: Vec<(String, String)> = targets.iter().map(|t| (format!("{} {t}", i18n::tr(l, "到", "→")), t.clone())).collect();
        let links_tab = if self.junction_broken_count > 0 {
            format!("{} ({})", i18n::tr(l, "路径⚠", "Links⚠"), self.junction_broken_count)
        } else {
            i18n::tr(l, "搬家检查", "Links").into()
        };
        let hist_tab = if !self.mig_backups.is_empty() {
            format!("{} ({})", i18n::tr(l, "记录/备份", "Hist"), self.mig_backups.len())
        } else {
            i18n::tr(l, "搬家记录与备份", "History & Backups").into()
        };
        let sub_w = sc.seg_bar(mx, 96.0, 32.0, &[
            (i18n::tr(l, "选文件夹搬", "Folders"), 98.0, self.mig_sub == MigSub::Folders, HitAction::MigSub(MigSub::Folders)),
            (i18n::tr(l, "按软件搬", "Software"), 84.0, self.mig_sub == MigSub::Software, HitAction::MigSub(MigSub::Software)),
            (links_tab.as_str(), 82.0, self.mig_sub == MigSub::Links, HitAction::MigSub(MigSub::Links)),
            (i18n::tr(l, "默认存数据盘", "Defaults"), 96.0, self.mig_sub == MigSub::EnvVars, HitAction::MigSub(MigSub::EnvVars)),
            (i18n::tr(l, "游戏/AI", "Hot/Cold"), 68.0, self.mig_sub == MigSub::HotCold, HitAction::MigSub(MigSub::HotCold)),
            (hist_tab.as_str(), 116.0, self.mig_sub == MigSub::History, HitAction::MigSub(MigSub::History)),
        ]);
        let segs: Vec<(&str, f32, bool, HitAction)> = t_lbls.iter().take(4).map(|(l, id)| (l.as_str(), 52.0, *id == self.mig_target, HitAction::SetMigTarget(id.clone()))).collect();
        if !segs.is_empty() && mx + sub_w + 8.0 + (segs.len() as f32 * 52.0) <= mx + mw {
            sc.seg_bar(mx + sub_w + 8.0, 96.0, 32.0, &segs);
        }

        let c2 = [mx, 140.0, mw, (log_h - 200.0).max(200.0)];
        sc.glass_card(c2, 18.0);
        let px = c2[0] + 20.0;
        let pw = c2[2] - 40.0;
        let has_other_drive = self.mig_target != "C:" && !targets.is_empty();

        if self.mig_sub == MigSub::Folders {
            let bx_r = c2[0] + c2[2] - 20.0;
            let guide_h = if self.mig_guide_open { 72.0 } else { 0.0 };
            let gbtn_lbl = if self.mig_guide_open { i18n::tr(l, "收起说明 ▴", "Hide Guide ▴") } else { i18n::tr(l, "怎么用？▾", "How it works ▾") };
            let gbtn_w = est_text_w(gbtn_lbl, 10.8) + 18.0;
            sc.text(false, i18n::tr(l, "自定义源目录 / 目标路径", "Custom Source / Target Path"), px, c2[1] + 13.0, 200.0, 12.0, true, sc.t.fg1, false);
            sc.btn(false, [bx_r - gbtn_w, c2[1] + 9.0, gbtn_w, 22.0], gbtn_lbl, 0, self.mig_guide_open, HitAction::ToggleMigGuide);
            let fail_reason = self.mig_safety.iter().find(|c| !c.ok).map(|c| format!("⚠ {}：{}", c.label, c.detail));
            if let Some(fr) = fail_reason {
                sc.text(false, fit_single_line(&fr, (pw - 200.0 - gbtn_w).max(120.0), 11.2, false), px + 170.0, c2[1] + 13.0, (pw - 200.0 - gbtn_w).max(120.0), 11.2, false, sc.t.red_u, false);
            }
            if self.mig_guide_open {
                let gr = [px, c2[1] + 35.0, pw, 62.0];
                sc.base_i.push(GlassInstance {
                    rect: gr,
                    radii: [12.0; 4],
                    fill: if sc.t.dark { rgba(10, 132, 255, 0.14) } else { rgba(0, 122, 255, 0.08) },
                    border: rgba(0, 122, 255, if sc.t.dark { 0.34 } else { 0.22 }),
                    glass: [0.0; 4],
                    meta: [0.0; 4],
                });
                let g1 = if pw < 780.0 && i18n::is_en(l) {
                    "Moves big folders to D:/E: and leaves an invisible doorway in C: so apps keep working."
                } else {
                    i18n::tr(
                        l,
                        "💡 一句话看懂：把 C 盘大文件夹「真身」搬去 D/E 盘，并在原位留一扇隐形入口——桌面图标、微信、游戏和软件照常打开，C 盘立刻腾空。",
                        "How it works: Moves the real folder to D:/E: and leaves an invisible doorway in C: — apps & shortcuts keep working normally while C: gets freed.",
                    )
                };
                let g2 = if pw < 780.0 && i18n::is_en(l) {
                    "1. Pick target drive  ·  2. Close app & click Move  ·  3. Backup kept — Restore anytime"
                } else {
                    i18n::tr(
                        l,
                        "三步用法：① 上方先选目标盘（如 → D:）   ② 先关掉对应软件，点下方「开始搬家」   ③ 搬完自动留备份，后悔随时点「搬回原位」（不删任何文件）",
                        "3 steps: 1. Pick a target drive (e.g. → D:)  ·  2. Close the app & click Move  ·  3. Backup kept automatically — click Restore anytime",
                    )
                };
                sc.text(false, fit_single_line(g1, pw - 26.0, 11.4, false), gr[0] + 13.0, gr[1] + 10.0, pw - 26.0, 11.4, true, sc.t.blue_u, false);
                sc.text(false, fit_single_line(g2, pw - 26.0, 11.0, false), gr[0] + 13.0, gr[1] + 34.0, pw - 26.0, 11.0, false, sc.t.fg2, false);
            }
            let form_y = c2[1] + 34.0 + guide_h;
            let compact_mig = pw < 780.0;
            let (pill_y, list_top) = if compact_mig {
                let hw = ((pw - 86.0) * 0.5).max(120.0);
                sc.text_input(false, [px, form_y, hw, 30.0], FocusField::MigSrc, &self.mig_custom_src, i18n::tr(l, "源路径", "Source path"), false, self.input.caret_bytes);
                sc.btn(false, [px + hw + 6.0, form_y, 56.0, 30.0], i18n::tr(l, "浏览", "Browse"), 0, false, HitAction::BrowseInto(FocusField::MigSrc));
                sc.text(false, "→", px + hw + 68.0, form_y + 5.0, 16.0, 13.0, true, sc.t.fg3, false);
                sc.text_input(false, [px + hw + 86.0, form_y, hw, 30.0], FocusField::MigDst, &self.mig_custom_dst, i18n::tr(l, "目标路径", "Target path"), false, self.input.caret_bytes);
                sc.text_input(false, [px, form_y + 36.0, (pw - 404.0).max(110.0), 28.0], FocusField::MigPinName, &self.mig_pin_name, i18n::tr(l, "置顶别名", "Pin alias"), false, self.input.caret_bytes);
                sc.btn(false, [bx_r - 86.0, form_y + 36.0, 86.0, 28.0], i18n::tr(l, "自定义搬家", "Migrate"), 1, false, HitAction::StartCustomMig);
                sc.btn(false, [bx_r - 152.0, form_y + 36.0, 60.0, 28.0], i18n::tr(l, "安检", "Check"), 0, false, HitAction::InspectCustomMig);
                sc.btn(false, [bx_r - 228.0, form_y + 36.0, 70.0, 28.0], i18n::tr(l, "置顶关注", "Pin Dir"), 0, false, HitAction::PinCustomMig);
                sc.btn(false, [bx_r - 306.0, form_y + 36.0, 72.0, 28.0], i18n::tr(l, "恢复默认", "Reset"), 0, false, HitAction::ResetMigDst);
                sc.btn(false, [bx_r - 392.0, form_y + 36.0, 80.0, 28.0], if self.mig_busy { "..." } else { i18n::tr(l, "重扫大户", "Rescan") }, 0, false, HitAction::ScanMig);
                (form_y + 71.0, form_y + 98.0)
            } else {
                let half_w = (pw - 360.0) * 0.47;
                sc.text_input(false, [px, form_y, half_w, 30.0], FocusField::MigSrc, &self.mig_custom_src, i18n::tr(l, "源路径", "Source path"), false, self.input.caret_bytes);
                sc.btn(false, [px + half_w + 6.0, form_y, 56.0, 30.0], i18n::tr(l, "浏览", "Browse"), 0, false, HitAction::BrowseInto(FocusField::MigSrc));
                sc.text(false, "→", px + half_w + 68.0, form_y + 5.0, 16.0, 13.0, true, sc.t.fg3, false);
                sc.text_input(false, [px + half_w + 86.0, form_y, half_w, 30.0], FocusField::MigDst, &self.mig_custom_dst, i18n::tr(l, "目标路径", "Target path"), false, self.input.caret_bytes);
                sc.btn(false, [bx_r - 86.0, form_y, 86.0, 30.0], i18n::tr(l, "自定义搬家", "Migrate"), 1, false, HitAction::StartCustomMig);
                sc.btn(false, [bx_r - 154.0, form_y, 62.0, 30.0], i18n::tr(l, "安检", "Check"), 0, false, HitAction::InspectCustomMig);
                sc.btn(false, [bx_r - 232.0, form_y, 72.0, 30.0], i18n::tr(l, "置顶关注", "Pin Dir"), 0, false, HitAction::PinCustomMig);
                sc.text_input(false, [bx_r - 288.0, form_y + 34.0, 118.0, 28.0], FocusField::MigPinName, &self.mig_pin_name, i18n::tr(l, "置顶别名", "Pin alias"), false, self.input.caret_bytes);
                sc.btn(false, [bx_r - 162.0, form_y + 34.0, 74.0, 28.0], i18n::tr(l, "恢复默认", "Reset"), 0, false, HitAction::ResetMigDst);
                sc.btn(false, [bx_r - 82.0, form_y + 34.0, 82.0, 28.0], if self.mig_busy { "..." } else { i18n::tr(l, "重扫大户", "Rescan") }, 0, false, HitAction::ScanMig);
                (form_y + 38.0, form_y + 70.0)
            };

            let mut sx = px;
            let pill_max_x = if compact_mig { bx_r } else { bx_r - 294.0 };
            for (ci, chk) in self.mig_safety.iter().enumerate() {
                let short_lbl = match ci {
                    0 => i18n::tr(l, "1.文件夹在", "1.Src"),
                    1 => i18n::tr(l, "2.不是系统", "2.Guard"),
                    2 => i18n::tr(l, "3.未套娃", "3.Nest"),
                    3 => i18n::tr(l, "4.新盘支持", "4.Format"),
                    _ => i18n::tr(l, "5.没在占用", "5.Locks"),
                };
                let lbl = format!("{} {short_lbl}", if chk.ok { "✓" } else { "✗" });
                let pw_i = est_text_w(&lbl, 10.6) + 18.0;
                if sx + pw_i < pill_max_x {
                    sc.pill(false, sx, pill_y, pw_i, 21.0, &lbl, if chk.ok { sc.t.green_u } else { sc.t.red_u }, if chk.ok { rgba(52, 199, 89, 0.14) } else { rgba(255, 59, 48, 0.15) }, [0.0; 4]);
                    sx += pw_i + 5.0;
                }
            }

            let list_bot = c2[1] + c2[3] - 12.0;
            sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
            sc.divider(false, px, list_top - 1.0, pw);
            if self.mig_busy { sc.shimmer(px, list_top - 2.0, pw, time); }

            let unmerged_pins: Vec<(usize, &CustomMigPreset)> = self
                .custom_mig_pins
                .iter()
                .enumerate()
                .filter(|(_, pin)| !self.mig_items.iter().any(|it| it.path.eq_ignore_ascii_case(&pin.path)))
                .collect();
            let safety_h = if self.mig_safety.is_empty() { 0.0 } else { 24.0 };
            let pins_h = if unmerged_pins.is_empty() { 0.0 } else { unmerged_pins.len() as f32 * 56.0 + 10.0 };
            let row_h = 74.0;
            self.scroll_max = (safety_h + pins_h + self.mig_items.len() as f32 * row_h - sc.list_clip[3]).max(0.0);

            let mut yc = list_top - snap_scroll;
            if !self.mig_safety.is_empty() {
                let details: String = self.mig_safety.iter().map(|s| format!("{} {}: {}", if s.ok { "✓" } else { "✗" }, s.label, s.detail)).collect::<Vec<_>>().join("  ·  ");
                let ry = sc.snap(yc);
                if ry + 24.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                    sc.text(true, ellipsize_end(&details, 118), px, ry + 5.0, pw, 10.4, false, sc.t.fg3, false);
                }
                yc += 24.0;
            }
            for (di, (pi, pin)) in unmerged_pins.iter().enumerate() {
                let ry = sc.snap(yc);
                if ry + 56.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                    if di > 0 { sc.divider(true, px, ry, pw); }
                    sc.pill(true, px, ry + 11.0, 56.0, 20.0, i18n::tr(l, "待测算", "Pinned"), sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                    sc.text(true, pin.name.clone(), px + 66.0, ry + 9.0, pw - 330.0, 13.0, true, sc.t.fg1, false);
                    sc.text(true, pin.path.clone(), px, ry + 33.0, pw - 260.0, 11.0, false, sc.t.fg3, false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.btn(true, [bx_end - 56.0, ry + 14.0, 56.0, 28.0], i18n::tr(l, "移除", "Del"), 3, false, HitAction::RemoveMigPin(*pi));
                    sc.btn(true, [bx_end - 134.0, ry + 14.0, 72.0, 28.0], i18n::tr(l, "填入搬家", "Use Dir"), 1, false, HitAction::SelectAppForMig { name: pin.name.clone(), path: pin.path.clone() });
                }
                yc += 56.0;
            }
            if !unmerged_pins.is_empty() { yc += 10.0; }

            for (i, c) in self.mig_items.iter().enumerate() {
                let ry = sc.snap(yc + i as f32 * row_h);
                if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                if i > 0 || !unmerged_pins.is_empty() { sc.divider(true, px, ry, pw); }
                let already_junc = migrator::is_reparse_point(Path::new(&c.path));
                let safe = native_cleanup::is_safe_for_migration(Path::new(&c.path))
                    && !native_cleanup::hits_user_exclusions(Path::new(&c.path), &self.exclusions);
                let is_pinned = c.suggested_rel == "Pinned";
                let dst = if is_pinned {
                    let leaf = Path::new(&c.path).file_name().and_then(|s| s.to_str()).unwrap_or("Pinned");
                    format!("{}\\TidyDrive\\Pinned\\{leaf}", self.mig_target)
                } else {
                    format!("{}\\TidyDrive\\{}", self.mig_target, c.suggested_rel)
                };
                let baks = migrator::find_backup_dirs_for(&c.path);

                let tw = (pw - 320.0).max(160.0);
                let name_x = if is_pinned {
                    sc.pill(true, px, ry + 10.0, 48.0, 18.0, i18n::tr(l, "置顶", "Pin"), sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                    px + 54.0
                } else {
                    px
                };
                let name_w = (tw - (name_x - px)).max(120.0);
                sc.text(true, fit_single_line(&c.name, name_w, 13.5, false), name_x, ry + 10.0, name_w, 13.5, true, sc.t.fg1, false);
                sc.text(true, fit_single_line(&c.path, tw, 11.0, false), px, ry + 31.0, tw, 11.0, false, sc.t.fg3, false);
                sc.text(true, fit_single_line(&format!("{}{dst} · {}", i18n::tr(l, "目标：", "Target: "), c.safety_note), (pw - 290.0).max(180.0), 11.0, false), px, ry + 50.0, (pw - 290.0).max(180.0), 11.0, false, sc.t.fg2, false);
                let bx_end = c2[0] + c2[2] - 28.0;
                if already_junc {
                    sc.btn(true, [bx_end - 80.0, ry + 21.0, 80.0, 30.0], i18n::tr(l, "搬回原位", "Restore"), 0, false, HitAction::AskRestore { src: c.path.clone(), name: c.name.clone() });
                } else if has_other_drive && safe {
                    sc.btn(true, [bx_end - 80.0, ry + 21.0, 80.0, 30.0], i18n::tr(l, "开始搬家", "Move"), 1, false, HitAction::AskMigrate { src: c.path.clone(), dst, name: c.name.clone() });
                } else {
                    sc.pill(true, bx_end - 80.0, ry + 24.0, 80.0, 24.0, i18n::tr(l, "属性迁移", "Properties"), sc.t.fg3, sc.t.track, [0.0; 4]);
                }
                let mut left_x = bx_end - 160.0;
                sc.btn(true, [left_x, ry + 21.0, 72.0, 30.0], i18n::tr(l, "打开目录", "Open Dir"), 0, false, HitAction::Open(c.path.clone()));
                if let Some(bak) = baks.first() {
                    left_x -= 70.0;
                    sc.btn(true, [left_x, ry + 21.0, 62.0, 30.0], i18n::tr(l, "清备份", "Del .bak"), 3, false, HitAction::AskRecycleSingle { path: bak.to_string_lossy().into_owned(), action: "clean_file".into(), label: format!("{} {}", c.name, i18n::tr(l, "备份", "backup")), tag: "mig_bak" });
                }
                sc.text(true, engine::fmt_bytes(c.size_bytes), left_x - 96.0, ry + 27.0, 88.0, 13.5, true, sc.t.fg1, true);
            }
            return;
        }

        let list_top = c2[1] + 58.0;
        let list_bot = c2[1] + c2[3] - 12.0;
        sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
        sc.divider(false, px, list_top - 1.0, pw);
        if self.mig_busy || self.junctions_busy || self.hot_cold_busy || self.apps_busy || self.mig_backups_busy { sc.shimmer(px, list_top - 2.0, pw, time); }

        if self.mig_sub == MigSub::Software {
            let is_driver_or_sys = |nm: &str| {
                let nl = nm.to_lowercase();
                nl.contains("nvidia") || nl.contains("realtek") || nl.contains("intel ") || nl.contains("windows software development") || nl.contains("edge")
            };
            let rec_apps: Vec<&AppFootprint> = self.apps.iter().filter(|a| {
                a.source != "建议清理"
                    && !is_driver_or_sys(&a.name)
                    && a.data_paths.iter().any(|(dp, _)| dp.to_lowercase().starts_with("c:") && self.is_safe_ui(dp))
            }).collect();
            let shown: Vec<&AppFootprint> = if self.mig_soft_rec_only { rec_apps.clone() } else { self.apps.iter().collect() };
            sc.text(false, format!("{} ({} / {})", i18n::tr(l, "软件迁移策划与全量体检", "Software Catalog & Apps"), if self.mig_soft_rec_only { self.mig_catalog.len() } else { rec_apps.len() }, self.apps.len()), px, c2[1] + 20.0, (pw - 310.0).max(180.0), 12.0, false, sc.t.fg2, false);
            let bx_r = c2[0] + c2[2] - 20.0;
            sc.seg_bar(bx_r - 294.0, c2[1] + 15.0, 30.0, &[
                (i18n::tr(l, "策划目录", "Catalog"), 86.0, self.mig_soft_rec_only, HitAction::ToggleMigSoftRec(true)),
                (i18n::tr(l, "全部软件", "All Apps"), 86.0, !self.mig_soft_rec_only, HitAction::ToggleMigSoftRec(false)),
            ]);
            sc.btn(false, [bx_r - 98.0, c2[1] + 15.0, 98.0, 30.0], if self.apps_busy { "..." } else { i18n::tr(l, "刷新软件体检", "Rescan") }, 1, false, HitAction::ScanApps);

            if self.mig_soft_rec_only && !self.mig_catalog.is_empty() {
                let mut yc = list_top - snap_scroll;
                let mut total_h = 0.0_f32;
                let bx_end = c2[0] + c2[2] - 28.0;
                for card in &self.mig_catalog {
                    total_h += 32.0;
                    if yc + 30.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        sc.divider(true, px, yc, pw);
                        let inst_tag = if card.installed { i18n::tr(l, "已安装", "Installed") } else { i18n::tr(l, "常见目录", "Profile") };
                        let (gnm, gcat) = i18n::tr_catalog_group_en(l, card.name, card.category);
                        sc.text(true, format!("{gnm}  ·  {gcat}"), px, yc + 8.0, pw - 160.0, 12.8, true, sc.t.blue_u, false);
                        sc.pill(true, bx_end - 76.0, yc + 6.0, 76.0, 19.0, inst_tag, if card.installed { sc.t.green_u } else { sc.t.fg3 }, if card.installed { rgba(52, 199, 89, 0.14) } else { sc.t.track }, [0.0; 4]);
                    }
                    yc += 32.0;
                    for pt in &card.parts {
                        total_h += 48.0;
                        let ry = sc.snap(yc);
                        if ry + 48.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                            let (s_fg, s_bg) = match pt.status {
                                "movable" => (sc.t.blue_u, rgba(0, 122, 255, 0.14)),
                                "env_recommended" => (sc.t.green_u, rgba(52, 199, 89, 0.16)),
                                "already_migrated" => (sc.t.green_u, rgba(52, 199, 89, 0.12)),
                                "cache_cleanup_hint" => (sc.t.amber_u, rgba(255, 159, 10, 0.16)),
                                "install_dir_warn" => (sc.t.red_u, rgba(255, 59, 48, 0.14)),
                                _ => (sc.t.fg3, sc.t.track),
                            };
                            sc.pill(true, px, ry + 13.0, 88.0, 20.0, i18n::tr_cat_status(l, pt.status), s_fg, s_bg, [0.0; 4]);
                            let plbl = i18n::tr_catalog_part_en(l, pt.label);
                            sc.text(true, fit_single_line(plbl, (pw - 370.0).max(140.0), 12.2, false), px + 96.0, ry + 6.0, (pw - 370.0).max(140.0), 12.2, true, sc.t.fg1, false);
                            sc.text(true, fit_single_line(&pt.path, (pw - 370.0).max(140.0), 10.6, false), px + 96.0, ry + 26.0, (pw - 370.0).max(140.0), 10.6, false, sc.t.fg3, false);
                            sc.text(true, engine::fmt_bytes(pt.size_bytes), bx_end - 252.0, ry + 15.0, 78.0, 11.8, true, sc.t.fg2, true);
                            sc.btn(true, [bx_end - 166.0, ry + 10.0, 50.0, 26.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(pt.path.clone()));
                            if let Some(ev) = pt.env_var {
                                sc.btn(true, [bx_end - 110.0, ry + 10.0, 110.0, 26.0], i18n::tr(l, "改默认位置", "Move Default"), 1, false, HitAction::AskConfirm {
                                    title: format!("{} {ev}", i18n::tr(l, "把这项缓存默认改到新盘", "Redirect Default Cache")),
                                    line1: format!("{ev} → {}\\...", self.mig_target),
                                    line2: i18n::tr(l, "只影响你当前账号；新开的软件会存到新盘。", "Applies to your user account; newly opened apps save to the data drive.").into(),
                                    label: i18n::tr(l, "确认修改", "Apply").into(),
                                    danger: false,
                                    action: Box::new(HitAction::ApplySingleEnv(ev)),
                                });
                            } else if pt.status == "movable" {
                                if pt.size_bytes == 0 {
                                    sc.pill(true, bx_end - 110.0, ry + 13.0, 110.0, 20.0, i18n::tr(l, "空目录 (0 B)", "Empty (0 B)"), sc.t.fg3, sc.t.track, [0.0; 4]);
                                } else {
                                    sc.btn(true, [bx_end - 110.0, ry + 10.0, 110.0, 26.0], i18n::tr(l, "选去搬家", "Migrate"), 1, false, HitAction::SelectAppForMig { name: pt.label.into(), path: pt.path.clone() });
                                }
                            } else if pt.status == "cache_cleanup_hint" {
                                sc.btn(true, [bx_end - 110.0, ry + 10.0, 110.0, 26.0], i18n::tr(l, "去清理 ›", "Clean ›"), 0, false, HitAction::Nav(1));
                            }
                        }
                        yc += 48.0;
                    }
                    yc += 6.0;
                    total_h += 6.0;
                }
                self.scroll_max = (total_h - sc.list_clip[3]).max(0.0);
                return;
            }

            let mut yc = list_top - snap_scroll;
            let mut total_h = 0.0_f32;
            for (i, a) in shown.iter().enumerate() {
                let row_h = 62.0;
                total_h += row_h;
                let ry = sc.snap(yc);
                let expanded = self.mig_app_expanded.contains(&a.name);
                if ry + row_h >= list_top - 4.0 && ry <= list_bot + 4.0 {
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let tw = (pw - 360.0).max(140.0);
                    let expand_tag = if a.data_paths.len() > 1 { format!("{} ({} {})", a.name, a.data_paths.len(), if expanded { "▾" } else { "▸" }) } else { a.name.clone() };
                    sc.text(true, fit_single_line(&expand_tag, tw, 13.0, false), px, ry + 10.0, tw, 13.0, true, sc.t.fg1, false);
                    let sub_txt = if !a.install_path.is_empty() { &a.install_path } else { &a.publisher };
                    sc.text(true, fit_single_line(sub_txt, tw, 11.0, false), px, ry + 32.0, tw, 11.0, false, sc.t.fg3, false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    if a.data_paths.len() > 1 {
                        if let Some(cr) = clip_rect([px, ry + 4.0, pw - 350.0, row_h - 8.0], sc.list_clip) {
                            sc.hits.push(HitBox { rect: cr, action: HitAction::ToggleExpandApp(a.name.clone()) });
                        }
                    }
                    if a.source == "建议清理" {
                        sc.btn(true, [bx_end - 94.0, ry + 16.0, 94.0, 29.0], i18n::tr(l, "去瘦身清理 ›", "Clean ›"), 0, false, HitAction::Nav(1));
                        sc.btn(true, [bx_end - 154.0, ry + 16.0, 54.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(a.install_path.clone()));
                    } else if let Some((best_dp, _)) = a.data_paths.iter().find(|(dp, _)| dp.to_lowercase().starts_with("c:") && self.is_safe_ui(dp)) {
                        sc.btn(true, [bx_end - 94.0, ry + 16.0, 94.0, 29.0], i18n::tr(l, "选中准备搬家", "Migrate"), 1, false, HitAction::SelectAppForMig { name: a.name.clone(), path: best_dp.clone() });
                        sc.btn(true, [bx_end - 154.0, ry + 16.0, 54.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(best_dp.clone()));
                    } else if !a.install_path.is_empty() {
                        sc.pill(true, bx_end - 94.0, ry + 19.0, 94.0, 22.0, i18n::tr(l, "系统/安装本体", "Install Dir"), sc.t.fg3, sc.t.track, [0.0; 4]);
                        sc.btn(true, [bx_end - 154.0, ry + 16.0, 54.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(a.install_path.clone()));
                    }
                    sc.text(true, engine::fmt_bytes(a.total_bytes), bx_end - 252.0, ry + 22.0, 88.0, 13.0, true, sc.t.fg1, true);
                    let src_col = if a.source == "建议清理" { sc.t.amber_u } else { sc.t.blue_u };
                    let src_lbl = if a.source == "建议清理" { i18n::tr(l, "建议清理", "Cache") } else if a.source == "注册表" { i18n::tr(l, "注册表", "Registry") } else { a.source };
                    sc.pill(true, bx_end - 328.0, ry + 19.0, 66.0, 22.0, src_lbl, src_col, if a.source == "建议清理" { rgba(255, 159, 10, 0.16) } else { rgba(0, 122, 255, 0.12) }, [0.0; 4]);
                }
                yc += row_h;
                if expanded {
                    for (dp, dsz) in &a.data_paths {
                        total_h += 42.0;
                        let r_sub = sc.snap(yc);
                        if r_sub + 42.0 >= list_top - 4.0 && r_sub <= list_bot + 4.0 {
                            sc.text(true, format!("↳ {}", ellipsize_head(dp, 72)), px + 24.0, r_sub + 12.0, pw - 290.0, 11.2, false, sc.t.fg2, false);
                            let bx_end = c2[0] + c2[2] - 28.0;
                            sc.text(true, engine::fmt_bytes(*dsz), bx_end - 230.0, r_sub + 12.0, 76.0, 11.5, true, sc.t.fg2, true);
                            sc.btn(true, [bx_end - 144.0, r_sub + 7.0, 52.0, 26.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(dp.clone()));
                            if dp.to_lowercase().starts_with("c:") && self.is_safe_ui(dp) {
                                sc.btn(true, [bx_end - 86.0, r_sub + 7.0, 86.0, 26.0], i18n::tr(l, "搬此目录", "Migrate"), 1, false, HitAction::SelectAppForMig { name: a.name.clone(), path: dp.clone() });
                            } else {
                                sc.pill(true, bx_end - 86.0, r_sub + 9.0, 86.0, 21.0, i18n::tr(l, "受保护/外盘", "Protected"), sc.t.fg3, sc.t.track, [0.0; 4]);
                            }
                        }
                        yc += 42.0;
                    }
                }
            }
            self.scroll_max = (total_h - sc.list_clip[3]).max(0.0);
        } else if self.mig_sub == MigSub::Links {
            let lnk_summary = if i18n::is_en(l) {
                if self.junction_broken_count == 0 {
                    format!("Moved Folder Health · {} total, all healthy", self.junctions.len())
                } else {
                    format!("Moved Folder Health · {} total, {} issues", self.junctions.len(), self.junction_broken_count)
                }
            } else if self.junction_broken_count == 0 {
                format!("已搬家文件夹健康检查 · 共 {} 处，全部正常", self.junctions.len())
            } else {
                format!("已搬家文件夹健康检查 · 共 {} 处，{} 处需留意", self.junctions.len(), self.junction_broken_count)
            };
            sc.text(false, fit_single_line(&lnk_summary, (pw - 130.0).max(160.0), 12.0, false), px, c2[1] + 20.0, (pw - 130.0).max(160.0), 12.0, false, if self.junction_broken_count > 0 { sc.t.red_u } else { sc.t.fg2 }, false);
            sc.btn(false, [c2[0] + c2[2] - 120.0, c2[1] + 15.0, 100.0, 30.0], if self.junctions_busy { "..." } else { i18n::tr(l, "重新检查", "Rescan") }, 1, false, HitAction::RefreshJunctions);
            let row_h = 62.0;
            let faq_h = 62.0;
            self.scroll_max = (self.junctions.len() as f32 * row_h + faq_h - sc.list_clip[3]).max(0.0);
            if self.junctions.is_empty() && !self.junctions_busy {
                sc.text(true, i18n::tr(l, "目前还没有搬过家的文件夹。以后搬过家的目录会显示在这里，方便随时检查或搬回。", "No moved folders found yet. Migrated folders will appear here for easy checks."), px, list_top + 20.0, pw, 13.0, false, sc.t.fg2, false);
            }
            for (i, j) in self.junctions.iter().enumerate() {
                let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                if i > 0 { sc.divider(true, px, ry, pw); }
                let (st_fg, st_bg) = match j.state {
                    "healthy" => (sc.t.green_u, rgba(52, 199, 89, 0.16)),
                    "overwritten_by_updater" => (sc.t.amber_u, rgba(255, 159, 10, 0.18)),
                    "target_orphan_only" => (sc.t.blue_u, rgba(0, 122, 255, 0.15)),
                    _ => (sc.t.red_u, rgba(255, 59, 48, 0.16)),
                };
                sc.pill(true, px, ry + 11.0, 74.0, 21.0, i18n::tr_junc_state(l, j.state), st_fg, st_bg, [0.0; 4]);
                sc.pill(true, px + 78.0, ry + 11.0, 58.0, 21.0, i18n::tr_link_kind(l, j.link_kind), sc.t.fg2, sc.t.track, [0.0; 4]);
                sc.text(true, ellipsize_head(&j.path, 48), px + 142.0, ry + 10.0, (pw - 426.0).max(120.0), 12.8, true, sc.t.fg1, false);
                sc.text(true, format!("{} {}", i18n::tr(l, "指向：", "Target: "), ellipsize_end(&j.target, 70)), px, ry + 36.0, pw - 330.0, 11.0, false, sc.t.fg3, false);
                let bx_end = c2[0] + c2[2] - 28.0;
                if j.state == "healthy" {
                    sc.btn(true, [bx_end - 80.0, ry + 16.0, 80.0, 29.0], i18n::tr(l, "搬回原位", "Restore"), 0, false, HitAction::AskRestore { src: j.path.clone(), name: Path::new(&j.path).file_name().unwrap_or_default().to_string_lossy().into_owned() });
                    sc.btn(true, [bx_end - 144.0, ry + 16.0, 58.0, 29.0], i18n::tr(l, "看目标", "Target"), 0, false, HitAction::Open(j.target.clone()));
                    sc.btn(true, [bx_end - 208.0, ry + 16.0, 58.0, 29.0], i18n::tr(l, "看原位", "Source"), 0, false, HitAction::Open(j.path.clone()));
                } else if j.state == "target_orphan_only" {
                    sc.btn(true, [bx_end - 98.0, ry + 16.0, 98.0, 29.0], i18n::tr(l, "指定原位重连", "Relink Source"), 1, false, HitAction::OpenOrphanRelink(j.target.clone()));
                    sc.btn(true, [bx_end - 162.0, ry + 16.0, 58.0, 29.0], i18n::tr(l, "看目标", "Target"), 0, false, HitAction::Open(j.target.clone()));
                } else {
                    sc.btn(true, [bx_end - 80.0, ry + 16.0, 80.0, 29.0], i18n::tr(l, "移除失效", "Remove"), 3, false, HitAction::AskUnmountJunction(j.path.clone()));
                    sc.btn(true, [bx_end - 166.0, ry + 16.0, 80.0, 29.0], i18n::tr(l, "合并修复", "Merge Fix"), 1, false, HitAction::AskRepairJunction { src: j.path.clone(), dst: j.target.clone() });
                    sc.btn(true, [bx_end - 264.0, ry + 16.0, 92.0, 29.0], i18n::tr(l, "连回旧数据", "Relink Only"), 0, false, HitAction::AskRelinkKeep { src: j.path.clone(), dst: j.target.clone() });
                }
            }
            let fy = sc.snap(list_top + self.junctions.len() as f32 * row_h + 12.0 - snap_scroll);
            if fy + 48.0 >= list_top - 4.0 && fy <= list_bot + 4.0 {
                sc.divider(true, px, fy - 4.0, pw);
                sc.text(true, i18n::tr(l, "FAQ：① 软件更新覆盖联接 → 点「合并重连」默认保留双份冲突副本。 ② 外盘盘符变化 → 先插回盘或重定盘符。 ③ 孤立目标 → 点「指定原位重连」零覆盖接回。", "FAQ: 1) Updater overwrote link → Merge Fix keeps both copies. 2) Drive letter changed → reconnect disk first. 3) Orphan target → Relink Source without overwriting."), px, fy + 6.0, pw, 10.9, false, sc.t.fg3, false);
            }
        } else if self.mig_sub == MigSub::EnvVars {
            let env_hdr = format!("{}（{} {}）", i18n::tr(l, "新软件默认存到数据盘 · 防 C 盘爆满", "Route Future App Data to Data Drive"), migrator::premount_specs().len(), i18n::tr(l, "项", "items"));
            sc.text(false, fit_single_line(&env_hdr, (pw - 344.0).max(160.0), 12.0, false), px, c2[1] + 20.0, (pw - 344.0).max(160.0), 12.0, false, sc.t.fg2, false);
            if has_other_drive {
                let bx_r = c2[0] + c2[2] - 20.0;
                sc.btn(false, [bx_r - 166.0, c2[1] + 15.0, 166.0, 30.0], &format!("{} {}", i18n::tr(l, "一键存到", "Route to"), self.mig_target), 1, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "确认更改默认缓存存放位置", "Apply Default Cache Paths").into(),
                    line1: format!("{} {}", i18n::tr(l, "把 7 类常见缓存的默认位置改到", "Route 7 common caches to"), self.mig_target),
                    line2: i18n::tr(l, "不影响已有文件；之后新开的软件会自动把缓存放过去。", "Existing files stay untouched; new app caches go to data drive.").into(),
                    label: i18n::tr(l, "确认设置", "Apply").into(),
                    danger: false,
                    action: Box::new(HitAction::ApplyEnvRedirects),
                });
                sc.btn(false, [bx_r - 332.0, c2[1] + 15.0, 158.0, 30.0], i18n::tr(l, "提前给大目录指路", "Pre-route Empty Dirs"), 0, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "提前把空大目录指到数据盘", "Pre-route Empty Folders").into(),
                    line1: format!("{} {}", i18n::tr(l, "给还没创建的微信/剪映/AI 目录提前指到", "Pre-route missing WeChat/CapCut/AI folders to"), self.mig_target),
                    line2: i18n::tr(l, "里面已经有数据的目录会自动跳过，绝不覆盖。", "Folders that already hold files are safely skipped.").into(),
                    label: i18n::tr(l, "开始设置", "Set Up").into(),
                    danger: false,
                    action: Box::new(HitAction::PremountJunctions),
                });
            }
            let mut yc = list_top - snap_scroll;
            let mut total_h = 0.0_f32;
            total_h += 28.0;
            if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                sc.text(true, i18n::tr(l, "1. 改默认存放位置（新装软件自动存到数据盘）", "1. Default Cache Folders (new apps save to data drive)"), px, yc + 8.0, pw, 11.8, true, sc.t.blue_u, false);
            }
            yc += 28.0;
            for (i, es) in self.env_statuses.iter().enumerate() {
                let row_h = 56.0;
                total_h += row_h;
                let ry = sc.snap(yc);
                if ry + row_h >= list_top - 4.0 && ry <= list_bot + 4.0 {
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    sc.text(true, format!("{}  ({})", es.var_name, es.label), px, ry + 10.0, pw - 220.0, 13.0, true, sc.t.fg1, false);
                    let cur_txt = if es.current_value.is_empty() {
                        format!("{} {}\\{}", i18n::tr(l, "未设置（默认放 C 盘） · 推荐：", "Not set (defaults to C:) · Recommended: "), self.mig_target, es.rel_dir)
                    } else {
                        format!("{}{}", i18n::tr(l, "当前：", "Current: "), es.current_value)
                    };
                    sc.text(true, fit_single_line(&cur_txt, (pw - 220.0).max(160.0), 11.2, false), px, ry + 31.0, (pw - 220.0).max(160.0), 11.2, false, sc.t.fg3, false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    if es.on_data_drive {
                        sc.pill(true, bx_end - 98.0, ry + 17.0, 98.0, 23.0, i18n::tr(l, "已在数据盘", "On Data Drive"), sc.t.green_u, rgba(52, 199, 89, 0.16), [0.0; 4]);
                    } else if has_other_drive {
                        sc.btn(true, [bx_end - 98.0, ry + 14.0, 98.0, 28.0], &format!("{} {}", i18n::tr(l, "改到", "Set to"), self.mig_target), 0, false, HitAction::ApplySingleEnv(es.var_name));
                        sc.pill(true, bx_end - 182.0, ry + 17.0, 76.0, 22.0, i18n::tr(l, "还在 C 盘", "On C:"), sc.t.amber_u, rgba(255, 159, 10, 0.18), [0.0; 4]);
                    } else {
                        sc.pill(true, bx_end - 88.0, ry + 17.0, 88.0, 23.0, i18n::tr(l, "还在 C 盘", "On C:"), sc.t.amber_u, rgba(255, 159, 10, 0.18), [0.0; 4]);
                    }
                }
                yc += row_h;
            }
            yc += 10.0;
            total_h += 38.0;
            if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                sc.divider(true, px, yc, pw);
                sc.text(true, i18n::tr(l, "2. 提前把空目录指到数据盘（装新软件前点一下，以后不会占满 C 盘）", "2. Pre-route Empty App Folders (route future big dirs to data drive)"), px, yc + 10.0, pw, 11.8, true, sc.t.blue_u, false);
            }
            yc += 28.0;
            for (pi, pm) in self.premount_statuses.iter().enumerate() {
                let row_h = 56.0;
                total_h += row_h;
                let ry = sc.snap(yc);
                if ry + row_h >= list_top - 4.0 && ry <= list_bot + 4.0 {
                    if pi > 0 { sc.divider(true, px, ry, pw); }
                    sc.text(true, pm.name, px, ry + 10.0, pw - 250.0, 13.0, true, sc.t.fg1, false);
                    sc.text(true, fit_single_line(&format!("{} → {}\\{}", ellipsize_head(&pm.src_path, 40), self.mig_target, pm.dst_rel), (pw - 250.0).max(160.0), 11.0, false), px, ry + 31.0, (pw - 250.0).max(160.0), 11.0, false, sc.t.fg3, false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    if pm.state == "already_linked" {
                        sc.pill(true, bx_end - 96.0, ry + 17.0, 96.0, 23.0, i18n::tr(l, "已指到数据盘", "Routed"), sc.t.green_u, rgba(52, 199, 89, 0.16), [0.0; 4]);
                    } else if pm.state == "ready_to_premount" {
                        if has_other_drive {
                            sc.btn(true, [bx_end - 88.0, ry + 14.0, 88.0, 28.0], i18n::tr(l, "提前指路", "Route"), 1, false, HitAction::PremountSingle(pm.id));
                        }
                        sc.pill(true, bx_end - if has_other_drive { 196.0 } else { 102.0 }, ry + 17.0, 102.0, 22.0, i18n::tr(l, "空目录可设置", "Ready"), sc.t.amber_u, rgba(255, 159, 10, 0.18), [0.0; 4]);
                    } else {
                        sc.btn(true, [bx_end - 88.0, ry + 14.0, 88.0, 28.0], i18n::tr(l, "去搬家", "Move"), 0, false, HitAction::SelectAppForMig { name: pm.name.into(), path: pm.src_path.clone() });
                        sc.pill(true, bx_end - 186.0, ry + 17.0, 92.0, 22.0, i18n::tr(l, "已有文件", "Has Files"), sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                    }
                }
                yc += row_h;
            }
            self.scroll_max = (total_h - sc.list_clip[3]).max(0.0);
        } else if self.mig_sub == MigSub::HotCold {
            sc.text(false, i18n::tr(l, "游戏 / AI 模型 / 开发 / 媒体冷热盘分布一览（C 盘项目可直接搬家）", "Games / AI / Dev / Media across drives (C: items can move)"), px, c2[1] + 20.0, pw - 140.0, 12.0, false, sc.t.fg2, false);
            let row_h = 62.0;
            self.scroll_max = (self.hot_cold.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
            if self.hot_cold.is_empty() && !self.hot_cold_busy {
                sc.text(true, i18n::tr(l, "未检测到 ≥ 20 MB 的常见游戏/AI 模型目录。", "No ≥20 MB game or AI model folders detected."), px, list_top + 20.0, pw, 13.0, false, sc.t.fg2, false);
            }
            for (i, hc) in self.hot_cold.iter().enumerate() {
                let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                if i > 0 { sc.divider(true, px, ry, pw); }
                sc.pill(true, px, ry + 10.0, 56.0, 20.0, hc.kind, sc.t.blue_u, rgba(0, 122, 255, 0.12), [0.0; 4]);
                sc.text(true, format!("{} ({})", hc.name, hc.drive), px + 66.0, ry + 10.0, pw - 340.0, 13.0, true, sc.t.fg1, false);
                sc.text(true, format!("{} · {}", ellipsize_end(&hc.path, 50), hc.advice), px, ry + 36.0, pw - 270.0, 11.0, false, sc.t.fg3, false);
                let bx_end = c2[0] + c2[2] - 28.0;
                if hc.is_junction {
                    sc.btn(true, [bx_end - 80.0, ry + 16.0, 80.0, 29.0], i18n::tr(l, "搬回原位", "Restore"), 0, false, HitAction::AskRestore { src: hc.path.clone(), name: hc.name.into() });
                    sc.btn(true, [bx_end - 144.0, ry + 16.0, 58.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(hc.path.clone()));
                } else if hc.drive == "C:" && has_other_drive && native_cleanup::is_safe_for_migration(Path::new(&hc.path)) && !native_cleanup::hits_user_exclusions(Path::new(&hc.path), &self.exclusions) {
                    let leaf = Path::new(&hc.path).file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let dst = format!("{}\\TidyDrive\\HotCold\\{leaf}", self.mig_target);
                    sc.btn(true, [bx_end - 80.0, ry + 16.0, 80.0, 29.0], i18n::tr(l, "搬家减负", "Move"), 1, false, HitAction::AskMigrate { src: hc.path.clone(), dst, name: hc.name.into() });
                    sc.btn(true, [bx_end - 144.0, ry + 16.0, 58.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(hc.path.clone()));
                    sc.text(true, engine::fmt_bytes(hc.size_bytes), bx_end - 236.0, ry + 22.0, 84.0, 13.0, true, sc.t.fg1, true);
                } else {
                    sc.btn(true, [bx_end - 64.0, ry + 16.0, 64.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(hc.path.clone()));
                    sc.text(true, engine::fmt_bytes(hc.size_bytes), bx_end - 166.0, ry + 22.0, 90.0, 13.0, true, sc.t.fg1, true);
                }
            }
        } else {
            let bak_total: u64 = self.mig_backups.iter().map(|b| b.size_bytes).sum();
            sc.text(false, format!("{} ({} · {})", i18n::tr(l, "搬家备份与记录", "Migration Backups & History"), self.mig_backups.len(), engine::fmt_bytes(bak_total)), px, c2[1] + 20.0, pw - 130.0, 12.0, false, if bak_total > 0 { sc.t.amber_u } else { sc.t.fg2 }, false);
            sc.btn(false, [c2[0] + c2[2] - 120.0, c2[1] + 15.0, 100.0, 30.0], if self.mig_backups_busy { "..." } else { i18n::tr(l, "重新扫描备份", "Rescan") }, 1, false, HitAction::RefreshMigHistory);

            let mut yc = list_top - snap_scroll;
            let mut total_h = 0.0_f32;
            if !self.interrupted_migs.is_empty() {
                total_h += 28.0;
                if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                    sc.text(true, i18n::tr(l, "检测到上次中断的搬家/搬回事务（备份完整，可一键恢复原位）", "Interrupted migrations detected (intact backup ready to recover)"), px, yc + 8.0, pw, 11.8, true, sc.t.red_u, false);
                }
                yc += 28.0;
                for im in &self.interrupted_migs {
                    total_h += 56.0;
                    let ry = sc.snap(yc);
                    if ry + 56.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                        sc.pill(true, px, ry + 11.0, 66.0, 21.0, i18n::tr(l, "待恢复", "Recover"), sc.t.red_u, rgba(255, 59, 48, 0.16), [0.0; 4]);
                        sc.text(true, ellipsize_head(&im.src, 52), px + 76.0, ry + 9.0, pw - 290.0, 12.6, true, sc.t.fg1, false);
                        sc.text(true, ellipsize_head(&im.recovery_path, 70), px + 76.0, ry + 31.0, pw - 290.0, 10.6, false, sc.t.fg3, false);
                        let bx_end = c2[0] + c2[2] - 28.0;
                        sc.btn(true, [bx_end - 110.0, ry + 14.0, 110.0, 28.0], i18n::tr(l, "一键恢复原位", "Recover Now"), 1, false, HitAction::RecoverInterruptedMig { src: im.src.clone(), recovery_path: im.recovery_path.clone(), kind: im.kind });
                    }
                    yc += 56.0;
                }
                yc += 8.0;
                total_h += 8.0;
            }
            total_h += 28.0;
            if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                sc.text(true, i18n::tr(l, "安全保留的原位置备份（确认软件在新盘正常后可清理释放 C 盘）", "Safe original backups (delete after confirming moved apps work)"), px, yc + 8.0, pw, 11.8, true, sc.t.blue_u, false);
            }
            yc += 28.0;
            if self.mig_backups.is_empty() && !self.mig_backups_busy {
                total_h += 42.0;
                if yc + 40.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                    sc.text(true, i18n::tr(l, "暂无遗留备份目录。", "No leftover backup folders."), px, yc + 10.0, pw, 12.2, false, sc.t.fg3, false);
                }
                yc += 42.0;
            } else {
                for (bi, b) in self.mig_backups.iter().enumerate() {
                    total_h += 58.0;
                    let ry = sc.snap(yc);
                    if ry + 58.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                        if bi > 0 { sc.divider(true, px, ry, pw); }
                        sc.pill(true, px, ry + 11.0, 62.0, 21.0, i18n::tr(l, "可清备份", "Backup"), sc.t.amber_u, rgba(255, 159, 10, 0.16), [0.0; 4]);
                        sc.text(true, ellipsize_head(&b.origin_hint, 52), px + 72.0, ry + 9.0, pw - 340.0, 12.8, true, sc.t.fg1, false);
                        sc.text(true, ellipsize_head(&b.backup_path, 72), px + 72.0, ry + 31.0, pw - 340.0, 10.8, false, sc.t.fg3, false);
                        let bx_end = c2[0] + c2[2] - 28.0;
                        let linked_hist = self.mig_history.iter().find(|h| h.status == "active_with_backup" && !h.backup.is_empty() && h.backup.eq_ignore_ascii_case(&b.backup_path)).cloned();
                        let clean_act = if let Some(h) = linked_hist {
                            let label = Path::new(&h.src).file_name().and_then(|s| s.to_str()).unwrap_or("folder").to_string();
                            HitAction::AskConfirm {
                                title: i18n::tr(l, "确认清理搬家 .bak 备份", "Delete .bak Backup").into(),
                                line1: format!("{label} — {}", h.backup),
                                line2: i18n::tr(l, "先核对搬家后的文件夹完好且大小一致，再删除备份。", "Verifies moved folder & size ≥90% before removing backup.").into(),
                                label: i18n::tr(l, "确认清理", "Clean .bak").into(),
                                danger: true,
                                action: Box::new(HitAction::CleanupHistoryBackup { id: h.id, label }),
                            }
                        } else {
                            HitAction::AskRecycleSingle { path: b.backup_path.clone(), action: "clean_file".into(), label: i18n::tr(l, "搬家遗留备份", "Migration Backup").into(), tag: "mig_bak" }
                        };
                        sc.btn(true, [bx_end - 98.0, ry + 14.0, 98.0, 28.0], i18n::tr(l, "清备份腾空间", "Clean Backup"), 3, false, clean_act);
                        sc.btn(true, [bx_end - 156.0, ry + 14.0, 52.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(b.backup_path.clone()));
                        sc.text(true, engine::fmt_bytes(b.size_bytes), bx_end - 252.0, ry + 20.0, 86.0, 12.8, true, sc.t.amber_u, true);
                    }
                    yc += 58.0;
                }
            }
            yc += 10.0;
            total_h += 38.0;
            if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                sc.divider(true, px, yc, pw);
                sc.text(true, format!("{} ({})", i18n::tr(l, "搬家历史记录", "Migration History"), self.mig_history.len()), px, yc + 10.0, pw, 12.0, true, sc.t.fg2, false);
            }
            yc += 32.0;
            if self.mig_history.is_empty() {
                total_h += 36.0;
                if yc + 34.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                    sc.text(true, i18n::tr(l, "暂无搬家历史记录。", "No migration history yet."), px, yc + 8.0, pw, 12.0, false, sc.t.fg3, false);
                }
                yc += 36.0;
            } else {
                for (hi, h) in self.mig_history.iter().enumerate() {
                    total_h += 54.0;
                    let ry = sc.snap(yc);
                    if ry + 54.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                        if hi > 0 { sc.divider(true, px, ry, pw); }
                        let (st_lbl, st_fg, st_bg) = match h.status.as_str() {
                            "rolled_back" => (i18n::tr_mig_status(l, "rolled_back"), sc.t.blue_u, rgba(0, 122, 255, 0.14)),
                            "completed_backup_cleaned" => (i18n::tr_mig_status(l, "completed_backup_cleaned"), sc.t.green_u, rgba(52, 199, 89, 0.16)),
                            "migrating_pending" | "restoring_pending" => (i18n::tr(l, "未完成中断", "Interrupted"), sc.t.red_u, rgba(255, 59, 48, 0.16)),
                            "recovered_from_crash" => (i18n::tr(l, "已恢复", "Recovered"), sc.t.green_u, rgba(52, 199, 89, 0.16)),
                            _ => (i18n::tr_mig_status(l, "active_with_backup"), sc.t.amber_u, rgba(255, 159, 10, 0.18)),
                        };
                        let has_active_bak = h.status == "active_with_backup";
                        let can_restore = has_active_bak || h.status == "completed_backup_cleaned";
                        let text_trim = if can_restore { 490.0 } else { 336.0 };
                        sc.pill(true, px, ry + 10.0, 62.0, 20.0, &h.op, sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                        sc.text(true, format!("{} · {}", extras::format_rel(h.ts_secs), ellipsize_head(&h.src, if can_restore { 34 } else { 46 })), px + 72.0, ry + 9.0, (pw - text_trim).max(150.0), 12.5, true, sc.t.fg1, false);
                        sc.text(true, format!("→ {}", ellipsize_head(&h.dst, if can_restore { 42 } else { 58 })), px + 72.0, ry + 30.0, (pw - text_trim).max(150.0), 10.8, false, sc.t.fg3, false);
                        let bx_end = c2[0] + c2[2] - 28.0;
                        sc.btn(true, [bx_end - 60.0, ry + 13.0, 60.0, 27.0], i18n::tr(l, "看目标", "Target"), 0, false, HitAction::Open(h.dst.clone()));
                        if can_restore {
                            let label = Path::new(&h.src).file_name().and_then(|s| s.to_str()).unwrap_or("folder").to_string();
                            if has_active_bak && !h.backup.is_empty() {
                                sc.btn(true, [bx_end - 134.0, ry + 13.0, 68.0, 27.0], i18n::tr(l, "清.bak", "Clean .bak"), 3, false, HitAction::AskConfirm {
                                    title: i18n::tr(l, "确认清理搬家 .bak 备份", "Delete .bak Backup").into(),
                                    line1: format!("{label} — {}", h.backup),
                                    line2: i18n::tr(l, "确认搬过去的数据完好后才删除备份；删后不能一键切回。", "Verifies moved folder & size ≥90% first.").into(),
                                    label: i18n::tr(l, "确认清理", "Clean .bak").into(),
                                    danger: true,
                                    action: Box::new(HitAction::CleanupHistoryBackup { id: h.id.clone(), label }),
                                });
                            }
                            let rx_btn = if has_active_bak && !h.backup.is_empty() { bx_end - 216.0 } else { bx_end - 142.0 };
                            sc.btn(true, [rx_btn, ry + 13.0, 76.0, 27.0], i18n::tr(l, "回滚原位", "Rollback"), 0, false, HitAction::AskConfirm {
                                title: i18n::tr(l, "确认按历史记录搬回原位", "Rollback Migration").into(),
                                line1: h.src.clone(),
                                line2: i18n::tr(l, "将增量同步新数据并恢复原目录。", "Syncs newer target changes and restores original path.").into(),
                                label: i18n::tr(l, "确认回滚", "Rollback").into(),
                                danger: false,
                                action: Box::new(HitAction::RollbackHistoryMig { id: h.id.clone(), src: h.src.clone() }),
                            });
                            let px_st = rx_btn - 94.0;
                            sc.pill(true, px_st, ry + 16.0, 88.0, 21.0, st_lbl, st_fg, st_bg, [0.0; 4]);
                            sc.text(true, engine::fmt_bytes(h.bytes), px_st - 90.0, ry + 18.0, 82.0, 12.2, true, sc.t.fg2, true);
                        } else {
                            sc.pill(true, bx_end - 160.0, ry + 16.0, 94.0, 21.0, st_lbl, st_fg, st_bg, [0.0; 4]);
                            sc.text(true, engine::fmt_bytes(h.bytes), bx_end - 250.0, ry + 18.0, 82.0, 12.2, true, sc.t.fg2, true);
                        }
                    }
                    yc += 54.0;
                }
            }
            yc += 10.0;
            total_h += 38.0;
            if yc + 28.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                sc.divider(true, px, yc, pw);
                sc.text(true, format!("{} ({})", i18n::tr(l, "最近操作记录（清理 / 合并 / 整理 / 搬家）", "Recent Activity Log"), self.ledger_entries.len()), px, yc + 10.0, pw, 12.0, true, sc.t.blue_u, false);
            }
            yc += 32.0;
            for (li, le) in self.ledger_entries.iter().enumerate() {
                total_h += 34.0;
                let ry = sc.snap(yc);
                if ry + 34.0 >= list_top - 4.0 && ry <= list_bot + 4.0 {
                    if li > 0 { sc.divider(true, px, ry, pw); }
                    sc.pill(true, px, ry + 7.0, 66.0, 20.0, &le.op, sc.t.green_u, rgba(52, 199, 89, 0.14), [0.0; 4]);
                    sc.text(true, format!("{} · {}", extras::format_rel(le.ts_secs), ellipsize_end(&le.note, 48)), px + 76.0, ry + 9.0, pw - 320.0, 11.8, false, sc.t.fg1, false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.text(true, engine::fmt_bytes(le.bytes), bx_end - 92.0, ry + 9.0, 84.0, 11.8, true, sc.t.fg2, true);
                }
                yc += 34.0;
            }
            self.scroll_max = (total_h - sc.list_clip[3]).max(0.0);
        }
    }

}

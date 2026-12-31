//! Smart Clean, Orphans, Archive, Deep Find & Hold Box view module.

use super::*;

impl App {
    pub(crate) fn view_cleanup(&mut self, sc: &mut Scene, mx: f32, mw: f32, log_h: f32, time: f32, snap_scroll: f32) {
        let l = self.lang.as_str();
        let l1: u64 = self.caches.iter().filter(|c| c.risk == "L1").map(|c| c.size_bytes).sum();
        let l2: u64 = self.caches.iter().filter(|c| c.risk != "L1").map(|c| c.size_bytes).sum();
        let sel: u64 = self.caches.iter().filter(|c| c.selected).map(|c| c.size_bytes).sum();

        let title_str = if mw < 780.0 {
            i18n::tr(l, "智能瘦身", "Smart Clean")
        } else {
            i18n::tr(l, "一键清理垃圾", "Smart Clean")
        };
        sc.text(false, title_str, mx, 26.0, (mw - 420.0).max(180.0), 25.0, true, sc.t.fg1, false);
        sc.text(false, i18n::tr(l, "扫描后已自动勾选安全垃圾，聊天记录和重要文件不会动", "Safe junk is pre-selected after scanning; chats & personal files stay untouched"), mx, 60.0, (mw - 40.0).max(320.0), 12.2, false, sc.t.fg2, false);
        let ex = mx + mw;
        let rec_lbl = format!("{} ({})", i18n::tr(l, "移入回收站", "Recycle"), engine::fmt_bytes(sel));
        let rec_w = (est_text_w(&rec_lbl, 11.8) + 22.0).max(122.0);
        sc.btn(false, [ex - rec_w, 32.0, rec_w, 32.0], &rec_lbl, if sel > 0 { 2 } else { 0 }, false, if sel > 0 { HitAction::AskRecycleCaches } else { HitAction::ScanCaches(false) });
        let sc_w = if mw < 780.0 { 96.0 } else { 126.0 };
        let em_w = if mw < 780.0 { 78.0 } else { 94.0 };
        sc.btn(false, [ex - rec_w - sc_w - 8.0, 32.0, sc_w, 32.0], if self.cache_busy { i18n::tr(l, "停止", "Stop") } else { i18n::tr(l, "一键扫垃圾", "Scan All") }, if self.cache_busy { 3 } else { 1 }, false, if self.cache_busy { HitAction::CancelScans } else { HitAction::ScanCaches(false) });
        sc.btn(false, [ex - rec_w - sc_w - em_w - 16.0, 32.0, em_w, 32.0], i18n::tr(l, "清回收站", "Empty Bin"), 3, false, HitAction::AskEmptyRecycleBin);

        let gap = 14.0;
        let kw = (mw - gap * 2.0) / 3.0;
        for (i, (lbl, val, sub, col)) in [
            (i18n::tr(l, "可直接清理", "Safe to Clean"), engine::fmt_bytes(l1), i18n::tr(l, "已自动选好，放心清", "Pre-selected after scan"), sc.t.green_u),
            (i18n::tr(l, "建议先看看", "Review First"), engine::fmt_bytes(l2), i18n::tr(l, "确认没用再勾选", "Check before deleting"), sc.t.amber_u),
            (i18n::tr(l, "Windows 回收站", "Recycle Bin"), engine::fmt_bytes(self.recycle_bin.bytes), i18n::tr(l, "删错可从这里找回", "Restorable"), sc.t.fg1),
        ].iter().enumerate() {
            let kr = [mx + i as f32 * (kw + gap), 98.0, kw, 96.0];
            sc.glass_card(kr, 18.0);
            sc.text(false, *lbl, kr[0] + 18.0, kr[1] + 14.0, kw - 36.0, 11.5, false, sc.t.fg2, false);
            sc.text(false, val.clone(), kr[0] + 18.0, kr[1] + 36.0, kw - 36.0, 22.0, true, *col, false);
            let sub_w = if i == 2 { kw - 108.0 } else { kw - 36.0 };
            sc.text(false, fit_single_line(sub, sub_w, 11.0, false), kr[0] + 18.0, kr[1] + 68.0, sub_w, 11.0, false, sc.t.fg3, false);
            if i == 2 {
                sc.btn(false, [kr[0] + kw - 94.0, kr[1] + 56.0, 80.0, 28.0], i18n::tr(l, "打开回收站", "Open Bin"), 0, false, HitAction::OpenRecycleBin);
            }
        }

        let vault_tab = if self.vault_items.is_empty() {
            i18n::tr(l, "暂存箱", "Hold Box").to_string()
        } else {
            format!("{} ({})", i18n::tr(l, "暂存箱", "Hold Box"), self.vault_items.len())
        };
        sc.seg_bar(mx, 208.0, 32.0, &[
            (i18n::tr(l, "日常垃圾", "Junk"), 72.0, self.clean_sub == CleanSub::Caches, HitAction::CleanSub(CleanSub::Caches)),
            (i18n::tr(l, "常用专清", "Apps"), 72.0, self.clean_sub == CleanSub::Domestic, HitAction::CleanSub(CleanSub::Domestic)),
            (i18n::tr(l, "卸载残留", "Leftovers"), 74.0, self.clean_sub == CleanSub::Orphans, HitAction::CleanSub(CleanSub::Orphans)),
            (i18n::tr(l, "自动整理", "Organize"), 74.0, self.clean_sub == CleanSub::Archive, HitAction::CleanSub(CleanSub::Archive)),
            (i18n::tr(l, "深度找垃圾", "Deep Find"), 84.0, self.clean_sub == CleanSub::DeepFind, HitAction::CleanSub(CleanSub::DeepFind)),
            (vault_tab.as_str(), 82.0, self.clean_sub == CleanSub::Vault, HitAction::CleanSub(CleanSub::Vault)),
        ]);

        let c2_top = if let Some((mv, bytes, ref skips, ref vdeltas, verified)) = self.cleanup_report_detail {
            let has_blocks = !self.cleanup_blocking_apps.is_empty();
            let extra_h = if has_blocks { 30.0 } else if !skips.is_empty() || !vdeltas.is_empty() { 26.0 } else { 0.0 };
            let bh = 44.0 + extra_h;
            let br = [mx, 248.0, mw, bh];
            sc.glass_card(br, 12.0);
            let ver_s = if verified { i18n::tr(l, "回收站已核验", "RB verified") } else { i18n::tr(l, "已入回收站", "Recycle Bin") };
            let ba_s = if let Some((bf, af)) = self.cleanup_c_before_after {
                let low_b = self.app_cfg.low_space_gb * 1024 * 1024 * 1024;
                let tag_ok = if bf < low_b && af >= low_b {
                    i18n::tr(l, " · 已脱离爆红！", " · Healthy!")
                } else {
                    ""
                };
                format!(" · C: {} → {}{tag_ok}", engine::fmt_bytes(bf), engine::fmt_bytes(af))
            } else {
                String::new()
            };
            let has_detail = !self.last_cleanup_paths.is_empty() || !skips.is_empty();
            let extra_reserve = if has_detail { 460.0 } else { 386.0 };
            sc.text(false, fit_single_line(&format!("✅ {mv} {} ({}){ba_s} · {ver_s}", i18n::tr(l, "项已处理", "processed"), engine::fmt_bytes(bytes)), (mw - extra_reserve).max(120.0), 11.8, false), br[0] + 16.0, br[1] + 10.0, (mw - extra_reserve).max(120.0), 11.8, true, sc.t.green_u, false);
            if has_blocks {
                let names: Vec<&str> = self.cleanup_blocking_apps.iter().map(|(_, n)| *n).collect();
                let exes: Vec<String> = self.cleanup_blocking_apps.iter().map(|(e, _)| e.clone()).collect();
                sc.text(false, fit_single_line(&format!("⚠ 检测到【{}】在后台托盘运行，退出后再重试", names.join(" / ")), (mw - 240.0).max(160.0), 10.8, false), br[0] + 16.0, br[1] + 36.0, (mw - 240.0).max(160.0), 10.8, false, sc.t.amber_u, false);
                sc.btn(false, [br[0] + br[2] - 196.0, br[1] + 34.0, 88.0, 24.0], i18n::tr(l, "安全退出", "Safe Quit"), 0, false, HitAction::GracefulCloseApps(exes));
                sc.btn(false, [br[0] + br[2] - 102.0, br[1] + 34.0, 88.0, 24.0], i18n::tr(l, "任务管理器", "Task Mgr"), 0, false, HitAction::OpenTaskManager);
            } else if !skips.is_empty() {
                let top_sk = skips.iter().take(10).map(|(p, r)| format!("{} ({})", Path::new(p).file_name().and_then(|s| s.to_str()).unwrap_or(p), r)).collect::<Vec<_>>().join("；");
                sc.text(false, format!("{}：{}", i18n::tr(l, "跳过原因", "Skip reason"), ellipsize_end(&top_sk, 110)), br[0] + 16.0, br[1] + 34.0, mw - 220.0, 10.6, false, sc.t.amber_u, false);
            }
            sc.btn(false, [br[0] + br[2] - 48.0, br[1] + 7.0, 36.0, 28.0], i18n::tr(l, "关", "X"), 0, false, HitAction::DismissCleanupReport);
            sc.btn(false, [br[0] + br[2] - 170.0, br[1] + 7.0, 116.0, 28.0], i18n::tr(l, "删错了？点我找回", "Undo in Bin"), 0, false, HitAction::OpenRecycleBin);
            let left_btn_x = if !self.is_elevated && !skips.is_empty() {
                sc.btn(false, [br[0] + br[2] - 274.0, br[1] + 7.0, 98.0, 28.0], i18n::tr(l, "管理员重试", "Retry Admin"), 1, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "以管理员权限重启", "Relaunch as Administrator").into(),
                    line1: i18n::tr(l, "将弹出系统确认框，允许后可清理需要更高权限的缓存。", "Triggers Windows UAC for elevated cleanup and fast reads.").into(),
                    line2: String::new(),
                    label: i18n::tr(l, "继续开启", "Elevate").into(),
                    danger: false,
                    action: Box::new(HitAction::RelaunchAdminMft),
                });
                br[0] + br[2] - 280.0
            } else {
                sc.btn(false, [br[0] + br[2] - 268.0, br[1] + 7.0, 92.0, 28.0], i18n::tr(l, "分享战绩", "Share Card"), 1, false, HitAction::OpenBentoStudio);
                br[0] + br[2] - 274.0
            };
            if has_detail {
                sc.btn(false, [left_btn_x - 68.0, br[1] + 7.0, 68.0, 28.0], i18n::tr(l, "本次明细", "Details"), 0, false, HitAction::ShowLastCleanupDetails);
            }
            256.0 + bh
        } else {
            250.0
        };

        let c2 = [mx, c2_top, mw, (log_h - c2_top - 60.0).max(180.0)];
        sc.glass_card(c2, 18.0);
        let px = c2[0] + 20.0;
        let pw = c2[2] - 40.0;
        let list_top = c2[1] + 56.0;
        let list_bot = c2[1] + c2[3] - 12.0;
        sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
        sc.divider(false, px, list_top - 1.0, pw);
        if self.cache_busy || self.orphans_busy || self.domestic_busy { sc.shimmer(px, list_top - 2.0, pw, time); }

        match self.clean_sub {
            CleanSub::Domestic => {
                let safe_sum: u64 = self.domestic_apps.iter().filter(|d| d.tier == everyday_helpers::AppTierKind::SafeCache).map(|d| d.bytes).sum();
                let safe_cnt = self.domestic_apps.iter().filter(|d| d.tier == everyday_helpers::AppTierKind::SafeCache).count();
                let hdr_dom = if safe_cnt > 0 {
                    if i18n::is_en(l) {
                        format!("{} safe caches ({}) · chats & logins locked", safe_cnt, engine::fmt_bytes(safe_sum))
                    } else {
                        format!("发现 {safe_cnt} 项纯缓存（共 {}）· 聊天记录与登录态已硬锁保护", engine::fmt_bytes(safe_sum))
                    }
                } else {
                    i18n::tr(l, "国内外应用专清（微信/QQ/飞书/剪映/Discord/Telegram/Spotify/X + 通用内核）", "App Cleaner (WeChat/Discord/Telegram/Spotify/X + Electron/WebView2 caches)").into()
                };
                let bx_r = c2[0] + c2[2] - 20.0;
                let batch_w = if safe_cnt > 0 { if i18n::is_en(l) { 126.0 } else { 116.0 } } else { 0.0 };
                let rescan_w = 88.0;
                sc.text(false, fit_single_line(&hdr_dom, (pw - rescan_w - batch_w - 26.0).max(140.0), 11.8, false), px, c2[1] + 19.0, (pw - rescan_w - batch_w - 26.0).max(140.0), 11.8, safe_cnt > 0, if safe_cnt > 0 { sc.t.green_u } else { sc.t.fg2 }, false);
                sc.btn(false, [bx_r - rescan_w, c2[1] + 13.0, rescan_w, 30.0], if self.domestic_busy { "..." } else { i18n::tr(l, "重新扫描", "Rescan") }, 0, false, HitAction::ScanDomesticApps);
                if safe_cnt > 0 {
                    sc.btn(false, [bx_r - rescan_w - batch_w - 8.0, c2[1] + 13.0, batch_w, 30.0], i18n::tr(l, "回收全部纯缓存", "Clean Safe"), 1, false, HitAction::AskRecycleDomesticSafe);
                }
                let row_h = 60.0;
                self.scroll_max = (self.domestic_apps.len() as f32 * row_h + 12.0 - sc.list_clip[3]).max(0.0);
                if self.domestic_apps.is_empty() && !self.domestic_busy {
                    sc.text(true, i18n::tr(l, "当前未在常见目录检测到微信/QQ/飞书/剪映/夸克数据。", "No WeChat/QQ/Feishu/Jianying/Quark folders found in default locations."), px, list_top + 20.0, pw, 12.5, false, sc.t.fg2, false);
                }
                for (i, d) in self.domestic_apps.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let (fg, bg, badge) = match d.tier {
                        everyday_helpers::AppTierKind::SafeCache => (sc.t.green_u, rgba(52, 199, 89, 0.16), i18n::tr(l, "纯缓存", "Cache")),
                        everyday_helpers::AppTierKind::ReviewMedia => (sc.t.amber_u, rgba(255, 159, 10, 0.18), i18n::tr(l, "自查媒体", "Review")),
                        everyday_helpers::AppTierKind::LockedChat => (sc.t.fg3, sc.t.track, i18n::tr(l, "已硬锁", "Locked")),
                    };
                    sc.pill(true, px, ry + 19.0, 62.0, 22.0, badge, fg, bg, [0.0; 4]);
                    let lbl = if i18n::is_en(l) { d.label_en.as_str() } else { d.label_zh.as_str() };
                    let tw = (pw - 320.0).max(120.0);
                    sc.text(true, fit_single_line(&format!("{lbl} ({} {})", d.files, i18n::tr(l, "个文件", "files")), tw, 13.0, false), px + 70.0, ry + 10.0, tw, 13.0, true, sc.t.fg1, false);
                    sc.text(true, ellipsize_head(&d.path, (tw / 6.6).max(20.0) as usize), px + 70.0, ry + 31.0, tw, 11.0, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], d.path.clone(), lbl.to_string(), Some(format!("{} · {}", d.app, engine::fmt_bytes(d.bytes))), false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.text(true, engine::fmt_bytes(d.bytes), bx_end - 230.0, ry + 20.0, 82.0, 12.6, true, sc.t.fg1, true);
                    sc.btn(true, [bx_end - 140.0, ry + 15.0, 52.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(d.path.clone()));
                    match d.tier {
                        everyday_helpers::AppTierKind::SafeCache => {
                            sc.btn(true, [bx_end - 80.0, ry + 15.0, 80.0, 29.0], i18n::tr(l, "清进回收站", "Recycle"), 3, false, HitAction::AskRecycleSingle { path: d.path.clone(), action: "clean_children".into(), label: lbl.into(), tag: "domestic" });
                        }
                        everyday_helpers::AppTierKind::ReviewMedia => {
                            sc.pill(true, bx_end - 80.0, ry + 18.0, 80.0, 22.0, i18n::tr(l, "点打开自查", "Inspect"), sc.t.amber_u, rgba(255, 159, 10, 0.14), [0.0; 4]);
                        }
                        everyday_helpers::AppTierKind::LockedChat => {
                            sc.pill(true, bx_end - 80.0, ry + 18.0, 80.0, 22.0, i18n::tr(l, "永久保护", "Protected"), sc.t.green_u, rgba(52, 199, 89, 0.12), [0.0; 4]);
                        }
                    }
                }
            }
            CleanSub::Caches => {
                if let Some(sub_parent) = &self.cache_sub_parent {
                    let sub_sel_b: u64 = self.cache_sub_items.iter().filter(|it| self.cache_sub_selected.contains(&it.path)).map(|it| it.size_bytes).sum();
                    sc.text(false, format!("{}{}", i18n::tr(l, "内部明细：", "Inside: "), ellipsize_head(sub_parent, 54)), px, c2[1] + 19.0, pw - 290.0, 12.5, true, sc.t.blue_u, false);
                    sc.btn(false, [c2[0] + c2[2] - 116.0, c2[1] + 13.0, 96.0, 30.0], i18n::tr(l, "‹ 返回缓存表", "‹ Back"), 0, false, HitAction::CloseCacheSub);
                    if sub_sel_b > 0 {
                        sc.btn(false, [c2[0] + c2[2] - 266.0, c2[1] + 13.0, 142.0, 30.0], &format!("{} ({})", i18n::tr(l, "回收所选", "Recycle"), engine::fmt_bytes(sub_sel_b)), 2, false, HitAction::AskRecycleCacheSubSelected);
                    }
                    let row_h = 54.0;
                    self.scroll_max = (self.cache_sub_items.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                    for (i, it) in self.cache_sub_items.iter().enumerate() {
                        let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                        if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                        if i > 0 { sc.divider(true, px, ry, pw); }
                        let checked = self.cache_sub_selected.contains(&it.path);
                        sc.checkbox(px, ry + 18.0, checked, HitAction::ToggleCacheSubSelect(it.path.clone()));
                        sc.text(true, it.name.clone(), px + 28.0, ry + 8.0, pw - 340.0, 12.8, true, sc.t.fg1, false);
                        sc.text(true, it.path.clone(), px + 28.0, ry + 28.0, pw - 340.0, 11.5, false, sc.t.fg3, false);
                        sc.row_ctx([px, ry, pw, row_h], it.path.clone(), it.name.clone(), None, true);
                        let bx_end = c2[0] + c2[2] - 28.0;
                        if self.is_safe_ui(&it.path) {
                            sc.btn(true, [bx_end - 60.0, ry + 12.0, 60.0, 28.0], i18n::tr(l, "回收站", "Bin"), 3, false, HitAction::AskRecycleSingle { path: it.path.clone(), action: if it.is_dir { "clean_children" } else { "clean_file" }.into(), label: it.name.clone(), tag: "caches" });
                        }
                        sc.btn(true, [bx_end - 116.0, ry + 12.0, 50.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                        sc.btn(true, [bx_end - 172.0, ry + 12.0, 50.0, 28.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(it.path.clone()));
                        sc.text(true, engine::fmt_bytes(it.size_bytes), bx_end - 266.0, ry + 18.0, 84.0, 12.8, true, sc.t.fg1, true);
                    }
                    return;
                }

                let compact_c = pw < 720.0;
                let w_f0 = if compact_c { 34.0 } else { 42.0 };
                let w_f1 = if compact_c { 54.0 } else { 58.0 };
                let w_f2 = if compact_c { 52.0 } else { 56.0 };
                let w_f3 = if compact_c { 54.0 } else { 56.0 };
                let w_f4 = if compact_c { 44.0 } else { 48.0 };
                let w_f5 = if compact_c { 52.0 } else { 54.0 };
                let w_f6 = if compact_c { 58.0 } else { 58.0 };
                sc.seg_bar(px, c2[1] + 13.0, 30.0, &[
                    (i18n::tr_cache_filter(l, 0), w_f0, self.cache_filter == CacheFilter::All, HitAction::SetCacheFilter(CacheFilter::All)),
                    (i18n::tr_cache_filter(l, 1), w_f1, self.cache_filter == CacheFilter::L1, HitAction::SetCacheFilter(CacheFilter::L1)),
                    (i18n::tr_cache_filter(l, 2), w_f2, self.cache_filter == CacheFilter::L2, HitAction::SetCacheFilter(CacheFilter::L2)),
                    (i18n::tr_cache_filter(l, 3), w_f3, self.cache_filter == CacheFilter::System, HitAction::SetCacheFilter(CacheFilter::System)),
                    (i18n::tr_cache_filter(l, 4), w_f4, self.cache_filter == CacheFilter::App, HitAction::SetCacheFilter(CacheFilter::App)),
                    (i18n::tr_cache_filter(l, 5), w_f5, self.cache_filter == CacheFilter::Dev, HitAction::SetCacheFilter(CacheFilter::Dev)),
                    (i18n::tr_cache_filter(l, 6), w_f6, self.cache_filter == CacheFilter::Migrate, HitAction::SetCacheFilter(CacheFilter::Migrate)),
                ]);
                let mut bx_cur = c2[0] + c2[2] - 20.0;
                let w_clr = if compact_c { 44.0 } else { 50.0 };
                bx_cur -= w_clr;
                sc.btn(false, [bx_cur, c2[1] + 13.0, w_clr, 30.0], i18n::tr(l, "清空", "None"), 0, false, HitAction::SelectCachesPreset(0));
                bx_cur -= 6.0;
                let w_all = if compact_c { 64.0 } else { 66.0 };
                bx_cur -= w_all;
                sc.btn(false, [bx_cur, c2[1] + 13.0, w_all, 30.0], i18n::tr(l, "全选可清", "All Safe"), 0, false, HitAction::SelectCachesPreset(2));
                bx_cur -= 6.0;
                let w_safe = if compact_c { 64.0 } else { 68.0 };
                bx_cur -= w_safe;
                sc.btn(false, [bx_cur, c2[1] + 13.0, w_safe, 30.0], i18n::tr(l, "选安全项", "Safe"), 0, false, HitAction::SelectCachesPreset(1));
                bx_cur -= 6.0;
                let age_lbl = if self.cache_age7 { i18n::tr(l, "✓ ≥7天", "✓ ≥7d") } else { i18n::tr(l, "全部新旧", "All Age") };
                let w_age = if compact_c { 68.0 } else { 76.0 };
                bx_cur -= w_age;
                sc.btn(false, [bx_cur, c2[1] + 13.0, w_age, 30.0], age_lbl, 0, self.cache_age7, HitAction::ToggleCacheAge7);

                let q_low = self.cache_search.trim().to_lowercase();
                let visible: Vec<(usize, &CacheEntry)> = self.caches.iter().enumerate().filter(|(_, c)| {
                    let tab_ok = match self.cache_filter {
                        CacheFilter::All => true,
                        CacheFilter::L1 => c.risk == "L1",
                        CacheFilter::L2 => c.risk != "L1",
                        CacheFilter::System => c.category == "system",
                        CacheFilter::App => c.category == "app",
                        CacheFilter::Dev => c.category == "dev",
                        CacheFilter::Migrate => c.action == "migrate_candidate" || c.reason.contains("搬") || (c.size_bytes >= 500 * 1024 * 1024 && c.path.to_lowercase().starts_with("c:")),
                    };
                    let q_ok = q_low.is_empty() || c.name.to_lowercase().contains(&q_low) || c.path.to_lowercase().contains(&q_low) || c.reason.to_lowercase().contains(&q_low);
                    tab_ok && q_ok
                }).collect();

                // Sub-toolbar inside scrollable cache list: multi-drive toggles + cache search + powercfg hint
                let mut d_bar_x = px;
                let drv_bar_y = list_top + 6.0 - snap_scroll;
                let has_drv_strip = true;
                if has_drv_strip && drv_bar_y + 26.0 >= list_top - 4.0 && drv_bar_y <= list_bot + 4.0 {
                    sc.btn(true, [d_bar_x, drv_bar_y, 58.0, 24.0], i18n::tr(l, "全部盘", "All"), 0, self.cache_drives_sel.is_empty(), HitAction::SetCacheDriveC(false));
                    d_bar_x += 64.0;
                    for d in self.drives.iter().take(5) {
                        let on = self.cache_drives_sel.contains(&d.drive.to_uppercase());
                        let bw = 42.0;
                        sc.btn(true, [d_bar_x, drv_bar_y, bw, 24.0], &d.drive, 0, on, HitAction::ToggleCacheDrive(d.drive.clone()));
                        d_bar_x += bw + 5.0;
                    }
                    let sr_x = (d_bar_x + 10.0).max(px + 200.0);
                    let adv_w = 114.0;
                    let sr_w = (c2[0] + c2[2] - 28.0 - adv_w - 8.0 - sr_x).clamp(110.0, 320.0);
                    sc.text_input(true, [sr_x, drv_bar_y, sr_w, 24.0], FocusField::CacheSearch, &self.cache_search, i18n::tr(l, "搜垃圾名或路径 (Ctrl+F)", "Filter caches (Ctrl+F)..."), false, self.input.caret_bytes);
                    sc.btn(true, [c2[0] + c2[2] - 28.0 - adv_w, drv_bar_y, adv_w, 24.0], i18n::tr(l, "系统大户顾问 ›", "System Advisor ›"), 0, false, HitAction::JumpHealth);
                }
                let row_y0 = list_top + 36.0;
                let row_h = 60.0;
                self.scroll_max = (36.0 + visible.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                if visible.is_empty() && !self.cache_busy {
                    sc.text(true, i18n::tr(l, "未发现匹配缓存项，点击右上角「一键扫垃圾」开始全量扫描。", "No matching caches. Click Scan All to start."), px, row_y0 + 20.0, pw, 13.0, false, sc.t.fg2, false);
                }
                for (vi, (orig_idx, c)) in visible.iter().enumerate() {
                    let ry = sc.snap(row_y0 + vi as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if vi > 0 { sc.divider(true, px, ry, pw); }
                    if c.action == "inspect_only" || c.action == "migrate_candidate" {
                        sc.pill(true, px - 2.0, ry + 20.0, 22.0, 20.0, i18n::tr(l, "保", "P"), sc.t.fg3, sc.t.track, [0.0; 4]);
                    } else {
                        sc.checkbox(px, ry + 21.0, c.selected, HitAction::ToggleCache(*orig_idx));
                    }
                    let (rcol, rbg, rlbl) = match c.risk.as_str() {
                        "L1" => (sc.t.green_u, rgba(52, 199, 89, 0.16), i18n::tr(l, "安全", "Safe")),
                        "L3" => (sc.t.red_u, rgba(255, 59, 48, 0.16), i18n::tr(l, "别删", "Keep")),
                        _ => (sc.t.amber_u, rgba(255, 159, 10, 0.18), i18n::tr(l, "确认", "Check")),
                    };
                    sc.pill(true, px + 26.0, ry + 19.0, 42.0, 22.0, rlbl, rcol, rbg, [0.0; 4]);
                    let tw = (pw - 390.0).max(150.0);
                    sc.text(true, fit_single_line(&i18n::tr_rule_text_en(l, &c.name), tw, 13.0, false), px + 74.0, ry + 10.0, tw, 13.0, true, sc.t.fg1, false);
                    sc.text(true, fit_single_line(&format!("{} · {}", i18n::tr_rule_text_en(l, &c.reason), c.path), tw, 11.5, false), px + 74.0, ry + 31.0, tw, 11.5, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], c.path.clone(), c.name.clone(), Some(format!("{} · {}", c.name, c.reason)), true);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.btn(true, [bx_end - 50.0, ry + 15.0, 50.0, 29.0], i18n::tr(l, "忽略", "Skip"), 0, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "确认加入永久白名单", "Add to Protection Whitelist").into(),
                        line1: c.path.clone(),
                        line2: i18n::tr(l, "加入后此目录将被永久跳过。", "Future scans & cleanups will ignore this path.").into(),
                        label: i18n::tr(l, "确认忽略", "Ignore").into(),
                        danger: false,
                        action: Box::new(HitAction::ExcludePathQuick(c.path.clone())),
                    });
                    if c.action == "migrate_candidate" {
                        sc.btn(true, [bx_end - 122.0, ry + 15.0, 66.0, 29.0], i18n::tr(l, "去搬家", "Migrate"), 1, false, HitAction::SelectAppForMig { name: c.name.clone(), path: c.path.clone() });
                    } else if c.category == "dev" {
                        sc.btn(true, [bx_end - 122.0, ry + 15.0, 66.0, 29.0], i18n::tr(l, "改位置", "Move Dir"), 0, false, HitAction::MigSub(MigSub::EnvVars));
                    } else if c.action == "inspect_only" {
                        sc.btn(true, [bx_end - 122.0, ry + 15.0, 66.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(c.path.clone()));
                    } else {
                        sc.btn(true, [bx_end - 122.0, ry + 15.0, 66.0, 29.0], i18n::tr(l, "看子项", "Items"), 0, false, HitAction::InspectCacheSub { path: c.path.clone(), action: c.action.clone() });
                    }
                    sc.btn(true, [bx_end - 180.0, ry + 15.0, 52.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(c.path.clone()));
                    sc.text(true, engine::fmt_bytes(c.size_bytes), bx_end - 278.0, ry + 21.0, 88.0, 13.0, true, if c.risk == "L1" { sc.t.blue_u } else { sc.t.fg1 }, true);
                }
            }
            CleanSub::Orphans => {
                let picked_b: u64 = self.orphans.iter().filter(|o| o.selected).map(|o| o.size_bytes).sum();
                sc.text(false, format!("{} ({} · {:.0} ms)", i18n::tr(l, "疑似已卸载软件残留文件夹", "Possible leftovers from uninstalled apps"), self.orphans.len(), self.orphans_ms), px, c2[1] + 20.0, pw - 240.0, 12.0, false, sc.t.fg2, false);
                let bx_r = c2[0] + c2[2] - 20.0;
                if picked_b > 0 {
                    sc.btn(false, [bx_r - 134.0, c2[1] + 14.0, 134.0, 30.0], &format!("{} ({})", i18n::tr(l, "回收所选", "Recycle"), engine::fmt_bytes(picked_b)), 2, false, HitAction::AskRecycleOrphans);
                }
                sc.btn(false, [bx_r - if picked_b > 0 { 244.0 } else { 104.0 }, c2[1] + 14.0, 104.0, 30.0], if self.orphans_busy { "..." } else { i18n::tr(l, "重新排查残留", "Rescan") }, 1, false, HitAction::ScanOrphans);

                let row_h = 60.0;
                self.scroll_max = (self.orphans.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                if self.orphans.is_empty() && !self.orphans_busy {
                    sc.text(true, i18n::tr(l, "未发现 ≥ 30 MB 的疑似卸载残留目录，很清爽！", "No ≥30 MB leftover folders found!"), px, list_top + 20.0, pw, 13.0, false, sc.t.fg2, false);
                }
                for (i, o) in self.orphans.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    sc.checkbox(px, ry + 21.0, o.selected, HitAction::ToggleOrphan(i));
                    sc.pill(true, px + 26.0, ry + 19.0, 46.0, 22.0, i18n::tr(l, "先看", "Check"), sc.t.amber_u, rgba(255, 159, 10, 0.18), [0.0; 4]);
                    let disp_name = i18n::tr_rule_text_en(l, &o.name);
                    let tw = (pw - 438.0).max(120.0);
                    sc.text(true, fit_single_line(&disp_name, tw, 13.0, false), px + 78.0, ry + 10.0, tw, 13.0, true, sc.t.fg1, false);
                    sc.text(true, fit_single_line(&format!("{} · {}", ellipsize_head(&o.path, 38), i18n::tr_rule_text_en(l, &o.reason)), tw, 11.0, false), px + 78.0, ry + 31.0, tw, 11.0, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], o.path.clone(), disp_name, None, true);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.btn(true, [bx_end - 74.0, ry + 15.0, 74.0, 29.0], i18n::tr(l, "先存 7 天", "Hold 7d"), 1, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "先移入 7 天暂存箱观察", "Move to 7-Day Hold Box").into(),
                        line1: o.path.clone(),
                        line2: i18n::tr(l, "不直接删除，观察 7 天确认软件无异常后再彻底清理，随时可放回。", "Reversible for 7 days; restore instantly if any app misses it.").into(),
                        label: i18n::tr(l, "移入暂存箱", "Hold 7d").into(),
                        danger: false,
                        action: Box::new(HitAction::QuarantineNow { path: o.path.clone(), reason: o.reason.clone() }),
                    });
                    let keep_w = if i18n::is_en(l) { 46.0 } else { 64.0 };
                    sc.btn(true, [bx_end - 80.0 - keep_w, ry + 15.0, keep_w, 29.0], i18n::tr(l, "我还在用", "Keep"), 0, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "加入永久保护名单（不再提示）", "Keep & Ignore Permanently").into(),
                        line1: o.path.clone(),
                        line2: i18n::tr(l, "标记为正在使用后，以后扫描与清理都会自动跳过。", "Added to whitelist so future scans skip it automatically.").into(),
                        label: i18n::tr(l, "确认保留", "Keep").into(),
                        danger: false,
                        action: Box::new(HitAction::ExcludePathQuick(o.path.clone())),
                    });
                    sc.btn(true, [bx_end - 128.0 - keep_w, ry + 15.0, 42.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(o.path.clone()));
                    sc.btn(true, [bx_end - 178.0 - keep_w, ry + 15.0, 44.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(o.path.clone()));
                    sc.text(true, engine::fmt_bytes(o.size_bytes), bx_end - 266.0 - keep_w, ry + 21.0, 78.0, 12.6, true, sc.t.fg1, true);
                }
            }
            CleanSub::Archive => {
                let prof = std::env::var("USERPROFILE").unwrap_or_default();
                let dl = if !prof.is_empty() { format!("{prof}\\Downloads") } else { String::new() };
                let dk = if !prof.is_empty() { format!("{prof}\\Desktop") } else { String::new() };
                let shown_arch: Vec<&extras::ArchiveMove> = self.archive_preview.iter().filter(|m| self.archive_cat_filter.is_none_or(|c| c == m.category)).collect();
                let sel_arch_cnt = shown_arch.iter().filter(|m| !self.archive_excluded.contains(&m.src)).count();

                sc.text_input(false, [px, c2[1] + 12.0, pw - 446.0, 32.0], FocusField::ArchiveDir, &self.archive_dir, i18n::tr(l, "输入待整理文件夹路径", "Folder to organize..."), false, self.input.caret_bytes);
                let bx_r = c2[0] + c2[2] - 20.0;
                sc.btn(false, [bx_r - 118.0, c2[1] + 12.0, 118.0, 32.0], &format!("{} ({sel_arch_cnt})", i18n::tr(l, "归档所选", "Archive")), 1, false, HitAction::AskExecuteArchive);
                sc.btn(false, [bx_r - 204.0, c2[1] + 12.0, 80.0, 32.0], i18n::tr(l, "刷新预览", "Refresh"), 0, false, HitAction::PreviewArchive);
                sc.btn(false, [bx_r - 272.0, c2[1] + 12.0, 62.0, 32.0], i18n::tr(l, "浏览", "Browse"), 0, false, HitAction::BrowseInto(FocusField::ArchiveDir));
                if !dk.is_empty() {
                    sc.btn(false, [bx_r - 336.0, c2[1] + 12.0, 58.0, 32.0], i18n::tr(l, "桌面", "Desk"), 0, self.archive_dir == dk, HitAction::SetArchivePreset(dk));
                    sc.btn(false, [bx_r - 400.0, c2[1] + 12.0, 58.0, 32.0], i18n::tr(l, "下载", "DL"), 0, self.archive_dir == dl, HitAction::SetArchivePreset(dl));
                }

                let extra_bar_y = list_top + 6.0;
                let mut cx = px;
                let cnt_cat = |k: &str| self.archive_preview.iter().filter(|m| m.category == k).count();
                let arch_lbl = |zh: &'static str, key: &'static str| if i18n::is_en(l) { i18n::tr_archive_cat(l, key) } else { zh };
                let cat_tabs: [(String, Option<&'static str>); 7] = [
                    (format!("{} ({})", i18n::tr(l, "全部", "All"), self.archive_preview.len()), None),
                    (format!("{} ({})", arch_lbl("文档", "01_文档资料"), cnt_cat("01_文档资料")), Some("01_文档资料")),
                    (format!("{} ({})", arch_lbl("安装包", "02_安装包"), cnt_cat("02_安装包")), Some("02_安装包")),
                    (format!("{} ({})", arch_lbl("压缩包", "03_压缩包"), cnt_cat("03_压缩包")), Some("03_压缩包")),
                    (format!("{} ({})", arch_lbl("图片影音", "04_图片影音"), cnt_cat("04_图片影音")), Some("04_图片影音")),
                    (format!("{} ({})", arch_lbl("代码数据", "05_代码与数据"), cnt_cat("05_代码与数据")), Some("05_代码与数据")),
                    (format!("{} ({})", arch_lbl("其它", "06_其它"), cnt_cat("06_其它")), Some("06_其它")),
                ];
                let age_btn_lbl = match self.archive_min_age_days {
                    0 => i18n::tr(l, "全部时间", "Any Age"),
                    7 => "≥7d",
                    30 => "≥30d",
                    _ => "≥90d",
                };
                let next_age = match self.archive_min_age_days { 0 => 7, 7 => 30, 30 => 90, _ => 0 };
                let age_w = est_text_w(age_btn_lbl, 11.0) + 14.0;
                for (lbl, cat) in &cat_tabs {
                    let bw = est_text_w(lbl, 11.0) + 14.0;
                    if cx + bw <= bx_r - 134.0 - age_w {
                        sc.btn(true, [cx, extra_bar_y, bw, 25.0], lbl, 0, self.archive_cat_filter == *cat, HitAction::SetArchiveCat(*cat));
                    }
                    cx += bw + 5.0;
                }
                sc.btn(true, [bx_r - 128.0 - age_w, extra_bar_y, age_w, 25.0], age_btn_lbl, 0, self.archive_min_age_days > 0, HitAction::SetArchiveMinAge(next_age));
                sc.btn(true, [bx_r - 122.0, extra_bar_y, 56.0, 25.0], i18n::tr(l, "全选", "All"), 0, false, HitAction::SelectArchivePreset(1));
                sc.btn(true, [bx_r - 60.0, extra_bar_y, 60.0, 25.0], i18n::tr(l, "全不选", "None"), 0, false, HitAction::SelectArchivePreset(0));

                let list_y0 = list_top + 38.0;
                let row_h = 52.0;
                self.scroll_max = (38.0 + shown_arch.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                if shown_arch.is_empty() {
                    sc.text(true, i18n::tr(l, "当前目录下没有匹配分类的散落文件（遇同名自动改名 `文件名 (1).ext`，绝不覆盖）。", "No loose files match this filter (duplicates auto-rename without overwrite)."), px, list_y0 + 16.0, pw, 13.0, false, sc.t.fg2, false);
                }
                for (i, mv) in shown_arch.iter().enumerate() {
                    let ry = sc.snap(list_y0 + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let checked = !self.archive_excluded.contains(&mv.src);
                    sc.checkbox(px, ry + 17.0, checked, HitAction::ToggleArchiveExclude(mv.src.clone()));
                    let fname = mv.src.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    sc.text(true, fit_single_line(&fname, (pw - 340.0).max(150.0), 13.0, false), px + 28.0, ry + 8.0, (pw - 340.0).max(150.0), 13.0, true, sc.t.fg1, false);
                    sc.text(true, fit_single_line(&format!("→ {}", mv.dst.display()), (pw - 250.0).max(160.0), 11.0, false), px + 28.0, ry + 28.0, (pw - 250.0).max(160.0), 11.0, false, sc.t.fg3, false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.text(true, engine::fmt_bytes(mv.size_bytes), bx_end - 90.0, ry + 17.0, 86.0, 12.5, true, sc.t.fg1, true);
                    sc.pill(true, bx_end - 200.0, ry + 15.0, 96.0, 22.0, i18n::tr_archive_cat(l, mv.category), sc.t.blue_u, rgba(0, 122, 255, 0.12), [0.0; 4]);
                }
            }
            CleanSub::DeepFind => {
                let bx_r = c2[0] + c2[2] - 20.0;
                let (cnt_all, tot_gb, ms_s) = if let Some(st) = &self.heur_stats {
                    (st.findings.len(), st.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0), format!("{:.0} ms", st.elapsed_ms))
                } else {
                    (0, 0.0, "—".into())
                };
                let df_head = if mw < 780.0 {
                    i18n::tr(l, "深查", "Deep Find")
                } else {
                    i18n::tr(l, "自动深查全盘缓存与旧残留", "Auto Deep Find (All Drives)")
                };
                let (rp_cnt, _, _) = self.rulepack_summary;
                let rp_lbl = if mw < 780.0 {
                    format!("{} ({rp_cnt})", i18n::tr(l, "规则", "Rules"))
                } else {
                    format!("{} ({rp_cnt})", i18n::tr(l, "规则设置", "Rules"))
                };
                let rp_w = if mw < 780.0 { 88.0 } else { 108.0 };
                let ds_w = if mw < 780.0 { 92.0 } else { 104.0 };
                let wa_w = if mw < 780.0 { 74.0 } else { 88.0 };
                sc.text(false, fit_single_line(&format!("{df_head} ({cnt_all} · {tot_gb:.1} GB · {ms_s})"), (pw - rp_w - ds_w - wa_w - 32.0).max(120.0), 12.0, false), px, c2[1] + 18.0, (pw - rp_w - ds_w - wa_w - 32.0).max(120.0), 12.0, false, sc.t.fg2, false);
                sc.btn(false, [bx_r - rp_w - ds_w - wa_w - 16.0, c2[1] + 12.0, wa_w, 30.0], i18n::tr(l, "规则审计", "Audit"), 0, false, HitAction::PreviewWinappRules);
                sc.btn(false, [bx_r - rp_w - ds_w - 8.0, c2[1] + 12.0, rp_w, 30.0], &rp_lbl, 0, false, HitAction::OpenRulepackModal);
                sc.btn(false, [bx_r - ds_w, c2[1] + 12.0, ds_w, 30.0], if self.heur_busy { i18n::tr(l, "查找中...", "Scanning...") } else { i18n::tr(l, "开始深查", "Deep Scan") }, 1, false, HitAction::ScanHeuristic);

                let extra_bar_y = list_top + 6.0;
                let mut fx = px;
                for (fid, flbl) in [
                    (0u8, i18n::tr(l, "全部", "All")),
                    (1u8, i18n::tr(l, "很像垃圾", "Likely Junk")),
                    (2u8, i18n::tr(l, "待确认", "Review")),
                    (3u8, i18n::tr(l, "旧重复缓存", "Old Copies")),
                ] {
                    let bw = est_text_w(flbl, 11.0) + 18.0;
                    sc.btn(true, [fx, extra_bar_y, bw, 25.0], flbl, 0, self.heur_filter == fid, HitAction::SetHeuristicFilter(fid));
                    fx += bw + 6.0;
                }

                let shown: Vec<(usize, &heuristic::HeuristicFinding)> = self.heur_stats.as_ref().map(|st| {
                    st.findings.iter().enumerate().filter(|(_, f)| match self.heur_filter {
                        1 => f.score >= 65,
                        2 => (35..65).contains(&f.score),
                        3 => f.ghost_twin,
                        _ => true,
                    }).collect()
                }).unwrap_or_default();

                let list_y0 = list_top + 38.0;
                let row_h = 62.0;
                self.scroll_max = (38.0 + shown.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                if self.heur_busy {
                    sc.shimmer(px, list_top - 2.0, pw, time);
                }
                if shown.is_empty() && !self.heur_busy {
                    sc.text(true, i18n::tr(l, "点右上「开始深查」：会自动帮你在所有盘里找出容易漏掉的旧缓存、软件升级残留和重复缓存（不会直接删，可先安全存 7 天）。", "Click Deep Scan to discover updaters, upgrade leftovers & old caches across all drives (never auto-deleted)."), px, list_y0 + 18.0, pw, 12.2, false, sc.t.fg2, false);
                }
                for (row_i, (orig_i, f)) in shown.iter().enumerate() {
                    let ry = sc.snap(list_y0 + row_i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if row_i > 0 { sc.divider(true, px, ry, pw); }
                    let (s_fg, s_bg) = if f.score >= 70 { (sc.t.green_u, rgba(52, 199, 89, 0.16)) } else if f.score >= 50 { (sc.t.amber_u, rgba(255, 159, 10, 0.18)) } else { (sc.t.blue_u, rgba(0, 122, 255, 0.14)) };
                    sc.pill(true, px, ry + 11.0, 40.0, 20.0, &format!("{}", f.score), s_fg, s_bg, [0.0; 4]);
                    let tw = (pw - 390.0).max(130.0);
                    let title_prefix = if f.ghost_twin { i18n::tr(l, "[旧缓存] ", "[Old] ") } else { "" };
                    sc.text(true, fit_single_line(&format!("{title_prefix}{}", f.path), tw, 12.4, false), px + 48.0, ry + 9.0, tw, 12.4, false, sc.t.fg1, false);
                    let ev_disp = if i18n::is_en(l) {
                        i18n::tr_heuristic_evidence(l, &f.evidence)
                    } else {
                        f.evidence
                            .replace("幽灵旧分身(落后 ", "旧的重复缓存（停更 ")
                            .replace("Electron/通用更新器缓存", "软件升级残留安装包")
                            .replace("升级残留 *.new/*.old", "升级后剩下的旧文件")
                            .replace("语义缓存目录名", "缓存文件夹")
                            .replace("无扩展名哈希块 ", "临时缓存数据占比 ")
                            .replace("再生后缀 ", "可重新生成文件 ")
                    };
                    sc.text(true, fit_single_line(&ev_disp, tw, 11.5, false), px + 48.0, ry + 32.0, tw, 11.5, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], f.path.clone(), Path::new(&f.path).file_name().and_then(|s| s.to_str()).unwrap_or(&f.path).to_string(), Some(ev_disp.clone()), true);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    let in_b = self.basket.iter().any(|b| b.path.eq_ignore_ascii_case(&f.path));
                    let f_name = Path::new(&f.path).file_name().and_then(|s| s.to_str()).unwrap_or(&f.path).to_string();
                    sc.text(true, engine::fmt_bytes(f.size_bytes), bx_end - 356.0, ry + 21.0, 74.0, 12.0, true, sc.t.fg1, true);
                    sc.btn(true, [bx_end - 274.0, ry + 16.0, 42.0, 28.0], if in_b { i18n::tr(l, "✓篮", "✓B") } else { i18n::tr(l, "+篮", "+B") }, 0, in_b, HitAction::AddToBasket { path: f.path.clone(), name: f_name, bytes: f.size_bytes, tag: "deepfind" });
                    sc.btn(true, [bx_end - 226.0, ry + 16.0, 46.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(f.path.clone()));
                    sc.btn(true, [bx_end - 174.0, ry + 16.0, 68.0, 28.0], i18n::tr(l, "帮我判断", "Ask AI"), 0, false, HitAction::JudgeHeuristic(*orig_i));
                    sc.btn(true, [bx_end - 100.0, ry + 16.0, 100.0, 28.0], i18n::tr(l, "先存 7 天", "Hold 7d"), 1, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "先挪到暂存箱放 7 天（很安全）", "Hold for 7 Days Safely").into(),
                        line1: f.path.clone(),
                        line2: format!("{} ({}) · {}", engine::fmt_bytes(f.size_bytes), ev_disp, i18n::tr(l, "不会直接删掉，7 天内软件如有异常可一键放回原位。", "Not deleted yet; restore instantly within 7 days.")),
                        label: i18n::tr(l, "先存起来", "Move to Box").into(),
                        danger: false,
                        action: Box::new(HitAction::QuarantineNow { path: f.path.clone(), reason: f.evidence.clone() }),
                    });
                }
            }
            CleanSub::Vault => {
                let bx_r = c2[0] + c2[2] - 20.0;
                let total_b: u64 = self.vault_items.iter().map(|i| i.bytes).sum();
                sc.text(false, fit_single_line(&format!("{} ({} · {})", i18n::tr(l, "暂存箱：先放 7 天，确定没事再彻底删", "Hold Box: keep 7 days before permanent delete"), self.vault_items.len(), engine::fmt_bytes(total_b)), (pw - 220.0).max(150.0), 12.0, false), px, c2[1] + 18.0, (pw - 220.0).max(150.0), 12.0, false, sc.t.fg2, false);
                sc.btn(false, [bx_r - 206.0, c2[1] + 12.0, 96.0, 30.0], i18n::tr(l, "刷新", "Refresh"), 0, false, HitAction::RefreshVault);
                sc.btn(false, [bx_r - 102.0, c2[1] + 12.0, 102.0, 30.0], i18n::tr(l, "清空已到期", "Purge Exp"), 3, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "永久清空已超过 7 天的文件", "Purge Expired Held Items").into(),
                    line1: i18n::tr(l, "只会清理暂存箱里已经放满 7 天的文件，别的文件不会动。", "Deletes ONLY expired items inside the 7-day Hold Box.").into(),
                    line2: String::new(),
                    label: i18n::tr(l, "确认清空", "Purge").into(),
                    danger: true,
                    action: Box::new(HitAction::PurgeExpiredVault),
                });

                let row_h = 60.0;
                self.scroll_max = (self.vault_items.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                if self.vault_items.is_empty() {
                    sc.text(true, i18n::tr(l, "这里还是空的。在「深度找垃圾」里点「先存 7 天」，大文件会安全放这里，软件用着没问题再来删。", "Empty. Click Hold 7d in Deep Find to test-remove big caches safely."), px, list_top + 20.0, pw, 12.5, false, sc.t.fg2, false);
                }
                for (vi, it) in self.vault_items.iter().enumerate() {
                    let ry = sc.snap(list_top + vi as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if vi > 0 { sc.divider(true, px, ry, pw); }
                    let is_purging = it.status == "purging";
                    let days = quarantine::remaining_days(it);
                    let dlbl = if is_purging {
                        i18n::tr(l, "清空中断", "Half-Del").to_string()
                    } else if days <= 0 {
                        i18n::tr(l, "已到期", "Expired").to_string()
                    } else {
                        format!("{} {days}d", i18n::tr(l, "剩", "Left"))
                    };
                    let (fg, bg) = if is_purging {
                        (sc.t.amber_u, rgba(255, 159, 10, 0.20))
                    } else if days <= 0 {
                        (sc.t.red_u, rgba(255, 59, 48, 0.16))
                    } else {
                        (sc.t.green_u, rgba(52, 199, 89, 0.14))
                    };
                    sc.pill(true, px, ry + 11.0, 62.0, 20.0, &dlbl, fg, bg, [0.0; 4]);
                    let tw = (pw - 350.0).max(140.0);
                    let sub_txt = if is_purging {
                        i18n::tr(l, "上次清空被中断（可能已半删），请继续彻底删除，勿恢复", "Previous purge interrupted — finish purging, do not restore")
                    } else {
                        &it.reason
                    };
                    sc.text(true, fit_single_line(&it.orig_path, tw, 12.5, false), px + 70.0, ry + 9.0, tw, 12.5, false, sc.t.fg1, false);
                    sc.text(true, fit_single_line(sub_txt, tw, 11.5, false), px + 70.0, ry + 32.0, tw, 11.5, false, if is_purging { sc.t.amber_u } else { sc.t.fg3 }, false);
                    sc.row_ctx([px, ry, pw, row_h], it.orig_path.clone(), Path::new(&it.orig_path).file_name().and_then(|s| s.to_str()).unwrap_or(&it.orig_path).to_string(), Some(it.reason.clone()), false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    sc.text(true, engine::fmt_bytes(it.bytes), bx_end - 270.0, ry + 20.0, 82.0, 12.2, true, sc.t.fg1, true);
                    if !is_purging {
                        sc.btn(true, [bx_end - 182.0, ry + 15.0, 90.0, 28.0], i18n::tr(l, "一键放回", "Restore"), 1, false, HitAction::RestoreVault(it.id.clone()));
                    }
                    sc.btn(true, [bx_end - 86.0, ry + 15.0, 86.0, 28.0], i18n::tr(l, "彻底删除", "Purge"), 3, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "确认彻底删除这一项", "Permanently Delete Item").into(),
                        line1: it.orig_path.clone(),
                        line2: format!("{} · {}", engine::fmt_bytes(it.bytes), i18n::tr(l, "删除后无法恢复，只删除暂存箱里的这一份。", "Irreversible. Removes only this held item.")),
                        label: i18n::tr(l, "彻底删除", "Purge").into(),
                        danger: true,
                        action: Box::new(HitAction::PurgeVault(it.id.clone())),
                    });
                }
            }
        }
    }

}

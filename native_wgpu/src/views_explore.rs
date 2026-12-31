//! Search, Large Files, Folder Tree & Duplicates view module.

use super::*;

impl App {
    pub(crate) fn view_explore(&mut self, sc: &mut Scene, mx: f32, mw: f32, log_h: f32, time: f32, snap_scroll: f32) {
        let l = self.lang.as_str();
        sc.text(false, i18n::tr(l, "文件整理", "Files & Dups"), mx, 26.0, 320.0, 25.0, true, sc.t.fg1, false);
        let top_sub = match self.exp_sub {
            ExpSub::Large => i18n::tr(l, "大文件：找出单个最占地方的文件（支持按冷文件时间筛选，默认隐藏游戏/软件）", "Large Files: biggest files with cold-file age filter (apps/games hidden by default)"),
            ExpSub::Dups => i18n::tr(l, "找重复：找出存了多份、一模一样的多余副本（每组自动留 1 份，默认跳过软件/游戏）", "Duplicates: identical extra copies wasting space (keeps ≥1 copy, skips apps/games by default)"),
            ExpSub::Similar => i18n::tr(l, "相似照片：视觉相似度匹配连拍/缩略重复图（默认仅扫 Pictures，绝不碰游戏素材）", "Similar Photos: perceptual dHash finder (Pictures only by default; game assets blocked)"),
            ExpSub::Hygiene => i18n::tr(l, "清卫生：安全排查空文件夹与失效快捷方式（自动跳过工程目录/软件/系统路径）", "Hygiene: safe empty folders & broken shortcuts (skips code, app & OS dirs)"),
            _ => i18n::tr(l, "搜文件：按文件名、后缀或最近修改时间快速查找全盘文件", "Search: find files by name, extension, or recent modified time"),
        };
        sc.text(false, fit_single_line(top_sub, (mw - 180.0).max(260.0), 12.2, false), mx, 60.0, (mw - 180.0).max(260.0), 12.2, false, sc.t.fg2, false);
        sc.btn(false, [mx + mw - 166.0, 34.0, 166.0, 30.0], i18n::tr(l, "看文件夹占用 ›", "Folder Sizes ›"), 0, false, HitAction::JumpOverviewDrill);

        let top_card = [mx, 96.0, mw, 102.0];
        sc.glass_card(top_card, 18.0);
        let px = top_card[0] + 20.0;
        let pw = top_card[2] - 40.0;

        let mut chip_w = 0.0_f32;
        let ex = top_card[0] + top_card[2] - 20.0;
        let mut roots: Vec<(String, String)> = vec![(i18n::tr(l, "全部盘", "All").into(), "ALL".into())];
        for d in &self.drives {
            roots.push((if i18n::is_en(l) { d.drive.clone() } else { format!("{} 盘", d.drive.trim_end_matches(':')) }, format!("{}\\", d.drive)));
        }
        if let Ok(prof) = std::env::var("USERPROFILE") {
            roots.push((i18n::tr(l, "下载", "DL").into(), format!("{prof}\\Downloads")));
            roots.push((i18n::tr(l, "桌面", "Desk").into(), format!("{prof}\\Desktop")));
        }
        let mut cx = ex;
        for (lbl, target) in roots.iter().rev().take(8) {
            let bw = est_text_w(lbl, 11.5) + 15.0;
            cx -= bw + 5.0;
            chip_w += bw + 5.0;
            sc.btn(false, [cx + 5.0, top_card[1] + 12.0, bw, 30.0], lbl, 0, self.exp_root.eq_ignore_ascii_case(target), HitAction::SetExpRoot(target.clone()));
        }
        sc.btn(false, [cx - 60.0, top_card[1] + 12.0, 56.0, 30.0], i18n::tr(l, "浏览", "Dir"), 0, false, HitAction::BrowseInto(FocusField::ExpRoot));
        sc.text_input(false, [px, top_card[1] + 12.0, (pw - chip_w - 68.0).max(140.0), 30.0], FocusField::ExpRoot, &self.exp_root, i18n::tr(l, "输入目录路径或选右侧盘符", "Enter folder path or pick a drive"), false, self.input.caret_bytes);

        let dup_tab = if self.dup_groups.is_empty() { i18n::tr(l, "找重复", "Dups").into() } else { format!("{} ({})", i18n::tr(l, "重复", "Dups"), self.dup_groups.len()) };
        let seg_w_exp = sc.seg_bar(px, top_card[1] + 54.0, 31.0, &[
            (i18n::tr(l, "大文件", "Large"), 58.0, self.exp_sub == ExpSub::Large, HitAction::ExpSub(ExpSub::Large)),
            (dup_tab.as_str(), 76.0, self.exp_sub == ExpSub::Dups, HitAction::ExpSub(ExpSub::Dups)),
            (i18n::tr(l, "相似图", "Photos"), 60.0, self.exp_sub == ExpSub::Similar, HitAction::ExpSub(ExpSub::Similar)),
            (i18n::tr(l, "搜文件", "Search"), 58.0, self.exp_sub == ExpSub::Search, HitAction::ExpSub(ExpSub::Search)),
            (i18n::tr(l, "清卫生", "Clean"), 58.0, self.exp_sub == ExpSub::Hygiene, HitAction::ExpSub(ExpSub::Hygiene)),
        ]);

        let right_x = px + seg_w_exp + 10.0;
        let compact_exp = ex - right_x < 390.0;
        if self.exp_sub == ExpSub::Search {
            let ext_reserve = if compact_exp { 148.0 } else { 306.0 };
            let iw = (ex - right_x - ext_reserve).max(96.0);
            sc.text_input(false, [right_x, top_card[1] + 54.0, iw, 31.0], FocusField::SearchQuery, &self.search_query, i18n::tr(l, "关键词 / 后缀", "Keyword / ext"), false, self.input.caret_bytes);
            if !compact_exp {
                let mut sx = right_x + iw + 6.0;
                for ext in [".mp4", ".iso", ".gguf"] {
                    sc.btn(false, [sx, top_card[1] + 54.0, 48.0, 31.0], ext, 0, self.search_query == ext, HitAction::RunSearch(ext.into()));
                    sx += 52.0;
                }
            }
            sc.btn(false, [ex - 140.0, top_card[1] + 54.0, 68.0, 31.0], if self.search_busy { "..." } else { i18n::tr(l, "搜索", "Go") }, 1, false, HitAction::RunSearch(self.search_query.clone()));
            sc.btn(false, [ex - 66.0, top_card[1] + 54.0, 66.0, 31.0], if self.index_busy { "..." } else { i18n::tr(l, "建索引", "Index") }, 0, false, HitAction::RebuildFileIndex);
        } else if self.exp_sub == ExpSub::Large {
            let mut tx = right_x;
            for mb in [50u64, 100, 200, 500] {
                let bw = if compact_exp { 50.0 } else { 62.0 };
                if tx + bw <= ex - 96.0 {
                    sc.btn(false, [tx, top_card[1] + 54.0, bw, 31.0], &format!("{mb}M"), 0, self.large_min_mb == mb, HitAction::SetLargeMin(mb));
                }
                tx += bw + 5.0;
            }
            sc.btn(false, [ex - 88.0, top_card[1] + 54.0, 88.0, 31.0], if self.large_busy { i18n::tr(l, "停止", "Stop") } else { i18n::tr(l, "扫大文件", "Scan") }, if self.large_busy { 3 } else { 1 }, false, if self.large_busy { HitAction::CancelScans } else { HitAction::ScanLarge });
        } else if self.exp_sub == ExpSub::Similar {
            if !compact_exp {
                sc.text(false, i18n::tr(l, "默认扫 Pictures（可在上方指定用户文件夹）", "Scans Pictures by default (or pick a folder above)"), right_x, top_card[1] + 61.0, (ex - right_x - 116.0).max(80.0), 11.2, false, sc.t.fg2, false);
            }
            sc.btn(false, [ex - 104.0, top_card[1] + 54.0, 104.0, 31.0], if self.sim_busy { i18n::tr(l, "扫描中...", "Scanning") } else { i18n::tr(l, "扫相似图", "Scan Photos") }, 1, false, HitAction::ScanSimilarPhotos);
        } else if self.exp_sub == ExpSub::Hygiene {
            if !compact_exp {
                sc.text(false, i18n::tr(l, "默认查桌面/下载/文档的空文件夹和坏快捷方式", "Scans Desktop/Downloads/Docs for empty dirs & broken .lnk"), right_x, top_card[1] + 61.0, (ex - right_x - 116.0).max(80.0), 11.2, false, sc.t.fg2, false);
            }
            sc.btn(false, [ex - 104.0, top_card[1] + 54.0, 104.0, 31.0], if self.hygiene_busy { i18n::tr(l, "扫描中...", "Scanning") } else { i18n::tr(l, "开始体检", "Scan Hygiene") }, 1, false, HitAction::ScanHygiene);
        } else if self.exp_sub == ExpSub::Tree {
            sc.btn(false, [ex - 96.0, top_card[1] + 54.0, 96.0, 31.0], if self.exp_tree_busy { i18n::tr(l, "停止", "Stop") } else { i18n::tr(l, "刷新目录树", "Refresh") }, if self.exp_tree_busy { 3 } else { 1 }, false, if self.exp_tree_busy { HitAction::CancelScans } else { HitAction::ExpDrill(self.exp_tree_path.clone()) });
        } else {
            let mut tx = right_x;
            let dup_btns: &[u64] = if compact_exp { &[5, 20, 50] } else { &[5, 20, 50, 100] };
            sc.text(false, i18n::tr(l, "最小：", "Min:"), tx, top_card[1] + 61.0, 38.0, 11.5, false, sc.t.fg2, false);
            tx += if i18n::is_en(l) { 28.0 } else { 38.0 };
            for &mb in dup_btns {
                let bw = if compact_exp { 42.0 } else { 46.0 };
                if tx + bw <= ex - 220.0 {
                    sc.btn(false, [tx, top_card[1] + 54.0, bw, 31.0], &format!("{mb}M"), 0, self.dup_min_mb == mb, HitAction::SetDupMin(mb));
                }
                tx += bw + 4.0;
            }
            let ref_w = (ex - tx - 106.0).max(0.0);
            if ref_w >= 110.0 {
                sc.text_input(false, [tx + 2.0, top_card[1] + 54.0, ref_w, 31.0], FocusField::DupRef, &self.dup_lock, i18n::tr(l, "保留目录 (逗号分隔)", "Keep dirs (a,b)"), false, self.input.caret_bytes);
            }
            sc.btn(false, [ex - 96.0, top_card[1] + 54.0, 96.0, 31.0], if self.dup_busy { i18n::tr(l, "停止", "Stop") } else { i18n::tr(l, "开始查重", "Find Dups") }, if self.dup_busy { 3 } else { 1 }, false, if self.dup_busy { HitAction::CancelScans } else { HitAction::ScanDups });
        }

        let c2 = [mx, 212.0, mw, (log_h - 234.0).max(200.0)];
        sc.glass_card(c2, 18.0);
        let list_top = c2[1] + 46.0;
        let list_bot = c2[1] + c2[3] - 12.0;
        sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
        sc.divider(false, px, list_top - 1.0, pw);
        if self.dup_busy {
            if let Some((pct, ref msg)) = self.dup_progress {
                let p = pct.clamp(0.03, 1.0);
                sc.base_i.push(GlassInstance { rect: [px, list_top - 4.0, pw, 4.0], radii: [2.0; 4], fill: sc.t.track, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                sc.base_i.push(GlassInstance { rect: [px, list_top - 4.0, pw * p, 4.0], radii: [2.0; 4], fill: sc.t.blue_f, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                if self.dup_groups.is_empty() {
                    let banner = format!("{} {:.0}% · {msg}", i18n::tr(l, "查重进度", "Progress"), p * 100.0);
                    let bw = (est_text_w(&banner, 11.2) + 28.0).min(pw);
                    sc.pill(true, px, list_top + 10.0, bw, 24.0, &banner, sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                }
            } else {
                sc.shimmer(px, list_top - 2.0, pw, time);
            }
        } else if self.large_busy || self.search_busy || self.index_busy || self.exp_tree_busy || self.sim_busy || self.hygiene_busy {
            sc.shimmer(px, list_top - 2.0, pw, time);
        }

        match self.exp_sub {
            ExpSub::Search => {
                let fresh_lbl = store::check_index_freshness_lang(self.index_summary.as_ref(), i18n::is_en(l)).1;
                let idx_tag = if let Some(s) = &self.index_summary {
                    format!("{} · {} ({})", s.drives.len().max(1), s.total_entries, fresh_lbl)
                } else {
                    i18n::tr(l, "未建全盘索引", "Not indexed yet").into()
                };
                let hits_w = if pw < 760.0 { 206.0 } else { 290.0 };
                sc.text(false, fit_single_line(&format!("{} {} ({:.0}ms) · {idx_tag}", i18n::tr(l, "命中", "Hits"), self.search_hits.len(), self.search_ms), hits_w, 11.0, false), px, c2[1] + 15.0, hits_w, 11.0, false, sc.t.fg2, false);
                let max_sx = c2[0] + c2[2] - 84.0;
                let mut sx = px + hits_w + 6.0;
                for (lbl, cat) in [(i18n::tr(l, "全类型", "All"), None), (i18n::tr(l, "视频图", "Media"), Some("media_video")), (i18n::tr(l, "AI模型", "AI"), Some("dev_ai")), (i18n::tr(l, "安装包", "Apps"), Some("apps_archives")), (i18n::tr(l, "文档", "Docs"), Some("docs_office"))] {
                    let bw = est_text_w(lbl, 11.0) + 12.0;
                    if sx + bw <= max_sx {
                        sc.btn(false, [sx, c2[1] + 10.0, bw, 27.0], lbl, 0, self.search_cat == cat, HitAction::SetSearchCat(cat));
                    }
                    sx += bw + 4.0;
                }
                for (lbl, mb) in [(i18n::tr(l, "全大小", "Any"), 0u64), ("≥10M", 10), ("≥100M", 100)] {
                    let bw = est_text_w(lbl, 11.0) + 10.0;
                    if sx + bw <= max_sx {
                        sc.btn(false, [sx, c2[1] + 10.0, bw, 27.0], lbl, 0, self.search_min_mb == mb, HitAction::SetSearchMinMb(mb));
                    }
                    sx += bw + 4.0;
                }
                let sort_lbl = if self.search_sort_recent {
                    i18n::tr(l, "按最新", "Recent")
                } else {
                    i18n::tr(l, "按大小", "Size")
                };
                let sbw = est_text_w(sort_lbl, 11.0) + 12.0;
                if sx + sbw <= max_sx {
                    sc.btn(false, [sx, c2[1] + 10.0, sbw, 27.0], sort_lbl, 0, self.search_sort_recent, HitAction::ToggleSearchSort);
                }
                sc.btn(false, [c2[0] + c2[2] - 78.0, c2[1] + 10.0, 58.0, 27.0], i18n::tr(l, "粘贴", "Paste"), 0, false, HitAction::PasteSearch);

                let row_h = 56.0;
                self.scroll_max = (self.search_hits.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                if self.search_hits.is_empty() && !self.search_busy {
                    sc.text(true, i18n::tr(l, "点一次「建索引」，之后搜视频、大包或 AI 模型都能秒出结果。", "Click Index once to search videos, archives & models instantly."), px, list_top + 20.0, pw, 13.0, false, sc.t.fg2, false);
                }
                for (i, h) in self.search_hits.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let tw = (pw - 340.0).max(150.0);
                    sc.text(true, fit_single_line(&h.name, tw, 13.0, false), px, ry + 9.0, tw, 13.0, true, sc.t.fg1, false);
                    sc.text(true, fit_single_line(&h.path, tw, 11.5, false), px, ry + 30.0, tw, 11.5, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], h.path.clone(), h.name.clone(), Some(format!("{} · {}", h.path, engine::fmt_bytes(h.size_bytes))), true);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    let s_info = engine::classify_file_safety(&h.path, &self.installed_app_roots);
                    if s_info.allow_recycle && self.is_safe_ui(&h.path) {
                        let in_b = self.basket.iter().any(|b| b.path.eq_ignore_ascii_case(&h.path));
                        sc.btn(true, [bx_end - 60.0, ry + 14.0, 60.0, 28.0], i18n::tr(l, "回收站", "Bin"), 3, false, HitAction::AskRecycleSingle { path: h.path.clone(), action: "clean_file".into(), label: h.name.clone(), tag: "large" });
                        sc.btn(true, [bx_end - 108.0, ry + 14.0, 42.0, 28.0], if in_b { i18n::tr(l, "✓篮", "✓B") } else { i18n::tr(l, "+篮", "+B") }, 0, in_b, HitAction::AddToBasket { path: h.path.clone(), name: h.name.clone(), bytes: h.size_bytes, tag: "search" });
                        sc.btn(true, [bx_end - 160.0, ry + 14.0, 46.0, 28.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(h.path.clone()));
                        sc.btn(true, [bx_end - 212.0, ry + 14.0, 46.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(h.path.clone()));
                        sc.text(true, engine::fmt_bytes(h.size_bytes), bx_end - 304.0, ry + 19.0, 82.0, 13.0, true, sc.t.fg1, true);
                    } else {
                        let blbl = i18n::tr(l, s_info.badge_zh, s_info.badge_en);
                        let bw = (est_text_w(blbl, 10.6) + 14.0).clamp(64.0, 98.0);
                        sc.pill(true, bx_end - bw, ry + 17.0, bw, 22.0, blbl, sc.t.fg3, sc.t.track, [0.0; 4]);
                        sc.btn(true, [bx_end - bw - 54.0, ry + 14.0, 48.0, 28.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(h.path.clone()));
                        sc.btn(true, [bx_end - bw - 108.0, ry + 14.0, 48.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(h.path.clone()));
                        sc.text(true, engine::fmt_bytes(h.size_bytes), bx_end - bw - 200.0, ry + 19.0, 82.0, 13.0, true, sc.t.fg2, true);
                    }
                }
            }
            ExpSub::Large => {
                let mut hidden_cnt = 0usize;
                let mut hidden_bytes = 0u64;
                let mut shown: Vec<(&LargeFileItem, engine::FileSafetyInfo)> = Vec::new();
                for it in &self.large_files {
                    let s = engine::classify_file_safety(&it.path, &self.installed_app_roots);
                    if !self.exp_show_apps_games && !s.allow_recycle {
                        hidden_cnt += 1;
                        hidden_bytes = hidden_bytes.saturating_add(it.size_bytes);
                    } else {
                        shown.push((it, s));
                    }
                }
                let hdr_msg = if hidden_cnt > 0 {
                    if i18n::is_en(l) {
                        format!("{} user files · hid {hidden_cnt} game/app/OS ({})", shown.len(), engine::fmt_bytes(hidden_bytes))
                    } else {
                        format!("可看 {} 个文件 · 已自动隐藏 {hidden_cnt} 个游戏/软件/系统文件（{}，防误删）", shown.len(), engine::fmt_bytes(hidden_bytes))
                    }
                } else {
                    format!("{} {} ≥ {} MB ({:.0} ms)", i18n::tr(l, "找到大文件", "Large files:"), shown.len(), self.large_min_mb, self.large_ms)
                };
                let tgl_lbl = if self.exp_show_apps_games {
                    i18n::tr(l, "隐藏游戏/软件", "Hide Apps")
                } else {
                    i18n::tr(l, "显示游戏/软件", "Show Apps")
                };
                let tgl_w = est_text_w(tgl_lbl, 11.2) + 28.0;
                let age_total_w = 198.0_f32;
                sc.text(false, fit_single_line(&hdr_msg, (pw - tgl_w - age_total_w - 28.0).max(110.0), 11.4, false), px, c2[1] + 15.0, (pw - tgl_w - age_total_w - 28.0).max(110.0), 11.4, false, if hidden_cnt > 0 { sc.t.green_u } else { sc.t.fg2 }, false);
                let mut ax = c2[0] + c2[2] - 20.0 - tgl_w - age_total_w - 8.0;
                for (days, albl, aw) in [(0u64, i18n::tr(l, "全部", "All"), 42.0), (90, ">90d", 46.0), (180, ">180d", 52.0), (365, ">1y", 42.0)] {
                    sc.btn(false, [ax, c2[1] + 10.0, aw, 27.0], albl, 0, self.large_cold_days == days, HitAction::SetLargeColdDays(days));
                    ax += aw + 4.0;
                }
                sc.btn(false, [c2[0] + c2[2] - 20.0 - tgl_w, c2[1] + 10.0, tgl_w, 27.0], tgl_lbl, 0, self.exp_show_apps_games, HitAction::ToggleShowAppsGames);

                let row_h = 58.0;
                self.scroll_max = (shown.len() as f32 * row_h + 36.0 - sc.list_clip[3]).max(0.0);
                if shown.is_empty() && !self.large_busy {
                    let empty_tip = if hidden_cnt > 0 {
                        i18n::tr(l, "目前大文件都是游戏或软件本体，已为你自动保护隐藏（不建议手删）。", "All large files found here are games/apps/OS files and safely hidden.")
                    } else {
                        i18n::tr(l, "当前范围没有大于该体积的文件。可以点上方「全部盘」或调小到 50M。", "No files above this threshold here. Try All drives or 50M.")
                    };
                    sc.text(true, empty_tip, px, list_top + 20.0, pw, 12.5, false, sc.t.fg2, false);
                }
                for (i, (it, safety)) in shown.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let tw = (pw - 420.0).max(140.0);
                    sc.text(true, fit_single_line(&it.name, tw, 13.0, false), px, ry + 10.0, tw, 13.0, true, sc.t.fg1, false);
                    sc.text(true, ellipsize_head(&it.path, (tw / 6.8).max(20.0) as usize), px, ry + 31.0, tw, 11.4, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], it.path.clone(), it.name.clone(), Some(format!("{} · {}", it.path, engine::fmt_bytes(it.size_bytes))), true);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    let can_bin = safety.allow_recycle && self.is_safe_ui(&it.path);
                    if can_bin {
                        let in_b = self.basket.iter().any(|b| b.path.eq_ignore_ascii_case(&it.path));
                        sc.btn(true, [bx_end - 60.0, ry + 14.0, 60.0, 29.0], i18n::tr(l, "回收站", "Bin"), 3, false, HitAction::AskRecycleSingle { path: it.path.clone(), action: "clean_file".into(), label: it.name.clone(), tag: "large" });
                        sc.btn(true, [bx_end - 108.0, ry + 14.0, 42.0, 29.0], if in_b { i18n::tr(l, "✓篮", "✓B") } else { i18n::tr(l, "+篮", "+B") }, 0, in_b, HitAction::AddToBasket { path: it.path.clone(), name: it.name.clone(), bytes: it.size_bytes, tag: "large" });
                        sc.btn(true, [bx_end - 160.0, ry + 14.0, 46.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(it.path.clone()));
                        sc.btn(true, [bx_end - 212.0, ry + 14.0, 46.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                        sc.text(true, engine::fmt_bytes(it.size_bytes), bx_end - 298.0, ry + 20.0, 78.0, 12.8, true, sc.t.fg1, true);
                        let blbl = i18n::tr(l, safety.badge_zh, safety.badge_en);
                        let (bfg, bbg) = if safety.tier == "user_safe" { (sc.t.green_u, rgba(52, 199, 89, 0.14)) } else { (sc.t.amber_u, rgba(255, 159, 10, 0.16)) };
                        if pw >= 740.0 {
                            sc.pill(true, bx_end - 394.0, ry + 18.0, 86.0, 22.0, blbl, bfg, bbg, [0.0; 4]);
                        }
                    } else {
                        let blbl = i18n::tr(l, safety.badge_zh, safety.badge_en);
                        let bw = (est_text_w(blbl, 10.6) + 16.0).clamp(74.0, 108.0);
                        sc.pill(true, bx_end - bw, ry + 17.5, bw, 22.0, blbl, sc.t.fg3, sc.t.track, [0.0; 4]);
                        sc.btn(true, [bx_end - bw - 56.0, ry + 14.0, 50.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(it.path.clone()));
                        sc.btn(true, [bx_end - bw - 112.0, ry + 14.0, 50.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                        sc.text(true, engine::fmt_bytes(it.size_bytes), bx_end - bw - 206.0, ry + 20.0, 84.0, 13.0, true, sc.t.fg2, true);
                    }
                }
            }
            ExpSub::Tree => {
                sc.text(false, format!("{}：{} · {} {} ({:.0} ms)", i18n::tr(l, "按文件夹查看", "Folder Tree"), self.exp_tree_path, self.exp_tree_items.len(), i18n::tr(l, "项", "items"), self.exp_tree_ms), px, c2[1] + 15.0, pw - 100.0, 12.0, true, sc.t.fg1, false);
                if self.exp_tree_path.len() > 3 {
                    sc.btn(false, [c2[0] + c2[2] - 102.0, c2[1] + 10.0, 80.0, 28.0], i18n::tr(l, "‹ 上一层", "‹ Up"), 0, false, HitAction::ExpBackParent);
                }
                let row_h = 60.0;
                self.scroll_max = (self.exp_tree_items.len() as f32 * row_h - sc.list_clip[3]).max(0.0);
                let max_sz = self.exp_tree_items.first().map(|i| i.size_bytes).unwrap_or(1).max(1);
                for (i, it) in self.exp_tree_items.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let rr = [c2[0] + 10.0, ry + 3.0, c2[2] - 28.0, row_h - 6.0];
                    if in_rect(sc.mx, sc.my, sc.list_clip) && in_rect(sc.mx, sc.my, rr) {
                        sc.list_i.push(GlassInstance { rect: rr, radii: [12.0; 4], fill: if sc.t.dark { rgba(255, 255, 255, 0.07) } else { rgba(0, 122, 255, 0.055) }, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    }
                    let iy = sc.snap(ry + 12.0);
                    let fc = sc.t.blue_f;
                    if it.is_dir { icons::draw_folder_icon(&mut sc.list_i, px, iy, fc); }
                    else { icons::draw_file_icon(&mut sc.list_i, px, iy, rgba(130, 140, 160, 0.9)); }
                    sc.text(true, fit_single_line(&it.name, (pw - 404.0).max(120.0), 13.0, false), px + 26.0, ry + 9.0, (pw - 404.0).max(120.0), 13.0, true, if it.is_dir { sc.t.blue_u } else { sc.t.fg1 }, false);
                    sc.text(true, fit_single_line(i18n::tr_hint_en(l, it.hint), (pw - 404.0).max(120.0), 11.5, false), px + 26.0, ry + 29.0, (pw - 404.0).max(120.0), 11.5, false, sc.t.fg3, false);
                    sc.row_ctx(rr, it.path.clone(), it.name.clone(), Some(format!("{} · {}", it.path, engine::fmt_bytes(it.size_bytes))), true);
                    let frac = (it.size_bytes as f32 / max_sz as f32).clamp(0.015, 1.0);
                    let by_i = sc.snap(ry + 47.0);
                    sc.list_i.push(GlassInstance { rect: [px + 26.0, by_i, 200.0, 4.0], radii: [2.0; 4], fill: sc.t.track, border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });
                    sc.list_i.push(GlassInstance { rect: [px + 26.0, by_i, 200.0 * frac, 4.0], radii: [2.0; 4], fill: seg_color(it.category, self.dark_mode), border: [0.0; 4], glass: [0.0; 4], meta: [0.0; 4] });

                    let safe_t = self.is_safe_ui(&it.path);
                    let show_mig = it.is_dir && it.path.to_lowercase().starts_with("c:") && safe_t && self.drives.iter().any(|d| d.drive != "C:");
                    let bx_end = c2[0] + c2[2] - 28.0;
                    if safe_t {
                        sc.btn(true, [bx_end - 60.0, ry + 15.0, 60.0, 29.0], i18n::tr(l, "回收站", "Bin"), 3, false, HitAction::AskRecycleSingle { path: it.path.clone(), action: if it.is_dir { "clean_children" } else { "clean_file" }.into(), label: it.name.clone(), tag: "exp_tree" });
                    } else {
                        sc.pill(true, bx_end - 60.0, ry + 18.0, 60.0, 22.0, i18n::tr(l, "受保护", "Locked"), sc.t.fg3, sc.t.track, [0.0; 4]);
                    }
                    sc.btn(true, [bx_end - 116.0, ry + 15.0, 50.0, 29.0], i18n::tr(l, "识别", "AI"), 0, false, HitAction::InspectAi(it.path.clone()));
                    sc.btn(true, [bx_end - 172.0, ry + 15.0, 50.0, 29.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                    let mut left_x = bx_end - 172.0;
                    if show_mig {
                        left_x -= 56.0;
                        sc.btn(true, [left_x, ry + 15.0, 50.0, 29.0], i18n::tr(l, "搬家", "Move"), 0, false, HitAction::SelectAppForMig { name: it.name.clone(), path: it.path.clone() });
                    }
                    sc.text(true, engine::fmt_bytes(it.size_bytes), left_x - 94.0, ry + 20.0, 84.0, 13.0, true, sc.t.fg1, true);
                    sc.pill(true, left_x - 190.0, ry + 18.0, 84.0, 22.0, i18n::tr_seg(l, it.category, engine::category_display(it.category)), sc.t.fg2, sc.t.track, [0.0; 4]);
                    if it.is_dir {
                        if let Some(cr) = clip_rect([rr[0], rr[1], (left_x - 198.0 - rr[0]).max(10.0), rr[3]], sc.list_clip) {
                            sc.hits.push(HitBox { rect: cr, action: HitAction::ExpDrill(it.path.clone()) });
                        }
                    }
                }
            }
            ExpSub::Dups => {
                let is_en = i18n::is_en(l);
                let waste: u64 = self.dup_groups.iter().map(|g| g.wasted_bytes).sum();
                let mut sx = px;
                sc.text(false, i18n::tr(l, "优先留：", "Keep:"), sx, c2[1] + 15.0, 50.0, 11.5, false, sc.t.fg2, false);
                sx += if is_en { 36.0 } else { 52.0 };
                let mut lock_opts: Vec<(String, String)> = vec![(i18n::tr(l, "自动推荐", "Auto").into(), String::new())];
                for d in self.drives.iter().take(4) {
                    lock_opts.push((d.drive.clone(), format!("{}\\", d.drive)));
                }
                let locks = parse_dup_lock_roots(&self.dup_lock);
                for (lbl, lk) in lock_opts {
                    let bw = est_text_w(&lbl, 11.2) + 12.0;
                    if sx + bw <= c2[0] + c2[2] - 430.0 {
                        sc.btn(false, [sx, c2[1] + 9.0, bw, 27.0], &lbl, 0, self.dup_lock.eq_ignore_ascii_case(&lk), HitAction::SetDupLock(lk));
                        sx += bw + 4.0;
                    }
                }
                let inc_lbl = if self.dup_include_apps { i18n::tr(l, "含游戏/软件", "Incl Apps") } else { i18n::tr(l, "已排除游戏", "No Apps") };
                let inc_w = est_text_w(inc_lbl, 10.8) + 14.0;
                if sx + inc_w <= c2[0] + c2[2] - 350.0 {
                    sc.btn(false, [sx + 2.0, c2[1] + 9.0, inc_w, 27.0], inc_lbl, 0, self.dup_include_apps, HitAction::ToggleDupIncludeApps);
                    sx += inc_w + 6.0;
                }
                let sel_cnt = self.dup_selected.len();
                let bx_r = c2[0] + c2[2] - 20.0;
                if !self.dup_groups.is_empty() {
                    sc.text(false, format!("{} {} · {} {} · {} {sel_cnt}", self.dup_groups.len(), i18n::tr(l, "组", "grp"), i18n::tr(l, "可省", "save"), engine::fmt_bytes(waste), i18n::tr(l, "已选", "sel")), sx + 6.0, c2[1] + 15.0, (bx_r - 344.0 - sx).max(80.0), 11.5, false, sc.t.fg2, false);
                    sc.btn(false, [bx_r - 108.0, c2[1] + 9.0, 108.0, 27.0], &format!("{} ({sel_cnt})", i18n::tr(l, "回收所选", "Recycle")), 2, false, HitAction::AskRecycleSelectedDups);
                    sc.btn(false, [bx_r - 206.0, c2[1] + 9.0, 92.0, 27.0], i18n::tr(l, "省空间合并", "Merge Space"), 0, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "合并同盘重复文件（省空间）", "Merge Same-Drive Duplicates").into(),
                        line1: format!("{} {sel_cnt} {}", i18n::tr(l, "核对内容完全一致后，合并勾选的", "Verify & link selected same-drive copies ("), i18n::tr(l, "项。", "items).")),
                        line2: i18n::tr(l, "效果：两处路径都能正常打开，但只占 1 份磁盘空间。", "Both paths stay readable while using 1x disk space.").into(),
                        label: i18n::tr(l, "开始合并", "Merge Now").into(),
                        danger: false,
                        action: Box::new(HitAction::BatchHardlinkDups),
                    });
                    sc.btn(false, [bx_r - 282.0, c2[1] + 9.0, 70.0, 27.0], i18n::tr(l, "全选可删", "Extras"), 0, false, HitAction::SelectDupPreset(1));
                    sc.btn(false, [bx_r - 340.0, c2[1] + 9.0, 52.0, 27.0], i18n::tr(l, "清空", "None"), 0, false, HitAction::SelectDupPreset(0));
                }

                let dup_ps = self.dup_page_size.clamp(6, 100);
                let total_pages = self.dup_groups.len().div_ceil(dup_ps).max(1);
                let page = self.dup_page.min(total_pages - 1);
                let start = page * dup_ps;
                let end = (start + dup_ps).min(self.dup_groups.len());

                let mut y_cursor = list_top - snap_scroll;
                let mut total_h = 0.0_f32;
                if self.dup_groups.is_empty() && !self.dup_busy {
                    sc.text(true, i18n::tr(l, "怎么用：① 选最小体积（如 20M）并点右上「开始查重」  ② 每组会自动标出 1 份绿色「建议保留」  ③ 勾选黄色副本后点「回收所选」，或点「合并」让同盘两处只占一份空间。", "How to use: 1. Pick min size & click Find Dups. 2. Each group keeps 1 green copy automatically. 3. Check extra yellow copies and click Recycle (or Link for 1x space on same drive)."), px, list_top + 22.0, pw, 12.5, false, sc.t.fg2, false);
                } else if !self.dup_groups.is_empty() {
                    total_h += 30.0;
                    if y_cursor + 28.0 >= list_top - 4.0 && y_cursor <= list_bot + 4.0 {
                        sc.text(true, i18n::tr(l, "绿色 = 自动保留的那 1 份 · 黄色 = 多余的，可以删或合并 · 右键可复制位置", "Green = kept copy · Yellow = extra copy · Right-click to copy path"), px, y_cursor + 8.0, pw, 11.5, false, sc.t.fg3, false);
                    }
                    y_cursor += 30.0;
                }
                for (local_i, g) in self.dup_groups[start..end].iter().enumerate() {
                    let gi = start + local_i;
                    let keep_idx = pick_dup_keeper_idx_multi(&g.paths, &locks);
                    let keep_p = &g.paths[keep_idx];
                    let hero_name = Path::new(keep_p).file_name().and_then(|s| s.to_str()).unwrap_or(i18n::tr(l, "重复文件", "duplicate"));
                    total_h += 36.0 + g.paths.len() as f32 * 44.0 + 10.0;
                    let yg = sc.snap(y_cursor);
                    if yg + 36.0 >= list_top - 4.0 && yg <= list_bot + 4.0 {
                        if local_i > 0 { sc.divider(true, px, yg, pw); }
                        sc.pill(true, px, yg + 8.0, 50.0, 21.0, &format!("{} {}", i18n::tr(l, "组", "#"), gi + 1), sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                        sc.text(true, fit_single_line(hero_name, (pw - 320.0).max(160.0), 13.0, true), px + 58.0, yg + 8.5, (pw - 320.0).max(160.0), 13.0, true, sc.t.fg1, false);
                        let g_meta = if is_en {
                            format!("Each {} · {} copies · save {}", engine::fmt_bytes(g.size_bytes), g.paths.len(), engine::fmt_bytes(g.wasted_bytes))
                        } else {
                            format!("单份 {} · {} 份相同 · 可省 {}", engine::fmt_bytes(g.size_bytes), g.paths.len(), engine::fmt_bytes(g.wasted_bytes))
                        };
                        sc.text(true, g_meta, px + pw - 266.0, yg + 10.0, 264.0, 11.4, false, sc.t.amber_u, true);
                    }
                    y_cursor += 36.0;
                    for (pi, p) in g.paths.iter().enumerate() {
                        let yp = sc.snap(y_cursor);
                        if yp + 44.0 >= list_top - 4.0 && yp <= list_bot + 4.0 {
                            let is_locked = path_hits_any_lock(p, &locks);
                            let is_keep = pi == keep_idx;
                            let safety = engine::classify_file_safety(p, &self.installed_app_roots);
                            let safe_p = self.is_safe_ui(p) && safety.allow_recycle;
                            if !is_keep && safe_p {
                                sc.checkbox(px + 2.0, yp + 12.0, self.dup_selected.contains(p), HitAction::ToggleDupSelect(p.clone()));
                            }
                            let role_lbl = dup_role_reason(p, is_locked, is_keep, is_en);
                            let pill_x = px + 28.0;
                            let pill_w = (est_text_w(role_lbl, 11.0) + 16.0).clamp(68.0, 96.0);
                            if is_keep {
                                sc.pill(true, pill_x, yp + 11.0, pill_w, 22.0, role_lbl, sc.t.green_u, rgba(52, 199, 89, 0.16), [0.0; 4]);
                            } else {
                                sc.pill(true, pill_x, yp + 11.0, pill_w, 22.0, role_lbl, sc.t.amber_u, rgba(255, 159, 10, 0.16), [0.0; 4]);
                            }
                            let bx_end = c2[0] + c2[2] - 28.0;
                            let path_x = pill_x + pill_w + 10.0;
                            let path_w = (bx_end - 210.0 - path_x).max(140.0);
                            let max_chars = (path_w / 6.8).max(24.0) as usize;
                            sc.text(true, ellipsize_head(p, max_chars), path_x, yp + 13.5, path_w, 11.6, false, if is_keep { sc.t.fg1 } else { sc.t.fg2 }, false);
                            sc.row_ctx([px, yp, pw, 44.0], p.clone(), hero_name.to_string(), Some(format!("{role_lbl} · {p}")), true);
                            if !is_keep && safe_p {
                                let in_b = self.basket.iter().any(|b| b.path.eq_ignore_ascii_case(p));
                                sc.btn(true, [bx_end - 54.0, yp + 8.0, 54.0, 27.0], i18n::tr(l, "回收", "Bin"), 3, false, HitAction::AskRecycleSingle { path: p.clone(), action: "clean_file".into(), label: format!("{hero_name} #{}", pi + 1), tag: "dups" });
                                sc.btn(true, [bx_end - 100.0, yp + 8.0, 40.0, 27.0], if in_b { i18n::tr(l, "✓篮", "✓B") } else { i18n::tr(l, "+篮", "+B") }, 0, in_b, HitAction::AddToBasket { path: p.clone(), name: hero_name.to_string(), bytes: g.size_bytes, tag: "dups" });
                                let same_vol = keep_p.get(..2).map(|s| s.to_lowercase()) == p.get(..2).map(|s| s.to_lowercase());
                                if same_vol && !keep_p.eq_ignore_ascii_case(p) {
                                    sc.btn(true, [bx_end - 156.0, yp + 8.0, 50.0, 27.0], i18n::tr(l, "合并", "Link"), 0, false, HitAction::HardlinkDup { keep: keep_p.clone(), dup: p.clone() });
                                    sc.btn(true, [bx_end - 210.0, yp + 8.0, 48.0, 27.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(p.clone()));
                                } else {
                                    sc.btn(true, [bx_end - 154.0, yp + 8.0, 48.0, 27.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(p.clone()));
                                }
                            } else {
                                sc.btn(true, [bx_end - 52.0, yp + 8.0, 52.0, 27.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(p.clone()));
                            }
                        }
                        y_cursor += 44.0;
                    }
                    y_cursor += 10.0;
                }
                if !self.dup_groups.is_empty() {
                    total_h += 44.0;
                    let yp = sc.snap(y_cursor + 6.0);
                    if yp + 36.0 >= list_top - 4.0 && yp <= list_bot + 4.0 {
                        let info_w = if pw < 760.0 { 160.0 } else { 270.0 };
                        let info_s = if pw < 760.0 {
                            format!("{}/{} ({})", page + 1, total_pages, self.dup_groups.len())
                        } else {
                            format!("{} {} / {} · {} {} · {}", i18n::tr(l, "第", "Page"), page + 1, total_pages, self.dup_groups.len(), i18n::tr(l, "组", "groups"), i18n::tr(l, "每组自动保1份", "keeps ≥1 copy"))
                        };
                        sc.text(true, info_s, px, yp + 7.0, info_w, 11.8, false, sc.t.fg2, false);
                        let mut pbx = px + info_w + 6.0;
                        let sz_limit = c2[0] + c2[2] - 186.0;
                        if page > 0 && pbx + 114.0 <= sz_limit {
                            sc.btn(true, [pbx, yp, 38.0, 27.0], "«", 0, false, HitAction::SetDupPage(0));
                            pbx += 44.0;
                            sc.btn(true, [pbx, yp, 64.0, 27.0], i18n::tr(l, "‹ 上页", "‹ Prev"), 0, false, HitAction::SetDupPage(page - 1));
                            pbx += 70.0;
                        }
                        if page + 1 < total_pages && pbx + 108.0 <= sz_limit {
                            sc.btn(true, [pbx, yp, 64.0, 27.0], i18n::tr(l, "下页 ›", "Next ›"), 0, false, HitAction::SetDupPage(page + 1));
                            pbx += 70.0;
                            sc.btn(true, [pbx, yp, 38.0, 27.0], "»", 0, false, HitAction::SetDupPage(total_pages - 1));
                        }
                        let mut szx = c2[0] + c2[2] - 180.0;
                        for psz in [12usize, 24, 50] {
                            sc.btn(true, [szx, yp, 46.0, 27.0], &format!("{psz}{}", i18n::tr(l, "/页", "/p")), 0, dup_ps == psz, HitAction::SetDupPageSize(psz));
                            szx += 52.0;
                        }
                    }
                }
                self.scroll_max = (total_h + 40.0 - sc.list_clip[3]).max(0.0);
            }
            ExpSub::Similar => {
                let waste: u64 = self.sim_groups.iter().map(|g| g.wasted_bytes).sum();
                sc.text(false, format!("{} {} · {} {} · {:.0} ms", i18n::tr(l, "相似组", "Groups"), self.sim_groups.len(), i18n::tr(l, "可省", "save"), engine::fmt_bytes(waste), self.sim_ms), px, c2[1] + 15.0, pw - 40.0, 11.8, false, sc.t.fg2, false);
                let mut yc = list_top - snap_scroll;
                let mut total_h = 0.0_f32;
                if self.sim_groups.is_empty() && !self.sim_busy {
                    sc.text(true, i18n::tr(l, "点右上「扫相似图」即可查找视觉相似的连拍/缩放重复照片（默认仅扫 Pictures，绝不扫游戏/软件资源）。", "Click Scan Photos to find visually similar shots (Pictures only; game/app assets blocked)."), px, list_top + 20.0, pw, 12.2, false, sc.t.fg2, false);
                }
                for (gi, g) in self.sim_groups.iter().enumerate() {
                    total_h += 34.0 + g.items.len() as f32 * 48.0 + 8.0;
                    if yc + 34.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                        if gi > 0 { sc.divider(true, px, yc, pw); }
                        sc.pill(true, px, yc + 7.0, 50.0, 20.0, &format!("#{}", gi + 1), sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                        sc.text(true, format!("{} {} · {} {}", g.items.len(), i18n::tr(l, "张相似", "similar"), i18n::tr(l, "可省", "save"), engine::fmt_bytes(g.wasted_bytes)), px + 58.0, yc + 8.0, pw - 80.0, 12.0, true, sc.t.amber_u, false);
                    }
                    yc += 34.0;
                    for it in &g.items {
                        if yc + 48.0 >= list_top - 4.0 && yc <= list_bot + 4.0 {
                            let (rfg, rbg, rlbl) = if it.is_keep {
                                (sc.t.green_u, rgba(52, 199, 89, 0.16), i18n::tr(l, "推荐保留", "Keep"))
                            } else {
                                (sc.t.amber_u, rgba(255, 159, 10, 0.16), i18n::tr(l, "相似副本", "Similar"))
                            };
                            sc.pill(true, px, yc + 13.0, 66.0, 21.0, rlbl, rfg, rbg, [0.0; 4]);
                            let res_s = format!("{}×{}", it.width, it.height);
                            sc.pill(true, px + 72.0, yc + 13.0, 74.0, 21.0, &res_s, sc.t.fg2, sc.t.track, [0.0; 4]);
                            let tw = (pw - 406.0).max(110.0);
                            sc.text(true, fit_single_line(&it.name, tw, 12.4, false), px + 154.0, yc + 7.0, tw, 12.4, true, sc.t.fg1, false);
                            sc.text(true, ellipsize_head(&it.path, (tw / 6.6).max(18.0) as usize), px + 154.0, yc + 25.0, tw, 10.6, false, sc.t.fg3, false);
                            sc.row_ctx([px, yc, pw, 48.0], it.path.clone(), it.name.clone(), Some(format!("{res_s} · {}", engine::fmt_bytes(it.size_bytes))), true);
                            let bx_end = c2[0] + c2[2] - 28.0;
                            sc.text(true, engine::fmt_bytes(it.size_bytes), bx_end - 246.0, yc + 15.0, 74.0, 11.8, true, sc.t.fg1, true);
                            sc.btn(true, [bx_end - 166.0, yc + 10.0, 48.0, 27.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                            if !it.is_keep {
                                let in_b = self.basket.iter().any(|b| b.path.eq_ignore_ascii_case(&it.path));
                                sc.btn(true, [bx_end - 112.0, yc + 10.0, 44.0, 27.0], if in_b { i18n::tr(l, "✓篮", "✓B") } else { i18n::tr(l, "+篮", "+B") }, 0, in_b, HitAction::AddToBasket { path: it.path.clone(), name: it.name.clone(), bytes: it.size_bytes, tag: "similar" });
                                sc.btn(true, [bx_end - 62.0, yc + 10.0, 62.0, 27.0], i18n::tr(l, "回收", "Bin"), 3, false, HitAction::AskRecycleSingle { path: it.path.clone(), action: "clean_file".into(), label: it.name.clone(), tag: "similar" });
                            }
                        }
                        yc += 48.0;
                    }
                    yc += 8.0;
                }
                self.scroll_max = (total_h + 24.0 - sc.list_clip[3]).max(0.0);
            }
            ExpSub::Hygiene => {
                sc.text(false, format!("{} ({})", i18n::tr(l, "发现空文件夹 / 失效快捷方式", "Empty folders & broken shortcuts"), self.hygiene_items.len()), px, c2[1] + 15.0, pw - 40.0, 11.8, false, sc.t.fg2, false);
                let row_h = 56.0;
                self.scroll_max = (self.hygiene_items.len() as f32 * row_h + 16.0 - sc.list_clip[3]).max(0.0);
                if self.hygiene_items.is_empty() && !self.hygiene_busy {
                    sc.text(true, i18n::tr(l, "未发现可安全清理的空文件夹或失效快捷方式，非常整洁！", "No safe empty folders or broken shortcuts found — looks spotless!"), px, list_top + 20.0, pw, 12.5, false, sc.t.fg2, false);
                }
                for (i, it) in self.hygiene_items.iter().enumerate() {
                    let ry = sc.snap(list_top + i as f32 * row_h - snap_scroll);
                    if ry + row_h < list_top - 4.0 || ry > list_bot + 4.0 { continue; }
                    if i > 0 { sc.divider(true, px, ry, pw); }
                    let is_lnk = it.kind == "broken_lnk";
                    let plbl = if is_lnk { i18n::tr(l, "坏快捷方式", "Broken .lnk") } else { i18n::tr(l, "空文件夹", "Empty Dir") };
                    let (pfg, pbg) = if is_lnk { (sc.t.amber_u, rgba(255, 159, 10, 0.16)) } else { (sc.t.blue_u, rgba(0, 122, 255, 0.14)) };
                    sc.pill(true, px, ry + 17.0, 74.0, 21.0, plbl, pfg, pbg, [0.0; 4]);
                    let tw = (pw - 270.0).max(130.0);
                    sc.text(true, fit_single_line(&it.name, tw, 12.6, false), px + 82.0, ry + 8.0, tw, 12.6, true, sc.t.fg1, false);
                    sc.text(true, fit_single_line(&format!("{} · {}", it.detail, ellipsize_head(&it.path, 36)), tw, 10.8, false), px + 82.0, ry + 29.0, tw, 10.8, false, sc.t.fg3, false);
                    sc.row_ctx([px, ry, pw, row_h], it.path.clone(), it.name.clone(), Some(it.detail.clone()), false);
                    let bx_end = c2[0] + c2[2] - 28.0;
                    let in_b = self.basket.iter().any(|b| b.path.eq_ignore_ascii_case(&it.path));
                    let act_kind = "clean_file";
                    sc.btn(true, [bx_end - 60.0, ry + 13.0, 60.0, 28.0], i18n::tr(l, "回收站", "Bin"), 3, false, HitAction::AskRecycleSingle { path: it.path.clone(), action: act_kind.into(), label: it.name.clone(), tag: "hygiene" });
                    sc.btn(true, [bx_end - 108.0, ry + 13.0, 42.0, 28.0], if in_b { i18n::tr(l, "✓篮", "✓B") } else { i18n::tr(l, "+篮", "+B") }, 0, in_b, HitAction::AddToBasket { path: it.path.clone(), name: it.name.clone(), bytes: 0, tag: "hygiene" });
                    sc.btn(true, [bx_end - 160.0, ry + 13.0, 46.0, 28.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(it.path.clone()));
                }
            }
        }
    }

}

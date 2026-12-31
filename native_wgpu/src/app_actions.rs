//! UI HitAction dispatcher for App.

use super::*;

impl App {
    pub(crate) fn handle_action(&mut self, act: HitAction, event_loop: &ActiveEventLoop) {
        if !matches!(act, HitAction::FocusInput(_)) {
            self.input.unfocus();
            self.sync_ime(None);
        }
        match act {
            HitAction::FocusInput(field) => {
                let val = self.field_val(field).to_string();
                let select_all = self.input.focused != Some(field);
                self.input.focus_field(field, &val, select_all);
                self.sync_ime(None);
            }
            HitAction::BrowseInto(field) => self.spawn_browse_folder(field, "选择文件夹"),
            HitAction::Nav(idx) => {
                if self.nav != idx {
                    self.nav = idx;
                    self.reset_scroll(0.0);
                    if idx == 1 {
                        self.refresh_recycle_bin_now();
                        if !self.cache_loaded { self.spawn_caches(false); }
                    }
                    if idx == 2 {
                        if self.exp_sub == ExpSub::Search && self.indexed_count() > 0 && self.search_hits.is_empty() {
                            let q = self.search_query.clone();
                            self.run_search(q);
                        }
                        if self.large_files.is_empty() && !self.large_busy && self.exp_sub == ExpSub::Large { self.spawn_large(); }
                        if self.exp_sub == ExpSub::Tree && self.exp_tree_items.is_empty() && !self.exp_tree_busy {
                            let p = self.exp_tree_path.clone();
                            self.spawn_exp_tree(&p);
                        }
                    }
                    if idx == 3 && !self.mig_loaded {
                        self.env_statuses = extras::get_env_redirect_statuses();
                        self.premount_statuses = extras::get_premount_statuses();
                        self.spawn_mig();
                        self.spawn_junctions();
                    }
                    if idx == 5 { self.ledger_entries = extras::load_ledger(30); }
                }
            }
            HitAction::OvSub(sub) => {
                self.ov_sub = sub;
                self.reset_scroll(0.0);
                if sub == OvSub::Apps && !self.apps_loaded { self.spawn_apps(); }
                if sub == OvSub::Snapshots {
                    self.snapshots = engine::load_snapshots(&self.active_drive);
                    self.spawn_suspects();
                }
                if sub == OvSub::Health && !self.health_meta_loaded {
                    self.spawn_health_meta();
                }
            }
            HitAction::DrillMode(m) => {
                self.drill_mode = m;
                self.bd_cat_filter = None;
                self.cat_hotspot_items.clear();
                self.reset_scroll(0.0);
                if m == DrillMode::Files && self.drill_files.is_empty() {
                    self.spawn_drill_files();
                }
            }
            HitAction::SelectBdCat(cat) => {
                self.ov_sub = OvSub::Drill;
                self.drill_mode = DrillMode::Folders;
                if self.bd_cat_filter == Some(cat) {
                    self.bd_cat_filter = None;
                    self.cat_hotspot_items.clear();
                } else if cat != "free" {
                    self.bd_cat_filter = Some(cat);
                    self.cat_hotspot_items.clear();
                    self.spawn_hotspots(cat);
                } else {
                    self.bd_cat_filter = None;
                    self.cat_hotspot_items.clear();
                }
                self.reset_scroll(0.0);
            }
            HitAction::DrillRoot => {
                let root = format!("{}\\", self.active_drive);
                self.spawn_drill(&root, -1.0);
            }
            HitAction::SelectSnapBaseline(idx) => {
                self.snap_base_idx = Some(idx);
                self.toast("已切换对比基准快照帧", false);
            }
            HitAction::RunSpaceThief => {
                self.spawn_suspects();
                if self.snapshots.len() < 2 {
                    if let Some(bd) = &self.breakdown {
                        engine::save_snapshot_from_breakdown(bd);
                        self.snapshots = engine::load_snapshots(&self.active_drive);
                        self.toast("已拍下基准快照并完成 C 盘突发大户排查", false);
                    }
                } else {
                    let b_idx = self.snap_base_idx.unwrap_or(self.snapshots.len() - 2).min(self.snapshots.len() - 2);
                    let thieves = extras::detect_space_thieves_between(&self.snapshots, b_idx, self.snapshots.len() - 1);
                    if let Some(top) = thieves.first() {
                        self.toast(format!("最大增长项：{} ({})", top.0, delta_fmt(top.3)), top.3 > 0);
                    } else {
                        self.toast("已完成突发大户巡检，该时段总目录无 ≥ 1 MB 突增", false);
                    }
                }
            }
            HitAction::CleanSub(sub) => {
                self.clean_sub = sub;
                self.reset_scroll(0.0);
                if sub == CleanSub::Orphans && !self.orphans_loaded { self.spawn_orphans(); }
                if sub == CleanSub::Domestic && !self.domestic_loaded { self.spawn_domestic_apps(); }
                if sub == CleanSub::Archive {
                    self.archive_preview = extras::preview_smart_archive_filtered(Path::new(&self.archive_dir), &self.exclusions, self.archive_min_age_days);
                }
                if sub == CleanSub::DeepFind && !self.heur_loaded { self.spawn_heuristic(); }
                if sub == CleanSub::Vault { self.vault_items = quarantine::load_active_quarantine(); }
            }
            HitAction::DismissToast => { self.toast = None; }
            HitAction::ToggleShowAppsGames => { self.exp_show_apps_games = !self.exp_show_apps_games; self.reset_scroll(0.0); }
            HitAction::ToggleDupIncludeApps => { self.dup_include_apps = !self.dup_include_apps; self.toast(i18n::tr(&self.lang, "已切换范围，点「开始查重」生效", "Scope updated — click Find Dups"), false); }
            HitAction::JumpOverviewDrill => { self.nav = 0; self.ov_sub = OvSub::Drill; self.reset_scroll(0.0); }
            HitAction::ExpSub(sub) => {
                if sub == ExpSub::Tree {
                    self.nav = 0;
                    self.ov_sub = OvSub::Drill;
                    self.reset_scroll(0.0);
                } else {
                    self.exp_sub = sub;
                    self.reset_scroll(0.0);
                    if sub == ExpSub::Large && self.large_files.is_empty() && !self.large_busy { self.spawn_large(); }
                    if sub == ExpSub::Similar && self.sim_groups.is_empty() && !self.sim_busy { self.spawn_similar_photos(); }
                    if sub == ExpSub::Hygiene && self.hygiene_items.is_empty() && !self.hygiene_busy { self.spawn_hygiene(); }
                }
            }
            HitAction::MigSub(sub) => {
                self.nav = 3;
                self.mig_sub = sub;
                self.reset_scroll(0.0);
                if sub == MigSub::Software && !self.apps_loaded { self.spawn_apps(); }
                else if sub == MigSub::EnvVars {
                    self.env_statuses = extras::get_env_redirect_statuses();
                    self.premount_statuses = extras::get_premount_statuses();
                }
                else if sub == MigSub::HotCold && self.hot_cold.is_empty() && !self.hot_cold_busy { self.spawn_hot_cold(); }
                else if sub == MigSub::Links && self.junctions.is_empty() && !self.junctions_busy { self.spawn_junctions(); }
                else if sub == MigSub::History {
                    self.ledger_entries = extras::load_ledger(30);
                    self.spawn_mig_history();
                }
            }
            HitAction::AiSub(sub) => { self.ai_sub = sub; self.reset_scroll(0.0); }
            HitAction::SwitchDrive(d) => {
                self.bd_cat_filter = None;
                self.snap_base_idx = None;
                self.spawn_breakdown(&d);
                self.refresh_top_exts();
            }
            HitAction::RescanBreakdown => { self.bd_cat_filter = None; let d = self.active_drive.clone(); self.spawn_breakdown(&d); }
            HitAction::SetTheme(d) => {
                self.dark_mode = d;
                self.app_cfg.theme = if d { "dark" } else { "light" }.into();
                let _ = store::save_settings(&self.app_cfg);
                self.sync_dwm();
            }
            HitAction::SetLang(l) => {
                self.lang = l.into();
                self.app_cfg.lang = l.into();
                let _ = store::save_settings(&self.app_cfg);
                if let Some(w) = &self.window {
                    w.set_title(i18n::tr(&self.lang, "TidyDrive · 一键清理 C/D 盘小助手", "TidyDrive · Easy Disk Cleaner"));
                }
                self.toast(i18n::tr(&self.lang, "界面语言已切换为简体中文", "Interface switched to English"), false);
            }
            HitAction::OneClickClean => {
                self.nav = 1;
                self.clean_sub = CleanSub::Caches;
                self.reset_scroll(0.0);
                self.refresh_recycle_bin_now();
                if !self.cache_busy {
                    self.spawn_caches(false);
                }
            }
            HitAction::RefreshAll => {
                self.spawn_overview_refresh();
                let d = self.active_drive.clone();
                self.spawn_breakdown(&d);
                self.toast("已刷新全部磁盘信息", false);
            }
            HitAction::Quit => event_loop.exit(),
            HitAction::BackParent => {
                if let Some(p) = Path::new(&self.drill_path).parent().map(|x| x.to_string_lossy().into_owned()) {
                    self.spawn_drill(&p, -1.0);
                }
            }
            HitAction::Drill(p) => {
                self.bd_cat_filter = None;
                self.cat_hotspot_items.clear();
                let dir = if p.len() >= self.drill_path.len() { 1.0 } else { -1.0 };
                self.spawn_drill(&p, dir);
            }
            HitAction::ExpBackParent => {
                if let Some(p) = Path::new(&self.exp_tree_path).parent().map(|x| x.to_string_lossy().into_owned()) {
                    self.spawn_exp_tree(&p);
                }
            }
            HitAction::ExpDrill(p) => self.spawn_exp_tree(&p),
            HitAction::Open(p) => engine::open_path_in_explorer(&p),
            HitAction::CopyText(s) => {
                if data::write_clipboard_text(&s) { self.toast("已复制到剪贴板", false); }
                else { self.toast("写入剪贴板失败", true); }
            }
            HitAction::OpenRecycleBin => {
                engine::open_recycle_bin();
                self.refresh_recycle_bin_now();
            }
            HitAction::AskEmptyRecycleBin => {
                self.refresh_recycle_bin_now();
                if self.recycle_bin.items == 0 && self.recycle_bin.bytes == 0 {
                    self.toast(i18n::tr(&self.lang, "回收站现在已经是空的（无需再清）", "Recycle Bin is already empty"), false);
                } else {
                    let detail = self.rb_per_drive.iter()
                        .filter(|(_, q)| q.items > 0 || q.bytes > 0)
                        .map(|(d, q)| format!("{d} {}（{} 项）", engine::fmt_bytes(q.bytes), q.items))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let line1 = if detail.is_empty() {
                        format!("{} {} 项（{}）", i18n::tr(&self.lang, "当前共", "Total:"), self.recycle_bin.items, engine::fmt_bytes(self.recycle_bin.bytes))
                    } else {
                        detail
                    };
                    self.modal = Some(PendingModal {
                        title: i18n::tr(&self.lang, "清空 Windows 回收站", "Empty Windows Recycle Bin").into(),
                        line1,
                        line2: i18n::tr(&self.lang, "清空后无法恢复；也可先点「打开查看」，或仅点下方某个盘单独清空。", "Permanent delete. Open Bin to inspect first, or pick one drive below.").into(),
                        confirm_label: i18n::tr(&self.lang, "确认永久清空", "Empty Permanently").into(),
                        is_danger: true,
                        kind: ModalKind::EmptyRecycleBin(None),
                    });
                }
            }
            HitAction::SelectEmptyRbDrive(drv) => {
                self.refresh_recycle_bin_now();
                let (items, bytes, scope) = match &drv {
                    None => (self.recycle_bin.items, self.recycle_bin.bytes, i18n::tr(&self.lang, "全部有文件盘", "All non-empty drives").to_string()),
                    Some(d) => {
                        let q = win_native::query_recycle_bin(Some(d)).unwrap_or(RecycleBinStats { items: 0, bytes: 0 });
                        (q.items, q.bytes, format!("{d} 盘"))
                    }
                };
                if let Some(m) = &mut self.modal {
                    m.line1 = format!("{scope}：{items} {}（{}）", i18n::tr(&self.lang, "项", "items"), engine::fmt_bytes(bytes));
                    m.kind = ModalKind::EmptyRecycleBin(drv);
                }
            }
            HitAction::ExportReport => {
                self.report_preview_md = engine::build_redacted_report_markdown(
                    self.breakdown.as_ref(),
                    &self.caches,
                    self.junction_broken_count,
                    self.app_cfg.low_space_gb as f64,
                );
                self.modal = Some(PendingModal {
                    title: i18n::tr(&self.lang, "清理报告预览（已隐去隐私）", "Report Preview (Privacy Protected)").into(),
                    line1: i18n::tr(&self.lang, "已自动隐藏用户名与私人路径；可复制全文或保存至桌面 .md 文件。", "Usernames & private paths redacted. Copy or save as .md on Desktop.").into(),
                    line2: String::new(),
                    confirm_label: i18n::tr(&self.lang, "保存 .md 到桌面", "Save .md to Desktop").into(),
                    is_danger: false,
                    kind: ModalKind::ReportPreview,
                });
            }
            HitAction::SaveExportReport => match engine::export_redacted_report_with_thresh(self.breakdown.as_ref(), &self.caches, self.junction_broken_count, self.app_cfg.low_space_gb as f64) {
                Ok(out) => self.toast(format!("{}{}", i18n::tr(&self.lang, "已保存报告：", "Saved report: "), out.display()), false),
                Err(e) => self.toast(e, true),
            },
            HitAction::OpenBentoStudio => {
                self.modal = Some(PendingModal {
                    title: "分享清理战绩图（高清图片）".into(),
                    line1: format!("比例：{} · {} · 已自动隐去你的用户名和文件夹路径。", self.bento_ratio, if self.app_cfg.bento_hide_names { "隐藏细节模式" } else { "标准模式" }),
                    line2: "点「生成图片」保存到桌面，分享发朋友圈/小红书不漏隐私：".into(),
                    confirm_label: "生成图片".into(),
                    is_danger: false,
                    kind: ModalKind::BentoStudio,
                });
            }
            HitAction::OpenSafetyNotice => {
                self.modal = Some(PendingModal {
                    title: "TidyDrive 安全须知与三重硬核护栏".into(),
                    line1: "1. 所有日常清理默认强制经由 Windows 回收站（可还原）；系统核/User根目录/Git/云盘占位符硬阻断。".into(),
                    line2: "2. 搬家会先完整复制并核对、留好备份，失败自动退回；查重会自动跳过系统保护文件。".into(),
                    confirm_label: "我已知晓".into(),
                    is_danger: false,
                    kind: ModalKind::SafetyNotice,
                });
            }
            HitAction::RunEngineBench => {
                let msg = pro::run_engine_self_benchmark(&self.active_drive);
                self.engine_bench_msg = Some(msg.clone());
                if self.nav == 0 {
                    self.modal = Some(PendingModal {
                        title: "扫描速度自检".into(),
                        line1: msg,
                        line2: format!("单进程内存占用 {:.1} MB · 零外部运行库 (+crt-static) · 冷启动 {:.0} ms。", self.self_mem_mb, self.startup_ms),
                        confirm_label: "前往系统设置".into(),
                        is_danger: false,
                        kind: ModalKind::EngineBench,
                    });
                } else {
                    self.toast(msg, false);
                }
            }
            HitAction::SetBentoRatio(r) => {
                self.bento_ratio = r;
                if let Some(m) = &mut self.modal {
                    m.line1 = format!("比例：{r} · {} · 已自动隐去你的用户名和文件夹路径。", if self.app_cfg.bento_hide_names { "隐藏细节模式" } else { "标准模式" });
                }
            }
            HitAction::ToggleBentoPrivacy => {
                self.app_cfg.bento_hide_names = !self.app_cfg.bento_hide_names;
                let _ = store::save_settings(&self.app_cfg);
                if let Some(m) = &mut self.modal {
                    m.line1 = format!("比例：{} · {} · 已自动隐去用户名与路径。", self.bento_ratio, if self.app_cfg.bento_hide_names { "隐藏细节模式" } else { "标准模式" });
                }
            }
            HitAction::CopyBentoCaption => {
                let txt = pro::build_bento_share_caption(self.breakdown.as_ref());
                if data::write_clipboard_text(&txt) {
                    self.toast("已复制配文", false);
                }
            }
            HitAction::ExportBentoCard => {
                let bd = self.breakdown.clone();
                let ratio = self.bento_ratio;
                let hide = self.app_cfg.bento_hide_names;
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在后台渲染高清战绩图…", "Rendering share card in background…"), false);
                self.spawn_guarded("bento", move || {
                    let res = pro::export_bento_share_card_png_opts(bd.as_ref(), ratio, hide);
                    let _ = tx.send(BgMsg::BentoExported(res));
                });
            }
            HitAction::RelaunchAdminMft => {
                if self.has_active_mutation() || self.is_user_task_busy() {
                    self.toast(i18n::tr(&self.lang, "后台仍有任务在运行，请等完成或停止后再切换管理员模式", "Finish or stop active tasks before relaunching as admin"), true);
                    return;
                }
                match ntfs_mft::relaunch_as_admin() {
                    Ok(()) => event_loop.exit(),
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::OpenAiFab => {
                self.ai_quick_tab = 0;
                self.modal = Some(PendingModal {
                    title: i18n::tr(&self.lang, "✨ 随手 AI 助手", "✨ Quick AI Assistant").into(),
                    line1: i18n::tr(&self.lang, "切换「路径识别」分析文件安全性，或切换「问 AI」快速咨询磁盘方案。", "Switch between Path Inspector and Ask AI for instant advice.").into(),
                    line2: self.ai_path.clone(),
                    confirm_label: i18n::tr(&self.lang, "去 AI 完整页", "Open Full AI Page").into(),
                    is_danger: false,
                    kind: ModalKind::AiQuick,
                });
            }
            HitAction::SetAiQuickTab(t) => { self.ai_quick_tab = t; }
            HitAction::ClearAiHistory => {
                self.ai_history.clear();
                self.ai_ask_answer = None;
                self.ai_last_error = None;
                self.toast(i18n::tr(&self.lang, "已清空本次 AI 对话记录", "AI chat history cleared"), false);
            }
            HitAction::InspectAi(p) => {
                self.ai_quick_tab = 0;
                self.run_local_ai_inspect(&p);
                let title = self.ai_res.as_ref().map(|r| format!("✨ AI 速查：{}", r.title)).unwrap_or_else(|| "✨ AI 速查".into());
                let line1 = self.ai_res.as_ref().map(|r| r.what_is_it.clone()).unwrap_or_default();
                let line2 = p;
                self.modal = Some(PendingModal {
                    title,
                    line1,
                    line2,
                    confirm_label: i18n::tr(&self.lang, "去 AI 完整页", "Open Full AI Page").into(),
                    is_danger: false,
                    kind: ModalKind::AiQuick,
                });
            }
            HitAction::JumpAiFullPage => {
                self.modal = None;
                self.nav = 4;
                self.ai_sub = AiSub::Inspect;
                self.reset_scroll(0.0);
            }
            HitAction::PasteAi => {
                if let Some(txt) = data::read_clipboard_text() {
                    let clean = txt.trim().trim_matches('"');
                    self.run_local_ai_inspect(clean);
                    self.toast("已从剪贴板读取并完成路径+深度分析", false);
                } else {
                    self.toast("剪贴板里没有文本路径", true);
                }
            }
            HitAction::RunAiInspect => { let p = self.ai_path.clone(); self.run_local_ai_inspect(&p); }
            HitAction::CallOnlineAiInspect => self.spawn_online_ai_inspect(),
            HitAction::CancelAi => {
                self.ai_cancel_flag.store(true, Ordering::Relaxed);
                self.ai_req_epoch = self.ai_req_epoch.wrapping_add(1);
                self.ai_busy = false;
                self.toast(i18n::tr(&self.lang, "已取消当前 AI 请求", "AI request cancelled"), false);
            }
            HitAction::RetryLastAi => {
                self.ai_last_error = None;
                if self.ai_sub == AiSub::Ask {
                    let q = self.ai_question.clone();
                    self.spawn_ai_ask(q);
                } else {
                    self.spawn_online_ai_inspect();
                }
            }
            HitAction::DetectOllamaModels => {
                if !self.ollama_busy {
                    self.ollama_busy = true;
                    let url = if self.ai_cfg.base_url.trim().is_empty() { "http://127.0.0.1:11434/v1".to_string() } else { self.ai_cfg.base_url.clone() };
                    let tx = self.tx.clone();
                    self.spawn_guarded("ai", move || {
                        let _ = tx.send(BgMsg::OllamaModels(ai_client::list_ollama_tags(&url)));
                    });
                }
            }
            HitAction::SelectOllamaModel(m) => {
                self.ai_cfg.model = m.clone();
                self.toast(format!("已选择本地模型：{m}"), false);
            }
            HitAction::RememberAsRule => {
                let p = self.ai_path.trim().to_string();
                let is_l3 = self.ai_res.as_ref().is_some_and(|r| r.risk == "L3")
                    || self.ai_inspect_verdict.as_ref().is_some_and(|v| v.risk == "L3");
                if p.len() < 4 || !self.is_safe_ui(&p) || is_l3 {
                    self.toast("受保护路径或无效路径，禁止记入清理规则", true);
                } else {
                    let name = Path::new(&p).file_name().and_then(|s| s.to_str()).unwrap_or("自定义规则").to_string();
                    let risk = self.ai_res.as_ref().map(|r| if r.risk == "L1" { "L1" } else { "L2" }).unwrap_or("L2").to_string();
                    let action = if Path::new(&p).is_dir() { "clean_children" } else { "clean_file" }.to_string();
                    if !self.custom_rules.iter().any(|r| r.path.eq_ignore_ascii_case(&p)) {
                        self.custom_rules.push(CustomRule { name, path: p, risk, action, reason: "从 AI 识别一键记入的规则".into(), min_age_days: 0.0 });
                        let _ = store::save_custom_rules(&self.custom_rules);
                        self.toast("已记住为自定义清理规则（智能瘦身可见）", false);
                    } else {
                        self.toast("该路径已在自定义规则中", false);
                    }
                }
            }
            HitAction::AddProtectFromAi(p) => {
                let clean = p.trim().to_string();
                if clean.len() < 3 { return; }
                if !self.exclusions.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
                    self.exclusions.push(clean);
                    let _ = store::save_exclusions(&self.exclusions);
                    self.toast("已永久加入保护白名单（永不扫描或删除）", false);
                } else {
                    self.toast("该路径已在保护白名单中", false);
                }
            }
            HitAction::AskAi(q) => self.spawn_ai_ask(q),
            HitAction::ScanApps => self.spawn_apps(),
            HitAction::ToggleMigSoftRec(rec) => {
                self.mig_soft_rec_only = rec;
                if rec && self.mig_catalog.is_empty() {
                    let apps = self.apps.clone();
                    let excl = self.exclusions.clone();
                    let tx = self.tx.clone();
                    self.spawn_guarded("mig_catalog", move || {
                        let catalog = migrator::scan_software_migration_catalog(&apps, &excl);
                        let _ = tx.send(BgMsg::MigCatalogReady(catalog));
                    });
                }
                self.mig_app_expanded.clear();
                self.reset_scroll(0.0);
            }
            HitAction::ToggleExpandApp(nm) => {
                if !self.mig_app_expanded.remove(&nm) {
                    self.mig_app_expanded.insert(nm);
                }
            }
            HitAction::SelectAppForMig { name, path } => {
                self.mig_custom_src = path;
                let leaf: String = name.chars().filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect();
                if self.mig_target != "C:" && !leaf.is_empty() {
                    self.mig_custom_dst = format!("{}\\TidyDrive\\Apps\\{leaf}", self.mig_target);
                }
                self.spawn_mig_safety_check(false);
                self.mig_sub = MigSub::Folders;
                self.reset_scroll(0.0);
                self.toast("已填入搬家工作台，正在运行 5 项安全安检…", false);
            }
            HitAction::CaptureSnapshot => {
                if let Some(bd) = &self.breakdown {
                    engine::save_snapshot_from_breakdown(bd);
                    self.snapshots = engine::load_snapshots(&self.active_drive);
                    self.toast("已拍下当前磁盘快照", false);
                }
            }
            HitAction::CompactSnapshots => {
                let rm = engine::compact_snapshots(&self.active_drive);
                self.snapshots = engine::load_snapshots(&self.active_drive);
                self.toast(format!("智能精简完成，移除 {rm} 个冗余帧"), false);
            }
            HitAction::ClearOldSnapshots => {
                let rm = engine::clear_old_snapshots(&self.active_drive);
                self.snapshots = engine::load_snapshots(&self.active_drive);
                self.toast(format!("已清理 {rm} 个旧帧，保留最新 1 帧"), false);
            }
            HitAction::ScanCaches(is_eod) => self.spawn_caches(is_eod),
            HitAction::CancelScans => {
                self.cancel_flag.store(true, Ordering::Relaxed);
                self.cancel_flag = Arc::new(AtomicBool::new(false));
                self.cancel_epoch = self.cancel_epoch.saturating_add(1);
                self.drill_cancel.store(true, Ordering::Relaxed);
                self.drill_cancel = Arc::new(AtomicBool::new(false));
                self.drill_epoch = self.drill_epoch.wrapping_add(1);
                self.exp_tree_cancel.store(true, Ordering::Relaxed);
                self.exp_tree_cancel = Arc::new(AtomicBool::new(false));
                self.exp_tree_epoch = self.exp_tree_epoch.wrapping_add(1);
                self.bd_busy = false;
                self.cat_hotspot_busy = false;
                self.suspects_busy = false;
                self.apps_busy = false;
                self.cache_busy = false;
                self.orphans_busy = false;
                self.large_busy = false;
                self.dup_busy = false;
                self.dup_progress = None;
                self.search_busy = false;
                self.index_busy = false;
                self.exp_tree_busy = false;
                self.hot_cold_busy = false;
                self.heur_busy = false;
                self.sim_busy = false;
                self.hygiene_busy = false;
                self.domestic_busy = false;
                self.toast(i18n::tr(&self.lang, "已停止当前扫描任务", "Active scans cancelled"), false);
            }
            HitAction::InspectCacheSub { path, action } => self.spawn_cache_children(&path, &action),
            HitAction::CloseCacheSub => { self.cache_sub_parent = None; self.cache_sub_items.clear(); self.cache_sub_selected.clear(); }
            HitAction::ToggleCacheSubSelect(p) => {
                if !self.cache_sub_selected.remove(&p) {
                    self.cache_sub_selected.insert(p);
                }
            }
            HitAction::AskRecycleCacheSubSelected => {
                let items: Vec<native_cleanup::CleanupItem> = self.cache_sub_items.iter()
                    .filter(|it| self.cache_sub_selected.contains(&it.path) && self.is_safe_ui(&it.path))
                    .map(|it| native_cleanup::CleanupItem { path: it.path.clone(), action: if it.is_dir { "clean_children" } else { "clean_file" }.into() })
                    .collect();
                let bytes: u64 = self.cache_sub_items.iter().filter(|it| self.cache_sub_selected.contains(&it.path)).map(|it| it.size_bytes).sum();
                if items.is_empty() {
                    self.toast("请先勾选要移入回收站的子项", true);
                } else {
                    let names: Vec<&str> = items.iter().take(3).map(|it| Path::new(&it.path).file_name().and_then(|s| s.to_str()).unwrap_or(&it.path)).collect();
                    let big = bytes >= 25 * 1024 * 1024 * 1024 || items.len() >= 30;
                    self.modal = Some(PendingModal {
                        title: if big { "⚠ 超大批量 · 确认把勾选子项移入回收站".into() } else { "确认把勾选子项移入回收站".into() },
                        line1: format!("共选 {} 个内部子项（预计 {}），强制经由回收站随时可还原。", items.len(), engine::fmt_bytes(bytes)),
                        line2: format!("样本：{} · 高危确认需鼠标点击。", names.join("、")),
                        confirm_label: "确认移入回收站".into(),
                        is_danger: true,
                        kind: ModalKind::Recycle { items, tag: "caches" },
                    });
                }
            }
            HitAction::DismissCleanupReport => { self.cleanup_report = None; self.cleanup_report_detail = None; self.cleanup_c_before_after = None; self.cleanup_blocking_apps.clear(); self.last_cleanup_paths.clear(); }
            HitAction::ExcludePathQuick(p) => {
                if !self.exclusions.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                    self.exclusions.push(p.clone());
                    let _ = store::save_exclusions(&self.exclusions);
                }
                self.caches.retain(|c| !c.path.eq_ignore_ascii_case(&p));
                self.toast(i18n::tr(&self.lang, "已将此项加入永久保护白名单并从列表移除", "Added to protection whitelist"), false);
            }
            HitAction::SetCacheDriveC(only_c) => {
                self.cache_c_only = only_c;
                self.cache_drives_sel.clear();
                self.spawn_caches(self.cache_is_eod);
            }
            HitAction::ToggleCacheDrive(drv) => {
                let d_up = drv.to_uppercase();
                if self.cache_drives_sel.contains(&d_up) {
                    self.cache_drives_sel.remove(&d_up);
                } else {
                    self.cache_drives_sel.insert(d_up);
                }
                self.cache_c_only = self.cache_drives_sel.len() == 1 && self.cache_drives_sel.contains("C:");
                self.spawn_caches(self.cache_is_eod);
            }
            HitAction::ToggleCacheAge7 => { self.cache_age7 = !self.cache_age7; self.spawn_caches(self.cache_is_eod); }
            HitAction::SetCacheFilter(f) => { self.cache_filter = f; self.reset_scroll(0.0); }
            HitAction::ToggleCache(idx) => { if let Some(c) = self.caches.get_mut(idx) { c.selected = !c.selected; } }
            HitAction::SelectCachesPreset(mode) => {
                for c in &mut self.caches {
                    let deletable = c.action != "inspect_only" && c.action != "migrate_candidate";
                    c.selected = deletable && match mode { 1 => c.risk == "L1", 2 => true, _ => false };
                }
            }
            HitAction::AskRecycleCaches => {
                let picked: Vec<_> = self.caches.iter().filter(|c| c.selected).collect();
                let bytes: u64 = picked.iter().map(|c| c.size_bytes).sum();
                if !picked.is_empty() {
                    let sample = picked.iter().take(3).map(|c| c.name.as_str()).collect::<Vec<_>>().join("、");
                    let big = bytes >= 25 * 1024 * 1024 * 1024 || picked.len() >= 30;
                    self.modal = Some(PendingModal {
                        title: if big { "⚠ 超大批量 · 确认移入回收站".into() } else { "确认移入 Windows 回收站".into() },
                        line1: format!("即将清理 {} 个勾选项（预计 {}）。", picked.len(), engine::fmt_bytes(bytes)),
                        line2: format!("含：{sample} · 强制走回收站（需鼠标点击确认）。"),
                        confirm_label: "确认移入回收站".into(),
                        is_danger: true,
                        kind: ModalKind::Recycle {
                            items: picked.into_iter().map(|c| native_cleanup::CleanupItem { path: c.path.clone(), action: c.action.clone() }).collect(),
                            tag: "caches",
                        },
                    });
                }
            }
            HitAction::ScanOrphans => self.spawn_orphans(),
            HitAction::ToggleOrphan(idx) => { if let Some(o) = self.orphans.get_mut(idx) { o.selected = !o.selected; } }
            HitAction::AskRecycleOrphans => {
                let picked: Vec<_> = self.orphans.iter().filter(|c| c.selected).collect();
                let bytes: u64 = picked.iter().map(|c| c.size_bytes).sum();
                if !picked.is_empty() {
                    let sample = picked.iter().take(3).map(|c| c.name.as_str()).collect::<Vec<_>>().join("、");
                    let big = bytes >= 25 * 1024 * 1024 * 1024 || picked.len() >= 30;
                    self.modal = Some(PendingModal {
                        title: if big { "⚠ 超大批量 · 确认清理疑似残留".into() } else { "确认将疑似卸载残留移入回收站".into() },
                        line1: format!("共选 {} 个残留目录（预计 {}），均先送入回收站可随时还原。", picked.len(), engine::fmt_bytes(bytes)),
                        line2: format!("含：{sample} · 请核对是否为绿色免安装配置（需鼠标点击确认）。"),
                        confirm_label: "确认移入回收站".into(),
                        is_danger: true,
                        kind: ModalKind::Recycle {
                            items: picked.into_iter().map(|c| native_cleanup::CleanupItem { path: c.path.clone(), action: c.action.clone() }).collect(),
                            tag: "orphans",
                        },
                    });
                }
            }
            HitAction::SetArchivePreset(dir) => {
                self.archive_dir = dir.clone();
                self.archive_excluded.clear();
                self.archive_cat_filter = None;
                self.archive_preview = extras::preview_smart_archive_filtered(Path::new(&dir), &self.exclusions, self.archive_min_age_days);
            }
            HitAction::PreviewArchive => {
                self.archive_excluded.clear();
                self.archive_preview = extras::preview_smart_archive_filtered(Path::new(&self.archive_dir), &self.exclusions, self.archive_min_age_days);
                self.toast(format!("预览完成：发现 {} 个可整理散落文件", self.archive_preview.len()), false);
            }
            HitAction::ToggleArchiveExclude(p) => {
                if !self.archive_excluded.remove(&p) {
                    self.archive_excluded.insert(p);
                }
            }
            HitAction::SetArchiveCat(cat) => {
                self.archive_cat_filter = cat;
                self.reset_scroll(0.0);
            }
            HitAction::SetArchiveMinAge(days) => {
                self.archive_min_age_days = days;
                self.archive_preview = extras::preview_smart_archive_filtered(Path::new(&self.archive_dir), &self.exclusions, days);
                self.archive_excluded.clear();
                self.reset_scroll(0.0);
            }
            HitAction::CycleRuleMinAge => {
                self.rule_min_age_in = match self.rule_min_age_in { 0 => 7, 7 => 30, _ => 0 };
            }
            HitAction::CopyConfigJson => {
                let json = format!(
                    "{{\n  \"theme\": \"{}\",\n  \"lang\": \"{}\",\n  \"default_drive\": \"{}\",\n  \"low_space_gb\": {},\n  \"large_min_mb\": {},\n  \"dup_min_mb\": {},\n  \"rule_preview_timeout_sec\": {},\n  \"rule_preview_max_entries\": {},\n  \"exclusions_count\": {},\n  \"custom_rules_count\": {}\n}}",
                    self.app_cfg.theme, self.app_cfg.lang, self.app_cfg.default_drive,
                    self.app_cfg.low_space_gb, self.app_cfg.large_min_mb, self.app_cfg.dup_min_mb,
                    self.app_cfg.rule_preview_timeout_sec, self.app_cfg.rule_preview_max_entries,
                    self.exclusions.len(), self.custom_rules.len()
                );
                if data::write_clipboard_text(&json) {
                    self.toast(i18n::tr(&self.lang, "已复制当前配置 JSON 摘要", "Copied config JSON preview"), false);
                }
            }
            HitAction::SelectArchivePreset(mode) => {
                self.archive_excluded.clear();
                if mode == 0 {
                    for mv in &self.archive_preview {
                        if self.archive_cat_filter.is_none_or(|c| c == mv.category) {
                            self.archive_excluded.insert(mv.src.clone());
                        }
                    }
                }
            }
            HitAction::AskExecuteArchive => {
                let dir = PathBuf::from(self.archive_dir.trim());
                let count = self.archive_preview.iter().filter(|m| !self.archive_excluded.contains(&m.src) && self.archive_cat_filter.is_none_or(|c| c == m.category)).count();
                if count == 0 {
                    self.toast("没有已勾选可归档的散落文件", false);
                } else {
                    self.modal = Some(PendingModal {
                        title: "确认智能归档勾选文件".into(),
                        line1: format!("将把已勾选的 {count} 个文件自动归类到 01_文档 / 02_安装包 / 03_压缩包 / 04_图片影音 等子目录。"),
                        line2: "遇同名文件自动改名「文件名 (1).ext」，未勾选文件原地不动。".into(),
                        confirm_label: "开始归档".into(),
                        is_danger: false,
                        kind: ModalKind::Archive(dir),
                    });
                }
            }
            HitAction::AskRecycleSingle { path, action, label, tag } => {
                let blocks = everyday_helpers::find_blocking_apps_friendly(&path);
                let line2 = if blocks.is_empty() {
                    path.clone()
                } else {
                    let names: Vec<&str> = blocks.iter().map(|(_, n)| *n).collect();
                    format!("⚠ 检测到【{}】仍在运行，建议先退出再清理 · {path}", names.join(" / "))
                };
                self.modal = Some(PendingModal {
                    title: "确认移入回收站".into(),
                    line1: format!("将把「{label}」安全移入 Windows 回收站（需鼠标点击确认）："),
                    line2,
                    confirm_label: "确认移入回收站".into(),
                    is_danger: true,
                    kind: ModalKind::Recycle { items: vec![native_cleanup::CleanupItem { path, action }], tag },
                });
            }
            HitAction::ToggleDupSelect(p) => {
                if !self.dup_selected.remove(&p) {
                    self.dup_selected.insert(p);
                }
            }
            HitAction::SelectDupPreset(mode) => {
                if mode == 1 {
                    self.recompute_dup_selection();
                } else {
                    self.dup_selected.clear();
                }
            }
            HitAction::SetDupPage(pg) => {
                self.dup_page = pg;
                self.reset_scroll(0.0);
            }
            HitAction::BatchHardlinkDups => {
                let lk_low = self.dup_lock.trim().to_lowercase().replace('/', "\\");
                let mut pairs = Vec::new();
                for g in &self.dup_groups {
                    let keep = &g.paths[pick_dup_keeper_idx(&g.paths, &lk_low)];
                    for p in &g.paths {
                        if self.dup_selected.contains(p) && !p.eq_ignore_ascii_case(keep)
                            && keep.get(..2).map(|s| s.to_lowercase()) == p.get(..2).map(|s| s.to_lowercase())
                        {
                            pairs.push((keep.clone(), p.clone()));
                        }
                    }
                }
                if pairs.is_empty() {
                    self.toast("选中的副本里没有同一块盘上的文件可合并（跨盘请直接点「回收所选」）", true);
                } else {
                    self.spawn_batch_hardlink(pairs);
                }
            }
            HitAction::SetDupPageSize(sz) => {
                self.dup_page_size = sz.clamp(6, 100);
                self.dup_page = 0;
                self.reset_scroll(0.0);
            }
            HitAction::AskRecycleSelectedDups => {
                // R-7: run SHA-256 verification on a background thread so UI never stalls on large files!
                self.dup_busy = true;
                let sel = self.dup_selected.clone();
                let groups = self.dup_groups.clone();
                let lk = self.dup_lock.clone();
                let excl = self.exclusions.clone();
                let tx = self.tx.clone();
                self.spawn_guarded("dup", move || {
                    let (raw_items, kept_forced, changed_blocked) = engine::enforce_dup_keep_one(&sel, &groups, &lk);
                    let items: Vec<native_cleanup::CleanupItem> = raw_items
                        .into_iter()
                        .filter(|it| native_cleanup::is_safe_with_exclusions(Path::new(&it.path), &excl))
                        .collect();
                    let safe_set: HashSet<String> = items.iter().map(|it| it.path.clone()).collect();
                    let mut est = 0u64;
                    for g in &groups {
                        for p in &g.paths {
                            if safe_set.contains(p) {
                                est = est.saturating_add(g.size_bytes);
                            }
                        }
                    }
                    let _ = tx.send(BgMsg::DupConfirmReady { items, est, kept_forced, changed_blocked });
                });
            }
            HitAction::AskConfirm { title, line1, line2, label, danger, action } => {
                self.modal = Some(PendingModal {
                    title,
                    line1,
                    line2,
                    confirm_label: label,
                    is_danger: danger,
                    kind: ModalKind::ActionConfirm(action),
                });
            }
            HitAction::OpenOrphanRelink(dst) => {
                let leaf = Path::new(&dst).file_name().and_then(|s| s.to_str()).unwrap_or("Folder");
                let prof = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\Public".into());
                self.orphan_link_src = format!("{prof}\\Documents\\{leaf}");
                self.modal = Some(PendingModal {
                    title: i18n::tr(&self.lang, "把原位置重新连回目标盘文件夹", "Reconnect Folder to Target Drive").into(),
                    line1: format!("目标数据：{dst}"),
                    line2: i18n::tr(&self.lang, "请在下方填写或浏览原位路径（仅当原位不存在或为空时允许建立联接）。", "Enter original path (only allowed if missing or empty).").into(),
                    confirm_label: i18n::tr(&self.lang, "重建联接", "Relink").into(),
                    is_danger: false,
                    kind: ModalKind::OrphanRelink(dst),
                });
            }
            HitAction::SetMigRepairPolicy(pol) => {
                if let Some(m) = &mut self.modal {
                    if let ModalKind::RepairJunction { policy, .. } = &mut m.kind {
                        *policy = pol;
                    }
                }
            }
            HitAction::AskMigrate { src, dst, name } => {
                let blocks = everyday_helpers::find_blocking_apps_friendly(&src);
                self.mig_blocking_apps = blocks.clone();
                let proc_note = if blocks.is_empty() {
                    String::new()
                } else {
                    let names: Vec<&str> = blocks.iter().map(|(_, n)| *n).collect();
                    format!(" ⚠ 检测到【{}】仍在后台运行，可点下方「安全退出」后再搬", names.join(" / "))
                };
                self.modal = Some(PendingModal {
                    title: "确认搬到新盘（软件照常能打开）".into(),
                    line1: format!("将把「{name}」迁移至 {dst}"),
                    line2: format!("先复制核对再留备份，失败会自动退回原位。{proc_note}"),
                    confirm_label: "确认开始搬家".into(),
                    is_danger: false,
                    kind: ModalKind::Migrate { src, dst },
                });
            }
            HitAction::AskRestore { src, name } => {
                self.modal = Some(PendingModal {
                    title: "确认搬回原位".into(),
                    line1: format!("将把「{name}」从目标盘复制回原路径：{src}"),
                    line2: "目标盘的数据仍保留作备份，搬回失败会自动保持原连接。".into(),
                    confirm_label: "确认搬回原位".into(),
                    is_danger: false,
                    kind: ModalKind::Restore { src },
                });
            }
            HitAction::AskUnmountJunction(src) => {
                self.modal = Some(PendingModal {
                    title: "确认移除失效的快捷连接".into(),
                    line1: format!("只移除 {src} 处的空壳连接，不动你的真实数据："),
                    line2: "绝不删除目标盘上的真实文件夹或文件，可随时重建或恢复。".into(),
                    confirm_label: "确认卸载死链".into(),
                    is_danger: true,
                    kind: ModalKind::UnmountJunction(src),
                });
            }
            HitAction::AskRepairJunction { src, dst } => {
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在后台比对同名文件冲突…", "Checking merge conflicts in background…"), false);
                self.spawn_guarded("mig_preview", move || {
                    let conflicts = migrator::preview_junction_merge_conflicts(&src, &dst);
                    let _ = tx.send(BgMsg::JunctionMergePreview { src, dst, conflicts });
                });
            }
            HitAction::AskRelinkKeep { src, dst } => {
                self.modal = Some(PendingModal {
                    title: "确认仅连回目标盘旧数据（零覆盖）".into(),
                    line1: format!("将把 {src} 重新指到已存在的目标盘文件夹："),
                    line2: format!("{dst}（仅当原位为空或缺失时可用，保护现有文件）"),
                    confirm_label: "重建联接".into(),
                    is_danger: false,
                    kind: ModalKind::RelinkKeep { src, dst },
                });
            }
            HitAction::RefreshJunctions => self.spawn_junctions(),
            HitAction::ApplyEnvRedirects => {
                if !self.require_writable_live() { return; }
                match extras::apply_env_redirects(&self.mig_target) {
                    Ok(n) => {
                        self.env_statuses = extras::get_env_redirect_statuses();
                        self.ledger_entries = extras::load_ledger(10);
                        self.toast(format!("已把 {n} 项新文件默认保存位置改到 {}", self.mig_target), false);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::ApplySingleEnv(var_name) => {
                if !self.require_writable_live() { return; }
                match extras::apply_single_env_redirect(var_name, &self.mig_target) {
                    Ok(dest) => {
                        self.env_statuses = extras::get_env_redirect_statuses();
                        self.ledger_entries = extras::load_ledger(10);
                        self.toast(format!("已将 {var_name} 重定向至 {dest}"), false);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::PremountJunctions => {
                if !self.require_writable_live() { return; }
                match migrator::premount_empty_junctions(&self.mig_target) {
                    Ok(n) => {
                        self.ledger_entries = extras::load_ledger(30);
                        self.premount_statuses = extras::get_premount_statuses();
                        self.spawn_junctions();
                        if n == 0 { self.toast("这些目录都已经存在，没有重复操作（避免覆盖你的文件）", false); }
                        else { self.toast(format!("已为 {n} 个常用软件提前指好 {} 盘位置", self.mig_target), false); }
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::PremountSingle(id) => {
                if !self.require_writable_live() { return; }
                match migrator::premount_single_junction(id, &self.mig_target) {
                    Ok(dst) => {
                        self.ledger_entries = extras::load_ledger(30);
                        self.premount_statuses = extras::get_premount_statuses();
                        self.spawn_junctions();
                        self.toast(format!("已提前指好保存位置 → {dst}"), false);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::HardlinkDup { keep, dup } => self.spawn_hardlink(keep, dup),
            HitAction::ConfirmModal => {
                if let Some(m) = self.modal.take() {
                    match m.kind {
                        ModalKind::Recycle { items, tag } => self.spawn_cleanup(items, tag),
                        ModalKind::EmptyRecycleBin(drv) => self.spawn_empty_rb(drv),
                        ModalKind::Migrate { src, dst } => self.spawn_migrate(src, dst),
                        ModalKind::Restore { src } => self.spawn_restore(src),
                        ModalKind::UnmountJunction(src) => self.spawn_unmount_junction(src),
                        ModalKind::RepairJunction { src, dst, policy } => self.spawn_repair_junction(src, dst, policy),
                        ModalKind::RelinkKeep { src, dst } => self.spawn_relink_keep(src, dst),
                        ModalKind::OrphanRelink(dst) => {
                            let src = self.orphan_link_src.trim().to_string();
                            if src.len() >= 4 {
                                self.spawn_relink_keep(src, dst);
                            } else {
                                self.toast(i18n::tr(&self.lang, "请输入有效的原位路径", "Enter a valid source path"), true);
                            }
                        }
                        ModalKind::Archive(dir) => {
                            if !self.require_writable_live() { return; }
                            let excl = self.exclusions.clone();
                            let min_age = self.archive_min_age_days;
                            let ar_excl = self.archive_excluded.clone();
                            let cat_f = self.archive_cat_filter;
                            let tx = self.tx.clone();
                            self.toast(i18n::tr(&self.lang, "正在后台安全归档文件…", "Archiving files in background…"), false);
                            self.spawn_guarded("archive", move || {
                                let res = extras::execute_smart_archive_selected_filtered(&dir, &excl, min_age, &ar_excl, cat_f);
                                let ledger = extras::load_ledger(40);
                                let preview = extras::preview_smart_archive_filtered(&dir, &excl, min_age);
                                let _ = tx.send(BgMsg::ArchiveDone { res, preview, ledger });
                            });
                        },
                        ModalKind::BentoStudio => self.handle_action(HitAction::ExportBentoCard, event_loop),
                        ModalKind::AiQuick => self.handle_action(HitAction::JumpAiFullPage, event_loop),
                        ModalKind::ReportPreview => self.handle_action(HitAction::SaveExportReport, event_loop),
                        ModalKind::PanicNotice => { tools::archive_previous_panic_log(); }
                        ModalKind::ActionConfirm(inner) => self.handle_action(*inner, event_loop),
                        ModalKind::SafetyNotice => {
                            self.app_cfg.disclaimer_accepted = true;
                            let _ = store::save_settings(&self.app_cfg);
                        }
                        ModalKind::RulepackSync => {
                            self.handle_action(HitAction::FetchRulepackHttps, event_loop);
                        }
                        ModalKind::EngineBench => { self.nav = 5; self.reset_scroll(0.0); }
                    }
                }
            }
            HitAction::ToggleAllowedDrive(d) => {
                if self.app_cfg.allowed_drives.is_empty() {
                    self.app_cfg.allowed_drives = self.all_drives.clone();
                }
                if let Some(pos) = self.app_cfg.allowed_drives.iter().position(|x| x.eq_ignore_ascii_case(&d)) {
                    if self.app_cfg.allowed_drives.len() <= 1 {
                        self.toast("至少需保留 1 个允许扫描的固定盘符", true);
                        return;
                    }
                    self.app_cfg.allowed_drives.remove(pos);
                } else {
                    self.app_cfg.allowed_drives.push(d.clone());
                }
                if self.app_cfg.allowed_drives.len() == self.all_drives.len()
                    && self.all_drives.iter().all(|a| self.app_cfg.allowed_drives.iter().any(|x| x.eq_ignore_ascii_case(a)))
                {
                    self.app_cfg.allowed_drives.clear();
                }
                let _ = store::save_settings(&self.app_cfg);
                self.spawn_overview_refresh();
                if !self.app_cfg.allowed_drives.is_empty()
                    && !self.app_cfg.allowed_drives.iter().any(|x| x.eq_ignore_ascii_case(&self.active_drive))
                {
                    if let Some(first) = self.app_cfg.allowed_drives.first().cloned() {
                        self.spawn_breakdown(&first);
                    }
                }
                self.toast("已更新允许扫描盘符白名单", false);
            }
            HitAction::ToggleAiSendFilenames => {
                self.ai_cfg.send_filenames = !self.ai_cfg.send_filenames;
                let _ = ai_client::save_ai_config(&self.ai_cfg);
                self.toast(
                    if self.ai_cfg.send_filenames { "已允许向在线 AI 发送文件名（用户名会自动隐藏）" }
                    else { "已开启严格隐私保护：仅向在线 AI 发送文件类型与大小" },
                    false,
                );
            }
            HitAction::CleanupHistoryBackup { id, label } => {
                self.spawn_cleanup_mig_backup(id, label);
            }
            HitAction::RollbackHistoryMig { id, src } => {
                self.toast(format!("正在按记录搬回原位：{src}…"), false);
                self.spawn_rollback_mig(id);
            }
            HitAction::RecoverInterruptedMig { src, recovery_path, kind } => {
                if !self.require_writable_live() { return; }
                match migrator::recover_interrupted_migration(&src, &recovery_path, kind) {
                    Ok(p) => {
                        self.spawn_mig_history();
                        self.drill_cache.clear();
                        self.toast(
                            if self.lang == "en" { format!("Recovered original folder: {p}") } else { format!("已恢复中断的目录：{p}") },
                            false,
                        );
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::CancelModal => { self.modal = None; }
            HitAction::SetExpRoot(r) => {
                self.exp_root = r.clone();
                if self.exp_sub == ExpSub::Tree {
                    let tp = if r.eq_ignore_ascii_case("ALL") { format!("{}\\", self.active_drive) } else { r };
                    self.spawn_exp_tree(&tp);
                } else if self.exp_sub == ExpSub::Large { self.spawn_large(); }
                else if self.exp_sub == ExpSub::Dups { self.spawn_dups(); }
                else { let q = self.search_query.clone(); self.run_search(q); }
            }
            HitAction::SetSearchCat(c) => { self.search_cat = c; let q = self.search_query.clone(); self.run_search(q); }
            HitAction::SetSearchMinMb(mb) => { self.search_min_mb = mb; let q = self.search_query.clone(); self.run_search(q); }
            HitAction::RebuildFileIndex => self.spawn_rebuild_index(),
            HitAction::SetLargeMin(mb) => { self.large_min_mb = mb; self.spawn_large(); }
            HitAction::ScanLarge => self.spawn_large(),
            HitAction::SetDupMin(mb) => { self.dup_min_mb = mb; }
            HitAction::SetDupLock(lk) => {
                self.dup_lock = lk;
                self.recompute_dup_selection();
            }
            HitAction::ScanDups => self.spawn_dups(),
            HitAction::RunSearch(q) => self.run_search(q),
            HitAction::PasteSearch => {
                if let Some(txt) = data::read_clipboard_text() { self.run_search(txt.trim().to_string()); }
                else { self.toast("剪贴板里没有关键词", true); }
            }
            HitAction::SetMigTarget(t) => {
                self.mig_target = t;
                let leaf = Path::new(self.mig_custom_src.trim()).file_name().and_then(|s| s.to_str()).unwrap_or("CustomFolder");
                if self.mig_target != "C:" {
                    self.mig_custom_dst = format!("{}\\TidyDrive\\Custom\\{leaf}", self.mig_target);
                }
                self.spawn_mig_safety_check(false);
            }
            HitAction::ScanMig => { self.spawn_mig(); self.spawn_junctions(); }
            HitAction::InspectCustomMig => {
                self.spawn_mig_safety_check(false);
                self.toast("正在后台运行 5 项安全与进程占用安检…", false);
            }
            HitAction::ResetMigDst => {
                let leaf = Path::new(self.mig_custom_src.trim()).file_name().and_then(|s| s.to_str()).unwrap_or("CustomFolder");
                if self.mig_target != "C:" {
                    self.mig_custom_dst = format!("{}\\TidyDrive\\Custom\\{leaf}", self.mig_target);
                    self.spawn_mig_safety_check(false);
                    self.toast("已恢复推荐目标路径", false);
                }
            }
            HitAction::RefreshMigHistory => self.spawn_mig_history(),
            HitAction::RefreshLedger => {
                self.spawn_ledger_refresh(60);
                self.toast(i18n::tr(&self.lang, "正在刷新本地操作账本…", "Refreshing ledger…"), false);
            }
            HitAction::ToggleFaq360 => { self.faq_360_open = !self.faq_360_open; }
            HitAction::PinCustomMig => self.handle_pin_custom_mig(),
            HitAction::RemoveMigPin(idx) => {
                if idx < self.custom_mig_pins.len() {
                    self.custom_mig_pins.remove(idx);
                    let _ = store::save_custom_mig_presets(&self.custom_mig_pins);
                    if self.mig_loaded { self.spawn_mig(); }
                }
            }
            HitAction::StartCustomMig => {
                self.spawn_mig_safety_check(true);
            }
            HitAction::SelectAiPreset(pid) => {
                if let Some(&(id, _lbl, url, model)) = ai_client::AI_PRESETS.iter().find(|p| p.0 == pid) {
                    let new_fp = ai_client::endpoint_fingerprint(id, url);
                    if new_fp != self.ai_last_ep_fp && !self.ai_cfg.api_key.is_empty() {
                        self.ai_cfg.api_key.clear();
                        self.input.clear_undo_for(FocusField::ApiKey);
                        self.toast(i18n::tr(&self.lang, "已切换模型厂商，旧 API Key 已自动清空防错发", "Provider changed; previous API key cleared"), false);
                    }
                    self.ai_cfg.provider = id.into();
                    self.ai_cfg.base_url = url.into();
                    self.ai_cfg.model = model.into();
                    if id == "offline" {
                        self.ai_cfg.enabled = false;
                    }
                    self.ai_last_ep_fp = new_fp;
                }
            }
            HitAction::ToggleAiEnabled => {
                self.ai_cfg.enabled = !self.ai_cfg.enabled;
                let _ = ai_client::save_ai_config(&self.ai_cfg);
            }
            HitAction::SaveAiConfig => {
                let sec = self.ai_timeout_in.trim().parse::<u32>().unwrap_or(25).clamp(5, 120);
                self.ai_cfg.timeout_sec = sec;
                self.ai_timeout_in = sec.to_string();
                if self.ai_cfg.provider != "offline" {
                    if self.ai_cfg.model.trim().is_empty() {
                        self.toast(i18n::tr(&self.lang, "请先填写模型名称（Model）", "Please enter a model name"), true);
                        return;
                    }
                    let u_low = self.ai_cfg.base_url.trim().to_ascii_lowercase();
                    let is_local = u_low.contains("://127.0.0.1") || u_low.contains("://localhost") || u_low.contains("://[::1]");
                    if !u_low.starts_with("https://") && !(u_low.starts_with("http://") && is_local) {
                        self.toast(i18n::tr(&self.lang, "非本地接口必须以 https:// 开头", "Remote API URL must use https://"), true);
                        return;
                    }
                }
                self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                match ai_client::save_ai_config(&self.ai_cfg) {
                    Ok(()) => self.toast(i18n::tr(&self.lang, "AI 配置已保存（密钥仅本机加密）", "AI config saved (encrypted locally)"), false),
                    Err(e) => self.toast(e, true),
                }
            }
            HitAction::SaveAiProfileSlot => self.handle_save_ai_profile_slot(),
            HitAction::EditAiProfile(idx) => {
                if let Some(p) = self.ai_profiles.get(idx) {
                    self.ai_cfg = p.config.clone();
                    self.ai_profile_name = p.label.clone();
                    self.ai_timeout_in = self.ai_cfg.timeout_sec.to_string();
                    self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                    self.toast(i18n::tr(&self.lang, "已回填方案到表单，修改后点「存为多方案」更新", "Profile loaded into form"), false);
                }
            }
            HitAction::ActivateAiProfile(idx) => {
                if let Some(p) = self.ai_profiles.get(idx) {
                    self.ai_cfg = p.config.clone();
                    self.ai_timeout_in = self.ai_cfg.timeout_sec.to_string();
                    self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                    let _ = ai_client::save_ai_config(&self.ai_cfg);
                    self.toast(format!("已切换至方案：{}", p.label), false);
                }
            }
            HitAction::DeleteAiProfile(idx) => {
                if idx < self.ai_profiles.len() {
                    self.ai_profiles.remove(idx);
                    let _ = ai_client::save_ai_profiles(&self.ai_profiles);
                }
            }
            HitAction::ClearAiForm => match ai_client::clear_ai_config_file(&mut self.ai_cfg) {
                Ok(()) => {
                    self.ai_test_badge = None;
                    self.ai_profile_name.clear();
                    self.input.clear_undo_for(FocusField::ApiKey);
                    self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                    self.toast(i18n::tr(&self.lang, "已清空 API 配置并切回离线特征模式", "API config cleared; offline mode active"), false);
                }
                Err(e) => self.toast(e, true),
            },
            HitAction::TestAiConnection => {
                self.ai_busy = true;
                self.ai_test_badge = Some((i18n::tr(&self.lang, "测试中...", "Testing...").into(), true));
                let cfg = self.ai_cfg.clone();
                let tx = self.tx.clone();
                self.spawn_guarded("ai", move || {
                    let res = ai_client::test_ai_connection_timed(&cfg);
                    let _ = tx.send(BgMsg::AiTestDone(res));
                });
            }
            HitAction::SaveAppSettings => self.apply_and_save_settings(),
            HitAction::ResetAppSettings => {
                self.app_cfg = AppSettings::default();
                self.dark_mode = false;
                self.lang = "zh-CN".into();
                self.set_default_drive = self.app_cfg.default_drive.clone();
                self.set_pref_mig = self.app_cfg.preferred_mig.clone();
                self.set_low_gb = self.app_cfg.low_space_gb.to_string();
                self.set_big_mb = self.app_cfg.large_min_mb.to_string();
                self.set_dup_mb = self.app_cfg.dup_min_mb.to_string();
                self.set_prev_timeout = self.app_cfg.rule_preview_timeout_sec.to_string();
                self.set_prev_max = self.app_cfg.rule_preview_max_entries.to_string();
                self.large_min_mb = self.app_cfg.large_min_mb;
                self.dup_min_mb = self.app_cfg.dup_min_mb;
                let _ = store::save_settings(&self.app_cfg);
                let _ = ai_client::clear_all_ai_secrets();
                self.ai_cfg = AiConfig::default();
                self.ai_last_ep_fp = ai_client::endpoint_fingerprint(&self.ai_cfg.provider, &self.ai_cfg.base_url);
                self.input.clear_undo_for(FocusField::ApiKey);
                self.ai_profiles.clear();
                self.sync_dwm();
                self.spawn_overview_refresh();
                self.toast(i18n::tr(&self.lang, "已恢复默认参数、语言与盘符范围，并清空本地 AI 密钥", "Defaults restored & local AI secrets cleared"), false);
            }
            HitAction::ToggleDryRun => {
                self.app_cfg.dry_run = !self.app_cfg.dry_run;
                let _ = store::save_settings(&self.app_cfg);
                self.toast(if self.app_cfg.dry_run {
                    i18n::tr(&self.lang, "已开启演练模式：清理只预览统计，不会移入回收站", "Dry-run ON: cleanup previews only")
                } else {
                    i18n::tr(&self.lang, "已关闭演练模式：清理恢复正常移入回收站", "Dry-run OFF: normal Recycle Bin cleanup")
                }, false);
            }
            HitAction::ToggleLowSpaceAlert => {
                self.app_cfg.low_space_alert = !self.app_cfg.low_space_alert;
                self.low_space_warned = false;
                let _ = store::save_settings(&self.app_cfg);
            }
            HitAction::ToggleReadonlyMode => {
                self.readonly_mode = !self.readonly_mode;
                self.toast(if self.readonly_mode {
                    i18n::tr(&self.lang, "已进入只读急救箱模式：禁止一切删除与搬家写入", "Read-only rescue mode ON")
                } else {
                    i18n::tr(&self.lang, "已退出只读急救箱模式", "Read-only rescue mode OFF")
                }, false);
            }
            HitAction::ToggleSearchSort => {
                self.search_sort_recent = !self.search_sort_recent;
                let q = self.search_query.clone();
                self.run_search(q);
            }
            HitAction::ExportDiagLog => {
                let adapter = self.renderer.as_ref().map(|r| r.adapter_name().to_string()).unwrap_or_else(|| "GPU".into());
                let drvs: Vec<(String, u64, u64)> = self.drives.iter().map(|d| (d.drive.clone(), d.used_bytes, d.total_bytes)).collect();
                let nodes = self.arena.as_ref().map(|a| a.len()).unwrap_or(0);
                match tools::export_redacted_diag_log(env!("CARGO_PKG_VERSION"), &adapter, self.startup_ms, self.self_mem_mb, self.is_elevated, &drvs, nodes, &self.app_cfg) {
                    Ok(p) => {
                        let s = p.to_string_lossy().into_owned();
                        self.toast(format!("已导出脱敏诊断日志：{s}"), false);
                        engine::open_path_in_explorer(&s);
                    }
                    Err(e) => self.toast(i18n::friendly_error(&self.lang, &e), true),
                }
            }
            HitAction::ExportLedgerCsv => {
                match tools::export_ledger_csv(&self.ledger_entries) {
                    Ok(p) => {
                        let s = p.to_string_lossy().into_owned();
                        self.toast(format!("已导出账本 CSV：{s}"), false);
                        engine::open_path_in_explorer(&s);
                    }
                    Err(e) => self.toast(i18n::friendly_error(&self.lang, &e), true),
                }
            }
            HitAction::ReportBug => {
                let adapter = self.renderer.as_ref().map(|r| r.adapter_name().to_string()).unwrap_or_else(|| "GPU".into());
                let summary = tools::format_bug_env_summary(env!("CARGO_PKG_VERSION"), &adapter, self.startup_ms, self.self_mem_mb, self.is_elevated);
                let _ = data::write_clipboard_text(&summary);
                let opened = tools::open_feedback_browser();
                self.toast(
                    if opened {
                        i18n::tr(&self.lang, "已复制脱敏环境信息并打开反馈页（可粘贴附上诊断日志）", "Copied redacted env info & opened feedback page")
                    } else {
                        i18n::tr(&self.lang, "已复制脱敏环境信息，可手动打开反馈页粘贴", "Copied redacted env info to clipboard")
                    },
                    !opened,
                );
            }
            HitAction::AckPanicLog => {
                tools::archive_previous_panic_log();
                self.modal = None;
            }
            HitAction::SetLargeColdDays(days) => {
                self.large_cold_days = days;
                self.spawn_large();
            }
            HitAction::ToggleTreemapMode(on) => {
                self.ov_treemap_mode = on;
                self.reset_scroll(0.0);
            }
            HitAction::ExportDiagZip => {
                let adapter = self.renderer.as_ref().map(|r| r.adapter_name().to_string()).unwrap_or_else(|| "GPU".into());
                let drvs: Vec<(String, u64, u64)> = self.drives.iter().map(|d| (d.drive.clone(), d.used_bytes, d.total_bytes)).collect();
                let nodes = self.arena.as_ref().map(|a| a.len()).unwrap_or(0);
                match v24_features::export_diag_zip_bundle(env!("CARGO_PKG_VERSION"), &adapter, self.startup_ms, self.self_mem_mb, self.is_elevated, &drvs, nodes, &self.app_cfg) {
                    Ok(p) => {
                        let s = p.to_string_lossy().into_owned();
                        self.toast(format!("已导出诊断 ZIP：{s}"), false);
                        engine::open_path_in_explorer(&s);
                    }
                    Err(e) => self.toast(i18n::friendly_error(&self.lang, &e), true),
                }
            }
            HitAction::ExportScanCsv => {
                match v24_features::export_breakdown_csv(&self.drill_path, &self.drill_items) {
                    Ok(p) => {
                        let s = p.to_string_lossy().into_owned();
                        self.toast(format!("已导出目录 CSV：{s}"), false);
                        engine::open_path_in_explorer(&s);
                    }
                    Err(e) => self.toast(i18n::friendly_error(&self.lang, &e), true),
                }
            }
            HitAction::ExportScanJson => {
                match v24_features::export_breakdown_json(&self.drill_path, &self.drill_items) {
                    Ok(p) => {
                        let s = p.to_string_lossy().into_owned();
                        self.toast(format!("已导出目录 JSON：{s}"), false);
                        engine::open_path_in_explorer(&s);
                    }
                    Err(e) => self.toast(i18n::friendly_error(&self.lang, &e), true),
                }
            }
            HitAction::AddToBasket { path, name, bytes, tag } => {
                if let Some(pos) = self.basket.iter().position(|b| b.path.eq_ignore_ascii_case(&path)) {
                    self.basket.remove(pos);
                    self.toast(i18n::tr(&self.lang, "已从待处理篮子移除", "Removed from Basket"), false);
                } else if !self.is_safe_ui(&path) || !engine::classify_file_safety(&path, &self.installed_app_roots).allow_recycle {
                    self.toast(i18n::tr(&self.lang, "命中保护名单，不能放入篮子", "Protected path cannot be staged"), true);
                } else {
                    self.basket.push(BasketItem { path, name, bytes, tag });
                    let total_b: u64 = self.basket.iter().map(|b| b.bytes).sum();
                    self.toast(
                        if i18n::is_en(&self.lang) {
                            format!("Added to Basket ({} items · {})", self.basket.len(), engine::fmt_bytes(total_b))
                        } else {
                            format!("已加入待处理篮子（共 {} 项 · {}）", self.basket.len(), engine::fmt_bytes(total_b))
                        },
                        false,
                    );
                }
            }
            HitAction::RemoveBasket(idx) => {
                if idx < self.basket.len() { self.basket.remove(idx); }
            }
            HitAction::ClearBasket => {
                self.basket.clear();
                self.toast(i18n::tr(&self.lang, "已清空待处理篮子", "Basket cleared"), false);
            }
            HitAction::BasketRecycleAll => {
                if self.basket.is_empty() { return; }
                let mut items = Vec::new();
                let mut est = 0u64;
                for b in &self.basket {
                    let p = Path::new(&b.path);
                    let action = if p.is_dir() && b.tag != "hygiene" {
                        "clean_children"
                    } else {
                        "clean_file"
                    };
                    if native_cleanup::is_safe_cache_entry(p, action, &self.exclusions)
                        && engine::classify_file_safety(&b.path, &self.installed_app_roots).allow_recycle
                    {
                        items.push(native_cleanup::CleanupItem { path: b.path.clone(), action: action.into() });
                        est = est.saturating_add(b.bytes);
                    }
                }
                if items.is_empty() {
                    self.toast(i18n::tr(&self.lang, "篮子里没有可通过安全检查的项目", "No safe items left in Basket"), true);
                    self.basket.clear();
                } else {
                    let sample = self.basket.iter().take(3).map(|b| b.name.as_str()).collect::<Vec<_>>().join("、");
                    let big = est >= 25 * 1024 * 1024 * 1024 || items.len() >= 30;
                    self.modal = Some(PendingModal {
                        title: if big {
                            i18n::tr(&self.lang, "⚠ 超大批量 · 确认将篮子全部移入回收站", "⚠ Large Batch · Recycle All Basket Items").into()
                        } else {
                            i18n::tr(&self.lang, "确认将篮子里全部项目移入回收站", "Move All Basket Items to Recycle Bin").into()
                        },
                        line1: format!("{} {} {} ({})", i18n::tr(&self.lang, "共", "Total"), items.len(), i18n::tr(&self.lang, "项，预计释放", "items, est."), engine::fmt_bytes(est)),
                        line2: format!("{sample} · {}", i18n::tr(&self.lang, "仅移入回收站（高危确认需鼠标点击）。", "Recycle Bin first (click button to confirm).")),
                        confirm_label: i18n::tr(&self.lang, "全部回收", "Recycle All").into(),
                        is_danger: true,
                        kind: ModalKind::Recycle { items, tag: "basket" },
                    });
                }
            }
            HitAction::BasketHoldAll => {
                if !self.require_writable_live() { return; }
                let drained = std::mem::take(&mut self.basket);
                let excl = self.exclusions.clone();
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在后台移入 7 天暂存箱…", "Moving items to 7-day Hold Box…"), false);
                self.spawn_guarded("vault", move || {
                    let mut ok = 0usize;
                    let mut requeue = Vec::new();
                    for b in drained {
                        match quarantine::quarantine_path(&b.path, "待处理篮子", &excl, 7) {
                            Ok(_) => ok += 1,
                            Err(_) => requeue.push(b),
                        }
                    }
                    let failed = requeue.len();
                    let items = quarantine::load_active_quarantine();
                    let ledger = extras::load_ledger(40);
                    let msg = if failed == 0 {
                        format!("已把篮子里 {ok} 项安全移入 7 天暂存箱")
                    } else {
                        format!("移入 {ok} 项，跳过 {failed} 项（已留在篮子里）")
                    };
                    let _ = tx.send(BgMsg::VaultOpDone { msg, is_err: failed > 0, items, ledger, removed_heur: None, requeue_basket: requeue });
                });
            }
            HitAction::ScanSimilarPhotos => self.spawn_similar_photos(),
            HitAction::ScanHygiene => self.spawn_hygiene(),
            HitAction::ToggleMigGuide => { self.mig_guide_open = !self.mig_guide_open; }
            HitAction::GracefulCloseApps(exes) => {
                self.mig_blocking_apps.clear();
                self.cleanup_blocking_apps.clear();
                let tx = self.tx.clone();
                self.spawn_guarded("graceful_close", move || {
                    let n = everyday_helpers::graceful_close_processes(&exes);
                    let (msg, is_err) = if n > 0 {
                        (format!("已向 {n} 个软件发送安全退出请求（有未保存内容会先提示你保存）"), false)
                    } else {
                        ("未能自动退出，可点「任务管理器」手动关闭后再重试".into(), true)
                    };
                    let _ = tx.send(BgMsg::ToastNotice { msg, is_err });
                });
            }
            HitAction::OpenTaskManager => {
                let _ = everyday_helpers::open_task_manager();
            }
            HitAction::ScanDomesticApps => self.spawn_domestic_apps(),
            HitAction::OpenUpdateDownload => {
                let url = self.update_download_url.as_deref().unwrap_or(everyday_helpers::CNB_RELEASES_URL);
                let ok = everyday_helpers::open_url_safe(url);
                self.toast(
                    if ok {
                        i18n::tr(&self.lang, "已在浏览器打开国内加速下载页（CNB）", "Opened download page in browser")
                    } else {
                        i18n::tr(&self.lang, "未能自动打开浏览器", "Failed to open browser")
                    },
                    !ok,
                );
            }
            HitAction::ToggleWeeklyReminder => {
                let next = !self.app_cfg.weekly_reminder;
                let threshold = self.app_cfg.low_space_gb;
                let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("TidyDriveGlass.exe"));
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在更新系统计划任务…", "Updating scheduled task…"), false);
                self.spawn_guarded("weekly_task", move || {
                    let res = everyday_helpers::set_weekly_low_space_task(next, threshold, &exe);
                    let _ = tx.send(BgMsg::WeeklyTaskDone { next, res });
                });
            }
            HitAction::OpenMsSettings(uri) => {
                let ok = everyday_helpers::open_ms_settings(uri);
                if !ok {
                    self.toast(i18n::tr(&self.lang, "未能打开系统设置页，可从开始菜单打开「设置」", "Failed to open Windows Settings"), true);
                }
            }
            HitAction::JumpSearchExt(ext) => {
                self.nav = 2;
                self.exp_sub = ExpSub::Search;
                self.exp_root = self.active_drive.clone();
                self.run_search(ext);
            }
            HitAction::JumpOrphans => {
                self.nav = 1;
                self.clean_sub = CleanSub::Orphans;
                self.reset_scroll(0.0);
                if !self.orphans_loaded {
                    self.spawn_orphans();
                }
            }
            HitAction::JumpHealth => {
                self.nav = 0;
                self.ov_sub = OvSub::Health;
                self.reset_scroll(0.0);
                if !self.health_meta_loaded {
                    self.spawn_health_meta();
                }
            }
            HitAction::AskRecycleDomesticSafe => {
                let mut items = Vec::new();
                let mut total_b = 0u64;
                for d in &self.domestic_apps {
                    if d.tier != everyday_helpers::AppTierKind::SafeCache {
                        continue;
                    }
                    if everyday_helpers::is_forbidden_browser_state_path(Path::new(&d.path)) {
                        continue;
                    }
                    if !native_cleanup::is_safe_with_exclusions(Path::new(&d.path), &self.exclusions) {
                        continue;
                    }
                    total_b = total_b.saturating_add(d.bytes);
                    items.push(native_cleanup::CleanupItem {
                        path: d.path.clone(),
                        action: "clean_children".into(),
                    });
                }
                if items.is_empty() {
                    self.toast(i18n::tr(&self.lang, "当前没有可一键回收的纯缓存项", "No safe app caches ready to recycle"), true);
                } else {
                    self.modal = Some(PendingModal {
                        title: i18n::tr(&self.lang, "确认一键回收纯缓存（不掉登录）", "Recycle All Safe App Caches").into(),
                        line1: format!("{} {} {} ({})", i18n::tr(&self.lang, "共选中", "Selected"), items.len(), i18n::tr(&self.lang, "项纯缓存，合计约", "pure cache folders, est."), engine::fmt_bytes(total_b)),
                        line2: i18n::tr(&self.lang, "仅清理可自动重建的网页/脚本/渲染缓存，聊天数据库、登录态与接收文件已硬锁跳过，并先入回收站。", "Only rebuildable caches are included; chat DBs, logins & received files are locked and skipped.").into(),
                        confirm_label: i18n::tr(&self.lang, "回收全部纯缓存", "Recycle Caches").into(),
                        is_danger: true,
                        kind: ModalKind::Recycle { items, tag: "domestic" },
                    });
                }
            }
            HitAction::ShowLastCleanupDetails => {
                let mut md = String::from("# 本次清理明细（点击任意行可复制路径）\n\n");
                if self.last_cleanup_paths.is_empty() {
                    md.push_str("暂无成功移入回收站的路径记录。\n");
                } else {
                    for p in &self.last_cleanup_paths {
                        md.push_str(&format!("- {p}\n"));
                    }
                }
                if let Some((_, _, ref skips, _, _)) = self.cleanup_report_detail {
                    if !skips.is_empty() {
                        md.push_str("\n## 跳过项\n");
                        for (p, r) in skips.iter().take(40) {
                            md.push_str(&format!("- {p} ({r})\n"));
                        }
                    }
                }
                self.report_preview_md = md;
                self.report_scroll = 0;
                self.modal = Some(PendingModal {
                    title: i18n::tr(&self.lang, "本次移入回收站明细", "Last Cleanup Details").into(),
                    line1: i18n::tr(&self.lang, "可直接复制路径去 Windows 回收站定位恢复。", "Click any line to copy path for quick restore.").into(),
                    line2: String::new(),
                    confirm_label: i18n::tr(&self.lang, "关闭", "Close").into(),
                    is_danger: false,
                    kind: ModalKind::ReportPreview,
                });
            }
            HitAction::PreviewWinappRules => {
                let mut md = String::new();
                if let Ok(local) = std::env::var("LOCALAPPDATA") {
                    let rp = PathBuf::from(local).join("TidyDrive").join("rules_windows.json");
                    if let Ok(raw) = std::fs::read_to_string(&rp) {
                        let rep = winapp_rules::validate_rules_windows_schema(&raw);
                        md.push_str(&format!("## rules_windows.json 校验\n- 有效规则：{} 条\n", rep.valid_count));
                        for rej in rep.rejected {
                            md.push_str(&format!("- 安全过滤：{rej}\n"));
                        }
                        md.push('\n');
                    } else {
                        md.push_str("## rules_windows.json\n- 本机尚未配置覆盖文件（正使用内置规则）。\n\n");
                    }
                }
                let clip_rules = data::read_clipboard_text()
                    .filter(|s| s.contains('[') && s.to_lowercase().contains("filekey"))
                    .map(|s| winapp_rules::parse_winapp2_safe_rules(&s))
                    .unwrap_or_default();
                let title = i18n::tr(&self.lang, "声明式规则校验与 winapp2 只读预览", "Rule Schema Audit & winapp2 Preview").to_string();
                let line1 = i18n::tr(&self.lang, "仅做安全语法校验与只读体积预览，不会修改注册表或删除任何文件。", "Read-only validation & preview; zero registry edits or deletions.").to_string();
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在后台只读预览规则命中体积…", "Auditing rule hits in background…"), false);
                self.spawn_guarded("winapp_preview", move || {
                    let mut out = md;
                    if !clip_rules.is_empty() {
                        out.push_str(&format!("已从剪贴板解析 {} 条安全 FileKey（全部强制 L2，已自动丢弃所有 RegKey/ExcludeKey/系统目录）：\n\n", clip_rules.len()));
                    }
                    out.push_str(&winapp_rules::preview_winapp_audit_markdown(&clip_rules));
                    let _ = tx.send(BgMsg::ReportReady { title, line1, md: out });
                });
            }
            HitAction::CheckUpdates => {
                if !self.update_checking {
                    self.update_checking = true;
                    let tx = self.tx.clone();
                    let cur = env!("CARGO_PKG_VERSION");
                    self.spawn_guarded("update", move || {
                        let _ = tx.send(BgMsg::UpdateChecked(tools::check_github_latest_release(cur)));
                    });
                }
            }
            HitAction::SetRuleRisk(r) => { self.rule_risk_in = r.into(); }
            HitAction::SetRuleAction(a) => { self.rule_action_in = a.into(); }
            HitAction::ScanHeuristic => self.spawn_heuristic(),
            HitAction::SetHeuristicFilter(f) => { self.heur_filter = f; self.reset_scroll(0.0); }
            HitAction::QuarantineNow { path, reason } => {
                if !self.require_writable_live() { return; }
                let excl = self.exclusions.clone();
                let tx = self.tx.clone();
                self.spawn_guarded("vault", move || {
                    let (msg, is_err, rem) = match quarantine::quarantine_path(&path, &reason, &excl, quarantine::DEFAULT_TTL_DAYS) {
                        Ok(it) => (format!("已 0.1ms 零拷贝隔离 {}（7 天可随时 1 秒恢复）", engine::fmt_bytes(it.bytes)), false, Some(path)),
                        Err(e) => (e, true, None),
                    };
                    let items = quarantine::load_active_quarantine();
                    let ledger = extras::load_ledger(40);
                    let _ = tx.send(BgMsg::VaultOpDone { msg, is_err, items, ledger, removed_heur: rem, requeue_basket: Vec::new() });
                });
            }
            HitAction::JudgeHeuristic(idx) => {
                if let Some(f) = self.heur_stats.as_ref().and_then(|s| s.findings.get(idx)).cloned() {
                    let has_online = self.ai_cfg.enabled && self.ai_cfg.provider != "offline";
                    if !has_online {
                        let text = heuristic::offline_grey_zone_verdict(&f);
                        let _ = self.tx.send(BgMsg::JudgeReply { text });
                    } else {
                        self.judge_busy = true;
                        let include_names = self.ai_cfg.send_filenames;
                        let dossier = heuristic::build_grey_zone_dossier_opts(&f, include_names);
                        let cfg = self.ai_cfg.clone();
                        let excl = self.exclusions.clone();
                        let app_roots = self.installed_app_roots.clone();
                        let target = PathBuf::from(&f.path);
                        let tx = self.tx.clone();
                        self.spawn_guarded("ai", move || {
                            let sys = "你是 TidyDrive Windows 文件安全助手。请用普通人看得懂的大白话，仅根据结构信息判断能否清理，严禁把个人数据判为安全，严格返回 JSON。";
                            let text = match ai_client::call_chat_completion(&cfg, sys, &dossier) {
                                Ok(raw) => {
                                    if let Some(v) = ai_client::parse_structured_ai_verdict_guarded(&raw, &target, &excl, &app_roots) {
                                        let ov = if v.guardrail_overridden { "\n⚠ 已触发系统/白名单安全保护，不允许自动删除！" } else { "" };
                                        format!("【AI 建议 · {}{ov}】\n说明：{}\n建议：{}\n\n原始分析：\n{raw}", if v.risk == "L1" { "可安全清理" } else if v.risk == "L3" { "重要文件别删" } else { "建议先看看" }, v.summary, v.advice)
                                    } else {
                                        raw
                                    }
                                }
                                Err(e) => format!("联网分析失败（{e}），已改用本地建议：\n\n{}", heuristic::offline_grey_zone_verdict(&f)),
                            };
                            let _ = tx.send(BgMsg::JudgeReply { text });
                        });
                    }
                }
            }
            HitAction::ExportRulepack => {
                let tx = self.tx.clone();
                self.spawn_guarded("rulepack", move || {
                    let msg = match rulepack::export_starter_rulepack() {
                        Ok(fp) => {
                            let s = fp.to_string_lossy().into_owned();
                            let summary = rulepack::active_rulepack_summary();
                            BgMsg::RulepackOpDone { msg: Some(format!("已导出自定义深查规则模板：{s}")), is_err: false, summary, close_modal: false, open_path: Some(s) }
                        }
                        Err(e) => BgMsg::RulepackOpDone { msg: Some(e), is_err: true, summary: rulepack::active_rulepack_summary(), close_modal: false, open_path: None },
                    };
                    let _ = tx.send(msg);
                });
            }
            HitAction::OpenRulepackModal => {
                self.rulepack_summary = rulepack::active_rulepack_summary();
                let (cnt, sha, custom) = &self.rulepack_summary;
                let short_sha = if sha.len() >= 12 { &sha[..12] } else { sha.as_str() };
                self.modal = Some(PendingModal {
                    title: i18n::tr(&self.lang, "深查规则设置（高级）", "Rulepack Manager (Advanced)").into(),
                    line1: format!("{} {cnt} {} · 校验码 {short_sha}… · {}",
                        i18n::tr(&self.lang, "当前生效", "Active:"),
                        i18n::tr(&self.lang, "条（需你确认才会删）", "rules (review required)"),
                        if *custom { i18n::tr(&self.lang, "自定义", "Custom") } else { i18n::tr(&self.lang, "内置默认", "Default") }),
                    line2: i18n::tr(&self.lang, "普通用户不用改；进阶用户可导入 JSON 或填 https:// 地址并核对校验码。", "Optional for everyday users; paste JSON or sync https:// with checksum.").into(),
                    confirm_label: i18n::tr(&self.lang, "更新并校验", "Fetch & Verify").into(),
                    is_danger: false,
                    kind: ModalKind::RulepackSync,
                });
            }
            HitAction::ImportRulepackClipboard => {
                match data::read_clipboard_text() {
                    Some(txt) if !txt.trim().is_empty() => {
                        let sha_owned = if self.rulepack_sha_in.trim().is_empty() { None } else { Some(self.rulepack_sha_in.trim().to_string()) };
                        let tx = self.tx.clone();
                        self.spawn_guarded("rulepack", move || {
                            let msg = match rulepack::import_rulepack_json_verified(&txt, sha_owned.as_deref()) {
                                Ok(cnt) => BgMsg::RulepackOpDone { msg: Some(format!("已导入规则：{cnt} 条（默认需你确认才会删）")), is_err: false, summary: rulepack::active_rulepack_summary(), close_modal: true, open_path: None },
                                Err(e) => BgMsg::RulepackOpDone { msg: Some(e), is_err: true, summary: rulepack::active_rulepack_summary(), close_modal: false, open_path: None },
                            };
                            let _ = tx.send(msg);
                        });
                    }
                    _ => self.toast(i18n::tr(&self.lang, "剪贴板为空，请先复制 rulepack.json 内容", "Clipboard is empty; copy rulepack.json first"), true),
                }
            }
            HitAction::FetchRulepackHttps => {
                if self.rulepack_busy { return; }
                self.rulepack_busy = true;
                let url = self.rulepack_url_in.clone();
                let sha = self.rulepack_sha_in.clone();
                let tx = self.tx.clone();
                self.spawn_guarded("rulepack", move || {
                    let res = rulepack::fetch_rulepack_from_https(&url, &sha);
                    let _ = tx.send(BgMsg::RulepackSynced(res));
                });
            }
            HitAction::RefreshVault => {
                self.vault_items = quarantine::load_active_quarantine();
                self.toast(format!("暂存箱共有 {} 项", self.vault_items.len()), false);
            }
            HitAction::RestoreVault(id) => {
                if !self.require_writable_live() { return; }
                let tx = self.tx.clone();
                self.spawn_guarded("vault", move || {
                    let (msg, is_err) = match quarantine::restore_quarantine_item(&id) {
                        Ok(orig) => (format!("已 1 秒无损恢复至：{orig}"), false),
                        Err(e) => (e, true),
                    };
                    let items = quarantine::load_active_quarantine();
                    let ledger = extras::load_ledger(40);
                    let _ = tx.send(BgMsg::VaultOpDone { msg, is_err, items, ledger, removed_heur: None, requeue_basket: Vec::new() });
                });
            }
            HitAction::PurgeVault(id) => {
                if !self.require_writable_live() { return; }
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在后台彻底清空暂存项…", "Purging vault item in background…"), false);
                self.spawn_guarded("vault", move || {
                    let (msg, is_err) = match quarantine::purge_quarantine_item(&id) {
                        Ok(b) => (format!("已彻底释放物理空间 {}", engine::fmt_bytes(b)), false),
                        Err(e) => (e, true),
                    };
                    let items = quarantine::load_active_quarantine();
                    let ledger = extras::load_ledger(40);
                    let _ = tx.send(BgMsg::VaultOpDone { msg, is_err, items, ledger, removed_heur: None, requeue_basket: Vec::new() });
                });
            }
            HitAction::PurgeExpiredVault => {
                if !self.require_writable_live() { return; }
                let tx = self.tx.clone();
                self.toast(i18n::tr(&self.lang, "正在后台清空到期暂存项…", "Purging expired vault items…"), false);
                self.spawn_guarded("vault", move || {
                    let (cnt, b) = quarantine::purge_expired_quarantine();
                    let items = quarantine::load_active_quarantine();
                    let ledger = extras::load_ledger(40);
                    let _ = tx.send(BgMsg::VaultOpDone {
                        msg: format!("已清空 {cnt} 项到期隔离数据，释放 {}", engine::fmt_bytes(b)),
                        is_err: false,
                        items,
                        ledger,
                        removed_heur: None,
                        requeue_basket: Vec::new(),
                    });
                });
            }
            HitAction::AddExclusion => self.add_exclusion_from_input(),
            HitAction::RemoveExclusion(idx) => {
                if idx < self.exclusions.len() {
                    self.exclusions.remove(idx);
                    let _ = store::save_exclusions(&self.exclusions);
                }
            }
            HitAction::AddCustomRule => self.add_rule_from_input(),
            HitAction::RemoveCustomRule(idx) => {
                if idx < self.custom_rules.len() {
                    self.custom_rules.remove(idx);
                    let _ = store::save_custom_rules(&self.custom_rules);
                }
            }
            HitAction::CreateDesktopShortcut => match data::create_desktop_shortcut() {
                Ok(p) => self.toast(format!("已创建桌面快捷方式：{}", p.file_name().unwrap_or_default().to_string_lossy()), false),
                Err(e) => self.toast(e, true),
            },
            HitAction::CopyMcpConfig => {
                let exe_path = std::env::current_exe()
                    .map(|p| p.to_string_lossy().replace('\\', "\\\\"))
                    .unwrap_or_else(|_| "TidyDriveGlass.exe".to_string());
                let json = format!(
                    "{{\n  \"mcpServers\": {{\n    \"tidydrive\": {{\n      \"command\": \"{exe_path}\",\n      \"args\": [\"--mcp\"]\n    }}\n  }}\n}}"
                );
                if data::write_clipboard_text(&json) {
                    self.toast(i18n::tr(&self.lang, "已复制纯 Rust 只读 MCP 配置（无需 Python）", "Copied pure-Rust read-only MCP config"), false);
                }
            }
        }
    }

}

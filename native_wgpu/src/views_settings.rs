//! Settings, Protection Whitelist, Custom Rules & Ledger view module.

use super::*;

impl App {
    pub(crate) fn view_settings(&mut self, sc: &mut Scene, mx: f32, mw: f32, log_h: f32, snap_scroll: f32) {
        let l = self.lang.as_str();
        sc.text(false, i18n::tr(l, "设置与保护名单", "Settings & Protection"), mx, 26.0, 460.0, 25.0, true, sc.t.fg1, false);
        sc.text(false, i18n::tr(l, "调整主题、语言、清理门槛、不能碰的文件夹以及 AI 助手连接", "Theme, language, thresholds, protected folders and AI assistant"), mx, 60.0, 640.0, 12.5, false, sc.t.fg2, false);

        let c_main = [mx, 96.0, mw, (log_h - 156.0).max(320.0)];
        sc.glass_card(c_main, 18.0);
        let px = c_main[0] + 22.0;
        let pw = c_main[2] - 44.0;
        let list_top = c_main[1] + 12.0;
        let list_bot = c_main[1] + c_main[3] - 12.0;
        sc.list_clip = [c_main[0] + 6.0, list_top, c_main[2] - 12.0, (list_bot - list_top).max(1.0)];

        let mut y = sc.snap(list_top + 6.0 - snap_scroll);
        let vis = |yy: f32, hh: f32| yy + hh >= list_top - 4.0 && yy <= list_bot + 4.0;

        // 1. Theme, Language, Shortcut & Admin Elevation (responsive wrap below 830px card width!)
        let wrap_app_row = pw < 830.0;
        let app_row_h = if wrap_app_row { 78.0 } else { 40.0 };
        if vis(y, app_row_h) {
            sc.text(true, i18n::tr(l, "外观与语言", "Appearance"), px, y, 126.0, 14.5, true, sc.t.fg1, false);
            sc.btn(true, [px + 132.0, y - 4.0, 64.0, 29.0], i18n::tr(l, "浅色", "Light"), 0, !self.dark_mode, HitAction::SetTheme(false));
            sc.btn(true, [px + 202.0, y - 4.0, 64.0, 29.0], i18n::tr(l, "深色", "Dark"), 0, self.dark_mode, HitAction::SetTheme(true));
            sc.btn(true, [px + 280.0, y - 4.0, 64.0, 29.0], "中文", 0, !i18n::is_en(l), HitAction::SetLang("zh-CN"));
            sc.btn(true, [px + 350.0, y - 4.0, 68.0, 29.0], "English", 0, i18n::is_en(l), HitAction::SetLang("en"));
            let ry = if wrap_app_row { y + 34.0 } else { y - 4.0 };
            let rx_base = if wrap_app_row { px + 404.0 } else { px + pw };
            sc.btn(true, [rx_base - 404.0, ry, 74.0, 29.0], i18n::tr(l, "安全须知", "Safety"), 0, false, HitAction::OpenSafetyNotice);
            sc.btn(true, [rx_base - 322.0, ry, 136.0, 29.0], i18n::tr(l, "创建桌面快捷方式", "Desktop Shortcut"), 0, false, HitAction::CreateDesktopShortcut);
            if !self.is_elevated {
                sc.btn(true, [rx_base - 178.0, ry, 178.0, 29.0], i18n::tr(l, "⚡ 管理员模式重启", "⚡ Relaunch Admin"), 1, false, HitAction::AskConfirm {
                    title: i18n::tr(l, "以管理员权限重启 TidyDrive", "Relaunch as Administrator").into(),
                    line1: i18n::tr(l, "将弹出系统确认框，允许后可扫描受限系统文件夹并加速。", "Prompts Windows UAC to access restricted system caches faster.").into(),
                    line2: String::new(),
                    label: i18n::tr(l, "继续开启", "Relaunch Elevated").into(),
                    danger: false,
                    action: Box::new(HitAction::RelaunchAdminMft),
                });
            } else {
                sc.pill(true, rx_base - 150.0, ry + 2.5, 150.0, 24.0, i18n::tr(l, "高速管理员模式", "Elevated Mode"), sc.t.green_u, rgba(52, 199, 89, 0.16), [0.0; 4]);
            }
        }
        y += app_row_h;

        // 2. Threshold Preferences + Default/Preferred Drives + Preview Guards + MCP Config
        if vis(y, 156.0) {
            sc.divider(true, px, y, pw);
            y += 12.0;
            sc.text(true, i18n::tr(l, "提醒门槛、默认盘符（含进阶连接）", "Thresholds & Default Drives"), px, y, 360.0, 14.0, true, sc.t.fg1, false);
            sc.btn(true, [px + pw - 236.0, y - 4.0, 112.0, 28.0], i18n::tr(l, "复制AI连接", "Copy AI Config"), 0, false, HitAction::CopyMcpConfig);
            sc.btn(true, [px + pw - 116.0, y - 4.0, 54.0, 28.0], i18n::tr(l, "保存", "Save"), 1, false, HitAction::SaveAppSettings);
            sc.btn(true, [px + pw - 56.0, y - 4.0, 56.0, 28.0], i18n::tr(l, "重置", "Reset"), 0, false, HitAction::AskConfirm {
                title: i18n::tr(l, "确认恢复全部默认设置", "Reset All Settings").into(),
                line1: i18n::tr(l, "将重置阈值、主题、语言、盘符范围，并清空本地保存的 AI API Key。", "Resets thresholds, theme, language, allowed drives, and clears saved AI secrets.").into(),
                line2: String::new(),
                label: i18n::tr(l, "确认重置", "Reset All").into(),
                danger: true,
                action: Box::new(HitAction::ResetAppSettings),
            });
            y += 32.0;
            let fw = (pw - 36.0) / 3.0;
            sc.text(true, i18n::tr(l, "低空间告警 (GB)", "Low Space Alert (GB)"), px, y, fw, 11.0, false, sc.t.fg2, false);
            sc.text(true, i18n::tr(l, "大文件阈值 (MB)", "Large File Min (MB)"), px + fw + 18.0, y, fw, 11.0, false, sc.t.fg2, false);
            sc.text(true, i18n::tr(l, "去重阈值 (MB)", "Dedup Min (MB)"), px + (fw + 18.0) * 2.0, y, fw, 11.0, false, sc.t.fg2, false);
            y += 18.0;
            sc.text_input(true, [px, y, fw, 30.0], FocusField::SetLowGb, &self.set_low_gb, "20", false, self.input.caret_bytes);
            sc.text_input(true, [px + fw + 18.0, y, fw, 30.0], FocusField::SetBigMb, &self.set_big_mb, "100", false, self.input.caret_bytes);
            sc.text_input(true, [px + (fw + 18.0) * 2.0, y, fw, 30.0], FocusField::SetDupMb, &self.set_dup_mb, "20", false, self.input.caret_bytes);
            y += 36.0;
            let fw4 = (pw - 48.0) / 4.0;
            sc.text(true, i18n::tr(l, "默认扫描盘符", "Default Scan Drive"), px, y, fw4, 11.0, false, sc.t.fg2, false);
            sc.text(true, i18n::tr(l, "首选搬家目标盘", "Preferred Mig Drive"), px + fw4 + 16.0, y, fw4, 11.0, false, sc.t.fg2, false);
            sc.text(true, i18n::tr(l, "预览超时 (秒)", "Preview Timeout (s)"), px + (fw4 + 16.0) * 2.0, y, fw4, 11.0, false, sc.t.fg2, false);
            sc.text(true, i18n::tr(l, "预览最大抽样数", "Preview Max Entries"), px + (fw4 + 16.0) * 3.0, y, fw4, 11.0, false, sc.t.fg2, false);
            y += 18.0;
            sc.text_input(true, [px, y, fw4, 30.0], FocusField::SetDefaultDrive, &self.set_default_drive, "C:", false, self.input.caret_bytes);
            sc.text_input(true, [px + fw4 + 16.0, y, fw4, 30.0], FocusField::SetPrefMig, &self.set_pref_mig, "D:", false, self.input.caret_bytes);
            sc.text_input(true, [px + (fw4 + 16.0) * 2.0, y, fw4, 30.0], FocusField::SetPreviewTimeout, &self.set_prev_timeout, "8", false, self.input.caret_bytes);
            sc.text_input(true, [px + (fw4 + 16.0) * 3.0, y, fw4, 30.0], FocusField::SetPreviewMax, &self.set_prev_max, "15000", false, self.input.caret_bytes);
            y += 40.0;
        } else {
            y += 166.0;
        }

        // 2b. Allowed Fixed Drives Scope
        if vis(y, 44.0) {
            sc.divider(true, px, y, pw);
            sc.text(true, i18n::tr(l, "允许参与扫描与全盘索引的盘符", "Allowed Drives (Scan & Index)"), px, y + 11.0, 226.0, 13.0, true, sc.t.fg1, false);
            let mut dx = px + 234.0;
            for d in &self.all_drives {
                let on = self.app_cfg.allowed_drives.is_empty() || self.app_cfg.allowed_drives.iter().any(|x| x.eq_ignore_ascii_case(d));
                let lbl = if on { format!("✓ {d}") } else { d.clone() };
                let bw = est_text_w(&lbl, 11.5) + 18.0;
                if dx + bw <= px + pw - 190.0 {
                    sc.btn(true, [dx, y + 6.0, bw, 28.0], &lbl, 0, on, HitAction::ToggleAllowedDrive(d.clone()));
                }
                dx += bw + 6.0;
            }
            sc.text(true, i18n::tr(l, "关闭盘符可跳过常规扫描/建索引", "Uncheck drives to exclude from scans"), px + pw - 188.0, y + 13.0, 188.0, 10.5, false, sc.t.fg3, true);
        }
        y += 44.0;

        // 3. Engine Diagnostics Table
        let adapter = self.renderer.as_ref().map(|r| r.adapter_name().to_string()).unwrap_or_else(|| "GPU".into());
        let rows = [
            (i18n::tr(l, "渲染与文本引擎", "Renderer & Text"), i18n::tr(l, "Rust + wgpu 24 + WGSL 双遍高斯模糊 + glyphon 0.8 (ShapeCache)", "Rust + wgpu 24 + WGSL Dual-Pass Blur + glyphon 0.8")),
            (i18n::tr(l, "GPU 适配器", "GPU Adapter"), adapter.as_str()),
            (i18n::tr(l, "安全保护", "Safety Guard"), i18n::tr(l, "单文件免安装 · 默认进回收站 · 自动跳过云盘未下载文件", "Standalone · Recycle Bin first · Cloud-safe")),
            (i18n::tr(l, "本软件占用内存", "App Memory Used"), &format!("{:.1} MB (PID {})", self.self_mem_mb, std::process::id())),
            (i18n::tr(l, "冷启动至首帧", "Cold Start to First Frame"), &format!("{:.0} ms", self.startup_ms)),
        ];
        for (k, v) in rows {
            if vis(y, 30.0) {
                sc.divider(true, px, y, pw);
                sc.text(true, k, px, y + 7.0, 180.0, 12.0, false, sc.t.fg2, false);
                sc.text(true, fit_single_line(v, (pw - 188.0).max(160.0), 11.8, false), px + 180.0, y + 7.0, (pw - 188.0).max(160.0), 11.8, true, sc.t.fg1, true);
            }
            y += 30.0;
        }
        if vis(y, 36.0) {
            sc.btn(true, [px + pw - 160.0, y + 4.0, 160.0, 28.0], i18n::tr(l, "⚡ 测试内置 Win32 引擎", "⚡ Run Engine Bench"), 0, false, HitAction::RunEngineBench);
            if let Some(bm) = &self.engine_bench_msg {
                sc.text(true, bm.clone(), px, y + 9.0, pw - 172.0, 11.2, false, sc.t.green_u, false);
            }
        }
        y += 38.0;

        // 3a. Safety Modes (Dry-Run, Low-Space Alert, Weekly Task, Read-Only Rescue) + Diagnostic & Update Tools
        let sec3a_h = if self.update_status.is_some() { 108.0 } else { 82.0 };
        if vis(y, sec3a_h) {
            sc.divider(true, px, y, pw);
            let dry_lbl = if self.app_cfg.dry_run {
                i18n::tr(l, "✓ 演练模式（只预览）", "✓ Dry-Run")
            } else {
                i18n::tr(l, "演练模式", "Dry-Run")
            };
            let alert_lbl = if self.app_cfg.low_space_alert {
                i18n::tr(l, "✓ 低空间提醒", "✓ Low-Space Alert")
            } else {
                i18n::tr(l, "低空间提醒", "Low-Space Alert")
            };
            let wk_lbl = if self.app_cfg.weekly_reminder {
                i18n::tr(l, "✓ 每周提醒(开)", "✓ Weekly Reminder")
            } else {
                i18n::tr(l, "每周提醒(关)", "Weekly Alert (Off)")
            };
            let ro_lbl = if self.readonly_mode {
                i18n::tr(l, "✓ 只读急救箱", "✓ Read-Only")
            } else {
                i18n::tr(l, "只读急救箱", "Read-Only")
            };
            let mut tx = px;
            for (lbl, act, on) in [
                (dry_lbl, HitAction::ToggleDryRun, self.app_cfg.dry_run),
                (alert_lbl, HitAction::ToggleLowSpaceAlert, self.app_cfg.low_space_alert),
                (wk_lbl, HitAction::ToggleWeeklyReminder, self.app_cfg.weekly_reminder),
                (ro_lbl, HitAction::ToggleReadonlyMode, self.readonly_mode),
            ] {
                let bw = est_text_w(lbl, 11.2) + 14.0;
                sc.btn(true, [tx, y + 7.0, bw, 27.0], lbl, 0, on, act);
                tx += bw + 7.0;
            }
            let r2 = y + 40.0;
            let mut rx = px;
            for (lbl, bw, style, act) in [
                (i18n::tr(l, "导出诊断日志", "Diag Log"), 102.0, 0u8, HitAction::ExportDiagLog),
                (i18n::tr(l, "导出诊断 ZIP", "Diag ZIP"), 104.0, 0, HitAction::ExportDiagZip),
                (i18n::tr(l, "导出账本 CSV", "Ledger CSV"), 102.0, 0, HitAction::ExportLedgerCsv),
                (i18n::tr(l, "规则审计", "Audit Rules"), 88.0, 0, HitAction::PreviewWinappRules),
                (if self.update_checking { "..." } else { i18n::tr(l, "检查新版本", "Updates") }, 92.0, 0, HitAction::CheckUpdates),
                (i18n::tr(l, "反馈问题", "Report Bug"), 86.0, 1, HitAction::ReportBug),
            ] {
                sc.btn(true, [rx, r2, bw, 27.0], lbl, style, false, act);
                rx += bw + 6.0;
            }
            if let Some(ref msg) = self.update_status {
                let dl_w = if self.update_download_url.is_some() { 150.0 } else { 0.0 };
                sc.text(true, fit_single_line(msg, (pw - dl_w - 8.0).max(120.0), 11.2, false), px, r2 + 34.0, (pw - dl_w - 8.0).max(120.0), 11.2, false, sc.t.blue_u, false);
                if self.update_download_url.is_some() {
                    sc.btn(true, [px + pw - 144.0, r2 + 31.0, 144.0, 24.0], i18n::tr(l, "前往国内加速下载", "Download (CNB)"), 1, false, HitAction::OpenUpdateDownload);
                }
            }
        }
        y += sec3a_h;

        // 3b. AI Privacy & Timeout Controls
        if vis(y, 44.0) {
            sc.divider(true, px, y, pw);
            sc.text(true, i18n::tr(l, "AI 隐私保护与超时", "AI Privacy & Timeout"), px, y + 11.0, 160.0, 13.5, true, sc.t.fg1, false);
            let p_lbl = if self.ai_cfg.send_filenames {
                i18n::tr(l, "✓ 允许发文件名 (已隐用户名)", "✓ Allow Filenames (User Masked)")
            } else {
                i18n::tr(l, "✓ 严格保护：隐去文件名", "✓ Strict: Mask Filenames & Paths")
            };
            let pbw = est_text_w(p_lbl, 11.2) + 22.0;
            sc.btn(true, [px + 166.0, y + 6.0, pbw, 28.0], p_lbl, 0, !self.ai_cfg.send_filenames, HitAction::ToggleAiSendFilenames);
            let tx_lbl = px + 166.0 + pbw + 16.0;
            sc.text(true, i18n::tr(l, "超时(秒):", "Timeout(s):"), tx_lbl, y + 12.0, 72.0, 11.5, false, sc.t.fg2, false);
            sc.text_input(true, [tx_lbl + 74.0, y + 6.0, 60.0, 28.0], FocusField::AiTimeout, &self.ai_timeout_in, "25", false, self.input.caret_bytes);
            sc.text(true, i18n::tr(l, "支持 Gemini / Claude 原生协议", "Native Gemini / Claude support"), tx_lbl + 142.0, y + 12.0, (px + pw - (tx_lbl + 142.0)).max(60.0), 10.8, false, sc.t.fg3, true);
        }
        y += 44.0;

        // 4. Online AI API + DPAPI Encrypted Key Management + 9 Wrapping Presets + Saved Profiles
        let prof_h = if self.ai_profiles.is_empty() { 0.0 } else { 26.0 + self.ai_profiles.len() as f32 * 30.0 };
        let ollama_h = if self.ai_cfg.provider == "ollama" || !self.ollama_models.is_empty() { 34.0 } else { 0.0 };
        let ai_blk_h = (if self.ai_test_badge.is_some() { 324.0 } else { 300.0 }) + ollama_h + prof_h;
        if vis(y, ai_blk_h) {
            sc.divider(true, px, y, pw);
            y += 12.0;
            let key_badge = if self.ai_cfg.api_key.is_empty() { i18n::tr(l, "未配置密钥", "No Key").into() } else { format!("🔒 {}", ai_client::mask_secret(&self.ai_cfg.api_key)) };
            sc.text(true, i18n::tr(l, "连接在线 AI（可选 · 密钥只保存在本机并加密）", "Online AI (Optional · Encrypted Locally)"), px, y, pw - 330.0, 14.0, true, sc.t.fg1, false);
            sc.pill(true, px + pw - 324.0, y - 1.0, 114.0, 22.0, &key_badge, if self.ai_cfg.api_key.is_empty() { sc.t.fg3 } else { sc.t.green_u }, sc.t.track, [0.0; 4]);
            sc.btn(true, [px + pw - 204.0, y - 4.0, 78.0, 29.0], i18n::tr(l, "清空重填", "Clear"), 0, false, HitAction::ClearAiForm);
            sc.btn(true, [px + pw - 118.0, y - 4.0, 118.0, 29.0], if self.ai_cfg.enabled { i18n::tr(l, "✓ 已启用在线", "✓ Enabled") } else { i18n::tr(l, "已关闭 (点启用)", "Disabled") }, if self.ai_cfg.enabled { 1 } else { 0 }, self.ai_cfg.enabled, HitAction::ToggleAiEnabled);
            y += 32.0;
            let mut px_x = px;
            for &(pid, plbl, _, _) in ai_client::AI_PRESETS {
                let dlbl = i18n::tr_ai_preset(l, pid, plbl);
                let bw = est_text_w(dlbl, 11.4) + 26.0;
                if px_x + bw > px + pw && px_x > px {
                    px_x = px;
                    y += 33.0;
                }
                sc.btn(true, [px_x, y, bw, 27.0], dlbl, 0, self.ai_cfg.provider == pid, HitAction::SelectAiPreset(pid));
                px_x += bw + 6.0;
            }
            y += 34.0;
            sc.text(true, i18n::tr_ai_provider_note(l, &self.ai_cfg.provider), px, y, pw, 11.0, false, sc.t.blue_u, false);
            y += 20.0;
            let w_url = (pw - 24.0) * 0.44;
            let w_mod = (pw - 24.0) * 0.30;
            let w_pnm = (pw - 24.0) * 0.26;
            sc.text_input(true, [px, y, w_url, 30.0], FocusField::ApiUrl, &self.ai_cfg.base_url, "API Base URL", false, self.input.caret_bytes);
            sc.text_input(true, [px + w_url + 12.0, y, w_mod, 30.0], FocusField::ApiModel, &self.ai_cfg.model, i18n::tr(l, "模型名称 (Model)", "Model Name"), false, self.input.caret_bytes);
            sc.text_input(true, [px + w_url + w_mod + 24.0, y, w_pnm, 30.0], FocusField::AiProfileName, &self.ai_profile_name, i18n::tr(l, "方案名称 (可选)", "Profile Alias"), false, self.input.caret_bytes);
            y += 38.0;
            sc.text_input(true, [px, y, pw - 344.0, 30.0], FocusField::ApiKey, &self.ai_cfg.api_key, i18n::tr(l, "输入或 Ctrl+V 粘贴 API Key (sk-...)", "Enter or paste API Key (sk-...)"), true, self.input.caret_bytes);
            sc.btn(true, [px + pw - 334.0, y, 96.0, 30.0], i18n::tr(l, "测试连通性", "Test Ping"), 0, false, HitAction::TestAiConnection);
            sc.btn(true, [px + pw - 230.0, y, 106.0, 30.0], i18n::tr(l, "存为多方案", "Save Profile"), 0, false, HitAction::SaveAiProfileSlot);
            sc.btn(true, [px + pw - 116.0, y, 116.0, 30.0], i18n::tr(l, "加密保存", "Save Encrypted"), 1, false, HitAction::SaveAiConfig);
            y += 38.0;
            if self.ai_cfg.provider == "ollama" || !self.ollama_models.is_empty() {
                let mut ox = px;
                let det_lbl = if self.ollama_busy { i18n::tr(l, "探测中...", "Scanning...") } else { i18n::tr(l, "检测本地模型", "Detect Ollama") };
                let dbw = est_text_w(det_lbl, 11.2) + 20.0;
                sc.btn(true, [ox, y, dbw, 26.0], det_lbl, 0, false, HitAction::DetectOllamaModels);
                ox += dbw + 8.0;
                for m in self.ollama_models.iter().take(6) {
                    let mw_c = (est_text_w(m, 11.0) + 18.0).min(180.0);
                    if ox + mw_c > px + pw { break; }
                    sc.btn(true, [ox, y, mw_c, 26.0], &fit_single_line(m, mw_c - 10.0, 11.0, false), 0, self.ai_cfg.model == *m, HitAction::SelectOllamaModel(m.clone()));
                    ox += mw_c + 6.0;
                }
                y += 34.0;
            }
            if let Some((bmsg, ok)) = &self.ai_test_badge {
                sc.text(true, format!("{} {bmsg}", i18n::tr(l, "接口状态：", "Status:")), px, y, pw, 11.8, true, if *ok { sc.t.green_u } else { sc.t.amber_u }, false);
                y += 22.0;
            }
            if !self.ai_profiles.is_empty() {
                sc.text(true, i18n::tr(l, "已保存多套方案（点击即切换或回填编辑）：", "Saved Profiles:"), px, y + 4.0, pw, 11.5, false, sc.t.fg2, false);
                y += 24.0;
                for (pi, prof) in self.ai_profiles.iter().enumerate() {
                    if vis(y, 28.0) {
                        let active = self.ai_cfg.provider == prof.config.provider && self.ai_cfg.model == prof.config.model;
                        sc.text(true, format!("{} · {}", prof.label, ellipsize_end(&prof.config.base_url, 38)), px, y + 4.0, pw - 208.0, 11.8, active, if active { sc.t.blue_u } else { sc.t.fg1 }, false);
                        sc.btn(true, [px + pw - 196.0, y, 56.0, 24.0], i18n::tr(l, "编辑", "Edit"), 0, false, HitAction::EditAiProfile(pi));
                        sc.btn(true, [px + pw - 134.0, y, 68.0, 24.0], if active { i18n::tr(l, "当前", "Active") } else { i18n::tr(l, "切换使用", "Use") }, if active { 1 } else { 0 }, active, HitAction::ActivateAiProfile(pi));
                        sc.btn(true, [px + pw - 58.0, y, 58.0, 24.0], i18n::tr(l, "删除", "Del"), 3, false, HitAction::DeleteAiProfile(pi));
                    }
                    y += 30.0;
                }
            }
        } else {
            y += ai_blk_h;
        }
        y += 8.0;

        // 5. Custom Protection Exclusions
        let ex_rows = self.exclusions.len().max(1);
        let ex_h = 68.0 + ex_rows as f32 * 30.0;
        if vis(y, ex_h) {
            sc.divider(true, px, y, pw);
            y += 12.0;
            sc.text(true, i18n::tr(l, "自定义保护白名单（绝不扫描或清理，优先级高于一切）", "Protection Whitelist (never scanned or recycled)"), px, y, pw, 14.0, true, sc.t.fg1, false);
            y += 24.0;
            sc.text_input(true, [px, y, pw - 186.0, 30.0], FocusField::ExclInput, &self.excl_input, i18n::tr(l, "输入或浏览要永久保护的目录路径", "Directory path to protect permanently"), false, self.input.caret_bytes);
            sc.btn(true, [px + pw - 178.0, y, 56.0, 30.0], i18n::tr(l, "浏览", "Dir"), 0, false, HitAction::BrowseInto(FocusField::ExclInput));
            sc.btn(true, [px + pw - 114.0, y, 114.0, 30.0], i18n::tr(l, "+ 加入保护", "+ Protect"), 1, false, HitAction::AddExclusion);
            y += 36.0;
            if self.exclusions.is_empty() {
                sc.text(true, i18n::tr(l, "暂无自定义保护目录（系统核心、Users、ProgramData、.git 等已内置硬阻断）。", "No custom entries yet (OS core, Users, ProgramData, .git built-in)."), px, y + 4.0, pw, 11.5, false, sc.t.fg3, false);
                y += 28.0;
            } else {
                for (ei, ex) in self.exclusions.iter().enumerate() {
                    if vis(y, 28.0) {
                        sc.text(true, format!("🛡 {ex}"), px, y + 5.0, pw - 72.0, 12.0, false, sc.t.fg1, false);
                        sc.btn(true, [px + pw - 58.0, y + 1.0, 58.0, 24.0], i18n::tr(l, "移除", "Del"), 3, false, HitAction::RemoveExclusion(ei));
                    }
                    y += 30.0;
                }
            }
        } else {
            y += ex_h;
        }
        y += 8.0;

        // 6. Custom Cleanup Rules (with L1/L2, action mode, reason)
        let cr_rows = self.custom_rules.len().max(1);
        let cr_h = 104.0 + cr_rows as f32 * 30.0;
        if vis(y, cr_h) {
            sc.divider(true, px, y, pw);
            y += 12.0;
            sc.text(true, i18n::tr(l, "自定义清理规则（可在「AI 助手」里一键添加）", "Custom Cleanup Rules (Add via AI Inspector)"), px, y, pw, 14.0, true, sc.t.fg1, false);
            y += 24.0;
            let nw = 156.0;
            sc.text_input(true, [px, y, nw, 30.0], FocusField::RuleName, &self.rule_name_in, i18n::tr(l, "规则名", "Rule Name"), false, self.input.caret_bytes);
            sc.text_input(true, [px + nw + 8.0, y, pw - nw - 180.0, 30.0], FocusField::RulePath, &self.rule_path_in, i18n::tr(l, "%LOCALAPPDATA%\\... 路径", "Path or %ENV%\\..."), false, self.input.caret_bytes);
            sc.btn(true, [px + pw - 164.0, y, 54.0, 30.0], i18n::tr(l, "浏览", "Dir"), 0, false, HitAction::BrowseInto(FocusField::RulePath));
            sc.btn(true, [px + pw - 102.0, y, 102.0, 30.0], i18n::tr(l, "+ 新增规则", "+ Add Rule"), 1, false, HitAction::AddCustomRule);
            y += 35.0;
            sc.btn(true, [px, y, 48.0, 26.0], i18n::tr(l, "安全", "Safe"), 0, self.rule_risk_in == "L1", HitAction::SetRuleRisk("L1"));
            sc.btn(true, [px + 54.0, y, 48.0, 26.0], i18n::tr(l, "确认", "Check"), 0, self.rule_risk_in != "L1", HitAction::SetRuleRisk("L2"));
            sc.btn(true, [px + 114.0, y, 80.0, 26.0], i18n::tr(l, "清子项", "Children"), 0, self.rule_action_in != "clean_file", HitAction::SetRuleAction("clean_children"));
            sc.btn(true, [px + 200.0, y, 82.0, 26.0], i18n::tr(l, "清文件", "Single File"), 0, self.rule_action_in == "clean_file", HitAction::SetRuleAction("clean_file"));
            let age_lbl = if self.rule_min_age_in == 0 { i18n::tr(l, "任意天数", "Any age").to_string() } else { format!("≥{}d", self.rule_min_age_in) };
            sc.btn(true, [px + 288.0, y, 76.0, 26.0], &age_lbl, 0, self.rule_min_age_in > 0, HitAction::CycleRuleMinAge);
            sc.text_input(true, [px + 372.0, y, (pw - 372.0).max(120.0), 26.0], FocusField::RuleReason, &self.rule_reason_in, i18n::tr(l, "说明理由 (可选)", "Reason / note (optional)"), false, self.input.caret_bytes);
            y += 34.0;
            if self.custom_rules.is_empty() {
                sc.text(true, i18n::tr(l, "暂无自定义清理规则。", "No custom rules yet."), px, y + 4.0, pw, 11.5, false, sc.t.fg3, false);
                y += 28.0;
            } else {
                for (ri, r) in self.custom_rules.iter().enumerate() {
                    if vis(y, 28.0) {
                        sc.text(true, format!("[{}·{}] {} — {}", r.risk, r.action, r.name, ellipsize_head(&r.path, 42)), px, y + 5.0, pw - 72.0, 12.0, false, sc.t.fg1, false);
                        sc.btn(true, [px + pw - 58.0, y + 1.0, 58.0, 24.0], i18n::tr(l, "删除", "Del"), 3, false, HitAction::RemoveCustomRule(ri));
                    }
                    y += 30.0;
                }
            }
        } else {
            y += cr_h;
        }
        y += 8.0;

        // 7. Safety Statements + 360/AV FAQ Accordion
        let faq_h = if self.faq_360_open { 166.0 } else { 40.0 };
        if vis(y, faq_h) {
            sc.divider(true, px, y, pw);
            sc.text(true, fit_single_line(i18n::tr(l, "安全护栏声明与 360 / 火绒杀软 FAQ", "Safety Guarantees & Antivirus FAQ"), (pw - 320.0).max(120.0), 13.5, false), px, y + 11.0, (pw - 320.0).max(120.0), 13.5, true, sc.t.fg1, false);
            sc.btn(true, [px + pw - 308.0, y + 6.0, 96.0, 26.0], i18n::tr(l, "复制 JSON", "Copy JSON"), 0, false, HitAction::CopyConfigJson);
            sc.btn(true, [px + pw - 204.0, y + 6.0, 100.0, 26.0], i18n::tr(l, "打开回收站", "Open Bin"), 0, false, HitAction::OpenRecycleBin);
            sc.btn(true, [px + pw - 96.0, y + 6.0, 96.0, 26.0], if self.faq_360_open { i18n::tr(l, "收起 ▴", "Hide ▴") } else { i18n::tr(l, "展开 FAQ ▾", "Show FAQ ▾") }, 0, self.faq_360_open, HitAction::ToggleFaq360);
            y += 36.0;
            if self.faq_360_open {
                let notes = [
                    i18n::tr(l, "1. 常规清理 100% 强制经由 Windows 回收站，永不静默永久删除。", "1. Cleanup routes 100% through Windows Recycle Bin."),
                    i18n::tr(l, "2. 硬阻断系统核 / Program Files / 用户主目录 / .git / OneDrive 云盘占位符。", "2. Hard-blocks OS core, Program Files, profile root, .git & cloud placeholders."),
                    i18n::tr(l, "3. 查重会先核对文件内容完全一致，并且每组至少留 1 份，防止误删。", "3. Duplicates are verified byte-for-byte, keeping ≥1 copy per group."),
                    i18n::tr(l, "4. 搬家会先完整复制、核对大小并留备份，失败会自动退回原样。", "4. Moves copy fully, verify size, keep backup & auto-rollback on error."),
                    i18n::tr(l, "5. 如果 360 / 火绒拦截搬家，把本软件加进信任列表后再试；AI 密钥只在本机加密保存。", "5. Whitelist TidyDrive if antivirus blocks moving folders. API keys stay encrypted locally."),
                ];
                for s in notes {
                    sc.text(true, s, px + 8.0, y, pw - 16.0, 11.4, false, sc.t.fg2, false);
                    y += 22.0;
                }
                y += 14.0;
            }
        } else {
            y += faq_h;
        }
        y += 8.0;

        // 8. Recent Operation Ledger (Filter + Refresh + status column)
        let lq = self.ledger_filter.trim().to_lowercase();
        let shown_ledger: Vec<&extras::LedgerEntry> = self.ledger_entries.iter().filter(|le| {
            lq.is_empty() || le.op.to_lowercase().contains(&lq) || le.target.to_lowercase().contains(&lq) || le.note.to_lowercase().contains(&lq) || le.status.to_lowercase().contains(&lq)
        }).collect();
        if vis(y, 180.0) {
            sc.divider(true, px, y, pw);
            y += 12.0;
            sc.text(true, i18n::tr(l, "最近操作账本（native_ledger.tsv）", "Operation Ledger (native_ledger.tsv)"), px, y + 4.0, 290.0, 14.0, true, sc.t.fg1, false);
            sc.text_input(true, [px + pw - 292.0, y - 1.0, 204.0, 26.0], FocusField::LedgerFilter, &self.ledger_filter, i18n::tr(l, "过滤操作/路径/状态", "Filter ledger..."), false, self.input.caret_bytes);
            sc.btn(true, [px + pw - 80.0, y - 1.0, 80.0, 26.0], i18n::tr(l, "刷新账本", "Refresh"), 0, false, HitAction::RefreshLedger);
            y += 30.0;
            if shown_ledger.is_empty() {
                sc.text(true, i18n::tr(l, "暂无匹配的操作记录。", "No matching ledger entries."), px, y, pw, 12.0, false, sc.t.fg2, false);
                y += 28.0;
            } else {
                for (i, le) in shown_ledger.iter().enumerate() {
                    if vis(y, 28.0) {
                        if i > 0 { sc.divider(true, px, y, pw); }
                        let has_path = le.target.len() >= 3 && (le.target.as_bytes()[1] == b':' || le.target.starts_with('\\'));
                        let st_tag = if le.status.is_empty() || le.status == "ok" { "ok" } else { le.status.as_str() };
                        let left_msg = ellipsize_end(&format!("[{}] {} · {} ({})", extras::format_rel(le.ts_secs), le.op, le.note, engine::fmt_bytes(le.bytes)), 52);
                        let right_msg = ellipsize_head(&le.target, 22);
                        sc.text(true, left_msg, px, y + 6.0, pw - if has_path { 354.0 } else { 294.0 }, 11.5, false, sc.t.fg1, false);
                        sc.pill(true, px + pw - 344.0, y + 4.0, 56.0, 19.0, st_tag, if st_tag == "ok" { sc.t.green_u } else { sc.t.amber_u }, sc.t.track, [0.0; 4]);
                        if has_path {
                            sc.text(true, right_msg, px + pw - 280.0, y + 6.0, 210.0, 11.0, false, sc.t.fg3, true);
                            sc.btn(true, [px + pw - 58.0, y + 1.5, 58.0, 24.0], i18n::tr(l, "打开", "Open"), 0, false, HitAction::Open(le.target.clone()));
                        } else {
                            sc.text(true, right_msg, px + pw - 220.0, y + 6.0, 220.0, 11.0, false, sc.t.fg3, true);
                        }
                    }
                    y += 29.0;
                }
            }
        } else {
            y += 42.0 + shown_ledger.len().max(1) as f32 * 29.0;
        }

        let total_content = (y + snap_scroll) - list_top + 16.0;
        self.scroll_max = (total_content - sc.list_clip[3]).max(0.0);
    }

}

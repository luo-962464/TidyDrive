//! Quick AI Path Inspector & Advisor view module (scrollable, dynamic chat heights, EN parity).

use super::*;

fn estimate_wrapped_lines(text: &str, max_w: f32, font_sz: f32) -> usize {
    let w_budget = max_w.max(120.0);
    let mut lines = 0usize;
    for para in text.split('\n') {
        let pw = est_text_w(para, font_sz) * 1.12;
        lines += ((pw / w_budget).ceil() as usize).max(1);
    }
    lines.max(1)
}

impl App {
    pub(crate) fn view_ai(&mut self, sc: &mut Scene, mx: f32, mw: f32, log_h: f32, time: f32, snap_scroll: f32) {
        let l = self.lang.as_str();
        sc.text(false, i18n::tr(l, "随手 AI 识别与磁盘问诊", "Quick AI Inspector & Advisor"), mx, 26.0, (mw - 290.0).max(240.0), 25.0, true, sc.t.fg1, false);
        let online_active = self.ai_cfg.enabled && self.ai_cfg.provider != "offline";
        let badge_txt = if online_active {
            format!("{} {}", i18n::tr(l, "在线引擎：", "Online:"), self.ai_cfg.model)
        } else {
            i18n::tr(l, "离线特征引擎（零联网上传）", "Offline Rules (Local)").into()
        };
        sc.text(false, i18n::tr(l, "支持浏览/打字/粘贴陌生路径 + 一键记住为清理规则 + 多轮磁盘整理问答", "Inspect unfamiliar paths, save cleanup rules, or ask multi-turn advice"), mx, 60.0, (mw - 40.0).max(320.0), 12.2, false, sc.t.fg2, false);
        sc.pill(false, mx + mw - 280.0, 32.0, 176.0, 28.0, &fit_single_line(&badge_txt, 162.0, 11.0, false), if online_active { sc.t.green_u } else { sc.t.blue_u }, if online_active { rgba(52, 199, 89, 0.16) } else { rgba(0, 122, 255, 0.12) }, [0.0; 4]);
        sc.btn(false, [mx + mw - 96.0, 31.0, 96.0, 30.0], i18n::tr(l, "配置 API", "API Setup"), 0, false, HitAction::Nav(5));

        sc.seg_bar(mx, 96.0, 32.0, &[
            (i18n::tr(l, "路径深度识别", "Path Inspector"), 118.0, self.ai_sub == AiSub::Inspect, HitAction::AiSub(AiSub::Inspect)),
            (i18n::tr(l, "向 AI 提问磁盘建议", "Ask AI Advisor"), 142.0, self.ai_sub == AiSub::Ask, HitAction::AiSub(AiSub::Ask)),
        ]);

        if self.ai_sub == AiSub::Inspect {
            let c1 = [mx, 140.0, mw, 114.0];
            sc.glass_card(c1, 18.0);
            let px = c1[0] + 20.0;
            let pw = c1[2] - 40.0;
            sc.text_input(false, [px, c1[1] + 18.0, pw - 294.0, 35.0], FocusField::AiPath, &self.ai_path, i18n::tr(l, "输入、浏览或粘贴陌生路径，回车识别", "Enter, browse, or paste a path to inspect"), false, self.input.caret_bytes);
            sc.btn(false, [c1[0] + c1[2] - 20.0 - 284.0, c1[1] + 18.0, 58.0, 35.0], i18n::tr(l, "浏览", "Dir"), 0, false, HitAction::BrowseInto(FocusField::AiPath));
            sc.btn(false, [c1[0] + c1[2] - 20.0 - 218.0, c1[1] + 18.0, 92.0, 35.0], i18n::tr(l, "剪贴板", "Paste"), 0, false, HitAction::PasteAi);
            sc.btn(false, [c1[0] + c1[2] - 20.0 - 118.0, c1[1] + 18.0, 118.0, 35.0], i18n::tr(l, "立即识别", "Inspect"), 1, false, HitAction::RunAiInspect);

            let dl_sample = std::env::var("USERPROFILE").ok().filter(|p| !p.is_empty()).map(|p| format!("{p}\\Downloads")).unwrap_or_default();
            let mut sx = px;
            let mut samples: Vec<(&str, String)> = vec![
                ("System32", r"C:\Windows\System32".into()),
                ("Temp", r"C:\Users\Demo\AppData\Local\Temp".into()),
                (".ollama\\models", r"C:\Users\Demo\.ollama\models".into()),
                ("WeChat Files", r"C:\Users\Demo\Documents\WeChat Files".into()),
            ];
            if !dl_sample.is_empty() {
                samples.push((i18n::tr(l, "我的下载", "Downloads"), dl_sample));
            }
            for (lbl, sample) in samples {
                let w = est_text_w(lbl, 11.5) + 22.0;
                if sx + w <= px + pw {
                    sc.btn(false, [sx, c1[1] + 66.0, w, 29.0], lbl, 0, self.ai_path == sample, HitAction::InspectAi(sample));
                }
                sx += w + 8.0;
            }

            if let Some(res) = self.ai_res.clone() {
                let c2 = [mx, 270.0, mw, (log_h - 294.0).max(240.0)];
                sc.glass_card(c2, 18.0);
                let list_top = c2[1] + 10.0;
                let list_bot = c2[1] + c2[3] - 12.0;
                sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
                if self.ai_busy { sc.shimmer(px, c2[1] + 2.0, pw, time); }

                let mut yc = list_top + 8.0 - snap_scroll;
                let (fg, bg) = match res.risk {
                    "L1" => (sc.t.green_u, rgba(52, 199, 89, 0.16)),
                    "L3" => (sc.t.red_u, rgba(255, 59, 48, 0.16)),
                    _ => (sc.t.amber_u, rgba(255, 159, 10, 0.18)),
                };
                let badge_s = i18n::tr_rule_text_en(l, res.badge_label);
                let cat_s = i18n::tr_rule_text_en(l, res.category_label);
                sc.pill(true, px, yc + 2.0, est_text_w(&badge_s, 11.0) + 22.0, 24.0, &badge_s, fg, bg, [0.0; 4]);
                sc.pill(true, px + est_text_w(&badge_s, 11.0) + 32.0, yc + 2.0, est_text_w(&cat_s, 11.0) + 22.0, 24.0, &cat_s, sc.t.blue_u, rgba(0, 122, 255, 0.14), [0.0; 4]);
                if self.ai_busy {
                    sc.btn(true, [c2[0] + c2[2] - 20.0 - 74.0, yc, 74.0, 28.0], i18n::tr(l, "停止", "Stop"), 3, false, HitAction::CancelAi);
                } else {
                    sc.btn(true, [c2[0] + c2[2] - 20.0 - 140.0, yc, 140.0, 28.0], i18n::tr(l, "大模型深度分析", "Deep AI Analysis"), 0, false, HitAction::CallOnlineAiInspect);
                }
                if res.risk != "L3" {
                    let off_r = if self.ai_busy { 82.0 } else { 148.0 };
                    sc.btn(true, [c2[0] + c2[2] - 20.0 - off_r - 136.0, yc, 136.0, 28.0], i18n::tr(l, "+ 记住为清理规则", "+ Save as Rule"), 0, false, HitAction::RememberAsRule);
                }
                yc += 38.0;
                sc.text(true, i18n::tr_rule_text_en(l, res.title), px, yc, pw, 17.0, true, sc.t.fg1, false);
                yc += 34.0;
                sc.text(true, i18n::tr(l, "这是什么", "What is this"), px, yc, pw, 11.5, true, sc.t.fg2, false);
                yc += 20.0;
                let what_txt = i18n::tr_folder_hint_what_en(l, res.risk, &res.what_is_it);
                sc.text(true, what_txt.clone(), px, yc, pw, 12.6, false, sc.t.fg1, false);
                yc += estimate_wrapped_lines(&what_txt, pw, 12.6) as f32 * 18.0 + 14.0;

                sc.text(true, i18n::tr(l, "能不能删 / 建议操作", "Safety / Recommended Action"), px, yc, pw, 11.5, true, sc.t.fg2, false);
                yc += 20.0;
                let act_txt = i18n::tr_folder_hint_action_en(l, res.risk, res.can_delete);
                sc.text(true, act_txt.clone(), px, yc, pw, 12.6, false, sc.t.fg1, false);
                yc += estimate_wrapped_lines(&act_txt, pw, 12.6) as f32 * 18.0 + 14.0;

                let p_cur = self.ai_path.trim().to_string();
                let p_obj = Path::new(&p_cur);
                let exists_real = !p_cur.is_empty() && p_obj.exists();
                let safe_ai = self.is_safe_ui(&p_cur);
                let mut ax = px;
                if exists_real && safe_ai && res.risk != "L3" {
                    let act = if p_obj.is_dir() { "clean_children" } else { "clean_file" }.to_string();
                    let lbl = p_obj.file_name().and_then(|s| s.to_str()).unwrap_or(i18n::tr(l, "路径", "Path")).to_string();
                    sc.btn(true, [ax, yc, 96.0, 30.0], i18n::tr(l, "放入回收站", "Recycle"), 3, false, HitAction::AskRecycleSingle { path: p_cur.clone(), action: act, label: lbl, tag: "ai" });
                    ax += 104.0;
                }
                if p_obj.is_dir() && safe_ai && p_cur.to_lowercase().starts_with("c:") && self.drives.iter().any(|d| d.drive != "C:") {
                    let nm = p_obj.file_name().and_then(|s| s.to_str()).unwrap_or(i18n::tr(l, "目录", "Folder")).to_string();
                    sc.btn(true, [ax, yc, 108.0, 30.0], i18n::tr(l, "去无损搬家 ›", "Migrate ›"), 1, false, HitAction::SelectAppForMig { name: nm, path: p_cur.clone() });
                    ax += 116.0;
                }
                if !p_cur.is_empty() && res.risk != "L3" {
                    sc.btn(true, [ax, yc, 108.0, 30.0], i18n::tr(l, "加入保护名单", "Protect Path"), 0, false, HitAction::AskConfirm {
                        title: i18n::tr(l, "确认加入永久保护名单", "Add to Protection Whitelist").into(),
                        line1: p_cur.clone(),
                        line2: i18n::tr(l, "加入后任何扫描与清理都将跳过此路径。", "Future scans & cleanups will skip this path.").into(),
                        label: i18n::tr(l, "加入保护", "Protect").into(),
                        danger: false,
                        action: Box::new(HitAction::AddProtectFromAi(p_cur.clone())),
                    });
                    ax += 116.0;
                }
                if exists_real {
                    sc.btn(true, [ax, yc, 88.0, 30.0], i18n::tr(l, "打开位置", "Open"), 0, false, HitAction::Open(p_cur));
                }
                yc += 42.0;

                if let Some(d) = &self.ai_deep {
                    let ext_line = if !d.exists {
                        i18n::tr(l, "磁盘状态：示例路径或本机不存在（仅规则说明）", "Disk status: sample path or not found locally (rules only)").into()
                    } else if d.top_exts.is_empty() {
                        format!("{}{} · {} {}", i18n::tr(l, "实盘统计：", "On disk: "), engine::fmt_bytes(d.total_bytes), d.file_count, i18n::tr(l, "个文件", "files"))
                    } else {
                        let exts: Vec<String> = d.top_exts.iter().map(|(e, b)| format!("{e} ({})", engine::fmt_bytes(*b))).collect();
                        format!("{}{} · {} {} · {}{}", i18n::tr(l, "实盘统计：", "On disk: "), engine::fmt_bytes(d.total_bytes), d.file_count, i18n::tr(l, "个文件", "files"), i18n::tr(l, "类型占比：", "Top types: "), exts.join(" · "))
                    };
                    sc.divider(true, px, yc, pw);
                    yc += 10.0;
                    sc.text(true, fit_single_line(&ext_line, pw, 11.4, false), px, yc, pw, 11.4, false, sc.t.fg2, false);
                    yc += 28.0;
                }

                if let Some(err) = self.ai_last_error.clone() {
                    sc.divider(true, px, yc, pw);
                    yc += 10.0;
                    sc.pill(true, px, yc, 84.0, 22.0, i18n::tr(l, "请求失败", "API Error"), sc.t.amber_u, rgba(255, 159, 10, 0.18), [0.0; 4]);
                    sc.btn(true, [px + pw - 166.0, yc - 2.0, 74.0, 26.0], i18n::tr(l, "重试", "Retry"), 1, false, HitAction::RetryLastAi);
                    sc.btn(true, [px + pw - 86.0, yc - 2.0, 86.0, 26.0], i18n::tr(l, "改用离线", "Go Offline"), 0, false, HitAction::SelectAiPreset("offline"));
                    yc += 28.0;
                    sc.text(true, err.clone(), px, yc, pw, 11.8, false, sc.t.amber_u, false);
                    yc += estimate_wrapped_lines(&err, pw, 11.8) as f32 * 17.0 + 12.0;
                }

                if let Some(ans) = self.ai_inspect_answer.clone() {
                    sc.divider(true, px, yc, pw);
                    yc += 10.0;
                    sc.text(true, i18n::tr(l, "大模型深度解析：", "Model Deep Analysis:"), px, yc + 2.0, 140.0, 12.0, true, sc.t.blue_u, false);
                    if let Some(v) = &self.ai_inspect_verdict {
                        let (vfg, vbg, vlbl) = if v.guardrail_overridden {
                            (sc.t.red_u, rgba(255, 59, 48, 0.16), i18n::tr(l, "已触发硬护栏锁 L3", "Guardrail Locked L3"))
                        } else if v.risk == "L1" {
                            (sc.t.green_u, rgba(52, 199, 89, 0.16), i18n::tr(l, "AI 判定: L1", "AI: L1 Safe"))
                        } else if v.risk == "L3" {
                            (sc.t.red_u, rgba(255, 59, 48, 0.16), i18n::tr(l, "AI 判定: L3", "AI: L3 Keep"))
                        } else {
                            (sc.t.amber_u, rgba(255, 159, 10, 0.18), i18n::tr(l, "AI 判定: L2", "AI: L2 Review"))
                        };
                        sc.pill(true, px + 144.0, yc, est_text_w(vlbl, 10.6) + 18.0, 21.0, vlbl, vfg, vbg, [0.0; 4]);
                    }
                    if !ans.is_empty() {
                        sc.btn(true, [px + pw - 86.0, yc - 2.0, 86.0, 24.0], i18n::tr(l, "复制解析", "Copy"), 0, false, HitAction::CopyText(ans.clone()));
                    }
                    yc += 30.0;
                    let disp = if ans.is_empty() && self.ai_busy {
                        i18n::tr(l, "正在连接模型并流式接收回答…", "Connecting and streaming response...").to_string()
                    } else {
                        ans
                    };
                    sc.text(true, disp.clone(), px, yc, pw, 12.2, false, sc.t.fg1, false);
                    yc += estimate_wrapped_lines(&disp, pw, 12.2) as f32 * 18.0 + 18.0;
                }

                let total_h = (yc + snap_scroll) - list_top + 14.0;
                self.scroll_max = (total_h - sc.list_clip[3]).max(0.0);
            } else {
                sc.list_clip = [0.0; 4];
                self.scroll_max = 0.0;
            }
        } else {
            let c1 = [mx, 140.0, mw, 112.0];
            sc.glass_card(c1, 18.0);
            let px = c1[0] + 20.0;
            let pw = c1[2] - 40.0;
            let mut sx = px;
            for (lbl, q) in [
                (i18n::tr(l, "C 盘最优先清什么？", "What to clean first?"), i18n::tr(l, "我现在 C 盘空间较紧，优先先清哪些或搬哪些最安全？", "My C: drive is low. What should I clean or move first safely?")),
                (i18n::tr(l, "哪些适合搬家？", "What to move?"), i18n::tr(l, "哪些软件或大文件夹推荐搬到 D/E 盘？", "Which apps or big folders are safest to move to a data drive?")),
                (i18n::tr(l, "清缓存会丢微信聊天吗？", "Will chats be deleted?"), i18n::tr(l, "如果清理掉系统缓存，微信或飞书登录与聊天会丢吗？", "Will cleaning system cache delete my chat history or logins?")),
            ] {
                let w = est_text_w(lbl, 11.5) + 22.0;
                sc.btn(false, [sx, c1[1] + 16.0, w, 29.0], lbl, 0, self.ai_question == q, HitAction::AskAi(q.into()));
                sx += w + 8.0;
            }
            sc.text_input(false, [px, c1[1] + 58.0, pw - 122.0, 36.0], FocusField::AiQuestion, &self.ai_question, i18n::tr(l, "输入你的磁盘清理 / 搬家问题，回车提问", "Ask a disk cleanup or folder-move question..."), false, self.input.caret_bytes);
            if self.ai_busy {
                sc.btn(false, [c1[0] + c1[2] - 20.0 - 112.0, c1[1] + 58.0, 112.0, 36.0], i18n::tr(l, "停止", "Stop"), 3, false, HitAction::CancelAi);
            } else {
                sc.btn(false, [c1[0] + c1[2] - 20.0 - 112.0, c1[1] + 58.0, 112.0, 36.0], i18n::tr(l, "立即提问", "Ask AI"), 1, false, HitAction::AskAi(self.ai_question.clone()));
            }

            let c2 = [mx, 268.0, mw, (log_h - 292.0).max(200.0)];
            sc.glass_card(c2, 18.0);
            let list_top = c2[1] + 44.0;
            let list_bot = c2[1] + c2[3] - 12.0;
            sc.list_clip = [c2[0] + 6.0, list_top, c2[2] - 12.0, (list_bot - list_top).max(1.0)];
            sc.divider(false, px, list_top - 1.0, pw);
            if self.ai_busy { sc.shimmer(px, list_top - 2.0, pw, time); }
            sc.text(false, i18n::tr(l, "AI 磁盘整理对话记录", "AI Storage Advice History"), px, c2[1] + 15.0, 260.0, 14.5, true, sc.t.fg1, false);
            if !self.ai_history.is_empty() {
                sc.btn(false, [c2[0] + c2[2] - 102.0, c2[1] + 9.0, 82.0, 26.0], i18n::tr(l, "清空记录", "Clear"), 0, false, HitAction::ClearAiHistory);
            }

            let mut yc = list_top + 8.0 - snap_scroll;
            let mut total_h = 8.0_f32;
            if let Some(err) = self.ai_last_error.clone() {
                let eh = estimate_wrapped_lines(&err, pw - 180.0, 11.6) as f32 * 17.0 + 34.0;
                if yc + eh >= list_top - 4.0 && yc <= list_bot + 4.0 {
                    sc.pill(true, px, yc + 4.0, 80.0, 21.0, i18n::tr(l, "请求失败", "Error"), sc.t.amber_u, rgba(255, 159, 10, 0.18), [0.0; 4]);
                    sc.btn(true, [px + pw - 166.0, yc + 2.0, 74.0, 24.0], i18n::tr(l, "重试", "Retry"), 1, false, HitAction::RetryLastAi);
                    sc.btn(true, [px + pw - 86.0, yc + 2.0, 86.0, 24.0], i18n::tr(l, "改用离线", "Go Offline"), 0, false, HitAction::SelectAiPreset("offline"));
                    sc.text(true, err, px, yc + 28.0, pw, 11.6, false, sc.t.amber_u, false);
                }
                yc += eh + 6.0;
                total_h += eh + 6.0;
            }
            if self.ai_busy {
                let live_ans = self.ai_ask_answer.clone().unwrap_or_default();
                let show_t = if live_ans.is_empty() {
                    i18n::tr(l, "正在基于本机脱敏磁盘摘要生成建议…", "Thinking with redacted disk summary...").to_string()
                } else {
                    live_ans
                };
                let lh = estimate_wrapped_lines(&show_t, pw, 12.0) as f32 * 17.5 + 42.0;
                if yc + lh >= list_top - 4.0 && yc <= list_bot + 4.0 {
                    sc.text(true, format!("{} {}", i18n::tr(l, "问：", "Q:"), self.ai_question), px, yc + 6.0, pw, 12.6, true, sc.t.blue_u, false);
                    sc.text(true, show_t, px, yc + 28.0, pw, 12.0, false, sc.t.fg1, false);
                    sc.divider(true, px, yc + lh - 2.0, pw);
                }
                yc += lh;
                total_h += lh;
            }
            if self.ai_history.is_empty() && !self.ai_busy && self.ai_last_error.is_none() {
                sc.text(true, i18n::tr(l, "点上方快捷问题或直接打字提问。没配外部 API 时会自动离线解答；配置后支持 DeepSeek / 通义千问 / Kimi / 智谱 / Gemini / Claude / Ollama。", "Click a prompt above or type a question. Works offline by default; optionally connect DeepSeek / Qwen / Gemini / Claude / Kimi / Ollama in Settings."), px, list_top + 16.0, pw, 13.0, false, sc.t.fg1, false);
                self.scroll_max = 0.0;
            } else {
                for (i, (q, a)) in self.ai_history.iter().enumerate() {
                    let q_lines = estimate_wrapped_lines(&format!("{}{q}", i18n::tr(l, "问：", "Q: ")), pw - 92.0, 12.8);
                    let a_lines = estimate_wrapped_lines(a, pw, 12.0);
                    let row_h = (q_lines as f32 * 18.0 + a_lines as f32 * 17.5 + 32.0).max(86.0);
                    total_h += row_h;
                    let ry = sc.snap(yc);
                    if ry + row_h >= list_top - 4.0 && ry <= list_bot + 4.0 {
                        if i > 0 || self.ai_busy { sc.divider(true, px, ry, pw); }
                        sc.text(true, format!("{}{q}", i18n::tr(l, "问：", "Q: ")), px, ry + 8.0, pw - 92.0, 12.8, true, sc.t.blue_u, false);
                        sc.btn(true, [px + pw - 78.0, ry + 4.0, 78.0, 24.0], i18n::tr(l, "复制回答", "Copy"), 0, false, HitAction::CopyText(a.clone()));
                        sc.text(true, a.clone(), px, ry + 12.0 + q_lines as f32 * 18.0, pw, 12.0, false, sc.t.fg1, false);
                    }
                    yc += row_h;
                }
                self.scroll_max = (total_h - sc.list_clip[3] + 12.0).max(0.0);
            }
        }
    }
}

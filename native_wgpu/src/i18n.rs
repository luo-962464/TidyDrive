//! Bilingual Chinese / English (`zh-CN` / `en`) string helper for TidyDrive Glass.
//!
//! Zero heap allocations on static lookups; keeps `zh-CN` as canonical default.

pub fn is_en(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("en")
}

#[inline]
pub fn tr<'a>(lang: &str, zh: &'a str, en: &'a str) -> &'a str {
    if is_en(lang) { en } else { zh }
}

pub fn tr_seg<'a>(lang: &str, id: &str, zh_fallback: &'a str) -> &'a str {
    if !is_en(lang) {
        return zh_fallback;
    }
    match id {
        "system_reserved" => "System Reserved",
        "apps_archives" => "Apps & Games",
        "dev_ai" => "Dev & AI",
        "media_video" => "Media & Video",
        "docs_office" => "Docs & Downloads",
        "cache_temp" => "Cache & Temp",
        "free" => "Free Space",
        _ => "Other / Unscanned",
    }
}

pub fn tr_seg_short<'a>(lang: &str, id: &str, zh_fallback: &'a str) -> &'a str {
    if !is_en(lang) {
        return zh_fallback;
    }
    match id {
        "system_reserved" => "System",
        "apps_archives" => "Apps",
        "dev_ai" => "Dev/AI",
        "media_video" => "Media",
        "docs_office" => "Docs",
        "cache_temp" => "Cache",
        "free" => "Free",
        _ => "Other",
    }
}

pub fn tr_mig_status<'a>(lang: &str, status: &str) -> &'a str {
    match status {
        "rolled_back" => tr(lang, "已搬回原位", "Rolled back"),
        "completed_backup_cleaned" => tr(lang, "已清.bak备份", "Backup cleaned"),
        _ => tr(lang, "留有.bak备份", "Backup kept"),
    }
}

pub fn tr_junc_state<'a>(lang: &str, state: &str) -> &'a str {
    match state {
        "healthy" => tr(lang, "联接健康", "Healthy"),
        "overwritten_by_updater" => tr(lang, "被更新覆盖", "Overwritten"),
        "target_orphan_only" => tr(lang, "目标孤立", "Orphan target"),
        _ => tr(lang, "断链缺失", "Broken link"),
    }
}

pub fn tr_ai_preset<'a>(lang: &str, id: &str, zh_lbl: &'a str) -> &'a str {
    if !is_en(lang) {
        return zh_lbl;
    }
    match id {
        "offline" => "Offline Rules",
        "deepseek" => "DeepSeek",
        "qwen" => "Qwen",
        "moonshot" => "Kimi",
        "zhipu" => "Zhipu GLM",
        "gemini" => "Gemini",
        "anthropic" => "Claude",
        "openai_compat" => "Custom OpenAI",
        "ollama" => "Local Ollama",
        _ => zh_lbl,
    }
}

pub fn tr_ai_provider_note<'a>(lang: &str, pid: &str) -> &'a str {
    if !is_en(lang) {
        return crate::ai_client::ai_provider_note(pid);
    }
    match pid {
        "offline" => "Zero network, zero key: instant local heuristic + guardrail analysis.",
        "deepseek" => "OpenAI-compatible endpoint; deepseek-chat recommended.",
        "qwen" => "Alibaba Cloud DashScope OpenAI-compatible API.",
        "moonshot" => "Moonshot Kimi Open Platform API.",
        "zhipu" => "Zhipu GLM API; glm-4-flash is fast and low-cost.",
        "gemini" => "Google Gemini native protocol (x-goog-api-key header).",
        "anthropic" => "Anthropic Claude native protocol (x-api-key + anthropic-version).",
        "openai_compat" => "Any /chat/completions relay, OpenRouter, SiliconFlow, or private endpoint.",
        "ollama" => "Local LAN model with zero key (e.g. qwen2.5:7b).",
        _ => "Changing provider or Base URL clears the previous API key automatically.",
    }
}

pub fn tr_cache_filter<'a>(lang: &str, idx: u8) -> &'a str {
    if !is_en(lang) {
        return match idx {
            0 => "全部",
            1 => "安全项",
            2 => "先看看",
            3 => "系统",
            4 => "软件",
            5 => "开发AI",
            _ => "搬家",
        };
    }
    match idx {
        0 => "All",
        1 => "Safe L1",
        2 => "Review",
        3 => "System",
        4 => "Apps",
        5 => "Dev/AI",
        _ => "Migrate",
    }
}

pub fn tr_hint_en<'a>(lang: &str, zh_hint: &'a str) -> &'a str {
    if !is_en(lang) {
        return zh_hint;
    }
    if zh_hint.contains("核心系统") || zh_hint.contains("系统目录") { "Windows core system files (protected)" }
    else if zh_hint.contains("虚拟内存") || zh_hint.contains("休眠") { "Windows virtual memory / hibernation (protected)" }
    else if zh_hint.contains("共享程序数据") { "Shared app data & system caches" }
    else if zh_hint.contains("用户账户根目录") { "User profile root (Desktop/Downloads/AppData)" }
    else if zh_hint.contains("已安装软件") { "Installed software binaries" }
    else if zh_hint.contains("视频") || zh_hint.contains("录屏") { "Video / screen recording media" }
    else if zh_hint.contains("图片") || zh_hint.contains("照片") { "Images / screenshots / assets" }
    else if zh_hint.contains("开发") || zh_hint.contains("模型") { "Developer / AI model files" }
    else if zh_hint.contains("缓存") || zh_hint.contains("临时") { "Cache / temporary files" }
    else if zh_hint.contains("下载") || zh_hint.contains("文档") { "Downloads / documents" }
    else if zh_hint.contains("压缩") || zh_hint.contains("归档") { "Archive / installer package" }
    else { "Folder / file" }
}

pub fn tr_archive_cat<'a>(lang: &str, cat: &'a str) -> &'a str {
    if !is_en(lang) { return cat; }
    match cat {
        "01_文档资料" => "Docs",
        "02_安装包" => "Installers",
        "03_压缩包" => "Archives",
        "04_图片影音" => "Media",
        "05_代码与数据" => "Code & Data",
        "06_其它" => "Other",
        _ => cat,
    }
}

pub fn tr_cat_status<'a>(lang: &str, st: &str) -> &'a str {
    match st {
        "movable" => tr(lang, "可放心搬家", "Movable"),
        "env_recommended" => tr(lang, "建议改默认位置", "Env Redirect"),
        "already_migrated" => tr(lang, "已经搬好啦", "Migrated"),
        "install_dir_warn" => tr(lang, "软件本体慎搬", "Install Dir"),
        "cache_cleanup_hint" => tr(lang, "可清理缓存", "Cacheable"),
        _ => tr(lang, "系统保护中", "Protected"),
    }
}

pub fn tr_link_kind<'a>(lang: &str, kind: &str) -> &'a str {
    match kind {
        "junction" => tr(lang, "Junction", "Junction"),
        "symlink" => tr(lang, "符号链接", "Symlink"),
        "other_reparse" => tr(lang, "重解析点", "Reparse"),
        _ => tr(lang, "目录", "Dir"),
    }
}

pub fn tr_bloat_severity<'a>(lang: &str, sev: &str) -> &'a str {
    match sev {
        "high" => tr(lang, "高危", "HIGH"),
        "medium" => tr(lang, "关注", "WARN"),
        _ => tr(lang, "提示", "INFO"),
    }
}

pub fn tr_rule_text_en(lang: &str, zh: &str) -> String {
    if !is_en(lang) { return zh.to_string(); }
    // Concise rule-name & hint translation without risking wrong facts
    let mut s = zh.to_string();
    for (k, v) in [
        ("可整理/搬家 · 别整夹删", "Organize / Move · Keep Root"),
        ("个人常用文件夹（不要整文件夹删除）", "Personal User Folder (Do Not Delete Whole Dir)"),
        ("个人常用目录", "Personal Library"),
        ("硬保护 · 禁止删", "Hard-Blocked · Protected"),
        ("硬保护 · 已搬家联接", "Protected · Migrated Link"),
        ("受保护 · 工程仓库", "Protected · Code Repo"),
        ("夸克浏览器离线脚本缓存", "Quark PWA CacheStorage"),
        ("夸克浏览器 JS 编译缓存", "Quark JS Code Cache"),
        ("飞书本地资源缓存", "Feishu / Lark Local Cache"),
        ("微信/QQ Roaming 数据目录", "WeChat/QQ Roaming Data"),
        ("用户临时目录", "User Temp Directory"),
        ("npm 本地下载缓存", "npm Download Cache"),
        ("剪映解码与代理缓存", "CapCut/Jianying Proxy Cache"),
        ("Chrome 浏览器缓存", "Chrome Browser Cache"),
        ("Edge 浏览器缓存", "Edge Browser Cache"),
        ("DirectX 着色器缓存", "DirectX Shader Cache"),
        ("NVIDIA DX 缓存", "NVIDIA DX Shader Cache"),
        ("崩溃转储", "CrashDumps"),
        ("Adobe 媒体缓存", "Adobe Media Cache"),
        ("pip 构建与下载缓存", "pip Package Cache"),
        ("uv 包管理器缓存", "uv Package Cache"),
        ("uv 包缓存", "uv Package Cache"),
        ("过期安装包:", "Old Installer:"),
        ("疑似卸载残留:", "Leftover:"),
        ("疑似卸载残留：", "Leftover:"),
        ("卸载列表未匹配到同名软件，请核对后移入回收站", "No matching app found; review or hold 7 days"),
        ("停更 ≥14 天 · 未匹配已安装软件与运行进程（建议先存暂存箱 7 天）", "Stale ≥14d · No installed app/process match (hold 7d recommended)"),
        ("个人媒体 · 核对后清", "Personal Media · Review"),
        ("人工核对 · L2", "Review · L2"),
        ("视频音频图片", "Media & Video"),
        ("下载目录超 7 天旧安装包/压缩包", "Downloads >7d Installers/Archives"),
        ("系统更新下载缓存", "Windows Update Cache"),
        ("临时文件或渲染/编译缓存堆积", "Temp / render / build cache growth"),
        ("Docker / WSL 虚拟磁盘镜像膨胀", "Docker / WSL VHDX growth"),
        ("疑似软件或系统崩溃转储 (.dmp) 暴涨", "Crash dump (.dmp) spike"),
        ("AI 模型权重或开发包缓存增长", "AI model / dev cache growth"),
        ("聊天媒体或剪辑工程目录增长", "Chat media / editor project growth"),
        ("目录体积显著增长，建议下钻核验", "Significant growth — inspect folder"),
        ("（筛选 ≥", " (≥"),
        ("天前旧缓存）", "d old)"),
    ] {
        if s.contains(k) {
            s = s.replace(k, v);
        }
    }
    s
}

pub fn tr_heuristic_evidence(lang: &str, zh_ev: &str) -> String {
    if !is_en(lang) {
        return zh_ev.to_string();
    }
    let mut s = zh_ev.to_string();
    for (k, v) in [
        ("幽灵旧分身(落后 ", "Ghost Twin (older by "),
        ("Electron/通用更新器缓存", "Updater cache"),
        ("升级残留 *.new/*.old", "Upgrade leftover *.new/*.old"),
        ("版本目录旧安装包", "Old installer in versions/"),
        ("社区规则包命中", "Rulepack match"),
        ("再生后缀 ", "Regen ext "),
        ("无扩展名哈希块 ", "Extensionless hash blobs "),
        ("安装包/压缩包 ", "Installers/archives "),
        ("语义缓存目录名", "Cache-like folder name"),
        ("停更 ", "Stale "),
        (" 天", "d"),
        ("近期活跃", "Active recently"),
        ("疑似有同名进程运行中", "Matching process may be running"),
    ] {
        if s.contains(k) {
            s = s.replace(k, v);
        }
    }
    s
}

pub fn tr_catalog_group_en<'a>(lang: &str, name: &'a str, cat: &'a str) -> (&'a str, &'a str) {
    if !is_en(lang) {
        return (name, cat);
    }
    let nm = match name {
        "微信 WeChat" => "WeChat",
        "飞书 Feishu / Lark" => "Feishu / Lark",
        "钉钉 DingTalk" => "DingTalk",
        "剪映 JianyingPro" => "CapCut / JianyingPro",
        "夸克浏览器 / 网盘" => "Quark Browser / Drive",
        "百度网盘" => "Baidu Netdisk",
        "Steam 游戏平台" => "Steam",
        "Ollama 本地大模型" => "Ollama Models",
        "HuggingFace 模型缓存" => "HuggingFace Cache",
        "Python 包缓存 (uv / pip)" => "Python Caches (uv / pip)",
        other => other,
    };
    let ct = match cat {
        "社交与聊天" => "Chat",
        "办公与文档" => "Office",
        "剪辑与创作" => "Creative",
        "浏览器" => "Browser",
        "浏览器与网盘" => "Browser & Cloud",
        "游戏平台" => "Games",
        "开发与 AI" => "Dev & AI",
        other => other,
    };
    (nm, ct)
}

pub fn tr_catalog_part_en<'a>(lang: &str, label: &'a str) -> &'a str {
    if !is_en(lang) {
        return label;
    }
    match label {
        "程序安装本体 (C盘)" => "App Install Dir (C:)",
        "聊天记录与文件 (WeChat Files)" => "WeChat 3.x Chats & Files",
        "新版微信数据 (xwechat_files)" => "WeChat 4.x Data (xwechat_files)",
        "微信 Roaming 数据" => "WeChat Roaming Data",
        "新版微信 Local 数据" => "WeChat 4.x Local Data",
        "QQ 文件数据 (Tencent Files)" => "QQ Files (Tencent Files)",
        "新版 QQ NT 数据" => "QQ NT Data",
        "QQ Roaming 数据" => "QQ Roaming Data",
        "飞书离线缓存 (aha)" => "Feishu Offline Cache (aha)",
        "飞书本地消息库 (sdk_storage)" => "Feishu Message Store (sdk_storage)",
        "钉钉工作文件" => "DingTalk Files",
        "钉钉运行数据" => "DingTalk App Data",
        "剪映草稿与素材库 (User Data)" => "Jianying Drafts & Media (User Data)",
        "Chrome 用户数据 (User Data)" => "Chrome User Data",
        "Edge 用户数据 (User Data)" => "Edge User Data",
        "夸克 Local 数据" => "Quark Local Data",
        "夸克 Roaming 数据" => "Quark Roaming Data",
        "百度网盘缓存与数据" => "Baidu Netdisk Data",
        "Steam 客户端与工坊" => "Steam Library & Workshop",
        "Steam 本地网页缓存" => "Steam Local Web Cache",
        "Docker 虚拟磁盘 (WSL vhdx)" => "Docker Virtual Disk (WSL VHDX)",
        "Ollama 模型仓库" => "Ollama Model Store",
        "HuggingFace 模型缓存" => "HuggingFace Model Cache",
        "uv 包缓存目录" => "uv Package Cache",
        "pip 下载缓存" => "pip Download Cache",
        "Claude 桌面版数据" => "Claude Desktop Data",
        "Postman 工作区与程序" => "Postman Workspace & App",
        "VS Code 配置与缓存" => "VS Code Data & Cache",
        "VS Code 插件扩展" => "VS Code Extensions",
        "Cursor 扩展与数据" => "Cursor Extensions & Data",
        "JetBrains IDE 缓存" => "JetBrains IDE Caches",
        other => other,
    }
}

/// Human-friendly error translator: turns raw OS / network codes into plain cause + next step.
pub fn friendly_error(lang: &str, raw: &str) -> String {
    let low = raw.to_lowercase();
    if low.contains("os error 5") || low.contains("access is denied") || raw.contains("拒绝访问") || raw.contains("无权") {
        return tr(
            lang,
            "没有权限访问此目录。请先退出相关软件，或点击右上角/设置里的「管理员模式重启」后再试。",
            "Permission denied. Close apps using this folder or relaunch as Administrator in Settings.",
        ).to_string();
    }
    if low.contains("os error 32") || low.contains("being used by another process") || raw.contains("占用") {
        return tr(
            lang,
            "文件正被其他软件占用（例如微信、浏览器或编辑器）。请先完全退出对应软件后再试。",
            "File is currently in use by another app. Exit that app completely and retry.",
        ).to_string();
    }
    if low.contains("os error 112") || low.contains("not enough space") || raw.contains("空间不足") {
        return tr(
            lang,
            "目标硬盘剩余空间不足，请先清理或换一个可用空间更大的盘再试。",
            "Not enough free space on the target drive. Free space or choose another drive.",
        ).to_string();
    }
    if low.contains("timed out") || low.contains("timeout") || raw.contains("超时") {
        return tr(
            lang,
            "连接超时：请检查网络、代理设置，或在「系统设置」里调大超时秒数后再试。",
            "Request timed out. Check network/proxy or increase Timeout(s) in Settings.",
        ).to_string();
    }
    if low.contains("401") || low.contains("403") || low.contains("unauthorized") || low.contains("invalid api key") {
        return tr(
            lang,
            "API 密钥无效或没有权限，请到「系统设置」核对 Base URL 与 API Key。",
            "API key rejected (401/403). Verify Base URL and API Key in Settings.",
        ).to_string();
    }
    if low.contains("429") || low.contains("rate limit") {
        return tr(
            lang,
            "请求太频繁被接口限流了，请稍等几秒再重试。",
            "Rate limited (429). Wait a few seconds and try again.",
        ).to_string();
    }
    raw.to_string()
}

/// Centralized EN translator for toast/status notices originating from actions & backend messages.
pub fn tr_toast_en(lang: &str, msg: &str) -> String {
    if !is_en(lang) || !msg.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return msg.to_string();
    }
    for (zh, en) in [
        ("已刷新全部磁盘信息", "All drives refreshed"),
        ("已复制到剪贴板", "Copied to clipboard"),
        ("写入剪贴板失败", "Failed to copy to clipboard"),
        ("已复制配文", "Caption copied"),
        ("已切换对比基准快照帧", "Snapshot baseline updated"),
        ("已拍下当前磁盘快照", "Disk snapshot saved"),
        ("已拍下基准快照并完成 C 盘突发大户排查", "Baseline snapshot saved & bloat check complete"),
        ("已完成突发大户巡检，该时段总目录无 ≥ 1 MB 突增", "Bloat check done: no ≥ 1 MB spike detected"),
        ("已从剪贴板读取并完成路径+深度分析", "Path pasted & analyzed"),
        ("剪贴板里没有文本路径", "Clipboard has no text path"),
        ("受保护路径或无效路径，禁止记入清理规则", "Protected or invalid path — cannot add as rule"),
        ("已记住为自定义清理规则（智能瘦身可见）", "Saved as custom cleanup rule"),
        ("该路径已在自定义规则中", "Path already exists in custom rules"),
        ("已永久加入保护白名单（永不扫描或删除）", "Added to permanent protection whitelist"),
        ("已加入保护白名单（永不扫描与清理）", "Added to protection whitelist"),
        ("该路径已在保护白名单中", "Path is already protected"),
        ("已填入搬家工作台并运行 5 项安全安检", "Loaded into Migration workbench & ran 5 safety checks"),
        ("请先勾选要移入回收站的子项", "Select items to recycle first"),
        ("已安全卸载失效死链，未触动目标盘文件", "Broken link unmounted safely (target data untouched)"),
        ("已把原位置重新连到目标盘旧数据（未覆盖任何文件）", "Relinked original path to existing target data"),
        ("在线 AI 接口连通成功！", "Online AI connection OK!"),
        ("请输入有效的保护文件夹完整路径", "Enter a valid full folder path to protect"),
        ("已停止当前扫描任务", "Active scans cancelled"),
    ] {
        if msg == zh {
            return en.to_string();
        }
    }
    let mut s = msg.to_string();
    for (k, v) in [
        ("已移入回收站 ", "Recycled "),
        ("移入 ", "Recycled "),
        ("跳过 ", "skipped "),
        ("未能移入：", "Could not recycle: "),
        ("项跳过）", " skipped)"),
        ("无损搬家成功", "Lossless move succeeded"),
        ("原目录已备份为 .bak", "original kept as .bak"),
        ("已搬回原位，原目标保留作备份：", "Restored! Old target kept as backup: "),
        ("已按历史记录搬回原位：", "Restored from history: "),
        ("已合并新文件", "Merged new files"),
        ("省空间合并成功，省下 ", "Hardlink merge saved "),
        ("批量合并完成：合并 ", "Batch merge done: "),
        ("深查完成：找到 ", "Deep Find done: "),
        ("处可能可清的缓存/残留", " candidates"),
        ("快速扫描完成：", "Quick scan done: "),
        ("全盘索引建立完成：", "Index built: "),
        ("个文件，耗时 ", " files in "),
        ("已预览归档目录：", "Archive preview: "),
        ("已保存战绩图到桌面：", "Saved share card to Desktop: "),
        ("智能精简完成，移除 ", "Compacted snapshots, removed "),
        ("已清理 ", "Cleared "),
        ("个旧帧，保留最新 1 帧", " old frames, kept latest"),
        ("规则校验通过并已生效：共 ", "Rulepack active: "),
        ("已安全清除「", "Cleaned backup for "),
        ("护栏已生效：保留至少1份拦截 ", "Guardrail kept ≥1 copy ("),
        ("最大增长项：", "Top growth: "),
        ("演练模式：", "Dry-run: "),
        ("只读急救模式：已拦截写入操作", "Read-only rescue mode: write blocked"),
        (" 项", " items"),
        (" 组", " groups"),
        (" 条", " rules"),
        (" 个冗余帧", " redundant frames"),
    ] {
        if s.contains(k) {
            s = s.replace(k, v);
        }
    }
    s
}

pub fn tr_folder_hint_what_en(lang: &str, risk: &str, zh: &str) -> String {
    if !is_en(lang) { return zh.to_string(); }
    if zh.contains("无损迁移") || zh.contains("软连接映射") {
        "NTFS Junction redirect created by lossless migration; real data lives on a data drive.".into()
    } else if zh.contains("下载/文档/桌面") {
        "Personal user library folder (Downloads/Documents/Desktop/Media). Do not delete the whole folder.".into()
    } else if zh.contains("不可变保护名单") {
        "Protected OS core, Program Files, code repository, or user root directory.".into()
    } else if zh.contains("代码仓库") || zh.contains("开发项目") {
        "Software source repository or active development project folder.".into()
    } else if zh.contains("缓存") || zh.contains("临时") {
        "Regenerable app or system cache/temporary data.".into()
    } else if zh.contains("模型") || zh.contains("LLM") {
        "AI/ML model weights cache directory.".into()
    } else if zh.contains("聊天") || zh.contains("微信") {
        "Messaging app data directory containing chats or attachments.".into()
    } else if risk == "L1" {
        "Low-risk regenerable cache/temporary path safe to route to Recycle Bin.".into()
    } else if risk == "L3" {
        "Protected system, repo, or personal root directory — do not delete.".into()
    } else {
        "General directory or file — review disk stats below before moving or cleaning.".into()
    }
}

pub fn tr_folder_hint_action_en(lang: &str, risk: &str, zh: &str) -> String {
    if !is_en(lang) { return zh.to_string(); }
    if zh.contains("搬回原位") {
        "Never delete this link directly; use Migration -> Links -> Restore to move back.".into()
    } else if zh.contains("自动整理") {
        "Use Smart Clean -> Organize by type, or Migrate the entire folder to D:/E:.".into()
    } else if zh.contains("禁止直接删除") {
        "Do not delete directly. Clean Temp/Cache subfolders or uninstall via Windows Settings.".into()
    } else if risk == "L1" {
        "Safe to move to Recycle Bin (recoverable if needed).".into()
    } else if risk == "L3" {
        "Keep intact; protected by TidyDrive guardrails.".into()
    } else {
        "Review contents first, or move to a data drive via Lossless Migration.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i18n_helpers_switch_cleanly() {
        assert_eq!(tr("zh-CN", "测试", "Test"), "测试");
        assert_eq!(tr("en", "测试", "Test"), "Test");
        assert_eq!(tr_seg("en", "media_video", "视频"), "Media & Video");
        assert_eq!(tr_junc_state("en", "overwritten_by_updater"), "Overwritten");
        assert_eq!(tr_ai_preset("en", "offline", "离线"), "Offline Rules");
        assert_eq!(tr_cache_filter("en", 1), "Safe L1");
        assert_eq!(tr_hint_en("en", "Windows 核心系统文件，禁止删除"), "Windows core system files (protected)");
        assert_eq!(tr_archive_cat("en", "06_其它"), "Other");
        assert_eq!(tr_cat_status("en", "env_recommended"), "Env Redirect");
        assert_eq!(tr_bloat_severity("en", "high"), "HIGH");
        assert_eq!(tr_link_kind("en", "symlink"), "Symlink");
        assert!(tr_rule_text_en("en", "用户临时目录 (AppData\\Local\\Temp)").contains("User Temp Directory"));
        let ev_en = tr_heuristic_evidence("en", "幽灵旧分身(落后 224d) · 无扩展名哈希块 96% · 停更 234 天");
        assert!(ev_en.contains("Ghost Twin") && ev_en.contains("Extensionless hash blobs 96%") && ev_en.contains("Stale 234d"));
        assert!(friendly_error("en", "os error 5").contains("Permission denied"));
        assert!(friendly_error("zh-CN", "os error 32").contains("占用"));
        assert_eq!(tr_toast_en("en", "已刷新全部磁盘信息"), "All drives refreshed");
        assert_eq!(tr_seg_short("en", "system_reserved", "系统保留"), "System");
    }
}

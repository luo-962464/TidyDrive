//! BleachBit-style declarative rule schema validator & safe read-only `winapp2.ini` parser.
//! Security invariant: ignores ALL registry deletions, ExcludeKey overrides, `..` traversal,
//! and system/program directories; every imported rule is clamped to `"L2"` and previewed first.

use std::path::PathBuf;

use crate::{engine, native_cleanup, win_native};

#[derive(Debug, Clone)]
pub struct ParsedWinappRule {
    pub section: String,
    pub env_base: String,
    pub rel: String,
    pub risk: &'static str, // always "L2"
}

#[derive(Debug, Clone)]
pub struct RuleSchemaReport {
    pub valid_count: usize,
    pub rejected: Vec<String>,
}

pub fn validate_rules_windows_schema(json: &str) -> RuleSchemaReport {
    match native_cleanup::parse_rules_windows_json(json) {
        Ok(specs) => {
            let mut rejected = Vec::new();
            if specs.is_empty() && json.contains("\"rel\"") {
                rejected.push("所有规则均因越界路径、未知环境变量或无效字段被安全过滤".into());
            }
            RuleSchemaReport { valid_count: specs.len(), rejected }
        }
        Err(e) => RuleSchemaReport { valid_count: 0, rejected: vec![e] },
    }
}

/// Safely parses a `winapp2.ini`-style snippet into read-only previewable `L2` cache paths.
/// Strictly ignores `RegKey*`, `ExcludeKey*`, `Program Files`, `Windows`, `System32`, `.ssh`, `.git`, and `..`.
pub fn parse_winapp2_safe_rules(ini_text: &str) -> Vec<ParsedWinappRule> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur_section = String::new();
    for raw in ini_text.lines().take(4_000) {
        if out.len() >= 200 { break; }
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            cur_section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue; };
        if !k.trim().to_ascii_lowercase().starts_with("filekey") {
            continue; // strictly ignore RegKey / Default / LangSecRef / ExcludeKey
        }
        let mut parts = v.split('|');
        let dir_part = parts.next().unwrap_or("").trim().replace('/', "\\");
        let mask = parts.next().unwrap_or("*.*").trim();
        // Skip narrow file-glob rules (e.g. `|*.log`) from whole-dir measurement to avoid misreporting!
        if !mask.is_empty() && mask != "*.*" && mask != "*" && !mask.eq_ignore_ascii_case("RECURSE") && !mask.eq_ignore_ascii_case("REMOVESELF") {
            continue;
        }
        let low = format!("{}\\", dir_part.to_lowercase().trim_end_matches('\\'));
        if low.contains("..")
            || low.contains("\\windows\\")
            || low.contains("\\program files")
            || low.contains("\\system32\\")
            || low.contains("\\.ssh\\")
            || low.contains("\\.git\\")
            || low.contains("\\desktop\\")
            || low.contains("\\xwechat_files\\")
            || low.contains("\\wechat files\\")
        {
            continue;
        }
        let (env_base, rel) = if let Some(r) = strip_env_ci(&dir_part, "%LocalAppData%\\") {
            ("LOCALAPPDATA".into(), r)
        } else if let Some(r) = strip_env_ci(&dir_part, "%AppData%\\") {
            ("APPDATA".into(), r)
        } else if let Some(r) = strip_env_ci(&dir_part, "%UserProfile%\\") {
            ("USERPROFILE".into(), r)
        } else {
            continue;
        };
        let rel = rel.trim().to_string();
        if rel.is_empty()
            || rel.contains([':', '*', '?'])
            || rel.bytes().any(|b| b < 0x20)
            || rel.split('\\').any(|s| matches!(s.trim().to_ascii_uppercase().as_str(), "CON" | "PRN" | "AUX" | "NUL" | ""))
        {
            continue;
        }
        if let Ok(base) = std::env::var(&env_base) {
            let full = PathBuf::from(base).join(&rel);
            if !native_cleanup::is_safe_to_recycle(&full)
                || native_cleanup::is_l3_protected_path(&full)
                || native_cleanup::is_game_or_program_asset_blocked(&full)
            {
                continue;
            }
        }
        let dk = format!("{}|{}", env_base, rel.to_lowercase());
        if !seen.insert(dk) { continue; }
        out.push(ParsedWinappRule {
            section: if cur_section.is_empty() { "Custom".into() } else { cur_section.clone() },
            env_base,
            rel,
            risk: "L2",
        });
    }
    out
}

fn strip_env_ci(s: &str, prefix: &str) -> Option<String> {
    if s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
        s.get(prefix.len()..).map(|rest| rest.trim_start_matches('\\').to_string())
    } else {
        None
    }
}

/// Audits active `rules_windows.json` / `winapp2.ini` sample hits without deleting anything.
pub fn preview_winapp_audit_markdown(rules: &[ParsedWinappRule]) -> String {
    let mut md = String::from("# 声明式规则预览审计（只读 · 默认全部 L2 保守）\n\n");
    let mut hits = 0usize;
    for r in rules.iter().take(60) {
        if let Ok(base) = std::env::var(&r.env_base) {
            let p = PathBuf::from(base).join(&r.rel);
            if p.is_dir()
                && !native_cleanup::is_reparse_point_path(&p)
                && !native_cleanup::is_game_or_program_asset_blocked(&p)
                && native_cleanup::is_safe_to_recycle(&p)
            {
                let m = win_native::measure_dir_fast(&p, 3_000);
                if m.total_bytes > 0 {
                    hits += 1;
                    md.push_str(&format!("- [{} · {}] `{}` · **{}** ({} files)\n", r.section, r.risk, r.rel, engine::fmt_bytes(m.total_bytes), m.file_count));
                }
            }
        }
    }
    if hits == 0 {
        md.push_str("当前本机未命中新增规则目录，可先在剪贴板复制 `winapp2.ini` 片段或编辑 `rules_windows.json`。\n");
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winapp2_parser_keeps_safe_filekeys_and_blocks_regkey_and_system() {
        let sample = r#"
[Demo App Cache*]
LangSecRef=3021
FileKey1=%LocalAppData%\DemoApp\Cache|*.*
FileKey2=%AppData%\DemoApp\Logs|*.log
FileKey3=%AppData%\DemoApp\Temp|RECURSE
RegKey1=HKCU\Software\DemoApp\Dangerous
FileKey4=%LocalAppData%\..\Windows\System32|*.*
FileKey5=%ProgramFiles%\MyApp|*.*
FileKey6=%UserProfile%\.ssh|*.*
FileKey7=中文前缀\Demo|*.*
"#;
        let rules = parse_winapp2_safe_rules(sample);
        assert_eq!(rules.len(), 2, "must skip narrow |*.log mask, system/ssh, and non-ASCII prefix without panic");
        assert_eq!(rules[0].env_base, "LOCALAPPDATA");
        assert_eq!(rules[0].rel, r"DemoApp\Cache");
        assert_eq!(rules[0].risk, "L2");
        assert_eq!(rules[1].env_base, "APPDATA");
        assert_eq!(rules[1].rel, r"DemoApp\Temp");
    }
}

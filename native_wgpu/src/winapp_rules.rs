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
            let total_objs = json.matches('{').count();
            let mut rejected = Vec::new();
            if total_objs > specs.len() {
                rejected.push(format!("{} 条规则因越界路径、未知环境变量或无效字段被安全过滤", total_objs - specs.len()));
            }
            RuleSchemaReport { valid_count: specs.len(), rejected }
        }
        Err(e) => RuleSchemaReport { valid_count: 0, rejected: vec![e] },
    }
}

/// Safely parses a `winapp2.ini`-style snippet into read-only previewable `L2` cache paths.
/// Strictly ignores `RegKey*`, `ExcludeKey*`, `Program Files`, `Windows`, `System32`, and `..`.
pub fn parse_winapp2_safe_rules(ini_text: &str) -> Vec<ParsedWinappRule> {
    let mut out = Vec::new();
    let mut cur_section = String::new();
    for raw in ini_text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            cur_section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue; };
        if !k.trim().to_lowercase().starts_with("filekey") {
            continue; // strictly ignore RegKey / Default / LangSecRef / ExcludeKey
        }
        let dir_part = v.split('|').next().unwrap_or("").trim().replace('/', "\\");
        let low = dir_part.to_lowercase();
        if low.contains("..") || low.contains("\\windows\\") || low.contains("\\program files") || low.contains("system32") {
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
        if rel.is_empty() || rel.contains(':') || rel.contains('*') {
            continue;
        }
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
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(s[prefix.len()..].trim_start_matches('\\').to_string())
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
            if p.is_dir() && native_cleanup::is_safe_to_recycle(&p) {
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
RegKey1=HKCU\Software\DemoApp\Dangerous
FileKey3=%LocalAppData%\..\Windows\System32|*.*
FileKey4=%ProgramFiles%\MyApp|*.*
"#;
        let rules = parse_winapp2_safe_rules(sample);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].env_base, "LOCALAPPDATA");
        assert_eq!(rules[0].rel, r"DemoApp\Cache");
        assert_eq!(rules[0].risk, "L2");
        assert_eq!(rules[1].env_base, "APPDATA");
        assert_eq!(rules[1].rel, r"DemoApp\Logs");
    }
}

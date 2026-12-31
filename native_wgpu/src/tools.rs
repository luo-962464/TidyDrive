//! Diagnostic export, ledger CSV export, and opt-in GitHub release checker (never auto-downloads!).

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{ai_client, engine, extras, store};

fn ts_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn export_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("TidyDrive").join("exports");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Writes a redacted diagnostic snapshot useful when reporting bugs from another PC.
pub fn export_redacted_diag_log(
    version: &str,
    adapter_name: &str,
    startup_ms: f64,
    self_mem_mb: f64,
    is_elevated: bool,
    drives: &[(String, u64, u64)],
    arena_nodes: usize,
    cfg: &store::AppSettings,
) -> Result<PathBuf, String> {
    let now = ts_now();
    let out_path = export_dir().join(format!("tidydrive_diag_{now}.txt"));
    let mut lines = Vec::new();
    lines.push(format!("TidyDrive Diagnostic Report v{version}"));
    lines.push(format!("timestamp_unix={now}"));
    lines.push(format!("elevated={is_elevated}"));
    lines.push(format!("gpu_adapter={adapter_name}"));
    lines.push(format!("startup_ms={startup_ms:.1}"));
    lines.push(format!("self_mem_mb={self_mem_mb:.1}"));
    lines.push(format!("arena_nodes={arena_nodes}"));
    lines.push(format!(
        "settings: theme={} lang={} default_drive={} low_gb={} big_mb={} dup_mb={} dry_run={} low_alert={}",
        cfg.theme, cfg.lang, cfg.default_drive, cfg.low_space_gb, cfg.large_min_mb, cfg.dup_min_mb, cfg.dry_run, cfg.low_space_alert
    ));
    lines.push("drives:".into());
    for (drv, used, total) in drives {
        lines.push(format!("  {drv} used={} total={}", engine::fmt_bytes(*used), engine::fmt_bytes(*total)));
    }
    let panic_fp = std::env::temp_dir().join("tidydrive_glass_panic.log");
    if let Ok(p_txt) = fs::read_to_string(&panic_fp) {
        lines.push("--- recent_panic_log (redacted) ---".into());
        lines.push(ai_client::redact_prompt_for_ai(&p_txt, false));
    } else {
        lines.push("recent_panic_log=NONE".into());
    }
    let ledger = extras::load_ledger(20);
    lines.push(format!("--- recent_ledger ({} entries, redacted) ---", ledger.len()));
    for le in ledger {
        let tgt = ai_client::redact_prompt_for_ai(&le.target, false);
        let note = ai_client::redact_prompt_for_ai(&le.note, false);
        lines.push(format!("[{}] {} | {} | {} | {}", le.ts_secs, le.op, le.status, tgt, note));
    }
    let body = lines.join("\r\n");
    crate::atomic_io::write_text_atomic(&out_path, &body).map_err(|e| format!("写出诊断日志失败: {e}"))?;
    Ok(out_path)
}

/// Escapes a CSV cell and neutralizes spreadsheet formula injection (`=`, `+`, `-`, `@`, `\t`, `\r`).
pub fn csv_cell_safe(s: &str) -> String {
    let needs_prefix = s
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'));
    let clean = s.replace('"', "\"\"");
    if needs_prefix {
        format!("\"'{clean}\"")
    } else {
        format!("\"{clean}\"")
    }
}

/// Exports operation ledger as UTF-8 CSV (BOM included so Excel opens Chinese cleanly).
/// Local user audit file: paths remain readable while formula prefixes are neutralized for Excel safety.
pub fn export_ledger_csv(entries: &[extras::LedgerEntry]) -> Result<PathBuf, String> {
    let now = ts_now();
    let out_path = export_dir().join(format!("tidydrive_ledger_{now}.csv"));
    let mut out = String::from("\u{FEFF}timestamp_unix,operation,status,bytes,target,note\r\n");
    for le in entries {
        out.push_str(&format!(
            "{},{},{},{},{},{}\r\n",
            le.ts_secs,
            csv_cell_safe(&le.op),
            csv_cell_safe(&le.status),
            le.bytes,
            csv_cell_safe(&le.target),
            csv_cell_safe(&le.note),
        ));
    }
    crate::atomic_io::write_text_atomic(&out_path, &out).map_err(|e| format!("导出账本 CSV 失败: {e}"))?;
    Ok(out_path)
}

/// Minimal SemVer 2.0 comparison: returns true if `latest` (e.g. "v2.3.0") is strictly newer than `current` ("2.3.0-rc.1").
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let split_ver = |s: &str| -> ([u32; 3], Option<String>) {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let no_build = s.split('+').next().unwrap_or(s);
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            _ => (no_build, None),
        };
        let mut nums = [0u32; 3];
        for (i, part) in core.split('.').take(3).enumerate() {
            nums[i] = part
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .unwrap_or(0);
        }
        (nums, pre)
    };
    let cmp_pre = |a: &str, b: &str| -> std::cmp::Ordering {
        let mut ia = a.split('.');
        let mut ib = b.split('.');
        loop {
            match (ia.next(), ib.next()) {
                (None, None) => return std::cmp::Ordering::Equal,
                (None, Some(_)) => return std::cmp::Ordering::Less,
                (Some(_), None) => return std::cmp::Ordering::Greater,
                (Some(pa), Some(pb)) => {
                    let na = pa.parse::<u64>();
                    let nb = pb.parse::<u64>();
                    let ord = match (na, nb) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                        (Err(_), Err(_)) => pa.cmp(pb),
                    };
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    };
    let (cur, cur_pre) = split_ver(current);
    let (lat, lat_pre) = split_ver(latest);
    if lat != cur {
        return lat > cur;
    }
    match (cur_pre, lat_pre) {
        (None, None) => false,
        (None, Some(_)) => false,
        (Some(_), None) => true,
        (Some(a), Some(b)) => cmp_pre(&b, &a) == std::cmp::Ordering::Greater,
    }
}

/// Opt-in GitHub Releases latest version check (never downloads or runs binaries!).
pub fn check_github_latest_release(current_version: &str) -> Result<(String, String, bool), String> {
    let url = "https://api.github.com/repos/luo-962464/TidyDrive/releases/latest";
    let body = crate::ai_client::http_get_https(url, 8, 256 * 1024)?;
    let tag = extract_json_str(&body, "tag_name").ok_or("未能解析 GitHub 最新版本号")?;
    let fallback_url = "https://github.com/luo-962464/TidyDrive/releases";
    let html_url = extract_json_str(&body, "html_url")
        .filter(|u| {
            u.starts_with("https://github.com/luo-962464/TidyDrive/")
                || u.starts_with("https://cnb.cool/luo-962464/TidyDrive/")
        })
        .unwrap_or_else(|| fallback_url.to_string());
    let newer = is_newer_version(current_version, &tag);
    Ok((tag, html_url, newer))
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let pos = json.find(&pat)?;
    let rest = json[pos + pat.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc {
            out.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

/// Optional Feishu / Tencent Survey feedback URL for everyday Chinese users (no GitHub account needed).
/// When empty, `active_feedback_url()` falls back to the bilingual GitHub Bug Report template.
pub const FEEDBACK_FORM_URL: &str = "";
pub const GITHUB_BUG_REPORT_URL: &str =
    "https://github.com/luo-962464/TidyDrive/issues/new?template=bug_report.yml";

pub fn active_feedback_url() -> &'static str {
    let custom = FEEDBACK_FORM_URL.trim();
    if custom.starts_with("https://") || custom.starts_with("http://") {
        custom
    } else {
        GITHUB_BUG_REPORT_URL
    }
}

/// Concise, privacy-safe environment snippet copied to clipboard when clicking "Report Bug".
/// Never uploads anything automatically — user chooses what to paste into the form/issue.
pub fn format_bug_env_summary(
    version: &str,
    adapter_name: &str,
    startup_ms: f64,
    self_mem_mb: f64,
    is_elevated: bool,
) -> String {
    format!(
        "TidyDrive v{version}\nGPU: {adapter_name}\nStartup: {startup_ms:.0} ms | RAM: {self_mem_mb:.1} MB | Admin: {is_elevated}\nArch: {} | OS: windows",
        std::env::consts::ARCH
    )
}

fn panic_log_path() -> PathBuf {
    std::env::temp_dir().join("tidydrive_glass_panic.log")
}

pub fn read_previous_panic_redacted_at(fp: &std::path::Path) -> Option<String> {
    let txt = fs::read_to_string(fp).ok()?;
    let trimmed = txt.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(ai_client::redact_prompt_for_ai(trimmed, false))
}

pub fn read_previous_panic_redacted() -> Option<String> {
    read_previous_panic_redacted_at(&panic_log_path())
}

pub fn archive_previous_panic_log() {
    let fp = panic_log_path();
    if fp.is_file() {
        let old = fp.with_extension("log.old");
        let _ = fs::remove_file(&old);
        let _ = fs::rename(&fp, &old);
    }
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut core::ffi::c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

/// Safely opens an `http(s)` feedback URL in the user's default browser via `ShellExecuteW`.
pub fn open_feedback_browser() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let url = active_feedback_url();
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return false;
    }
    let op: Vec<u16> = OsStr::new("open").encode_wide().chain(std::iter::once(0)).collect();
    let target: Vec<u16> = OsStr::new(url).encode_wide().chain(std::iter::once(0)).collect();
    unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1) > 32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_check_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("2.2.0", "v2.3.0"));
        assert!(is_newer_version("2.2.0", "2.2.1"));
        assert!(!is_newer_version("2.2.0", "v2.2.0"));
        assert!(!is_newer_version("2.2.0", "v2.1.9"));
        assert!(is_newer_version("2.3.0-rc.1", "2.3.0"));
        assert!(!is_newer_version("2.3.0", "2.3.0-rc.1"));
        assert!(is_newer_version("2.3.0-alpha.2", "2.3.0-alpha.10"));
        assert!(is_newer_version("2.3.0-alpha.1", "2.3.0-beta.1"));
        assert!(!is_newer_version("2.3.0+build.1", "2.3.0+build.2"));
        assert_eq!(csv_cell_safe("=cmd|' /C calc'!A0"), "\"'=cmd|' /C calc'!A0\"");
        assert_eq!(csv_cell_safe("+1+1"), "\"'+1+1\"");
        assert_eq!(csv_cell_safe("-2+3"), "\"'-2+3\"");
        assert_eq!(csv_cell_safe("@SUM(A1)"), "\"'@SUM(A1)\"");
        assert_eq!(csv_cell_safe("normal \"q\""), "\"normal \"\"q\"\"\"");
        assert_eq!(extract_json_str("{\"tag_name\":\"v2.3.0\"}", "tag_name"), Some("v2.3.0".into()));
    }

    #[test]
    fn bug_env_summary_and_panic_redaction_work() {
        let s = format_bug_env_summary("2.3.1", "RTX 4060 (Dx12)", 1200.4, 168.2, false);
        assert!(s.contains("TidyDrive v2.3.1"));
        assert!(s.contains("RTX 4060 (Dx12)"));
        assert_eq!(active_feedback_url(), GITHUB_BUG_REPORT_URL);
        let tmp = std::env::temp_dir().join(format!("tidydrive_panic_unit_{}.log", std::process::id()));
        fs::write(&tmp, r"PANIC: C:\Users\Alice\Desktop\demo.txt failed").unwrap();
        let red = read_previous_panic_redacted_at(&tmp).expect("must read");
        assert!(!red.contains("Alice"), "must redact username: {red}");
        let _ = fs::remove_file(&tmp);
    }
}

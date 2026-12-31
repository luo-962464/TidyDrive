//! Pure-Rust Read-Only MCP (Model Context Protocol) Stdio Server.
//!
//! Invoked via `TidyDriveGlass.exe --mcp` — zero Python, zero network sockets, zero delete/move tools.
//! Exposes strictly read-only diagnostic tools over newline-delimited JSON-RPC 2.0 using `json_min`.

use std::io::{self, BufRead, Write};

use crate::json_min::{parse_json, JsonVal};
use crate::{engine, everyday_helpers, pro, win_native};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

fn jesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn id_to_json(id: Option<&JsonVal>) -> String {
    match id {
        Some(JsonVal::Num(n)) => {
            if n.fract() == 0.0 && n.is_finite() {
                format!("{}", *n as i64)
            } else {
                format!("{n}")
            }
        }
        Some(JsonVal::Str(s)) => format!("\"{}\"", jesc(s)),
        _ => "null".to_string(),
    }
}

fn rpc_ok(id: Option<&JsonVal>, result_json: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{result_json}}}",
        id_to_json(id)
    )
}

fn rpc_err(id: Option<&JsonVal>, code: i32, msg: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{code},\"message\":\"{}\"}}}}",
        id_to_json(id),
        jesc(msg)
    )
}

fn tool_text_result(text: &str, is_error: bool) -> String {
    format!(
        "{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"isError\":{}}}",
        jesc(text),
        if is_error { "true" } else { "false" }
    )
}

fn tools_list_json() -> &'static str {
    concat!(
        "{\"tools\":[",
        "{\"name\":\"tidydrive_list_drives\",\"description\":\"Read-only: list fixed Windows drives with total, used, free bytes and usage percent.\",\"inputSchema\":{\"type\":\"object\",\"properties\":{}}},",
        "{\"name\":\"tidydrive_disk_breakdown\",\"description\":\"Read-only: scan category space breakdown for one drive (e.g. C:).\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"drive\":{\"type\":\"string\",\"description\":\"Drive letter like C: or D:\"}}}},",
        "{\"name\":\"tidydrive_inspect_path\",\"description\":\"Read-only: offline safety verdict (L1/L2/L3) plus file count, size and top extensions for a path.\",\"inputSchema\":{\"type\":\"object\",\"required\":[\"path\"],\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"Absolute Windows file or directory path\"}}}},",
        "{\"name\":\"tidydrive_scan_safe_caches\",\"description\":\"Read-only: scan L1 safe caches (no deletion performed).\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"drive\":{\"type\":\"string\",\"description\":\"Optional drive filter like C:\"}}}},",
        "{\"name\":\"tidydrive_migration_health\",\"description\":\"Read-only: inspect migrated NTFS Junction links and health states.\",\"inputSchema\":{\"type\":\"object\",\"properties\":{}}},",
        "{\"name\":\"tidydrive_startup_apps\",\"description\":\"Read-only: list Windows startup registry entries (advapi32).\",\"inputSchema\":{\"type\":\"object\",\"properties\":{}}}",
        "]}"
    )
}

fn call_tool(name: &str, args: Option<&JsonVal>) -> Result<String, (i32, String)> {
    match name {
        "tidydrive_list_drives" => {
            let mut lines = Vec::new();
            for d in win_native::list_fixed_drives() {
                if let Some(s) = win_native::get_volume_stats(&d) {
                    lines.push(format!(
                        "{} used={} free={} total={} ({:.1}%)",
                        s.drive,
                        engine::fmt_bytes(s.used_bytes),
                        engine::fmt_bytes(s.free_bytes),
                        engine::fmt_bytes(s.total_bytes),
                        s.used_pct
                    ));
                }
            }
            if lines.is_empty() {
                Ok(tool_text_result("No fixed drives detected.", false))
            } else {
                Ok(tool_text_result(&lines.join("\n"), false))
            }
        }
        "tidydrive_disk_breakdown" => {
            let drv = args
                .and_then(|a| a.get("drive"))
                .and_then(JsonVal::as_str)
                .unwrap_or("C:")
                .trim()
                .trim_end_matches('\\')
                .to_uppercase();
            if drv.len() != 2 || !drv.as_bytes()[0].is_ascii_alphabetic() || drv.as_bytes()[1] != b':' {
                return Err((-32602, "drive must look like 'C:'".into()));
            }
            let bd = engine::scan_drive_breakdown(&drv);
            let mut out = format!(
                "{} used={} / {} ({:.1}%), free={}, elapsed={:.0}ms\n",
                bd.volume.drive,
                engine::fmt_bytes(bd.volume.used_bytes),
                engine::fmt_bytes(bd.volume.total_bytes),
                bd.volume.used_pct,
                engine::fmt_bytes(bd.volume.free_bytes),
                bd.elapsed_ms
            );
            for seg in &bd.segments {
                out.push_str(&format!("- {}: {} ({:.1}%)\n", seg.id, engine::fmt_bytes(seg.bytes), seg.pct));
            }
            Ok(tool_text_result(out.trim_end(), false))
        }
        "tidydrive_inspect_path" => {
            let Some(path) = args.and_then(|a| a.get("path")).and_then(JsonVal::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                return Err((-32602, "missing required string argument 'path'".into()));
            };
            let hint = engine::explain_path_offline(path);
            let deep = engine::inspect_path_deep(path);
            let exts: Vec<String> = deep.top_exts.iter().map(|(e, b)| format!("{e}={}", engine::fmt_bytes(*b))).collect();
            let safe_p = engine::redact_username_in_text(path);
            let mut out = format!(
                "path: {safe_p}\nrisk: {}\ntitle: {}\ncategory: {}\nwhat: {}\naction: {}\nexists: {}",
                hint.risk, hint.title, hint.category_label, hint.what_is_it, hint.can_delete, deep.exists
            );
            if deep.exists {
                out.push_str(&format!(
                    "\nsize: {}\nfiles: {}\ntop_exts: {}",
                    engine::fmt_bytes(deep.total_bytes),
                    deep.file_count,
                    if exts.is_empty() { "(none)".to_string() } else { exts.join(", ") }
                ));
            }
            Ok(tool_text_result(&out, false))
        }
        "tidydrive_scan_safe_caches" => {
            let drv = args
                .and_then(|a| a.get("drive"))
                .and_then(JsonVal::as_str)
                .map(|s| s.trim().trim_end_matches('\\').to_uppercase())
                .filter(|s| !s.is_empty());
            let (items, ms) = engine::scan_caches_full_opts(false, drv.as_deref(), 0, 12_000, 8, &[], &[], None);
            let safe: Vec<_> = items.iter().filter(|c| c.risk == "L1").collect();
            let total: u64 = safe.iter().map(|c| c.size_bytes).sum();
            let mut out = format!(
                "Read-only scan complete in {ms:.0}ms: {} L1 safe caches, total={}\n",
                safe.len(),
                engine::fmt_bytes(total)
            );
            for c in safe.iter().take(20) {
                out.push_str(&format!(
                    "- {} | {} | {}\n",
                    engine::fmt_bytes(c.size_bytes),
                    c.name,
                    engine::redact_username_in_text(&c.path)
                ));
            }
            Ok(tool_text_result(out.trim_end(), false))
        }
        "tidydrive_migration_health" => {
            let links = pro::scan_junction_inventory(&[]);
            if links.is_empty() {
                return Ok(tool_text_result("No managed Junction links found.", false));
            }
            let mut out = format!("Junction links ({}):\n", links.len());
            for j in links.iter().take(40) {
                out.push_str(&format!(
                    "- [{}] {} -> {}\n",
                    j.state,
                    engine::redact_username_in_text(&j.path),
                    engine::redact_username_in_text(&j.target)
                ));
            }
            Ok(tool_text_result(out.trim_end(), false))
        }
        "tidydrive_startup_apps" => {
            let list = everyday_helpers::query_startup_apps();
            let mut out = format!("Startup entries ({}):\n", list.len());
            for e in list.iter().take(40) {
                out.push_str(&format!("- [{}] {}\n", e.scope, e.name));
            }
            Ok(tool_text_result(out.trim_end(), false))
        }
        _ => Err((-32602, format!("unknown read-only tool: {name}"))),
    }
}

/// Processes a single JSON-RPC 2.0 line. Returns `None` for notifications (no response required).
pub fn handle_rpc_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let root = match parse_json(trimmed) {
        Ok(v) => v,
        Err(e) => return Some(rpc_err(None, -32700, &format!("parse error: {e}"))),
    };
    let id = root.get("id");
    let Some(method) = root.get("method").and_then(JsonVal::as_str) else {
        return id.map(|_| rpc_err(id, -32600, "missing method"));
    };
    // Notifications have no `id` and expect no response.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    match method {
        "initialize" => {
            let res = format!(
                "{{\"protocolVersion\":\"{MCP_PROTOCOL_VERSION}\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"tidydrive-glass\",\"version\":\"{}\"}}}}",
                env!("CARGO_PKG_VERSION")
            );
            Some(rpc_ok(id, &res))
        }
        "ping" => Some(rpc_ok(id, "{}")),
        "tools/list" => Some(rpc_ok(id, tools_list_json())),
        "tools/call" => {
            let params = root.get("params");
            let Some(tname) = params.and_then(|p| p.get("name")).and_then(JsonVal::as_str) else {
                return Some(rpc_err(id, -32602, "missing tool name"));
            };
            let targs = params.and_then(|p| p.get("arguments"));
            match call_tool(tname, targs) {
                Ok(r) => Some(rpc_ok(id, &r)),
                Err((code, msg)) => Some(rpc_err(id, code, &msg)),
            }
        }
        _ => Some(rpc_err(id, -32601, &format!("method not found: {method}"))),
    }
}

pub fn run_stdio() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines().map_while(Result::ok) {
        if let Some(resp) = handle_rpc_line(&line) {
            if writeln!(out, "{resp}").is_err() || out.flush().is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_lifecycle_and_read_only_tools_work() {
        let init = handle_rpc_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
        assert!(init.contains("\"protocolVersion\""));
        assert!(init.contains("tidydrive-glass"));

        assert!(handle_rpc_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());

        let ping = handle_rpc_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#).unwrap();
        assert!(ping.contains("\"result\":{}"));

        let list = handle_rpc_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#).unwrap();
        assert!(list.contains("tidydrive_list_drives"));
        assert!(list.contains("tidydrive_inspect_path"));
        assert!(!list.contains("delete") || list.contains("no deletion"));

        let drives = handle_rpc_line(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"tidydrive_list_drives","arguments":{}}}"#).unwrap();
        assert!(drives.contains("C:"));

        let inspect = handle_rpc_line(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"tidydrive_inspect_path","arguments":{"path":"C:\\Windows\\System32"}}}"#).unwrap();
        assert!(inspect.contains("L3"));

        let bad_tool = handle_rpc_line(r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"rm_rf"}}"#).unwrap();
        assert!(bad_tool.contains("-32602"));

        let bad_method = handle_rpc_line(r#"{"jsonrpc":"2.0","id":7,"method":"unknown/foo"}"#).unwrap();
        assert!(bad_method.contains("-32601"));
    }
}

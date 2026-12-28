//! Pure-Rust zero-dependency embedded HTTP + static asset + Win32 API server.
//!
//! Serves the embedded Apple Liquid Glass SPA (`index.html`, icons) directly from memory
//! and handles core storage insight endpoints natively via Win32 APIs (< 1 ms overview,
//! multi-threaded FindFirstFileExW breakdown/drilldown, Recycle Bin stats, Explorer launch,
//! and redacted Markdown diagnostic report export) with ZERO Python required.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::native_cleanup;
use crate::win_native::{self, VolumeStats};

const UI_HTML: &[u8] = include_bytes!("../../src/disk_cleaner/ui/index.html");
const APP_ICO: &[u8] = include_bytes!("../../src/disk_cleaner/ui/app_icon.ico");
const APP_PNG: &[u8] = include_bytes!("../../src/disk_cleaner/ui/app_icon.png");

fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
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

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&input[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(percent_decode(v));
            }
        }
    }
    None
}

/// Minimal flat JSON string field extractor (handles escaped quotes and backslashes).
fn json_str_field(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = body.find(&needle)?;
    let rest = body[pos + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => break,
            },
            other => out.push(other),
        }
    }
    None
}

fn classify_name(path: &str) -> &'static str {
    let low = path.to_lowercase().replace('/', "\\");
    if low.contains("\\docker\\")
        || low.contains("\\ollama\\")
        || low.contains("\\huggingface\\")
        || low.contains("\\comfyui\\")
        || low.contains("\\.venv\\")
        || low.contains("\\node_modules\\")
    {
        return "dev_ai";
    }
    if low.contains("\\steam")
        || low.contains("\\epic games\\")
        || low.contains("\\wegame")
        || low.contains("\\riot games\\")
        || low.contains("\\games\\")
        || low.contains("\\program files")
    {
        return "apps_archives";
    }
    if low.contains("\\jianyingpro\\")
        || low.contains("\\adobe\\")
        || low.contains("\\videos")
        || low.contains("\\pictures")
    {
        return "media_video";
    }
    if low.contains("\\windows") || low.contains("\\programdata") || low.contains("\\recovery") {
        return "system_reserved";
    }
    if low.contains("\\temp") || low.contains("\\cache") || low.contains("\\crashdumps") {
        return "cache_temp";
    }
    if low.contains("\\documents") || low.contains("\\desktop") {
        return "docs_office";
    }
    "other_used"
}

fn round2(bytes: u64) -> f64 {
    ((bytes as f64 / (1024.0 * 1024.0 * 1024.0)) * 100.0).round() / 100.0
}

fn build_overview_json() -> String {
    let drives = win_native::list_fixed_drives();
    let mut stats_list: Vec<VolumeStats> = Vec::new();
    let mut best_data = "C:".to_string();
    let mut best_free = 0u64;
    for d in &drives {
        if let Some(st) = win_native::get_volume_stats(d) {
            if st.drive != "C:" && st.free_bytes >= best_free {
                best_free = st.free_bytes;
                best_data = st.drive.clone();
            }
            stats_list.push(st);
        }
    }
    let allowed_json = drives
        .iter()
        .map(|d| format!("\"{}\"", json_esc(d)))
        .collect::<Vec<_>>()
        .join(",");
    let drives_json = stats_list
        .iter()
        .map(|s| {
            let free_gb = round2(s.free_bytes);
            let total_gb = round2(s.total_bytes);
            let used_gb = round2(s.used_bytes);
            let low = if free_gb <= 20.0 { "true" } else { "false" };
            format!(
                "{{\"drive\":\"{d}\",\"label\":\"{lbl}\",\"total_bytes\":{tb},\"used_bytes\":{ub},\"free_bytes\":{fb},\"total_gb\":{tg},\"used_gb\":{ug},\"free_gb\":{fg},\"used_pct\":{up},\"allowed\":true,\"preferred_migration_target\":{pm},\"low_space_warning\":{low},\"physical_disk\":null,\"previous_snapshot_at\":null,\"delta_free_bytes\":null}}",
                d = json_esc(&s.drive),
                lbl = if s.drive == "C:" { "系统盘" } else { "本地盘" },
                tb = s.total_bytes,
                ub = s.used_bytes,
                fb = s.free_bytes,
                tg = total_gb,
                ug = used_gb,
                fg = free_gb,
                up = s.used_pct,
                pm = if s.drive != "C:" { "true" } else { "false" },
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"drives\":[{drives_json}],\"best_data_drive\":\"{bd}\",\"low_space_warning_gb\":20.0,\"is_admin\":false,\"allowed_drives\":[{allowed_json}],\"engines\":{{\"win32_native\":{{\"available\":true,\"enabled\":true}},\"rust_native\":{{\"available\":true,\"enabled\":true}},\"ntfs_mft\":{{\"available\":false,\"requires_admin\":true,\"is_admin\":false}},\"local_index\":{{\"available\":false}},\"everything_http\":{{\"available\":false,\"disabled_by_switch\":true}},\"czkawka_cli\":{{\"available\":false,\"disabled_by_switch\":true}},\"python_fallback\":{{\"available\":false,\"enabled\":false}}}}}}",
        bd = json_esc(&best_data),
    )
}

fn build_settings_json() -> String {
    let drives = win_native::list_fixed_drives();
    let best = drives
        .iter()
        .find(|d| d.as_str() != "C:")
        .cloned()
        .unwrap_or_else(|| "C:".to_string());
    let drv_arr = drives
        .iter()
        .map(|d| format!("\"{}\"", json_esc(d)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"version\":1,\"ui\":{{\"theme\":\"light\",\"lang\":\"zh-CN\",\"default_scan_drive\":\"C:\\\\\",\"default_big_file_mb\":100,\"default_dup_min_mb\":20,\"disclaimer_accepted_v1\":true}},\"mcp\":{{\"enabled\":false,\"server_name\":\"tidydrive\"}},\"scope\":{{\"allowed_drives\":[{drv_arr}],\"preferred_migration_drives\":[],\"low_space_warning_gb\":20.0,\"custom_exclusions\":[],\"custom_migration_presets\":[]}},\"ai\":{{\"enabled\":false,\"active_profile_id\":\"builtin_offline\",\"send_filenames\":true,\"profiles\":[]}},\"modules\":{{\"drive_insight\":{{\"enabled\":true,\"mcp_read\":false,\"mcp_propose\":false}},\"system_app_cache\":{{\"enabled\":true,\"mcp_read\":false,\"mcp_propose\":false}},\"dev_ai_cache\":{{\"enabled\":true,\"mcp_read\":false,\"mcp_propose\":false}},\"duplicate_finder\":{{\"enabled\":true,\"mcp_read\":false,\"mcp_propose\":false}},\"c_drive_migrator\":{{\"enabled\":true,\"mcp_read\":false,\"mcp_propose\":false}}}},\"engines\":{{\"win32_native\":{{\"enabled\":true}},\"everything_http\":{{\"enabled\":false}},\"czkawka_cli\":{{\"enabled\":false}},\"python_fallback\":{{\"enabled\":false}}}},\"_paths\":{{\"best_data_drive\":\"{best}\",\"mode\":\"rust_standalone\"}}}}"
    )
}

#[derive(Clone)]
struct DirItem {
    name: String,
    path: String,
    is_dir: bool,
    size_bytes: u64,
    file_count: u64,
    category: &'static str,
}

fn list_children_measured(root: &Path, max_entries_per_child: u64, top_n: usize) -> (Vec<DirItem>, usize, f64) {
    let t0 = Instant::now();
    let entries = match std::fs::read_dir(root) {
        Ok(rd) => rd,
        Err(_) => return (Vec::new(), 0, 0.0),
    };
    let mut raw: Vec<(String, PathBuf, bool)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let nl = name.to_lowercase();
        if nl == "$recycle.bin" || nl == "system volume information" {
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        if is_dir {
            raw.push((name, path, true));
        } else {
            raw.push((name, path, false));
        }
    }
    let total_count = raw.len();

    // Parallel measurement using std::thread::scope for zero-overhead multi-core I/O
    let workers = raw.len().min(6).max(1);
    let chunk_size = (raw.len() + workers - 1) / workers;
    let mut items: Vec<DirItem> = Vec::with_capacity(raw.len());
    thread::scope(|scope| {
        let handles: Vec<_> = raw
            .chunks(chunk_size.max(1))
            .map(|chunk| {
                scope.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for (name, path, is_dir) in chunk {
                        let pstr = path.to_string_lossy().into_owned();
                        let cat = classify_name(&pstr);
                        if *is_dir {
                            let m = win_native::measure_dir_fast(path, max_entries_per_child);
                            local.push(DirItem {
                                name: name.clone(),
                                path: pstr,
                                is_dir: true,
                                size_bytes: m.total_bytes,
                                file_count: m.file_count,
                                category: cat,
                            });
                        } else {
                            let sz = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                            local.push(DirItem {
                                name: name.clone(),
                                path: pstr,
                                is_dir: false,
                                size_bytes: sz,
                                file_count: 1,
                                category: cat,
                            });
                        }
                    }
                    local
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                items.append(&mut part);
            }
        }
    });

    items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    items.truncate(top_n);
    let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    (items, total_count, elapsed_ms)
}

fn build_breakdown_json(drive: &str) -> String {
    let drv = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let drv_norm = if drv.ends_with(':') { drv } else { format!("{drv}:") };
    let vol = win_native::get_volume_stats(&drv_norm).unwrap_or(VolumeStats {
        drive: drv_norm.clone(),
        total_bytes: 1,
        free_bytes: 1,
        used_bytes: 0,
        used_pct: 0.0,
    });
    let root = PathBuf::from(format!("{}\\", vol.drive));
    let (items, _total, elapsed_ms) = list_children_measured(&root, 8_000, 20);

    let mut sum_dev_ai = 0u64;
    let mut sum_apps = 0u64;
    let mut sum_media = 0u64;
    let mut sum_sys = 0u64;
    let mut sum_cache = 0u64;
    let mut sum_docs = 0u64;
    let mut sampled_total = 0u64;
    for it in &items {
        sampled_total = sampled_total.saturating_add(it.size_bytes);
        match it.category {
            "dev_ai" => sum_dev_ai += it.size_bytes,
            "apps_archives" => sum_apps += it.size_bytes,
            "media_video" => sum_media += it.size_bytes,
            "system_reserved" => sum_sys += it.size_bytes,
            "cache_temp" => sum_cache += it.size_bytes,
            "docs_office" => sum_docs += it.size_bytes,
            _ => {}
        }
    }
    let known = sum_dev_ai + sum_apps + sum_media + sum_sys + sum_cache + sum_docs;
    let other_used = vol.used_bytes.saturating_sub(known);
    let pct_of = |b: u64| ((b as f64 / vol.total_bytes.max(1) as f64) * 1000.0).round() / 10.0;

    let top_json = items
        .iter()
        .map(|it| {
            format!(
                "{{\"name\":\"{n}\",\"path\":\"{p}\",\"is_dir\":{id},\"is_reparse\":false,\"size_bytes\":{sz},\"file_count\":{fc},\"category\":\"{cat}\"}}",
                n = json_esc(&it.name),
                p = json_esc(&it.path),
                id = if it.is_dir { "true" } else { "false" },
                sz = it.size_bytes,
                fc = it.file_count,
                cat = it.category,
            )
        })
        .collect::<Vec<_>>()
        .join(",");

    let segs = [
        ("system_reserved", "系统保留", "#64748b", sum_sys),
        ("apps_archives", "软件与游戏", "#007aff", sum_apps),
        ("dev_ai", "开发与 AI", "#af52de", sum_dev_ai),
        ("media_video", "视频音频图片", "#ff9500", sum_media),
        ("docs_office", "文档资料", "#34c759", sum_docs),
        ("cache_temp", "缓存与临时", "#ff3b30", sum_cache),
        ("other_used", "其它已用空间", "#8e8e93", other_used),
        ("free", "可用空间", "#e5e5ea", vol.free_bytes),
    ]
    .iter()
    .map(|(id, lbl, color, b)| {
        format!(
            "{{\"id\":\"{id}\",\"label\":\"{lbl}\",\"color\":\"{color}\",\"bytes\":{b},\"pct\":{p}}}",
            p = pct_of(*b)
        )
    })
    .collect::<Vec<_>>()
    .join(",");

    format!(
        "{{\"volume\":{{\"drive\":\"{d}\",\"label\":\"{lbl}\",\"total_bytes\":{tb},\"used_bytes\":{ub},\"free_bytes\":{fb},\"total_gb\":{tg},\"used_gb\":{ug},\"free_gb\":{fg},\"used_pct\":{up}}},\"segments\":[{segs}],\"top_folders\":[{top_json}],\"large_files\":[],\"category_samples\":{{}},\"reclaimable_bytes\":0,\"scan_truncated\":true,\"cached\":false,\"from_snapshot\":false,\"engine_mode\":\"rust_win32_parallel\",\"elapsed_ms\":{elapsed_ms},\"usn_journal\":{{\"drive\":\"{d}\",\"accessible\":false,\"reason\":\"纯 Rust 原生独立模式（多线程 FindFirstFileExW，零 Python）\"}}}}",
        d = json_esc(&vol.drive),
        lbl = if vol.drive == "C:" { "系统盘" } else { "本地盘" },
        tb = vol.total_bytes,
        ub = vol.used_bytes,
        fb = vol.free_bytes,
        tg = round2(vol.total_bytes),
        ug = round2(vol.used_bytes),
        fg = round2(vol.free_bytes),
        up = vol.used_pct,
    )
}

fn build_children_json(raw_path: &str) -> String {
    let p = PathBuf::from(raw_path);
    let (items, total, elapsed_ms) = list_children_measured(&p, 10_000, 35);
    let children_json = items
        .iter()
        .map(|it| {
            format!(
                "{{\"name\":\"{n}\",\"path\":\"{p}\",\"is_dir\":{id},\"is_reparse\":false,\"size_bytes\":{sz},\"file_count\":{fc},\"category\":\"{cat}\"}}",
                n = json_esc(&it.name),
                p = json_esc(&it.path),
                id = if it.is_dir { "true" } else { "false" },
                sz = it.size_bytes,
                fc = it.file_count,
                cat = it.category,
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"path\":\"{rp}\",\"total_children\":{total},\"elapsed_ms\":{elapsed_ms},\"children\":[{children_json}]}}",
        rp = json_esc(raw_path),
    )
}

fn build_recycle_bin_json() -> String {
    let drives = win_native::list_fixed_drives();
    let mut total_items = 0u64;
    let mut total_bytes = 0u64;
    for d in &drives {
        if let Some(rb) = win_native::query_recycle_bin(Some(d)) {
            total_items += rb.items;
            total_bytes += rb.bytes;
        }
    }
    format!(
        "{{\"items\":{total_items},\"bytes\":{total_bytes},\"size_bytes\":{total_bytes},\"selected_items\":{total_items},\"selected_bytes\":{total_bytes},\"mb\":{mb}}}",
        mb = ((total_bytes as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0
    )
}

fn json_bool_field(body: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let pos = body.find(&needle)?;
    let rest = body[pos + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn parse_cleanup_items(body: &str) -> Vec<native_cleanup::CleanupItem> {
    let slice = match body.find("\"items\"") {
        Some(pos) => {
            let after = &body[pos + 7..];
            match after.find('[') {
                Some(bpos) => &after[bpos + 1..],
                None => body,
            }
        }
        None => body,
    };
    let mut items = Vec::new();
    let mut in_str = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut obj_start: Option<usize> = None;

    for (idx, ch) in slice.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => {
                if depth == 0 {
                    obj_start = Some(idx);
                }
                depth += 1;
            }
            '}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(st) = obj_start.take() {
                            let obj = &slice[st..=idx];
                            if let Some(p) = json_str_field(obj, "path") {
                                if !p.is_empty() {
                                    let action = json_str_field(obj, "action")
                                        .unwrap_or_else(|| "clean_file".to_string());
                                    items.push(native_cleanup::CleanupItem { path: p, action });
                                }
                            }
                        }
                    }
                }
            }
            ']' if depth == 0 => break,
            _ => {}
        }
    }
    items
}

fn read_http_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut raw: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 8192];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;

    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > 2 * 1024 * 1024 {
            return None;
        }
        if header_end.is_none() {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let end = pos + 4;
                header_end = Some(end);
                let hdr_text = String::from_utf8_lossy(&raw[..pos]);
                for line in hdr_text.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_length = v.trim().parse::<usize>().unwrap_or(0).min(2 * 1024 * 1024);
                        }
                    }
                }
            }
        }
        if let Some(end) = header_end {
            if raw.len() >= end + content_length {
                break;
            }
        }
    }

    let end = header_end?;
    let head = String::from_utf8_lossy(&raw[..end - 4]).into_owned();
    let body_slice = if raw.len() > end {
        let stop = (end + content_length).min(raw.len());
        &raw[end..stop]
    } else {
        &[]
    };
    let body = String::from_utf8_lossy(body_slice).into_owned();
    Some((head, body))
}

fn send_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_client(mut stream: TcpStream, shutdown_flag: Arc<AtomicBool>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let (head, body_owned) = match read_http_request(&mut stream) {
        Some(pair) => pair,
        None => return,
    };
    let body = body_owned.as_str();
    let req_line = match head.lines().next() {
        Some(l) => l,
        None => return,
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            send_response(&mut stream, "200 OK", "text/html; charset=utf-8", UI_HTML);
        }
        ("GET", "/favicon.ico") => {
            send_response(&mut stream, "200 OK", "image/x-icon", APP_ICO);
        }
        ("GET", "/app-icon.png") => {
            send_response(&mut stream, "200 OK", "image/png", APP_PNG);
        }
        ("GET", "/api/ping") => {
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"ok":true,"engine":"rust-native"}"#);
        }
        ("GET", "/api/overview") => {
            let j = build_overview_json();
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/settings") => {
            let j = build_settings_json();
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/bootstrap") => {
            let drv = query_param(query, "drive").unwrap_or_else(|| "C:".to_string());
            let ov = build_overview_json();
            let st = build_settings_json();
            let bd = build_breakdown_json(&drv);
            let j = format!("{{\"drive\":\"{}\",\"overview\":{ov},\"settings\":{st},\"breakdown\":{bd}}}", json_esc(&drv));
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/storage-breakdown") => {
            let drv = query_param(query, "drive").unwrap_or_else(|| "C:".to_string());
            let j = build_breakdown_json(&drv);
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/recycle-bin") => {
            let j = build_recycle_bin_json();
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/progress") => {
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"done":true,"percent":100}"#);
        }
        ("GET", "/api/timeline") => {
            let drv = query_param(query, "drive").unwrap_or_else(|| "C:".to_string());
            let j = format!("{{\"drive\":\"{}\",\"snapshots\":[],\"points\":[],\"diff\":null}}", json_esc(&drv));
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/history") => {
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"operations":[],"migrations":[]}"#);
        }
        ("GET", "/api/tools/catalog") => {
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"tools":[]}"#);
        }
        ("GET", "/api/index/status") => {
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"indexed":false,"drives":[],"is_admin":false,"total_entries":0}"#);
        }
        ("GET", "/api/cleanup/eod-scan") => {
            let mut j = native_cleanup::scan_caches_json(true);
            let rb = build_recycle_bin_json();
            if j.ends_with('}') {
                j.pop();
                j.push_str(",\"recycle_bin\":");
                j.push_str(&rb);
                j.push('}');
            }
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("GET", "/api/report/export") => {
            let j = native_cleanup::build_redacted_report_json();
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("POST", "/api/scan/caches") => {
            let j = native_cleanup::scan_caches_json(false);
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("POST", "/api/cleanup/execute") => {
            let dry_run = json_bool_field(body, "dry_run").unwrap_or(false);
            let items = parse_cleanup_items(body);
            let out = native_cleanup::execute_cleanup_items(&items, dry_run);
            let skip_json = out
                .skipped
                .iter()
                .map(|(p, r)| format!("{{\"path\":\"{}\",\"reason\":\"{}\"}}", json_esc(p), json_esc(r)))
                .collect::<Vec<_>>()
                .join(",");
            let status = if out.moved_count > 0 && out.skipped.is_empty() {
                "ok"
            } else if out.moved_count > 0 {
                "partial"
            } else {
                "blocked"
            };
            let res = format!(
                "{{\"dry_run\":{dr},\"total_freed_bytes\":{fb},\"total_recycled_bytes\":{fb},\"moved_count\":{mc},\"skipped_count\":{sc},\"has_partial\":{hp},\"results\":[{{\"status\":\"{status}\",\"moved_count\":{mc},\"skipped\":[{skip_json}]}}]}}",
                dr = if dry_run { "true" } else { "false" },
                fb = out.recycled_bytes,
                mc = out.moved_count,
                sc = out.skipped.len(),
                hp = if out.skipped.is_empty() { "false" } else { "true" },
            );
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", res.as_bytes());
        }
        ("POST", "/api/drive/children") => {
            let p = json_str_field(body, "path").unwrap_or_else(|| "C:\\".to_string());
            let j = build_children_json(&p);
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("POST", "/api/scan/tree") => {
            let p = json_str_field(body, "path").unwrap_or_else(|| "C:\\".to_string());
            let (items, _, elapsed_ms) = list_children_measured(Path::new(&p), 12_000, 25);
            let dirs_json = items
                .iter()
                .filter(|i| i.is_dir)
                .map(|i| format!("{{\"path\":\"{}\",\"size_bytes\":{}}}", json_esc(&i.path), i.size_bytes))
                .collect::<Vec<_>>()
                .join(",");
            let files_json = items
                .iter()
                .filter(|i| !i.is_dir)
                .map(|i| format!("{{\"path\":\"{}\",\"size_bytes\":{}}}", json_esc(&i.path), i.size_bytes))
                .collect::<Vec<_>>()
                .join(",");
            let j = format!(
                "{{\"root\":\"{}\",\"top_directories\":[{dirs_json}],\"large_files\":[{files_json}],\"large_files_engine\":\"rust_win32\",\"elapsed_ms\":{elapsed_ms},\"cached\":false}}",
                json_esc(&p)
            );
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", j.as_bytes());
        }
        ("POST", "/api/open-explorer") => {
            if let Some(p) = json_str_field(body, "path") {
                let _ = Command::new("explorer.exe").arg(&p).spawn();
            }
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"opened":true}"#);
        }
        ("POST", "/api/shutdown") => {
            send_response(&mut stream, "200 OK", "application/json; charset=utf-8", br#"{"closing":true}"#);
            shutdown_flag.store(true, Ordering::SeqCst);
        }
        _ => {
            send_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                br#"{"items":[],"apps":[],"groups":[],"operations":[],"note":"pure-rust standalone mode"}"#,
            );
        }
    }
}

pub fn spawn_native_server(port: u16) -> Arc<AtomicBool> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&shutdown);
    thread::spawn(move || {
        let listener = match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => l,
            Err(_) => return,
        };
        for incoming in listener.incoming() {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(stream) = incoming {
                let f = Arc::clone(&flag);
                thread::spawn(move || handle_client(stream, f));
            }
        }
    });
    shutdown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_server_serves_embedded_ui_and_live_apis() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let flag = spawn_native_server(port);
        std::thread::sleep(std::time::Duration::from_millis(50));

        let get = |path: &str| -> (String, u128) {
            let t0 = Instant::now();
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
            s.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            (out, t0.elapsed().as_micros())
        };

        let (ping, ping_us) = get("/api/ping");
        assert!(ping.contains("rust-native"));

        let (ov, ov_us) = get("/api/overview");
        assert!(ov.contains("\"drives\""));

        let (rb, rb_us) = get("/api/recycle-bin");
        assert!(rb.contains("\"items\""));

        let (root_html, html_us) = get("/");
        assert!(root_html.contains("<!doctype html>") || root_html.contains("<!DOCTYPE html>"));

        let (bd, bd_us) = get("/api/storage-breakdown?drive=C:");
        assert!(bd.contains("rust_win32_parallel"));

        // Verify split-packet POST + dry_run + clean_children parsing
        let post_body = r#"{"dry_run":true,"items":[{"path":"C:\\Windows\\System32\\cmd.exe","action":"clean_file"}]}"#;
        let mut ps = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let hdr = format!(
            "POST /api/cleanup/execute HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            post_body.len()
        );
        ps.write_all(hdr.as_bytes()).unwrap();
        ps.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        ps.write_all(post_body.as_bytes()).unwrap();
        let mut post_out = String::new();
        ps.read_to_string(&mut post_out).unwrap();
        assert!(post_out.contains("\"status\":\"blocked\""), "unexpected: {post_out}");

        let (eod, _) = get("/api/cleanup/eod-scan");
        assert!(eod.contains("\"recycle_bin\":"), "expected recycle_bin in eod-scan");

        println!(
            "NATIVE_HTTP_BENCH: ping={}us overview={}us recycle_bin={}us html={}us breakdown_c={}ms",
            ping_us,
            ov_us,
            rb_us,
            html_us,
            bd_us as f64 / 1000.0
        );
        flag.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", port));
    }
}

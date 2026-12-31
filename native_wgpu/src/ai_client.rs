//! Pure-Rust DPAPI secret storage (`crypt32.dll`) + WinHTTP OpenAI-compatible AI client (`winhttp.dll`).
//!
//! Zero external crates: uses built-in Windows CryptProtectData/CryptUnprotectData for local encrypted
//! API key storage and WinHTTP for HTTPS `/chat/completions` calls (DeepSeek, Qwen, Kimi, GLM, Ollama, etc.).

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x01;
const ENTROPY: &[u8] = b"TidyDrive::AISecret::v1";

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        p_data_in: *const DataBlob,
        sz_data_descr: *const u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut core::ffi::c_void,
        p_prompt_struct: *mut core::ffi::c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
    fn CryptUnprotectData(
        p_data_in: *const DataBlob,
        ppsz_data_descr: *mut *mut u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut core::ffi::c_void,
        p_prompt_struct: *mut core::ffi::c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hmem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
}

struct LocalFreeGuard(*mut u8);
impl Drop for LocalFreeGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0 as *mut core::ffi::c_void) };
        }
    }
}

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        psz_agent_w: *const u16,
        dw_access_type: u32,
        psz_proxy_w: *const u16,
        psz_proxy_bypass_w: *const u16,
        dw_flags: u32,
    ) -> *mut core::ffi::c_void;
    fn WinHttpSetTimeouts(
        h_internet: *mut core::ffi::c_void,
        n_resolve_timeout: i32,
        n_connect_timeout: i32,
        n_send_timeout: i32,
        n_receive_timeout: i32,
    ) -> i32;
    fn WinHttpConnect(
        h_session: *mut core::ffi::c_void,
        pswz_server_name: *const u16,
        n_server_port: u16,
        dw_reserved: u32,
    ) -> *mut core::ffi::c_void;
    fn WinHttpOpenRequest(
        h_connect: *mut core::ffi::c_void,
        pwsz_verb: *const u16,
        pwsz_object_name: *const u16,
        pwsz_version: *const u16,
        pwsz_referrer: *const u16,
        ppwsz_accept_types: *const *const u16,
        dw_flags: u32,
    ) -> *mut core::ffi::c_void;
    fn WinHttpSendRequest(
        h_request: *mut core::ffi::c_void,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        lp_optional: *const core::ffi::c_void,
        dw_optional_length: u32,
        dw_total_length: u32,
        dw_context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(
        h_request: *mut core::ffi::c_void,
        lp_reserved: *mut core::ffi::c_void,
    ) -> i32;
    fn WinHttpQueryHeaders(
        h_request: *mut core::ffi::c_void,
        dw_info_level: u32,
        pwsz_name: *const u16,
        lp_buffer: *mut core::ffi::c_void,
        lpdw_buffer_length: *mut u32,
        lpdw_index: *mut u32,
    ) -> i32;
    fn WinHttpQueryDataAvailable(
        h_request: *mut core::ffi::c_void,
        lpdw_number_of_bytes_available: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        h_request: *mut core::ffi::c_void,
        lp_buffer: *mut core::ffi::c_void,
        dw_number_of_bytes_to_read: u32,
        lpdw_number_of_bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(h_internet: *mut core::ffi::c_void) -> i32;
    fn WinHttpSetOption(
        h_internet: *mut core::ffi::c_void,
        dw_option: u32,
        lp_buffer: *const core::ffi::c_void,
        dw_buffer_length: u32,
    ) -> i32;
}

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
const WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP: u32 = 1;

struct WinHttpHandle(*mut core::ffi::c_void);
impl WinHttpHandle {
    fn new(ptr: *mut core::ffi::c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
    fn as_ptr(&self) -> *mut core::ffi::c_void { self.0 }
}
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn endpoint_fingerprint(provider: &str, base_url: &str) -> String {
    let raw = format!(
        "{}|{}",
        provider.trim().to_lowercase(),
        base_url.trim().trim_end_matches('/').to_lowercase()
    );
    crate::sha256::sha256_hex(raw.as_bytes())[..24].to_string()
}

fn build_scoped_entropy(profile_id: &str, provider: &str, base_url: &str) -> Vec<u8> {
    let fp = endpoint_fingerprint(provider, base_url);
    format!("TidyDrive::AISecret::v1|{}|{fp}", profile_id.trim()).into_bytes()
}

pub fn dpapi_protect_scoped(plain: &[u8], profile_id: &str, provider: &str, base_url: &str) -> Result<Vec<u8>, String> {
    if plain.is_empty() {
        return Ok(Vec::new());
    }
    let ent = build_scoped_entropy(profile_id, provider, base_url);
    let descr = to_wide("TidyDrive AI Secret");
    let in_blob = DataBlob { cb_data: plain.len() as u32, pb_data: plain.as_ptr() as *mut u8 };
    let ent_blob = DataBlob { cb_data: ent.len() as u32, pb_data: ent.as_ptr() as *mut u8 };
    let mut out_blob = DataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            descr.as_ptr(),
            &ent_blob,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("DPAPI CryptProtectData failed".into());
    }
    let _g = LocalFreeGuard(out_blob.pb_data);
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) }.to_vec();
    Ok(bytes)
}

pub fn dpapi_unprotect_scoped(cipher: &[u8], profile_id: &str, provider: &str, base_url: &str) -> Result<Vec<u8>, String> {
    if cipher.is_empty() {
        return Ok(Vec::new());
    }
    let ent = build_scoped_entropy(profile_id, provider, base_url);
    let in_blob = DataBlob { cb_data: cipher.len() as u32, pb_data: cipher.as_ptr() as *mut u8 };
    let ent_blob = DataBlob { cb_data: ent.len() as u32, pb_data: ent.as_ptr() as *mut u8 };
    let mut out_blob = DataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            &ent_blob,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("DPAPI 解密失败（可能更换了端点 URL 或账号，已拒用旧密钥）".into());
    }
    let _g = LocalFreeGuard(out_blob.pb_data);
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) }.to_vec();
    Ok(bytes)
}

pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    if plain.is_empty() {
        return Ok(Vec::new());
    }
    let descr = to_wide("TidyDrive AI Secret");
    let in_blob = DataBlob { cb_data: plain.len() as u32, pb_data: plain.as_ptr() as *mut u8 };
    let ent_blob = DataBlob { cb_data: ENTROPY.len() as u32, pb_data: ENTROPY.as_ptr() as *mut u8 };
    let mut out_blob = DataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            descr.as_ptr(),
            &ent_blob,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("DPAPI CryptProtectData failed".into());
    }
    let _g = LocalFreeGuard(out_blob.pb_data);
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) }.to_vec();
    Ok(bytes)
}

pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    if cipher.is_empty() {
        return Ok(Vec::new());
    }
    let in_blob = DataBlob { cb_data: cipher.len() as u32, pb_data: cipher.as_ptr() as *mut u8 };
    let ent_blob = DataBlob { cb_data: ENTROPY.len() as u32, pb_data: ENTROPY.as_ptr() as *mut u8 };
    let mut out_blob = DataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            &ent_blob,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("DPAPI CryptUnprotectData failed".into());
    }
    let _g = LocalFreeGuard(out_blob.pb_data);
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) }.to_vec();
    Ok(bytes)
}

pub fn b64_encode(input: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for ch in input.chunks(3) {
        let b0 = ch[0] as u32;
        let b1 = if ch.len() > 1 { ch[1] as u32 } else { 0 };
        let b2 = if ch.len() > 2 { ch[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((n >> 18) & 63) as usize] as char);
        out.push(TBL[((n >> 12) & 63) as usize] as char);
        out.push(if ch.len() > 1 { TBL[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if ch.len() > 2 { TBL[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let raw: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if raw.len() % 4 != 0 {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity((raw.len() / 4) * 3);
    for ch in raw.chunks_exact(4) {
        let a = val(ch[0]).ok_or("invalid b64 char")?;
        let b = val(ch[1]).ok_or("invalid b64 char")?;
        let c = if ch[2] == b'=' { 0 } else { val(ch[2]).ok_or("invalid b64 char")? };
        let d = if ch[3] == b'=' { 0 } else { val(ch[3]).ok_or("invalid b64 char")? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        if ch[2] != b'=' { out.push(((n >> 8) & 0xff) as u8); }
        if ch[3] != b'=' { out.push((n & 0xff) as u8); }
    }
    Ok(out)
}

pub fn mask_secret(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { return String::new(); }
    if t.chars().count() <= 8 {
        return "*".repeat(t.chars().count());
    }
    let head: String = t.chars().take(4).collect();
    let tail: String = t.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head}••••••{tail}")
}

#[derive(Debug, Clone)]
pub struct AiConfig {
    pub enabled: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub send_filenames: bool,
    pub timeout_sec: u32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "deepseek".into(),
            base_url: "https://api.deepseek.com/v1".into(),
            model: "deepseek-chat".into(),
            api_key: String::new(),
            send_filenames: false,
            timeout_sec: 25,
        }
    }
}

pub const AI_PRESETS: &[(&str, &str, &str, &str)] = &[
    ("offline", "离线引擎", "", "builtin-rules"),
    ("deepseek", "DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat"),
    ("qwen", "通义千问", "https://dashscope.aliyuncs.com/compatible-mode/v1", "qwen-plus"),
    ("moonshot", "Kimi", "https://api.moonshot.cn/v1", "moonshot-v1-8k"),
    ("zhipu", "智谱 GLM", "https://open.bigmodel.cn/api/paas/v4", "glm-4-flash"),
    ("gemini", "Gemini", "https://generativelanguage.googleapis.com/v1beta", "gemini-2.5-flash"),
    ("anthropic", "Claude", "https://api.anthropic.com/v1", "claude-3-5-haiku-latest"),
    ("openai_compat", "自定义兼容", "https://api.openai.com/v1", "gpt-4o-mini"),
    ("ollama", "本地 Ollama", "http://127.0.0.1:11434/v1", "qwen2.5:7b"),
];

pub fn ai_provider_note(pid: &str) -> &'static str {
    match pid {
        "offline" => "零联网、零密钥：纯本地启发式与护栏规则即时解析路径。",
        "deepseek" => "支持 OpenAI 兼容协议，国内直连稳定，推荐 deepseek-chat。",
        "qwen" => "阿里云百炼 DashScope OpenAI 兼容接口。",
        "moonshot" => "Moonshot Kimi 开放平台接口，长文本表现佳。",
        "zhipu" => "智谱清言 GLM 接口，glm-4-flash 响应快成本低。",
        "gemini" => "Google Gemini 原生协议（x-goog-api-key 请求头传输密钥）。",
        "anthropic" => "Anthropic Claude 原生协议（x-api-key + anthropic-version）。",
        "openai_compat" => "任意兼容 /chat/completions 的中转站、OpenRouter、SiliconFlow 或私有服务。",
        "ollama" => "本机局域网免密钥运行，隐私零出机（推荐 qwen2.5:7b）。",
        _ => "更换服务商或 Base URL 后会自动清空旧密钥，防止密钥误发。",
    }
}

pub fn redact_secret_echo(msg: &str, api_key: &str) -> String {
    let k = api_key.trim();
    if k.len() < 6 || !msg.contains(k) {
        return msg.to_string();
    }
    msg.replace(k, "<REDACTED_KEY>")
}

/// Redacts ALL occurrences of `X:\Users\<name>`, `c$\Users\<name>`, `\Users\<name>` (including multi-word names)
/// and UNC `\\host\share\` roots. When `send_filenames` is false, masks path/filename spans too.
pub fn redact_prompt_for_ai(raw: &str, send_filenames: bool) -> String {
    let bytes = raw.as_bytes();
    let mut user_redacted = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let drive_users = raw.is_char_boundary(i)
            && i + 9 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && (bytes[i + 1..i + 9].eq_ignore_ascii_case(b":\\users\\")
                || bytes[i + 1..i + 9].eq_ignore_ascii_case(b":/users/"));
        let cdollar_users = raw.is_char_boundary(i)
            && i + 10 < bytes.len()
            && (bytes[i..i + 10].eq_ignore_ascii_case(b"c$\\users\\")
                || bytes[i..i + 10].eq_ignore_ascii_case(b"c$/users/"));
        let bare_users = raw.is_char_boundary(i)
            && i + 7 < bytes.len()
            && (bytes[i..i + 7].eq_ignore_ascii_case(b"\\users\\")
                || bytes[i..i + 7].eq_ignore_ascii_case(b"/users/"));
        let matched_len = if drive_users {
            9usize
        } else if cdollar_users {
            10usize
        } else if bare_users {
            7usize
        } else {
            0usize
        };
        if matched_len > 0 {
            user_redacted.push_str(&raw[i..i + matched_len]);
            user_redacted.push_str("<USER>");
            i += matched_len;
            // Look ahead for a path separator to safely capture multi-word usernames (e.g. `John Doe\Desktop`).
            let mut sep_pos = None;
            let mut k = i;
            while k < bytes.len() && k - i <= 64 {
                let b = bytes[k];
                if b == b'\\' || b == b'/' {
                    sep_pos = Some(k);
                    break;
                }
                if matches!(b, b'\r' | b'\n' | b'\t' | b',' | b';' | b'"' | b'\'' | b'|' | b')' | b']' | b':') {
                    break;
                }
                k += 1;
            }
            if let Some(sp) = sep_pos {
                i = sp;
            } else {
                while i < bytes.len()
                    && !matches!(bytes[i], b'\\' | b'/' | b'\r' | b'\n' | b' ' | b'\t' | b',' | b';' | b'"' | b'\'' | b'|' | b')' | b']')
                {
                    i += 1;
                }
            }
        } else if raw.is_char_boundary(i)
            && i + 3 < bytes.len()
            && ((bytes[i] == b'\\' && bytes[i + 1] == b'\\') || (bytes[i] == b'/' && bytes[i + 1] == b'/'))
            && bytes[i + 2].is_ascii_alphanumeric()
            && !(i >= 5 && bytes[i - 1] == b':')
        {
            let sep = if bytes[i] == b'\\' { '\\' } else { '/' };
            user_redacted.push(sep);
            user_redacted.push(sep);
            user_redacted.push_str("<HOST>");
            let mut k = i + 2;
            while k < bytes.len()
                && !matches!(bytes[k], b'\\' | b'/' | b'\r' | b'\n' | b' ' | b'\t' | b',' | b';' | b'"' | b'\'' | b'|' | b')' | b']')
            {
                k += 1;
            }
            if k < bytes.len() && (bytes[k] == b'\\' || bytes[k] == b'/') {
                user_redacted.push(bytes[k] as char);
                user_redacted.push_str("<SHARE>");
                k += 1;
                while k < bytes.len()
                    && !matches!(bytes[k], b'\\' | b'/' | b'\r' | b'\n' | b' ' | b'\t' | b',' | b';' | b'"' | b'\'' | b'|' | b')' | b']')
                {
                    k += 1;
                }
            }
            i = k;
        } else {
            let Some(ch) = raw[i..].chars().next() else { break; };
            user_redacted.push(ch);
            i += ch.len_utf8();
        }
    }
    if send_filenames {
        return user_redacted;
    }

    // Strict mode: mask each Windows drive or UNC path token while preserving stats/labels/extension info.
    let ubytes = user_redacted.as_bytes();
    let mut out = String::with_capacity(user_redacted.len());
    let mut j = 0usize;
    while j < ubytes.len() {
        let is_drv = user_redacted.is_char_boundary(j)
            && j + 2 < ubytes.len()
            && ubytes[j].is_ascii_alphabetic()
            && ubytes[j + 1] == b':'
            && (ubytes[j + 2] == b'\\' || ubytes[j + 2] == b'/');
        let is_unc = user_redacted.is_char_boundary(j)
            && (user_redacted[j..].starts_with(r"\\<HOST>")
                || user_redacted[j..].starts_with("//<HOST>"));
        if is_drv || is_unc {
            let prefix = if is_drv { format!("{}:\\", ubytes[j] as char) } else { r"\\<HOST>\".into() };
            let start = j;
            j += if is_drv { 3 } else { 8 };
            while j < ubytes.len()
                && !matches!(ubytes[j], b'\r' | b'\n' | b'\t' | b',' | b';' | b'"' | b'\'' | b'|' | b')' | b']')
            {
                j += 1;
            }
            let span = &user_redacted[start..j];
            let ext_hint = Path::new(span.trim_end())
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| e.len() <= 10 && e.chars().all(|c| c.is_ascii_alphanumeric()))
                .map(|e| format!(" (.{e})"))
                .unwrap_or_default();
            out.push_str(&format!("{prefix}<已隐私脱敏路径与文件名>{ext_hint}"));
        } else {
            let Some(ch) = user_redacted[j..].chars().next() else { break; };
            out.push(ch);
            j += ch.len_utf8();
        }
    }
    out
}

fn ai_config_path() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_ai_config.tsv"))
}

pub fn load_ai_config() -> AiConfig {
    let mut cfg = AiConfig::default();
    if cfg!(test) {
        return cfg;
    }
    let Some(fp) = ai_config_path() else { return cfg; };
    let Ok(txt) = fs::read_to_string(fp) else { return cfg; };
    let mut key_b64 = String::new();
    let mut saved_fp = String::new();
    for line in txt.lines() {
        let Some((k, v)) = line.split_once('\t') else { continue; };
        match k {
            "enabled" => cfg.enabled = v == "1",
            "provider" => cfg.provider = v.to_string(),
            "base_url" => cfg.base_url = v.to_string(),
            "model" => cfg.model = v.to_string(),
            "send_filenames" => cfg.send_filenames = v != "0",
            "timeout_sec" => cfg.timeout_sec = v.parse().unwrap_or(25).clamp(5, 120),
            "endpoint_fp" => saved_fp = v.to_string(),
            "key_dpapi" if !v.is_empty() => key_b64 = v.to_string(),
            _ => {}
        }
    }
    if !key_b64.is_empty() {
        if let Ok(raw) = b64_decode(&key_b64) {
            let cur_fp = endpoint_fingerprint(&cfg.provider, &cfg.base_url);
            // Try endpoint-scoped DPAPI first; legacy unscoped fallback only if no endpoint_fp was saved yet
            let dec = dpapi_unprotect_scoped(&raw, "active", &cfg.provider, &cfg.base_url).or_else(|_| {
                if saved_fp.is_empty() || saved_fp == cur_fp {
                    dpapi_unprotect(&raw)
                } else {
                    Err("endpoint mismatch".into())
                }
            });
            if let Ok(plain) = dec {
                if let Ok(s) = String::from_utf8(plain) {
                    cfg.api_key = s;
                }
            }
        }
    }
    cfg
}

pub fn save_ai_config(cfg: &AiConfig) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let fp = ai_config_path().ok_or("未找到 LOCALAPPDATA")?;
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    let ep_fp = endpoint_fingerprint(&cfg.provider, &cfg.base_url);
    let key_b64 = if cfg.api_key.trim().is_empty() {
        String::new()
    } else {
        b64_encode(&dpapi_protect_scoped(cfg.api_key.trim().as_bytes(), "active", &cfg.provider, &cfg.base_url)?)
    };
    let content = format!(
        "enabled\t{}\nprovider\t{}\nbase_url\t{}\nmodel\t{}\nsend_filenames\t{}\ntimeout_sec\t{}\nendpoint_fp\t{}\nkey_dpapi\t{}\n",
        if cfg.enabled { "1" } else { "0" },
        clean(&cfg.provider),
        clean(&cfg.base_url),
        clean(&cfg.model),
        if cfg.send_filenames { "1" } else { "0" },
        cfg.timeout_sec.clamp(5, 120),
        ep_fp,
        key_b64
    );
    crate::atomic_io::with_file_lock(&fp, 4000, || crate::atomic_io::write_text_atomic(&fp, &content))?
}

#[derive(Debug, Clone)]
pub struct AiProfileEntry {
    pub id: String,
    pub label: String,
    pub config: AiConfig,
}

fn ai_profiles_path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("tidydrive_ai_profiles_test.tsv"));
    }
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_ai_profiles.tsv"))
}

pub fn load_ai_profiles() -> Vec<AiProfileEntry> {
    let Some(fp) = ai_profiles_path() else { return Vec::new(); };
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    let mut out = Vec::new();
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 6 {
            let pid = p[0];
            let provider = p[2];
            let base_url = p[3];
            let key = if p[5].is_empty() {
                String::new()
            } else {
                b64_decode(p[5])
                    .and_then(|raw| {
                        dpapi_unprotect_scoped(&raw, pid, provider, base_url)
                            .or_else(|_| {
                                if p.len() < 9 { dpapi_unprotect(&raw) } else { Err("endpoint mismatch".into()) }
                            })
                    })
                    .ok()
                    .and_then(|plain| String::from_utf8(plain).ok())
                    .unwrap_or_default()
            };
            let send_filenames = p.get(6).map(|v| *v != "0").unwrap_or(true);
            let timeout_sec = p.get(7).and_then(|v| v.parse().ok()).unwrap_or(25).clamp(5, 120);
            out.push(AiProfileEntry {
                id: pid.into(),
                label: p[1].into(),
                config: AiConfig {
                    enabled: true,
                    provider: provider.into(),
                    base_url: base_url.into(),
                    model: p[4].into(),
                    api_key: key,
                    send_filenames,
                    timeout_sec,
                },
            });
        }
    }
    out
}

pub fn save_ai_profiles(list: &[AiProfileEntry]) -> Result<(), String> {
    let fp = ai_profiles_path().ok_or("未找到 LOCALAPPDATA")?;
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    let mut out = String::new();
    for e in list {
        let ep_fp = endpoint_fingerprint(&e.config.provider, &e.config.base_url);
        let kb = if e.config.api_key.trim().is_empty() {
            String::new()
        } else {
            b64_encode(&dpapi_protect_scoped(
                e.config.api_key.trim().as_bytes(),
                &e.id,
                &e.config.provider,
                &e.config.base_url,
            )?)
        };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            clean(&e.id),
            clean(&e.label),
            clean(&e.config.provider),
            clean(&e.config.base_url),
            clean(&e.config.model),
            kb,
            if e.config.send_filenames { "1" } else { "0" },
            e.config.timeout_sec.clamp(5, 120),
            ep_fp
        ));
    }
    crate::atomic_io::with_file_lock(&fp, 4000, || crate::atomic_io::write_text_atomic(&fp, &out))?
}

pub fn clear_all_ai_secrets() -> Result<(), String> {
    if let Some(fp) = ai_profiles_path() {
        let _ = fs::remove_file(fp);
    }
    let mut blank = AiConfig::default();
    save_ai_config(&blank)
        .map(|_| { blank.api_key.clear(); })
}

pub fn clear_ai_config_file(cfg: &mut AiConfig) -> Result<(), String> {
    *cfg = AiConfig::default();
    save_ai_config(cfg)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiProtocol {
    OpenAiCompat,
    Gemini,
    Anthropic,
}

pub fn detect_protocol(cfg: &AiConfig) -> ApiProtocol {
    let p = cfg.provider.to_lowercase();
    let u = cfg.base_url.to_lowercase();
    if p == "gemini" || u.contains("generativelanguage.googleapis.com") {
        ApiProtocol::Gemini
    } else if p == "anthropic" || u.contains("api.anthropic.com") {
        ApiProtocol::Anthropic
    } else {
        ApiProtocol::OpenAiCompat
    }
}

pub fn parse_url_parts_for(raw: &str, proto: ApiProtocol, model: &str) -> Result<(bool, String, u16, String), String> {
    let t = raw.trim().trim_end_matches('/');
    let (is_https, rest) = if let Some(r) = t.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = t.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("API URL 必须以 http:// 或 https:// 开头".into());
    };
    let (before_q, query) = match rest.split_once('?') {
        Some((b, q)) => (b, format!("?{q}")),
        None => (rest, String::new()),
    };
    let (host_port, base_path) = match before_q.split_once('/') {
        Some((hp, p)) => (hp, format!("/{}", p.trim_end_matches('/'))),
        None => (before_q, String::new()),
    };
    if host_port.is_empty() {
        return Err("缺少主机名".into());
    }
    let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let (ipv6, tail) = after_open.split_once(']').ok_or("IPv6 地址缺少 ']'")?;
        if ipv6.is_empty() { return Err("IPv6 主机名为空".into()); }
        let p_num = if tail.is_empty() {
            if is_https { 443 } else { 80 }
        } else if let Some(ps) = tail.strip_prefix(':') {
            ps.parse::<u16>().map_err(|_| "端口号无效".to_string())?
        } else {
            return Err("IPv6 端口格式无效".into());
        };
        (ipv6.to_string(), p_num)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        let port_num = p.parse::<u16>().map_err(|_| "端口号无效".to_string())?;
        (h.to_string(), port_num)
    } else {
        (host_port.to_string(), if is_https { 443 } else { 80 })
    };
    let path_core = match proto {
        ApiProtocol::Gemini => {
            if base_path.contains(":generateContent") {
                base_path
            } else {
                format!("{base_path}/models/{}:generateContent", model.trim())
            }
        }
        ApiProtocol::Anthropic => {
            if base_path.ends_with("/messages") { base_path } else { format!("{base_path}/messages") }
        }
        ApiProtocol::OpenAiCompat => {
            if base_path.ends_with("/chat/completions") { base_path } else { format!("{base_path}/chat/completions") }
        }
    };
    Ok((is_https, host, port, format!("{path_core}{query}")))
}

#[allow(dead_code)]
pub fn parse_url_parts(raw: &str) -> Result<(bool, String, u16, String), String> {
    parse_url_parts_for(raw, ApiProtocol::OpenAiCompat, "")
}

fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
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

pub fn build_messages_payload_for(
    proto: ApiProtocol,
    model: &str,
    system_prompt: &str,
    messages: &[(&str, &str)],
    stream: bool,
) -> String {
    match proto {
        ApiProtocol::Gemini => {
            let contents: Vec<String> = messages
                .iter()
                .map(|(role, txt)| {
                    let gr = if *role == "assistant" { "model" } else { "user" };
                    format!("{{\"role\":\"{gr}\",\"parts\":[{{\"text\":\"{}\"}}]}} ", json_esc(txt))
                })
                .collect();
            let ml = model.to_ascii_lowercase();
            let think = if ml.contains("2.5") && ml.contains("flash") {
                ",\"thinkingConfig\":{\"thinkingBudget\":0}"
            } else {
                ""
            };
            format!(
                "{{\"systemInstruction\":{{\"parts\":[{{\"text\":\"{}\"}}]}},\"contents\":[{}],\"generationConfig\":{{\"temperature\":0.2,\"maxOutputTokens\":1200{think}}}}}",
                json_esc(system_prompt),
                contents.join(","),
            )
        }
        ApiProtocol::Anthropic => {
            let msgs: Vec<String> = messages
                .iter()
                .map(|(role, txt)| {
                    let ar = if *role == "assistant" { "assistant" } else { "user" };
                    format!("{{\"role\":\"{ar}\",\"content\":\"{}\"}}", json_esc(txt))
                })
                .collect();
            format!(
                "{{\"model\":\"{}\",\"max_tokens\":1024,\"system\":\"{}\",\"messages\":[{}]}}",
                json_esc(model),
                json_esc(system_prompt),
                msgs.join(","),
            )
        }
        ApiProtocol::OpenAiCompat => {
            let mut msgs = Vec::with_capacity(messages.len() + 1);
            msgs.push(format!("{{\"role\":\"system\",\"content\":\"{}\"}}", json_esc(system_prompt)));
            for (role, txt) in messages {
                let or = if *role == "assistant" { "assistant" } else { "user" };
                msgs.push(format!("{{\"role\":\"{or}\",\"content\":\"{}\"}}", json_esc(txt)));
            }
            let stream_kv = if stream { ",\"stream\":true" } else { "" };
            format!(
                "{{\"model\":\"{}\",\"messages\":[{}],\"temperature\":0.2,\"max_tokens\":1024{stream_kv}}}",
                json_esc(model),
                msgs.join(","),
            )
        }
    }
}

pub fn build_payload_for(proto: ApiProtocol, model: &str, system_prompt: &str, user_prompt: &str) -> String {
    build_messages_payload_for(proto, model, system_prompt, &[("user", user_prompt)], false)
}

#[allow(dead_code)]
pub fn build_chat_payload(model: &str, system_prompt: &str, user_prompt: &str) -> String {
    build_payload_for(ApiProtocol::OpenAiCompat, model, system_prompt, user_prompt)
}

#[allow(dead_code)]
fn read_json_string_at(bytes: &[u8], start_quote_idx: usize) -> Option<String> {
    let mut i = start_quote_idx + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Some(out);
        }
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' if i + 4 < bytes.len() => {
                    if let Ok(hex_s) = std::str::from_utf8(&bytes[i + 1..i + 5]) {
                        if let Ok(code) = u16::from_str_radix(hex_s, 16) {
                            if (0xD800..=0xDBFF).contains(&code)
                                && i + 10 < bytes.len()
                                && &bytes[i + 5..i + 7] == b"\\u"
                            {
                                if let Ok(low_s) = std::str::from_utf8(&bytes[i + 7..i + 11]) {
                                    if let Ok(low) = u16::from_str_radix(low_s, 16) {
                                        if (0xDC00..=0xDFFF).contains(&low) {
                                            let cp = 0x10000
                                                + (((code - 0xD800) as u32) << 10)
                                                + ((low - 0xDC00) as u32);
                                            if let Some(ch) = char::from_u32(cp) {
                                                out.push(ch);
                                            }
                                            i += 10;
                                            i += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            if let Some(ch) = char::from_u32(code as u32) {
                                out.push(ch);
                            }
                            i += 4;
                        }
                    }
                }
                other => out.push(other as char),
            }
            i += 1;
        } else {
            let s = std::str::from_utf8(&bytes[i..]).ok()?;
            let ch = s.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

/// Extracts OpenAI `"choices[0].message.content"`, Ollama native `/api/chat` `"message.content"`,
/// Gemini `"candidates[0].content.parts[0].text"`, Anthropic `"content[0].text"`, or `"error.message"` safely.
/// Avoids greedy recursive `"content"` searches and detects reasoning-token exhaustion cleanly.
pub fn extract_chat_content(json: &str) -> Result<String, String> {
    if let Ok(root) = crate::json_min::parse_json(json) {
        let pick = root
            .get("choices")
            .and_then(|v| v.as_arr())
            .and_then(|a| a.first())
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|s| s.as_str())
            .or_else(|| {
                root.get("candidates")
                    .and_then(|v| v.as_arr())
                    .and_then(|a| a.first())
                    .and_then(|c| c.get("content"))
                    .and_then(|ct| ct.get("parts"))
                    .and_then(|p| p.as_arr())
                    .and_then(|a| a.iter().find_map(|pt| pt.get("text").and_then(|s| s.as_str()).filter(|t| !t.trim().is_empty())))
            })
            .or_else(|| {
                root.get("content")
                    .and_then(|v| v.as_arr())
                    .and_then(|a| a.iter().find_map(|c| c.get("text").and_then(|s| s.as_str()).filter(|t| !t.trim().is_empty())))
            })
            .or_else(|| root.get("message").and_then(|m| m.get("content")).and_then(|s| s.as_str()))
            .or_else(|| root.get("response").and_then(|s| s.as_str()));
        if let Some(s) = pick.map(str::trim).filter(|t| !t.is_empty()) {
            return Ok(s.to_string());
        }
        if let Some(err) = root.get("error").and_then(|e| e.get("message").and_then(|s| s.as_str()).or_else(|| e.as_str())) {
            return Err(format!("接口返回错误: {err}"));
        }
        if let Some(msg) = root.get("message").and_then(|s| s.as_str()) {
            return Err(format!("接口返回错误: {msg}"));
        }
        let finish_openai = root.get("choices").and_then(|v| v.as_arr()).and_then(|a| a.first()).and_then(|c| c.get("finish_reason")).and_then(|s| s.as_str());
        let finish_gem = root.get("candidates").and_then(|v| v.as_arr()).and_then(|a| a.first()).and_then(|c| c.get("finishReason")).and_then(|s| s.as_str());
        let has_reasoning = root.get("choices").and_then(|v| v.as_arr()).and_then(|a| a.first()).and_then(|c| c.get("message")).and_then(|m| m.get("reasoning_content")).and_then(|s| s.as_str()).is_some_and(|s| !s.trim().is_empty());
        if has_reasoning || matches!(finish_openai, Some("length")) || matches!(finish_gem, Some("MAX_TOKENS")) {
            return Err("模型输出为空（可能思考/推理 token 耗尽了输出上限），请换用非推理模型或重试".into());
        }
        return Err("模型返回内容为空，请重试或检查模型名称".into());
    }
    Err(format!("未能解析模型响应：{}", &json.chars().take(160).collect::<String>()))
}

/// Parses one OpenAI SSE `data:` JSON line and returns any streamed delta content chunk.
pub fn parse_sse_delta_line(line: &str) -> Option<String> {
    let payload = line.trim().strip_prefix("data:")?.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    let root = crate::json_min::parse_json(payload).ok()?;
    root.get("choices")
        .and_then(|v| v.as_arr())
        .and_then(|a| a.first())
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get("content"))
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct AiStructuredVerdict {
    pub risk: String,
    pub summary: String,
    pub advice: String,
    pub guardrail_overridden: bool,
}

fn extract_balanced_json_objects(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let start = i;
            let mut depth = 0i32;
            let mut in_str = false;
            let mut esc = false;
            let mut j = i;
            while j < bytes.len() {
                let b = bytes[j];
                if in_str {
                    if esc { esc = false; }
                    else if b == b'\\' { esc = true; }
                    else if b == b'"' { in_str = false; }
                } else if b == b'"' {
                    in_str = true;
                } else if b == b'{' {
                    depth += 1;
                } else if b == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        out.push(&raw[start..=j]);
                        i = j;
                        break;
                    }
                }
                j += 1;
            }
        }
        i += 1;
    }
    out
}

/// Parses a structured JSON verdict from an AI response using balanced-brace extraction and
/// top-level `"risk"` lookup only, enforcing full local guardrails (OS core, whitelist, installed
/// apps, code repos).
pub fn parse_structured_ai_verdict_guarded(
    raw: &str,
    target_path: &Path,
    exclusions: &[String],
    installed_app_roots: &[String],
) -> Option<AiStructuredVerdict> {
    let mut parsed_obj = None;
    for cand in extract_balanced_json_objects(raw) {
        if let Ok(v) = crate::json_min::parse_json(cand) {
            if v.get("risk").and_then(|r| r.as_str()).is_some() {
                parsed_obj = Some(v);
                break;
            }
        }
    }
    let root = parsed_obj?;
    let mut risk = root.get("risk")?.as_str()?.trim().to_uppercase();
    if !matches!(risk.as_str(), "L1" | "L2" | "L3") {
        risk = "L2".into();
    }
    let summary = root
        .get("summary")
        .and_then(|v| v.as_str())
        .or_else(|| root.get("what_is_it").and_then(|v| v.as_str()))
        .unwrap_or_default()
        .to_string();
    let advice = root
        .get("advice")
        .and_then(|v| v.as_str())
        .or_else(|| root.get("can_delete").and_then(|v| v.as_str()))
        .unwrap_or_default()
        .to_string();
    let mut overridden = false;
    if !target_path.as_os_str().is_empty() {
        let p_str = target_path.to_string_lossy();
        let blocked_os = crate::native_cleanup::is_l3_protected_path(target_path)
            || !crate::native_cleanup::is_safe_to_recycle(target_path);
        let blocked_excl = !exclusions.is_empty()
            && crate::native_cleanup::hits_user_exclusions(target_path, exclusions);
        let blocked_app = !installed_app_roots.is_empty()
            && !crate::engine::classify_file_safety(&p_str, installed_app_roots).allow_recycle;
        let blocked_repo = target_path.is_dir() && crate::engine::dir_has_protected_docs_or_repo(target_path).0;
        if (blocked_os || blocked_excl || blocked_app || blocked_repo) && risk != "L3" {
            risk = "L3".into();
            overridden = true;
        }
    }
    Some(AiStructuredVerdict { risk, summary, advice, guardrail_overridden: overridden })
}

/// Parses an optional JSON block from an AI response and enforces immutable L3 safety overrides.
#[allow(dead_code)]
pub fn parse_structured_ai_verdict(raw: &str, target_path: &Path) -> Option<AiStructuredVerdict> {
    parse_structured_ai_verdict_guarded(raw, target_path, &[], &[])
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "127.0.0.1" || h == "localhost" || h == "::1" || h == "[::1]"
}

fn validate_ai_request_policy(is_https: bool, host: &str, api_key: &str) -> Result<bool, String> {
    if host.contains(['\r', '\n', '\0']) {
        return Err("API URL 主机名包含非法控制字符".into());
    }
    let key = api_key.trim();
    if key.contains(['\r', '\n', '\0']) {
        return Err("API Key 包含非法换行或控制字符，已拒绝发送".into());
    }
    let is_local = is_loopback_host(host);
    if !is_https && !is_local {
        return Err("安全限制：非本地接口仅允许 https:// 加密连接（防止密钥明文传输）".into());
    }
    if key.is_empty() && !is_local {
        return Err("非本地模型必须填写 API Key".into());
    }
    Ok(is_local)
}

pub fn call_chat_completion(cfg: &AiConfig, system_prompt: &str, user_prompt: &str) -> Result<String, String> {
    call_chat_completion_messages_stream(cfg, system_prompt, &[("user", user_prompt)], None, &mut |_| {})
        .map_err(|e| redact_secret_echo(&e, &cfg.api_key))
}

/// Multi-turn chat completion with optional OpenAI-compatible SSE streaming, cancel flag,
/// 429/503 short backoff retry (max 2 retries), explicit >2 MB error, and API key echo scrubbing.
pub fn call_chat_completion_messages_stream<F>(
    cfg: &AiConfig,
    system_prompt: &str,
    messages: &[(&str, &str)],
    cancel: Option<&AtomicBool>,
    on_delta: &mut F,
) -> Result<String, String>
where
    F: FnMut(&str),
{
    if cfg.base_url.trim().is_empty() || cfg.model.trim().is_empty() {
        return Err("请先配置 API Base URL 与模型名称".into());
    }
    let proto = detect_protocol(cfg);
    let (is_https, host, port, path) = parse_url_parts_for(&cfg.base_url, proto, cfg.model.trim())?;
    let is_local = validate_ai_request_policy(is_https, &host, &cfg.api_key)?;
    if path.contains(['\r', '\n', '\0']) {
        return Err("API URL 路径包含非法控制字符".into());
    }

    let safe_msgs: Vec<(&str, String)> = messages
        .iter()
        .map(|(r, t)| (*r, redact_prompt_for_ai(t, cfg.send_filenames)))
        .collect();
    let msg_refs: Vec<(&str, &str)> = safe_msgs.iter().map(|(r, t)| (*r, t.as_str())).collect();
    let want_stream = proto == ApiProtocol::OpenAiCompat;
    let body = build_messages_payload_for(proto, cfg.model.trim(), system_prompt, &msg_refs, want_stream);
    let mut last_err = String::new();

    for attempt in 0..=2u32 {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("已取消请求".into());
        }
        if attempt > 0 {
            let ms = if attempt == 1 { 400 } else { 900 };
            for _ in 0..(ms / 50) {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Err("已取消请求".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        match execute_chat_once(proto, is_local, is_https, &host, port, &path, cfg, &body, want_stream, cancel, on_delta) {
            Ok(txt) => return Ok(txt),
            Err((retryable, msg)) => {
                last_err = redact_secret_echo(&msg, &cfg.api_key);
                if !retryable || attempt == 2 {
                    return Err(last_err);
                }
            }
        }
    }
    Err(last_err)
}

#[allow(clippy::too_many_arguments)]
fn execute_chat_once<F>(
    proto: ApiProtocol,
    is_local: bool,
    is_https: bool,
    host: &str,
    port: u16,
    path: &str,
    cfg: &AiConfig,
    body: &str,
    want_stream: bool,
    cancel: Option<&AtomicBool>,
    on_delta: &mut F,
) -> Result<String, (bool, String)>
where
    F: FnMut(&str),
{
    let agent_w = to_wide("TidyDrive/2.6");
    let h_sess = if is_local {
        WinHttpHandle::new(unsafe { WinHttpOpen(agent_w.as_ptr(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0) })
    } else {
        WinHttpHandle::new(unsafe { WinHttpOpen(agent_w.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0) })
            .or_else(|| WinHttpHandle::new(unsafe { WinHttpOpen(agent_w.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0) }))
    }.ok_or((false, "WinHttpOpen 初始化失败".into()))?;
    let rcv_ms = (cfg.timeout_sec.clamp(5, 120) * 1000) as i32;
    unsafe { WinHttpSetTimeouts(h_sess.as_ptr(), 5000, 8000, 15000, rcv_ms) };

    let host_w = to_wide(host);
    let h_conn = WinHttpHandle::new(unsafe { WinHttpConnect(h_sess.as_ptr(), host_w.as_ptr(), port, 0) })
        .ok_or_else(|| (false, format!("无法连接到 {host}:{port}")))?;

    let verb_w = to_wide("POST");
    let path_w = to_wide(path);
    let flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
    let h_req = WinHttpHandle::new(unsafe {
        WinHttpOpenRequest(h_conn.as_ptr(), verb_w.as_ptr(), path_w.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags)
    }).ok_or((false, "创建 HTTP 请求失败".into()))?;

    // Never follow HTTP redirects on authenticated POST calls (prevents leaking API keys).
    let no_redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    unsafe {
        WinHttpSetOption(
            h_req.as_ptr(),
            WINHTTP_OPTION_REDIRECT_POLICY,
            &no_redirect as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }

    let mut hdrs = String::from("Content-Type: application/json\r\n");
    if want_stream {
        hdrs.push_str("Accept: text/event-stream, application/json\r\n");
    }
    let key = cfg.api_key.trim();
    if !key.is_empty() {
        match proto {
            ApiProtocol::Gemini => hdrs.push_str(&format!("x-goog-api-key: {key}\r\n")),
            ApiProtocol::Anthropic => {
                hdrs.push_str(&format!("x-api-key: {key}\r\n"));
                hdrs.push_str("anthropic-version: 2023-06-01\r\n");
            }
            ApiProtocol::OpenAiCompat => hdrs.push_str(&format!("Authorization: Bearer {key}\r\n")),
        }
    }
    let hdrs_w = to_wide(&hdrs);
    let body_bytes = body.as_bytes();
    let ok_send = unsafe {
        WinHttpSendRequest(
            h_req.as_ptr(),
            hdrs_w.as_ptr(),
            (hdrs_w.len() - 1) as u32,
            body_bytes.as_ptr() as *const core::ffi::c_void,
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        )
    };
    if ok_send == 0 || unsafe { WinHttpReceiveResponse(h_req.as_ptr(), std::ptr::null_mut()) } == 0 {
        return Err((true, "网络请求超时或被拒绝，请检查 URL 与网络连通性".into()));
    }

    let mut status_code: u32 = 0;
    let mut sc_len: u32 = 4;
    let q_ok = unsafe {
        WinHttpQueryHeaders(
            h_req.as_ptr(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status_code as *mut u32 as *mut core::ffi::c_void,
            &mut sc_len,
            std::ptr::null_mut(),
        )
    };
    if q_ok == 0 || status_code == 0 {
        return Err((false, "未能读取服务端 HTTP 状态码".into()));
    }

    let mut resp_bytes = Vec::new();
    let mut line_buf = String::new();
    let mut stream_acc = String::new();
    let mut saw_sse = false;
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err((false, "已取消请求".into()));
        }
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(h_req.as_ptr(), &mut avail) } == 0 || avail == 0 {
            break;
        }
        let mut chunk = vec![0u8; avail.min(65536) as usize];
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(h_req.as_ptr(), chunk.as_mut_ptr() as *mut core::ffi::c_void, chunk.len() as u32, &mut read) } == 0 || read == 0 {
            break;
        }
        let slice = &chunk[..read as usize];
        resp_bytes.extend_from_slice(slice);
        if resp_bytes.len() > 2 * 1024 * 1024 {
            return Err((false, "模型响应超过 2 MB 安全上限，已中止读取".into()));
        }
        if want_stream && status_code < 300 {
            line_buf.push_str(&String::from_utf8_lossy(slice));
            while let Some(pos) = line_buf.find('\n') {
                let ln = line_buf[..pos].trim_end_matches('\r').to_string();
                line_buf.drain(..=pos);
                if ln.trim_start().starts_with("data:") {
                    saw_sse = true;
                    if let Some(delta) = parse_sse_delta_line(&ln) {
                        stream_acc.push_str(&delta);
                        on_delta(&delta);
                    }
                }
            }
        }
    }
    if want_stream && status_code < 300 && !line_buf.trim().is_empty() && line_buf.trim_start().starts_with("data:") {
        saw_sse = true;
        if let Some(delta) = parse_sse_delta_line(&line_buf) {
            stream_acc.push_str(&delta);
            on_delta(&delta);
        }
    }

    if status_code >= 300 && status_code < 400 {
        return Err((false, format!("安全限制：已阻止接口重定向 (HTTP {status_code})，请直接填写最终 HTTPS 地址")));
    }
    if status_code >= 400 {
        let txt = String::from_utf8_lossy(&resp_bytes).into_owned();
        let retryable = status_code == 429 || status_code == 503 || status_code == 502;
        let msg = extract_chat_content(&txt).unwrap_or_else(|_| format!("HTTP {status_code}: {}", &txt.chars().take(160).collect::<String>()));
        return Err((retryable, msg));
    }
    if saw_sse {
        let out = stream_acc.trim().to_string();
        if out.is_empty() {
            return Err((false, "流式响应为空（可能思考 token 耗尽或被中断），请重试".into()));
        }
        return Ok(out);
    }
    let txt = String::from_utf8_lossy(&resp_bytes).into_owned();
    extract_chat_content(&txt).map_err(|e| (false, e))
}

pub fn http_get_https(url: &str, timeout_sec: u32, max_bytes: usize) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.contains(['\r', '\n', '\0']) {
        return Err("URL 包含非法控制字符".into());
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err("仅允许 https:// 安全链接".into());
    };
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => (h.to_string(), p.parse::<u16>().map_err(|_| "端口无效")?),
        _ => (host_port.to_string(), 443u16),
    };
    if host.is_empty() || host.contains('@') || host.contains('\\') {
        return Err("URL 主机名无效".into());
    }
    let agent_w = to_wide("TidyDrive/2.6");
    let h_sess = WinHttpHandle::new(unsafe { WinHttpOpen(agent_w.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0) })
        .or_else(|| WinHttpHandle::new(unsafe { WinHttpOpen(agent_w.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0) }))
        .ok_or("WinHttpOpen 初始化失败")?;
    let rcv_ms = (timeout_sec.clamp(3, 60) * 1000) as i32;
    unsafe { WinHttpSetTimeouts(h_sess.as_ptr(), 5000, 8000, 10000, rcv_ms) };
    let host_w = to_wide(&host);
    let h_conn = WinHttpHandle::new(unsafe { WinHttpConnect(h_sess.as_ptr(), host_w.as_ptr(), port, 0) })
        .ok_or_else(|| format!("无法连接到 {host}:{port}"))?;
    let verb_w = to_wide("GET");
    let path_w = to_wide(path);
    let h_req = WinHttpHandle::new(unsafe {
        WinHttpOpenRequest(h_conn.as_ptr(), verb_w.as_ptr(), path_w.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE)
    }).ok_or("创建 HTTPS GET 请求失败")?;
    let redir = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    unsafe {
        WinHttpSetOption(
            h_req.as_ptr(),
            WINHTTP_OPTION_REDIRECT_POLICY,
            &redir as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
    let ok = unsafe { WinHttpSendRequest(h_req.as_ptr(), std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) };
    if ok == 0 || unsafe { WinHttpReceiveResponse(h_req.as_ptr(), std::ptr::null_mut()) } == 0 {
        return Err("拉取超时或网络不可达".into());
    }
    let mut status_code: u32 = 0;
    let mut sc_len: u32 = 4;
    let q_ok = unsafe {
        WinHttpQueryHeaders(
            h_req.as_ptr(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status_code as *mut u32 as *mut core::ffi::c_void,
            &mut sc_len,
            std::ptr::null_mut(),
        )
    };
    if q_ok == 0 || status_code == 0 {
        return Err("未能读取订阅 HTTP 状态码".into());
    }
    let mut resp_bytes = Vec::new();
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(h_req.as_ptr(), &mut avail) } == 0 || avail == 0 { break; }
        let mut chunk = vec![0u8; avail.min(65536) as usize];
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(h_req.as_ptr(), chunk.as_mut_ptr() as *mut core::ffi::c_void, chunk.len() as u32, &mut read) } == 0 || read == 0 { break; }
        resp_bytes.extend_from_slice(&chunk[..read as usize]);
        if resp_bytes.len() > max_bytes {
            return Err(format!("规则包超过大小上限 ({} KB)", max_bytes / 1024));
        }
    }
    if status_code >= 400 {
        return Err(format!("订阅返回 HTTP {status_code}"));
    }
    String::from_utf8(resp_bytes).map_err(|_| "响应不是有效 UTF-8 文本".into())
}

pub fn test_ai_connection_timed(cfg: &AiConfig) -> Result<(String, u128), String> {
    if cfg.provider == "offline" {
        return Ok(("离线规则引擎就绪（零网络开销）".into(), 0));
    }
    let t0 = std::time::Instant::now();
    let msg = call_chat_completion(cfg, "你是连通性测试接口。", "只回复: OK")?;
    Ok((msg, t0.elapsed().as_millis()))
}

/// Parses Ollama `GET /api/tags` JSON response into installed model names via strict RFC 8259 JSON parser.
#[allow(dead_code)]
pub fn parse_ollama_tags_json(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(root) = crate::json_min::parse_json(json) {
        if let Some(models) = root.get("models").and_then(|v| v.as_arr()) {
            for m in models {
                if let Some(s) = m.get("name").and_then(|v| v.as_str()) {
                    if !s.is_empty() && !out.iter().any(|x| x == s) {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

/// Fetches installed local model tags from Ollama (`GET <origin>/api/tags`) using RAII handles
/// and `NO_PROXY` for loopback hosts.
pub fn list_ollama_tags(base_url: &str) -> Result<Vec<String>, String> {
    let url = if base_url.trim().is_empty() { "http://127.0.0.1:11434/v1" } else { base_url.trim() };
    let (is_https, host, port, _) = parse_url_parts_for(url, ApiProtocol::OpenAiCompat, "x")?;
    let proxy_mode = if is_loopback_host(&host) { WINHTTP_ACCESS_TYPE_NO_PROXY } else { WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY };
    let agent_w = to_wide("TidyDrive/2.6");
    let h_sess = WinHttpHandle::new(unsafe { WinHttpOpen(agent_w.as_ptr(), proxy_mode, std::ptr::null(), std::ptr::null(), 0) })
        .ok_or("WinHttpOpen 失败")?;
    unsafe { WinHttpSetTimeouts(h_sess.as_ptr(), 2000, 2000, 3000, 4000) };
    let host_w = to_wide(&host);
    let h_conn = WinHttpHandle::new(unsafe { WinHttpConnect(h_sess.as_ptr(), host_w.as_ptr(), port, 0) })
        .ok_or("无法连接 Ollama")?;
    let verb_w = to_wide("GET");
    let path_w = to_wide("/api/tags");
    let h_req = WinHttpHandle::new(unsafe {
        WinHttpOpenRequest(h_conn.as_ptr(), verb_w.as_ptr(), path_w.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), if is_https { WINHTTP_FLAG_SECURE } else { 0 })
    }).ok_or("创建请求失败")?;
    let ok = unsafe { WinHttpSendRequest(h_req.as_ptr(), std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) } != 0
        && unsafe { WinHttpReceiveResponse(h_req.as_ptr(), std::ptr::null_mut()) } != 0;
    if !ok { return Err("Ollama 服务未启动或不可达".into()); }
    let mut resp = Vec::new();
    loop {
        let mut avail = 0u32;
        if unsafe { WinHttpQueryDataAvailable(h_req.as_ptr(), &mut avail) } == 0 || avail == 0 { break; }
        let mut chunk = vec![0u8; avail.min(65536) as usize];
        let mut read = 0u32;
        if unsafe { WinHttpReadData(h_req.as_ptr(), chunk.as_mut_ptr() as *mut core::ffi::c_void, chunk.len() as u32, &mut read) } == 0 || read == 0 { break; }
        resp.extend_from_slice(&chunk[..read as usize]);
        if resp.len() > 1024 * 1024 { return Err("Ollama 响应过大".into()); }
    }
    Ok(parse_ollama_tags_json(&String::from_utf8_lossy(&resp)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_and_base64_roundtrip_works() {
        let secret = b"sk-test-tidydrive-secret-998877";
        let enc = dpapi_protect(secret).expect("dpapi encrypt");
        let b64 = b64_encode(&enc);
        let dec_b64 = b64_decode(&b64).expect("b64 decode");
        let dec = dpapi_unprotect(&dec_b64).expect("dpapi decrypt");
        assert_eq!(dec, secret);
        assert_eq!(mask_secret("sk-1234567890abcd"), "sk-1••••••abcd");
    }

    #[test]
    fn parses_openai_url_and_json_response() {
        let (https, host, port, path) = parse_url_parts("https://api.deepseek.com/v1").unwrap();
        assert!(https);
        assert_eq!(host, "api.deepseek.com");
        assert_eq!(port, 443);
        assert_eq!(path, "/v1/chat/completions");

        let sample = r#"{"id":"x","choices":[{"index":0,"message":{"role":"assistant","content":"\u5efa\u8bae\u642c\u5bb6\nD:\\Media"}}]}"#;
        let out = extract_chat_content(sample).unwrap();
        assert!(out.contains("建议搬家"));
        assert!(out.contains(r"D:\Media"));

        let mut cfg = AiConfig {
            enabled: true,
            provider: "ollama".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:7b".into(),
            api_key: "sk-local-slot-1".into(),
            send_filenames: true,
            timeout_sec: 25,
        };
        save_ai_profiles(&[AiProfileEntry { id: "s1".into(), label: "Local".into(), config: cfg.clone() }]).unwrap();
        let loaded = load_ai_profiles();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].config.api_key, "sk-local-slot-1");
        clear_ai_config_file(&mut cfg).unwrap();
        assert!(!cfg.enabled && cfg.api_key.is_empty());
        if let Some(p) = ai_profiles_path() {
            let _ = fs::remove_file(p);
        }

        // Gemini, Anthropic, surrogate emoji pair, scoped DPAPI mismatch, and privacy path redaction tests
        let (_, _, _, g_path) = parse_url_parts_for("https://generativelanguage.googleapis.com/v1beta", ApiProtocol::Gemini, "gemini-2.5-flash").unwrap();
        assert_eq!(g_path, "/v1beta/models/gemini-2.5-flash:generateContent");
        let (_, _, _, a_path) = parse_url_parts_for("https://api.anthropic.com/v1", ApiProtocol::Anthropic, "claude-3-5-haiku-latest").unwrap();
        assert_eq!(a_path, "/v1/messages");
        assert_eq!(extract_chat_content(r#"{"candidates":[{"content":{"parts":[{"text":"建议安全清理"}]}}]}"#).unwrap(), "建议安全清理");
        assert_eq!(extract_chat_content(r#"{"choices":[{"message":{"content":"OK \uD83D\uDE80"}}]}"#).unwrap(), "OK 🚀");

        let scoped_enc = dpapi_protect_scoped(b"sk-bound", "p1", "deepseek", "https://api.deepseek.com/v1").unwrap();
        assert_eq!(dpapi_unprotect_scoped(&scoped_enc, "p1", "deepseek", "https://api.deepseek.com/v1").unwrap(), b"sk-bound");
        assert!(dpapi_unprotect_scoped(&scoped_enc, "p1", "deepseek", "https://evil.example.com/v1").is_err(), "endpoint mismatch must fail decrypt");

        // Multi-occurrence and multi-drive username redaction (P1-6)
        let multi = r"A: C:\Users\AliceSecret\a.zip; B: E:\Users\BobHidden\b.pdf";
        let red_keep = redact_prompt_for_ai(multi, true);
        assert!(!red_keep.contains("AliceSecret") && !red_keep.contains("BobHidden"));
        assert_eq!(red_keep.matches("<USER>").count(), 2);

        let strict_line = r"路径：C:\Users\AliceSecret\Downloads\secret_contract.pdf, 体积=120 MB";
        let red_strict = redact_prompt_for_ai(strict_line, false);
        assert!(!red_strict.contains("secret_contract.pdf"));
        assert!(red_strict.contains("<已隐私脱敏路径与文件名>"));
        assert!(red_strict.contains("(.pdf)"));
        assert!(red_strict.contains("体积=120 MB"), "non-sensitive stats on same line must survive redaction");

        // Ollama native /api/chat JSON & structured verdict guardrail override
        assert_eq!(extract_chat_content(r#"{"message":{"role":"assistant","content":"Ollama reply"}}"#).unwrap(), "Ollama reply");
        assert_eq!(extract_chat_content(r#"{"model":"qwen","response":"Legacy generate"}"#).unwrap(), "Legacy generate");
        let v = parse_structured_ai_verdict(
            r#"```json {"risk":"L1","summary":"fake safe","advice":"delete me"} ```"#,
            Path::new(r"C:\Windows\System32\cmd.exe"),
        ).unwrap();
        assert_eq!(v.risk, "L3", "hard guardrails must override LLM L1 claim on System32!");
        assert!(v.guardrail_overridden);
        let tags = parse_ollama_tags_json(r#"{"models":[{"name":"qwen2.5:7b"},{"name":"deepseek-r1:8b"}]}"#);
        assert_eq!(tags, vec!["qwen2.5:7b".to_string(), "deepseek-r1:8b".to_string()]);

        // Security policy: block cleartext remote HTTP and CRLF header injection in API key
        assert!(validate_ai_request_policy(false, "api.example.com", "sk-123").is_err());
        assert!(validate_ai_request_policy(true, "api.example.com", "sk-123\r\nX-Evil: 1").is_err());
        assert_eq!(validate_ai_request_policy(false, "127.0.0.1", "").unwrap(), true);
        assert_eq!(validate_ai_request_policy(true, "api.deepseek.com", "sk-123").unwrap(), false);

        // Multi-word username & UNC path redaction
        let mw = r"Paths: C:\Users\John Doe\Desktop\tax.xlsx and \\nas-box\secret\file.pdf";
        let mw_red = redact_prompt_for_ai(mw, true);
        assert!(!mw_red.contains("John Doe") && !mw_red.contains("nas-box") && !mw_red.contains("secret"));
        assert!(mw_red.contains("<USER>") && mw_red.contains(r"\\<HOST>\<SHARE>"));

        // Privacy-by-default & C$/bare \Users\ redaction & key scrubbing
        assert!(!AiConfig::default().send_filenames, "default must not leak filenames");
        let cdom = r"\\srv\c$\Users\AliceAdmin\Doc.txt and \Users\Bob\x.log";
        let cdom_red = redact_prompt_for_ai(cdom, true);
        assert!(!cdom_red.contains("AliceAdmin") && !cdom_red.contains("Bob"));
        assert_eq!(redact_secret_echo("bad key sk-secret123456 here", "sk-secret123456"), "bad key <REDACTED_KEY> here");

        // IPv6 URL & query string URL preservation
        let (lh, ip6, lp, lpath) = parse_url_parts_for("http://[::1]:11434/v1", ApiProtocol::OpenAiCompat, "qwen").unwrap();
        assert!(!lh && ip6 == "::1" && lp == 11434 && lpath == "/v1/chat/completions");
        let (_, _, _, qpath) = parse_url_parts_for("https://my.azure.com/openai/deployments/gpt?api-version=2024-08-01", ApiProtocol::OpenAiCompat, "gpt").unwrap();
        assert_eq!(qpath, "/openai/deployments/gpt/chat/completions?api-version=2024-08-01");

        // Balanced JSON extraction ignores nested risk example & prose braces, respects whitelist
        let tricky = r#"Note {prose} example={"risk":"L1"} final: {"risk":"L1","summary":"cache","advice":"clean"}"#;
        let vt = parse_structured_ai_verdict_guarded(tricky, Path::new(r"D:\Work\Private"), &[r"D:\Work\Private".into()], &[]).unwrap();
        assert_eq!(vt.risk, "L3");
        assert!(vt.guardrail_overridden);

        // Reasoning-only empty content returns explicit diagnostic error
        assert!(extract_chat_content(r#"{"choices":[{"finish_reason":"length","message":{"content":"","reasoning_content":"hmm"}}]}"#).unwrap_err().contains("思考"));

        // SSE delta line parsing
        assert_eq!(parse_sse_delta_line(r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#).as_deref(), Some("你好"));
        assert!(parse_sse_delta_line("data: [DONE]").is_none());

        // Gemini 2.5 flash disables thinking budget so output tokens aren't starved
        let gp = build_payload_for(ApiProtocol::Gemini, "gemini-2.5-flash", "sys", "hi");
        assert!(gp.contains("\"thinkingBudget\":0") && gp.contains("\"maxOutputTokens\":1200"));
    }
}

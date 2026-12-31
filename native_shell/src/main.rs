#![windows_subsystem = "windows"]

//! TidyDrive v2.0 Native Shell (Rust + tao + wry / Edge WebView2)
//!
//! Two seamless modes in ONE tiny standalone binary:
//! - Pure-Rust Standalone Mode (auto-enabled with `--native` OR when no Python runtime is present):
//!   Loads the embedded Apple Liquid Glass UI straight from EXE memory and executes Win32 storage
//!   insight, parallel directory breakdown/drilldown, Recycle Bin stats, and Explorer launch
//!   natively in Rust (ZERO Python, ZERO external DLLs, ~0.9 MB single .exe!).
//! - Full Hybrid Mode (when `src/` + Python exist and `--native` is not passed):
//!   Uses the native WebView2 window while delegating all 129-test-verified Python workflows
//!   (cleanup, migration, hardlink dedup, smart archive, DPAPI AI, MCP) cleanly.

#[allow(dead_code)]
#[path = "../../native_wgpu/src/json_min.rs"]
mod json_min;
#[allow(dead_code)]
mod atomic_io;
#[allow(dead_code)]
mod native_cleanup;
#[allow(dead_code)]
mod native_server;
#[allow(dead_code)]
mod sha256;
#[allow(dead_code)]
mod win_native;

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder};

fn pick_free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(18765)
}

fn find_app_root() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    for candidate in [
        exe_dir.to_path_buf(),
        exe_dir.join("..").join("..").join(".."),
    ] {
        if candidate.join("src").join("disk_cleaner").is_dir() {
            return candidate;
        }
    }
    exe_dir.to_path_buf()
}

fn has_python_backend(root: &PathBuf) -> bool {
    if root.join("runtime").join("pythonw.exe").is_file()
        && root.join("src").join("disk_cleaner").is_dir()
    {
        return true;
    }
    false
}

fn spawn_local_backend(root: &PathBuf, port: u16) -> Option<Child> {
    let embed_pyw = root.join("runtime").join("pythonw.exe");
    let py_exe = if embed_pyw.is_file() {
        embed_pyw
    } else {
        PathBuf::from("pythonw.exe")
    };
    let src_dir = root.join("src");
    let mut cmd = Command::new(py_exe);
    cmd.args([
        "-m",
        "disk_cleaner",
        "--web",
        "--no-open",
        "--port",
        &port.to_string(),
    ])
    .current_dir(root)
    .env("PYTHONUTF8", "1")
    .env("PYTHONPATH", src_dir)
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    cmd.spawn().ok()
}

fn wait_for_port(port: u16, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

fn send_graceful_shutdown(port: u16) {
    use std::io::Write;
    if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
        let _ = s.set_write_timeout(Some(Duration::from_millis(250)));
        let req = format!(
            "POST /api/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{}}"
        );
        let _ = s.write_all(req.as_bytes());
    }
}

fn main() -> wry::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let force_native = args.iter().any(|a| a == "--native");
    let root = find_app_root();
    let port = pick_free_port();
    let url = format!("http://127.0.0.1:{port}/");

    let use_native = force_native || !has_python_backend(&root);
    let mut py_backend: Option<Child> = None;
    let native_shutdown = if use_native {
        let flag = native_server::spawn_native_server(port);
        let _ = wait_for_port(port, Duration::from_secs(2));
        Some(flag)
    } else {
        py_backend = spawn_local_backend(&root, port);
        if !wait_for_port(port, Duration::from_secs(6)) {
            let flag = native_server::spawn_native_server(port);
            let _ = wait_for_port(port, Duration::from_secs(2));
            Some(flag)
        } else {
            None
        }
    };

    let shell_tag = if native_shutdown.is_some() {
        "rust-standalone"
    } else {
        "rust-hybrid"
    };

    let profile_dir = std::env::temp_dir().join("TidyDriveWebView2");
    let _ = std::fs::create_dir_all(&profile_dir);
    let mut web_context = WebContext::new(Some(profile_dir));

    let event_loop = EventLoop::new();
    let title = if native_shutdown.is_some() {
        "TidyDrive · 磁盘轻收纳 (Native Rust)"
    } else {
        "TidyDrive · 磁盘轻收纳"
    };
    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(1240.0, 820.0))
        .with_min_inner_size(LogicalSize::new(960.0, 640.0))
        .build(&event_loop)
        .expect("Failed to create native window");

    let init_js = format!(
        "window.__TIDYDRIVE_NATIVE__ = true; window.__TIDYDRIVE_SHELL__ = '{shell_tag}';"
    );
    let _webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_url(&url)
        .with_initialization_script(&init_js)
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            if let Some(flag) = &native_shutdown {
                flag.store(true, Ordering::SeqCst);
            }
            send_graceful_shutdown(port);
            if let Some(child) = py_backend.as_mut() {
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(800) {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            *control_flow = ControlFlow::Exit;
        }
    });
}

//! Zero-dependency Windows icon embedder using MSVC's bundled rc.exe.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }
    let ico = PathBuf::from("../src/disk_cleaner/ui/app_icon.ico");
    if !ico.is_file() {
        return;
    }
    println!("cargo:rerun-if-changed=../src/disk_cleaner/ui/app_icon.ico");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("app_icon.rc");
    let res_path = out_dir.join("app_icon.res");
    let ico_abs = std::fs::canonicalize(&ico).unwrap_or(ico);
    let ico_str = ico_abs
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{ico_str}\"\n");
    if std::fs::write(&rc_path, rc_content).is_err() {
        return;
    }

    // Locate Windows SDK rc.exe
    let kits_root = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut rc_exe: Option<PathBuf> = None;
    if let Ok(entries) = std::fs::read_dir(&kits_root) {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        for v in versions.into_iter().rev() {
            let cand = v.join("x64").join("rc.exe");
            if cand.is_file() {
                rc_exe = Some(cand);
                break;
            }
        }
    }
    let Some(rc_bin) = rc_exe else {
        return;
    };
    let ok = Command::new(rc_bin)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && res_path.is_file() {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}

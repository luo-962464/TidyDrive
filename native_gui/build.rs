use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if kits.is_dir() {
        let mut versions: Vec<PathBuf> = fs::read_dir(&kits)
            .ok()?
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(last) = versions.pop() {
            return Some(last);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=../src/disk_cleaner/ui/app_icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }
    let ico = PathBuf::from("../src/disk_cleaner/ui/app_icon.ico");
    if !ico.is_file() {
        return;
    }
    let Some(rc_exe) = find_rc_exe() else {
        return;
    };
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("tidydrive_gui_icon.rc");
    let res_path = out_dir.join("tidydrive_gui_icon.res");
    let abs_ico = fs::canonicalize(&ico).unwrap_or(ico);
    let ico_escaped = abs_ico.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{}\"\n", ico_escaped);
    if fs::write(&rc_path, rc_content).is_err() {
        return;
    }
    let ok = Command::new(rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && res_path.is_file() {
        println!("cargo:rustc-link-arg={}", res_path.display());
    }
}

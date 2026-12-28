use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    for kits_root in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"D:\Program Files (x86)\Windows Kits\10\bin",
        r"D:\Software_Installs\Windows Kits\10\bin",
    ] {
        let kits = PathBuf::from(kits_root);
        if kits.is_dir() {
            if let Ok(rd) = fs::read_dir(&kits) {
                let mut versions: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path().join("x64").join("rc.exe"))
                    .filter(|p| p.is_file())
                    .collect();
                versions.sort();
                if let Some(p) = versions.pop() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn push_padded_res_record(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    // 32-bit binary .res format (consumed directly by MSVC link.exe / cvtres.exe)
    let data_size = data.len() as u32;
    let header_size = 32u32;
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    // Type ordinal: 0xFFFF, type_id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    // Name ordinal: 0xFFFF, res_id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    // DataVersion, MemoryFlags (MOVEABLE | PURE | DISCARDABLE = 0x1030), LanguageId (en-US 0x0409), Version, Characteristics
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x1030u16.to_le_bytes());
    out.extend_from_slice(&0x0409u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// Pure-Rust `.ico` -> Win32 `.res` compiler (works without Windows SDK `rc.exe`!).
fn compile_ico_to_res_pure_rust(ico_bytes: &[u8], out_res: &PathBuf) -> Result<usize, String> {
    if ico_bytes.len() < 6 {
        return Err("ICO file too short".into());
    }
    let reserved = u16::from_le_bytes([ico_bytes[0], ico_bytes[1]]);
    let ico_type = u16::from_le_bytes([ico_bytes[2], ico_bytes[3]]);
    let count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 {
        return Err("Invalid ICO header".into());
    }
    if ico_bytes.len() < 6 + count * 16 {
        return Err("Truncated ICO directory".into());
    }

    let mut res = Vec::with_capacity(ico_bytes.len() + 256);
    // Mandatory 32-byte null resource header starting a Win32 .res file
    res.extend_from_slice(&0u32.to_le_bytes()); // DataSize
    res.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&[0u8; 16]);

    // Build RT_GROUP_ICON (type 14) payload alongside RT_ICON (type 3) entries
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    group.extend_from_slice(&1u16.to_le_bytes()); // Type = icon
    group.extend_from_slice(&(count as u16).to_le_bytes());

    for i in 0..count {
        let e = 6 + i * 16;
        let width = ico_bytes[e];
        let height = ico_bytes[e + 1];
        let color_count = ico_bytes[e + 2];
        let reserved_e = ico_bytes[e + 3];
        let planes = u16::from_le_bytes([ico_bytes[e + 4], ico_bytes[e + 5]]);
        let bit_count = u16::from_le_bytes([ico_bytes[e + 6], ico_bytes[e + 7]]);
        let bytes_in_res = u32::from_le_bytes([
            ico_bytes[e + 8],
            ico_bytes[e + 9],
            ico_bytes[e + 10],
            ico_bytes[e + 11],
        ]) as usize;
        let img_off = u32::from_le_bytes([
            ico_bytes[e + 12],
            ico_bytes[e + 13],
            ico_bytes[e + 14],
            ico_bytes[e + 15],
        ]) as usize;
        if img_off.saturating_add(bytes_in_res) > ico_bytes.len() {
            return Err(format!("ICO entry {i} out of bounds"));
        }
        let icon_id = (i + 1) as u16;
        push_padded_res_record(&mut res, 3, icon_id, &ico_bytes[img_off..img_off + bytes_in_res]);

        // GRPICONDIRENTRY (14 bytes: ends with u16 icon_id instead of u32 offset)
        group.push(width);
        group.push(height);
        group.push(color_count);
        group.push(reserved_e);
        group.extend_from_slice(&planes.to_le_bytes());
        group.extend_from_slice(&bit_count.to_le_bytes());
        group.extend_from_slice(&(bytes_in_res as u32).to_le_bytes());
        group.extend_from_slice(&icon_id.to_le_bytes());
    }

    push_padded_res_record(&mut res, 14, 1, &group);
    fs::write(out_res, &res).map_err(|e| format!("write .res failed: {e}"))?;
    Ok(count)
}

fn main() {
    println!("cargo:rerun-if-changed=../src/disk_cleaner/ui/app_icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }
    let ico = PathBuf::from("../src/disk_cleaner/ui/app_icon.ico");
    if !ico.is_file() {
        println!("cargo:warning=TidyDrive icon missing at {}", ico.display());
        return;
    }
    let Ok(out_dir_str) = env::var("OUT_DIR") else {
        println!("cargo:warning=OUT_DIR unset; skipping icon embed");
        return;
    };
    let out_dir = PathBuf::from(out_dir_str);
    let res_path = out_dir.join("tidydrive_glass_icon.res");

    // 1) Pure-Rust .res compiler (primary: zero dependency on Windows Kits rc.exe!)
    if let Ok(bytes) = fs::read(&ico) {
        match compile_ico_to_res_pure_rust(&bytes, &res_path) {
            Ok(n) => {
                println!("cargo:rustc-link-arg={}", res_path.display());
                println!("cargo:warning=Embedded {n} icon sizes into TidyDriveGlass.exe (pure-Rust .res)");
                return;
            }
            Err(e) => {
                println!("cargo:warning=Pure-Rust .res icon embed failed ({e}), trying rc.exe");
            }
        }
    }

    // 2) Fallback: rc.exe if available
    if let Some(rc_exe) = find_rc_exe() {
        let rc_path = out_dir.join("tidydrive_glass_icon.rc");
        let abs_ico = fs::canonicalize(&ico).unwrap_or(ico);
        let ico_escaped = abs_ico.to_string_lossy().replace('\\', "\\\\");
        if fs::write(&rc_path, format!("1 ICON \"{}\"\n", ico_escaped)).is_ok() {
            let ok = Command::new(rc_exe)
                .args(["/nologo", "/fo"])
                .arg(&res_path)
                .arg(&rc_path)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok && res_path.is_file() {
                println!("cargo:rustc-link-arg={}", res_path.display());
                return;
            }
        }
    }
    println!("cargo:warning=Failed to embed app_icon.ico into executable!");
}

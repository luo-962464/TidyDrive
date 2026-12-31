//! Win32 desktop integration helpers for TidyDrive Glass:
//! - Windows 11 DWM dark/light titlebar & rounded corners
//! - Clipboard UTF-16 read & write (`CF_UNICODETEXT`)
//! - Native Windows Folder Picker dialog (`SHBrowseForFolderW`)
//! - Zero-dependency Desktop `.lnk` shortcut creator via Win32 COM (`IShellLinkW` + `IPersistFile`)

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: i32 = 2;
const CF_UNICODETEXT: u32 = 13;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[allow(non_snake_case)]
struct BrowseInfoW {
    hwndOwner: *mut core::ffi::c_void,
    pidlRoot: *const core::ffi::c_void,
    pszDisplayName: *mut u16,
    lpszTitle: *const u16,
    ulFlags: u32,
    lpfn: *const core::ffi::c_void,
    lParam: isize,
    iImage: i32,
}

#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(lpbi: *mut BrowseInfoW) -> *mut core::ffi::c_void;
    fn SHGetPathFromIDListW(pidl: *const core::ffi::c_void, psz_path: *mut u16) -> i32;
    fn SHGetFolderPathW(
        hwnd: *mut core::ffi::c_void,
        csidl: i32,
        h_token: *mut core::ffi::c_void,
        dw_flags: u32,
        psz_path: *mut u16,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const core::ffi::c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut core::ffi::c_void;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
    fn GlobalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn GetLastError() -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(
        hwnd: *mut core::ffi::c_void,
        lp_text: *const u16,
        lp_caption: *const u16,
        u_type: u32,
    ) -> i32;
    fn LoadImageW(
        h_inst: *mut core::ffi::c_void,
        name: *const u16,
        typ: u32,
        cx: i32,
        cy: i32,
        fu_load: u32,
    ) -> *mut core::ffi::c_void;
    fn SendMessageW(
        hwnd: *mut core::ffi::c_void,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize;
    fn SetClassLongPtrW(
        hwnd: *mut core::ffi::c_void,
        n_index: i32,
        dw_new_long: isize,
    ) -> isize;
    fn GetDpiForWindow(hwnd: *mut core::ffi::c_void) -> u32;
    fn DestroyIcon(h_icon: *mut core::ffi::c_void) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut core::ffi::c_void;
}

const IMAGE_ICON: u32 = 1;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const GCLP_HICON: i32 = -14;
const GCLP_HICONSM: i32 = -34;

/// Returns true if the running executable contains embedded icon resource ID 1 (`RT_GROUP_ICON(1)`).
pub fn has_embedded_app_icon() -> bool {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let h = LoadImageW(hinst, 1usize as *const u16, IMAGE_ICON, 32, 32, 0);
        if h.is_null() {
            false
        } else {
            let _ = DestroyIcon(h);
            true
        }
    }
}

/// Applies DPI-matched `HICON` handles directly from the executable's embedded PE `RT_GROUP_ICON(1)`
/// onto BOTH the window (`WM_SETICON` for `ICON_BIG`/`ICON_SMALL`) AND window class (`GCLP_HICON`/`GCLP_HICONSM`).
/// Note: Intentionally does NOT call `SetCurrentProcessExplicitAppUserModelID` for portable raw EXEs,
/// because Windows 11 Explorer falls back to the generic white window icon when an explicit AUMID has no
/// matching registered Start Menu shortcut.
pub fn apply_native_window_icons(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let h = hwnd as *mut core::ffi::c_void;
        let dpi = GetDpiForWindow(h).max(96);
        let big_sz: i32 = if dpi >= 144 { 64 } else { 48 };
        let sm_sz: i32 = if dpi >= 144 { 32 } else { 16 };
        let h_big = LoadImageW(hinst, 1usize as *const u16, IMAGE_ICON, big_sz, big_sz, 0);
        let h_sm = LoadImageW(hinst, 1usize as *const u16, IMAGE_ICON, sm_sz, sm_sz, 0);
        let mut applied = false;
        if !h_big.is_null() {
            let _ = SetClassLongPtrW(h, GCLP_HICON, h_big as isize);
            let _ = SendMessageW(h, WM_SETICON, ICON_BIG, h_big as isize);
            applied = true;
        }
        if !h_sm.is_null() {
            let _ = SetClassLongPtrW(h, GCLP_HICONSM, h_sm as isize);
            let _ = SendMessageW(h, WM_SETICON, ICON_SMALL, h_sm as isize);
            applied = true;
        }
        applied
    }
}

const ERROR_ALREADY_EXISTS: u32 = 183;
const CSIDL_DESKTOPDIRECTORY: i32 = 0x0010;

/// Single-instance mutex guard (`Local\TidyDriveGlassSingleton`). Returns `None` if another instance holds it.
pub fn acquire_single_instance_mutex() -> Option<isize> {
    let w = to_wide_null(r"Local\TidyDriveGlassSingleton");
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, w.as_ptr()) };
    if h.is_null() {
        return if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS { None } else { Some(0) };
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(h) };
        None
    } else {
        Some(h as isize)
    }
}

pub fn show_message_box(title: &str, body: &str, is_error: bool) {
    let wt = to_wide_null(title);
    let wb = to_wide_null(body);
    let flags = if is_error { 0x10 } else { 0x40 }; // MB_ICONERROR | MB_ICONINFORMATION
    unsafe {
        let _ = MessageBoxW(std::ptr::null_mut(), wb.as_ptr(), wt.as_ptr(), flags);
    }
}

pub fn resolve_desktop_dir() -> PathBuf {
    let mut buf = [0u16; 320];
    let hr = unsafe { SHGetFolderPathW(std::ptr::null_mut(), CSIDL_DESKTOPDIRECTORY, std::ptr::null_mut(), 0, buf.as_mut_ptr()) };
    if hr == 0 {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let p = PathBuf::from(String::from_utf16_lossy(&buf[..end]));
        if p.is_dir() {
            return p;
        }
    }
    let profile = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\".into());
    let desktop = PathBuf::from(&profile).join("Desktop");
    if desktop.is_dir() { desktop } else { PathBuf::from(profile) }
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut core::ffi::c_void, dw_coinit: u32) -> i32;
    fn CoUninitialize();
    fn CoTaskMemFree(pv: *mut core::ffi::c_void);
    fn CoCreateInstance(
        rclsid: *const Guid,
        p_unk_outer: *mut core::ffi::c_void,
        dw_cls_context: u32,
        riid: *const Guid,
        ppv: *mut *mut core::ffi::c_void,
    ) -> i32;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn set_window_dwm_style(hwnd_isize: isize, dark: bool) {
    let hwnd = hwnd_isize as *mut core::ffi::c_void;
    let dark_val: i32 = if dark { 1 } else { 0 };
    let round_val: i32 = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            CloseClipboard();
            return None;
        }
        let max_units = (GlobalSize(handle) / 2).min(512 * 1024);
        if max_units == 0 {
            CloseClipboard();
            return None;
        }
        let ptr = GlobalLock(handle) as *const u16;
        if ptr.is_null() {
            CloseClipboard();
            return None;
        }
        let mut len = 0usize;
        while len < max_units && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(handle);
        CloseClipboard();
        if text.trim().is_empty() { None } else { Some(text) }
    }
}

pub fn write_clipboard_text(text: &str) -> bool {
    let wide = to_wide_null(text);
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
        if !ok {
            let _ = GlobalFree(hmem);
        }
        CloseClipboard();
        ok
    }
}

/// Opens the native Windows folder picker dialog (`SHBrowseForFolderW`).
pub fn browse_folder_dialog(hwnd_isize: isize, title: &str) -> Option<String> {
    const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
    const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;

    unsafe {
        let init_hr = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let mut display = [0u16; 260];
        let wtitle = to_wide_null(title);
        let mut bi = BrowseInfoW {
            hwndOwner: hwnd_isize as *mut core::ffi::c_void,
            pidlRoot: std::ptr::null(),
            pszDisplayName: display.as_mut_ptr(),
            lpszTitle: wtitle.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: std::ptr::null(),
            lParam: 0,
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&mut bi);
        let res = if !pidl.is_null() {
            let mut path_buf = [0u16; 1024];
            let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr());
            CoTaskMemFree(pidl);
            if ok != 0 {
                let end = path_buf.iter().position(|&c| c == 0).unwrap_or(0);
                let p = String::from_utf16_lossy(&path_buf[..end]).trim().to_string();
                if p.is_empty() { None } else { Some(p) }
            } else {
                None
            }
        } else {
            None
        };
        if init_hr >= 0 {
            CoUninitialize();
        }
        res
    }
}

// ─── Pure COM IShellLinkW + IPersistFile for native .lnk creation ───

/// Pure COM shortcut creation at `lnk_path` pointing to `target_exe`.
pub fn create_lnk_at(lnk_path: &Path, target_exe: &Path, work_dir: &Path, description: &str) -> Result<(), String> {
    // Exact IShellLinkW COM vtable slots (Windows SDK ShObjIdl_core.h):
    // 0 QueryInterface, 1 AddRef, 2 Release, 3 GetPath, 4 GetIDList, 5 SetIDList,
    // 6 GetDescription, 7 SetDescription, 8 GetWorkingDirectory, 9 SetWorkingDirectory,
    // 10 GetArguments, 11 SetArguments, 12 GetHotkey, 13 SetHotkey, 14 GetShowCmd, 15 SetShowCmd,
    // 16 GetIconLocation, 17 SetIconLocation, 18 SetRelativePath, 19 Resolve, 20 SetPath
    // IPersistFile:
    // 0 QueryInterface, 1 AddRef, 2 Release, 3 GetClassID, 4 IsDirty, 5 Load, 6 Save
    #[repr(C)]
    struct ComObj {
        vtbl: *const *const core::ffi::c_void,
    }
    const CLSID_SHELL_LINK: Guid = Guid { data1: 0x00021401, data2: 0x0000, data3: 0x0000, data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };
    const IID_ISHELL_LINK_W: Guid = Guid { data1: 0x000214F9, data2: 0x0000, data3: 0x0000, data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };
    const IID_IPERSIST_FILE: Guid = Guid { data1: 0x0000010B, data2: 0x0000, data3: 0x0000, data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };

    unsafe {
        let init_hr = CoInitializeEx(std::ptr::null_mut(), 0x2);
        let mut p_sl: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), 1, &IID_ISHELL_LINK_W, &mut p_sl);
        if hr < 0 || p_sl.is_null() {
            if init_hr >= 0 { CoUninitialize(); }
            return Err(format!("CoCreateInstance IShellLinkW 失败 (0x{hr:08x})"));
        }

        let sl = p_sl as *mut ComObj;
        let vt = (*sl).vtbl;
        let qi: unsafe extern "system" fn(*mut core::ffi::c_void, *const Guid, *mut *mut core::ffi::c_void) -> i32 =
            std::mem::transmute(*vt.add(0));
        let release_sl: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 =
            std::mem::transmute(*vt.add(2));
        let set_desc: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16) -> i32 =
            std::mem::transmute(*vt.add(7));
        let set_work_dir: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16) -> i32 =
            std::mem::transmute(*vt.add(9));
        let set_icon: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, i32) -> i32 =
            std::mem::transmute(*vt.add(17));
        let set_path: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16) -> i32 =
            std::mem::transmute(*vt.add(20));

        let w_exe = to_wide_null(&target_exe.to_string_lossy());
        let w_dir = to_wide_null(&work_dir.to_string_lossy());
        let w_desc = to_wide_null(description);
        let _ = set_path(p_sl, w_exe.as_ptr());
        let _ = set_work_dir(p_sl, w_dir.as_ptr());
        let _ = set_desc(p_sl, w_desc.as_ptr());
        let _ = set_icon(p_sl, w_exe.as_ptr(), 0);

        let mut p_pf: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr_pf = qi(p_sl, &IID_IPERSIST_FILE, &mut p_pf);
        let save_res = if hr_pf >= 0 && !p_pf.is_null() {
            let pf = p_pf as *mut ComObj;
            let pf_vt = (*pf).vtbl;
            let pf_release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 =
                std::mem::transmute(*pf_vt.add(2));
            let pf_save: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, i32) -> i32 =
                std::mem::transmute(*pf_vt.add(6));
            let w_lnk = to_wide_null(&lnk_path.to_string_lossy());
            let hr_s = pf_save(p_pf, w_lnk.as_ptr(), 1);
            pf_release(p_pf);
            if hr_s >= 0 { Ok(()) } else { Err(format!("IPersistFile::Save 失败 (0x{hr_s:08x})")) }
        } else {
            Err(format!("QueryInterface IPersistFile 失败 (0x{hr_pf:08x})"))
        };

        release_sl(p_sl);
        if init_hr >= 0 { CoUninitialize(); }
        save_res
    }
}

pub fn create_desktop_shortcut() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let work_dir = exe.parent().unwrap_or_else(|| Path::new(r"C:\"));
    let dir = resolve_desktop_dir();
    let lnk = dir.join("TidyDrive 磁盘轻收纳.lnk");
    if create_lnk_at(&lnk, &exe, work_dir, "TidyDrive 纯原生玻璃版 · 无黑框直启").is_ok() {
        return Ok(lnk);
    }
    // Fallback ASCII name for non-Chinese Windows code pages
    let lnk_en = dir.join("TidyDrive.lnk");
    create_lnk_at(&lnk_en, &exe, work_dir, "TidyDrive Native Liquid Glass")?;
    Ok(lnk_en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_valid_shell_link_file_without_powershell() {
        let exe = std::env::current_exe().unwrap();
        let tmp_lnk = std::env::temp_dir().join("tidydrive_shortcut_unit_test.lnk");
        let _ = std::fs::remove_file(&tmp_lnk);
        create_lnk_at(&tmp_lnk, &exe, exe.parent().unwrap(), "TidyDrive Test").expect("COM IShellLinkW ok");
        let bytes = std::fs::read(&tmp_lnk).expect("lnk readable");
        let _ = std::fs::remove_file(&tmp_lnk);
        assert!(bytes.len() > 76 && bytes[0..4] == [0x4C, 0x00, 0x00, 0x00], "valid LNK magic");
    }
}

//! Pure-Rust safe cache scanner, end-of-day sweep, redacted report, and Recycle Bin cleanup.
//!
//! Safety invariants matching Python guardrails.py:
//! - Hard-coded immutable deny-list (System32, Program Files, user roots, .git, .ssh, .gnupg)
//! - Always uses Windows SHFileOperationW with FOF_ALLOWUNDO (Recycle Bin first, never silent rm)

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::win_native;

const FO_DELETE: u32 = 0x0003;
const FOF_SILENT: u16 = 0x0004;
const FOF_NOCONFIRMATION: u16 = 0x0010;
const FOF_ALLOWUNDO: u16 = 0x0040;
const FOF_NOERRORUI: u16 = 0x0400;

#[repr(C)]
struct ShFileOpStructW {
    hwnd: *mut core::ffi::c_void,
    w_func: u32,
    p_from: *const u16,
    p_to: *const u16,
    f_flags: u16,
    f_any_operations_aborted: i32,
    h_name_mappings: *mut core::ffi::c_void,
    lpsz_progress_title: *const u16,
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut core::ffi::c_void, dw_co_init: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const ComGuid,
        p_unk_outer: *mut core::ffi::c_void,
        dw_cls_context: u32,
        riid: *const ComGuid,
        ppv: *mut *mut core::ffi::c_void,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHFileOperationW(lp_file_op: *mut ShFileOpStructW) -> i32;
    fn SHEmptyRecycleBinW(hwnd: *mut core::ffi::c_void, psz_root_path: *const u16, dw_flags: u32) -> i32;
    fn SHCreateItemFromParsingName(
        psz_path: *const u16,
        pbc: *mut core::ffi::c_void,
        riid: *const ComGuid,
        ppv: *mut *mut core::ffi::c_void,
    ) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ComGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// {3ad05575-8857-4850-9277-11b85bdb8e09}
const CLSID_FILE_OPERATION: ComGuid = ComGuid {
    data1: 0x3ad05575,
    data2: 0x8857,
    data3: 0x4850,
    data4: [0x92, 0x77, 0x11, 0xb8, 0x5b, 0xdb, 0x8e, 0x09],
};
// {947aab5f-0a5c-4c13-b4d6-4bf7836fc9f8}
const IID_IFILE_OPERATION: ComGuid = ComGuid {
    data1: 0x947aab5f,
    data2: 0x0a5c,
    data3: 0x4c13,
    data4: [0xb4, 0xd6, 0x4b, 0xf7, 0x83, 0x6f, 0xc9, 0xf8],
};
// {43826d1e-e718-42ee-bc55-a1e261c37bfe}
const IID_ISHELL_ITEM: ComGuid = ComGuid {
    data1: 0x43826d1e,
    data2: 0xe718,
    data3: 0x42ee,
    data4: [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
};

#[repr(C)]
struct IFileOperationVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
    advise: usize,
    unadvise: usize,
    set_operation_flags: unsafe extern "system" fn(*mut core::ffi::c_void, u32) -> i32,
    _slots_6_to_17: [usize; 12],
    delete_item: unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, *mut core::ffi::c_void) -> i32,
    delete_items: usize,
    new_item: usize,
    perform_operations: unsafe extern "system" fn(*mut core::ffi::c_void) -> i32,
    get_any_operations_aborted: unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> i32,
}

#[repr(C)]
struct IShellItemVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
}

#[repr(C)]
struct ComInterface {
    vtbl: *const IFileOperationVtbl,
}

#[repr(C)]
struct ShellItemInterface {
    vtbl: *const IShellItemVtbl,
}

const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
const FOFX_EARLYFAILURE: u32 = 0x0010_0000;
const FOFX_ADDUNDORECORD: u32 = 0x2000_0000;

#[repr(C)]
struct ByHandleFileInfo {
    dw_file_attributes: u32,
    ft_creation_time: [u32; 2],
    ft_last_access_time: [u32; 2],
    ft_last_write_time: [u32; 2],
    dw_volume_serial_number: u32,
    n_file_size_high: u32,
    n_file_size_low: u32,
    n_number_of_links: u32,
    n_file_index_high: u32,
    n_file_index_low: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
    fn GetLongPathNameW(lpsz_short_path: *const u16, lpsz_long_path: *mut u16, cch_buffer: u32) -> u32;
    fn GetShortPathNameW(lpsz_long_path: *const u16, lpsz_short_path: *mut u16, cch_buffer: u32) -> u32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const core::ffi::c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut core::ffi::c_void,
    ) -> *mut core::ffi::c_void;
    fn GetFileInformationByHandle(h_file: *mut core::ffi::c_void, lp_info: *mut ByHandleFileInfo) -> i32;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
    fn GetVolumeNameForVolumeMountPointW(
        lpsz_volume_mount_point: *const u16,
        lpsz_volume_name: *mut u16,
        cch_buffer_length: u32,
    ) -> i32;
}

#[allow(dead_code)]
pub fn empty_recycle_bin_for(drive: Option<&str>) -> Result<(), String> {
    // SHERB_NOCONFIRMATION (1) | SHERB_NOPROGRESSUI (2) | SHERB_NOSOUND (4) = 7
    let wide_drv: Option<Vec<u16>> = drive.and_then(|d| {
        let trimmed = d.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
        if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.ends_with(':') {
            Some(OsStr::new(&format!("{trimmed}\\")).encode_wide().chain(std::iter::once(0)).collect())
        } else {
            None
        }
    });
    let ptr = wide_drv.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null());
    let hr = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), ptr, 7) };
    if hr == 0 {
        Ok(())
    } else if let Some(rb) = win_native::query_recycle_bin(drive) {
        if rb.items == 0 {
            Ok(())
        } else {
            Err(format!("未能清空回收站：可能有文件正被其他程序占用，或权限不足（错误码 0x{hr:08x}）。可先点「打开回收站」手动查看。"))
        }
    } else {
        Err(format!("未能清空回收站：请确认文件未被占用后重试（错误码 0x{hr:08x}）。"))
    }
}

pub fn empty_recycle_bin() -> Result<(), String> {
    empty_recycle_bin_for(None)
}

pub struct CacheSpec {
    pub id: &'static str,
    pub category: &'static str,
    pub name: &'static str,
    pub env_base: &'static str,
    pub rel: &'static str,
    pub risk: &'static str,
    pub action: &'static str,
    pub reason: &'static str,
}

pub const CACHE_SPECS: &[CacheSpec] = &[
    CacheSpec {
        id: "win_user_temp",
        category: "system",
        name: "用户临时目录 (AppData\\Local\\Temp)",
        env_base: "LOCALAPPDATA",
        rel: "Temp",
        risk: "L1",
        action: "clean_children",
        reason: "Windows 与应用临时解压/缓存文件，正在占用的自动跳过",
    },
    CacheSpec {
        id: "win_system_temp",
        category: "system",
        name: "系统临时目录 (Windows\\Temp)",
        env_base: "NONE",
        rel: r"C:\Windows\Temp",
        risk: "L1",
        action: "clean_children",
        reason: "系统服务临时文件，清理时自动跳过当前被占用的文件",
    },
    CacheSpec {
        id: "win_d3d_cache",
        category: "system",
        name: "DirectX 着色器缓存 (D3DSCache)",
        env_base: "LOCALAPPDATA",
        rel: "D3DSCache",
        risk: "L1",
        action: "clean_children",
        reason: "系统与游戏编译的图形着色器缓存，清理后按需自动再生",
    },
    CacheSpec {
        id: "win_nvidia_dxcache",
        category: "system",
        name: "NVIDIA DX 着色器缓存",
        env_base: "LOCALAPPDATA",
        rel: r"NVIDIA\DXCache",
        risk: "L1",
        action: "clean_children",
        reason: "显卡 DirectX 着色器缓存，清理安全（正在运行条目自动跳过）",
    },
    CacheSpec {
        id: "win_nvidia_glcache",
        category: "system",
        name: "NVIDIA OpenGL 缓存",
        env_base: "LOCALAPPDATA",
        rel: r"NVIDIA\GLCache",
        risk: "L1",
        action: "clean_children",
        reason: "显卡 OpenGL 着色器编译缓存，可安全清理",
    },
    CacheSpec {
        id: "win_crash_dumps",
        category: "system",
        name: "应用崩溃转储文件 (CrashDumps)",
        env_base: "LOCALAPPDATA",
        rel: "CrashDumps",
        risk: "L1",
        action: "clean_children",
        reason: "软件闪退时生成的大体积 .dmp 故障转储文件，通常可放心清理",
    },
    CacheSpec {
        id: "win_update_download",
        category: "system",
        name: "Windows 更新下载缓存",
        env_base: "NONE",
        rel: r"C:\Windows\SoftwareDistribution\Download",
        risk: "L2",
        action: "clean_children",
        reason: "历史 Windows Update 安装包缓存；确认当前未在更新系统后清理",
    },
    CacheSpec {
        id: "win_minidump",
        category: "system",
        name: "系统崩溃转储 (Minidump)",
        env_base: "NONE",
        rel: r"C:\Windows\Minidump",
        risk: "L1",
        action: "clean_children",
        reason: "历史蓝屏/崩溃小转储日志，排查完故障后可清理",
    },
    CacheSpec {
        id: "lark_aha_cache",
        category: "app",
        name: "飞书本地资源缓存 (LarkShell\\aha)",
        env_base: "APPDATA",
        rel: r"LarkShell\aha",
        risk: "L1",
        action: "clean_children",
        reason: "飞书静态/图片/富文本离线缓存，清理不丢聊天记录",
    },
    CacheSpec {
        id: "quark_cache",
        category: "app",
        name: "夸克浏览器媒体与网页缓存",
        env_base: "LOCALAPPDATA",
        rel: r"Quark\User Data\Default\Cache",
        risk: "L1",
        action: "clean_children",
        reason: "仅清理纯 Cache 子目录，严格保留书签、扩展与账号登录态",
    },
    CacheSpec {
        id: "quark_code_cache",
        category: "app",
        name: "夸克浏览器 JS 编译缓存 (Code Cache)",
        env_base: "LOCALAPPDATA",
        rel: r"Quark\User Data\Default\Code Cache",
        risk: "L1",
        action: "clean_children",
        reason: "可再生 V8 字节码缓存，不影响登录状态与书签",
    },
    CacheSpec {
        id: "quark_sw_cache",
        category: "app",
        name: "夸克浏览器离线脚本缓存 (CacheStorage)",
        env_base: "LOCALAPPDATA",
        rel: r"Quark\User Data\Default\Service Worker\CacheStorage",
        risk: "L1",
        action: "clean_children",
        reason: "网页 PWA 离线资源缓存，清理不影响登录状态与收藏夹",
    },
    CacheSpec {
        id: "jianying_log",
        category: "app",
        name: "剪映运行日志 (JianyingPro Log)",
        env_base: "LOCALAPPDATA",
        rel: r"JianyingPro\User Data\Log",
        risk: "L1",
        action: "clean_children",
        reason: "剪映历史运行日志，不动工程草稿 Projects",
    },
    CacheSpec {
        id: "jianying_cache",
        category: "app",
        name: "剪映解码与代理缓存 (JianyingPro Cache)",
        env_base: "LOCALAPPDATA",
        rel: r"JianyingPro\User Data\Cache",
        risk: "L1",
        action: "clean_children",
        reason: "波形与缩略图解码缓存，可由工程重新生成，不影响草稿正文",
    },
    CacheSpec {
        id: "adobe_media_cache",
        category: "app",
        name: "Adobe 媒体缓存",
        env_base: "APPDATA",
        rel: r"Adobe\Common\Media Cache Files",
        risk: "L1",
        action: "clean_children",
        reason: "PR/AE 媒体预览缓存，清理不影响工程源文件",
    },
    CacheSpec {
        id: "edge_cache",
        category: "app",
        name: "Edge 浏览器缓存 (Cache_Data)",
        env_base: "LOCALAPPDATA",
        rel: r"Microsoft\Edge\User Data\Default\Cache\Cache_Data",
        risk: "L1",
        action: "clean_children",
        reason: "Edge 网页静态缓存，不触碰 Cookie 与收藏夹",
    },
    CacheSpec {
        id: "edge_code_cache",
        category: "app",
        name: "Edge JS 编译缓存 (Code Cache)",
        env_base: "LOCALAPPDATA",
        rel: r"Microsoft\Edge\User Data\Default\Code Cache",
        risk: "L1",
        action: "clean_children",
        reason: "Edge 脚本编译缓存，打开网页自动重建",
    },
    CacheSpec {
        id: "chrome_cache",
        category: "app",
        name: "Chrome 浏览器缓存 (Cache_Data)",
        env_base: "LOCALAPPDATA",
        rel: r"Google\Chrome\User Data\Default\Cache\Cache_Data",
        risk: "L1",
        action: "clean_children",
        reason: "Chrome 网页静态缓存，不触碰 Cookie 与收藏夹",
    },
    CacheSpec {
        id: "chrome_code_cache",
        category: "app",
        name: "Chrome JS 编译缓存 (Code Cache)",
        env_base: "LOCALAPPDATA",
        rel: r"Google\Chrome\User Data\Default\Code Cache",
        risk: "L1",
        action: "clean_children",
        reason: "Chrome 脚本编译缓存，不触碰登录态与书签",
    },
    CacheSpec {
        id: "downloads_old_installers",
        category: "app",
        name: "下载目录超 30 天旧安装包/压缩包",
        env_base: "USERPROFILE",
        rel: "Downloads",
        risk: "L2",
        action: "clean_old_installers",
        reason: "仅匹配超 30 天 (收工体检 7 天) 未动的 .exe/.msi/.zip/.7z/.rar/.iso 旧包，不碰文档图片",
    },
    CacheSpec {
        id: "win_hiberfil",
        category: "system",
        name: "Windows 休眠文件 (hiberfil.sys)",
        env_base: "NONE",
        rel: r"C:\hiberfil.sys",
        risk: "L3",
        action: "inspect_only",
        reason: "系统休眠保留文件（不可直接删除；如不用休眠可在管理员终端执行 powercfg -h off）",
    },
    CacheSpec {
        id: "win_old_backup",
        category: "system",
        name: "系统更新备份 (Windows.old)",
        env_base: "NONE",
        rel: r"C:\Windows.old",
        risk: "L3",
        action: "inspect_only",
        reason: "Windows 大版本升级回退备份；如不再回退建议用系统设置->存储->临时文件安全清理",
    },
    CacheSpec {
        id: "tencent_roaming_data",
        category: "migrate",
        name: "微信/QQ Roaming 数据目录",
        env_base: "APPDATA",
        rel: "Tencent",
        risk: "L3",
        action: "migrate_candidate",
        reason: "含聊天记录与接收文件，禁止删除；建议应用内清理或无损搬家",
    },
    CacheSpec {
        id: "wechat_docs_files",
        category: "migrate",
        name: "微信文档默认目录 (WeChat Files)",
        env_base: "USERPROFILE",
        rel: r"Documents\WeChat Files",
        risk: "L3",
        action: "migrate_candidate",
        reason: "存放微信收发文件与历史附件，禁止删除；建议改存数据盘或无损搬家",
    },
    CacheSpec {
        id: "xwechat_docs_files",
        category: "migrate",
        name: "新版微信数据目录 (xwechat_files)",
        env_base: "USERPROFILE",
        rel: r"Documents\xwechat_files",
        risk: "L3",
        action: "migrate_candidate",
        reason: "新版微信 PC 端数据库与附件目录，禁止删除；建议迁移至 E/F 盘",
    },
    CacheSpec {
        id: "scoop_pkg_cache",
        category: "dev",
        name: "Scoop 安装包缓存 (scoop\\cache)",
        env_base: "USERPROFILE",
        rel: r"scoop\cache",
        risk: "L1",
        action: "clean_children",
        reason: "Scoop 历史安装压缩包缓存，清理不影响已装软件运行",
    },
    CacheSpec {
        id: "vscode_cache",
        category: "dev",
        name: "VS Code 界面缓存 (Code\\Cache)",
        env_base: "APPDATA",
        rel: r"Code\Cache",
        risk: "L1",
        action: "clean_children",
        reason: "VS Code 缓存文件，不影响工作区配置、历史记录与已装插件",
    },
    CacheSpec {
        id: "vscode_cached_data",
        category: "dev",
        name: "VS Code 编译缓存 (Code\\CachedData)",
        env_base: "APPDATA",
        rel: r"Code\CachedData",
        risk: "L1",
        action: "clean_children",
        reason: "VS Code 历史版本 V8 编译缓存，可放心清理",
    },
    CacheSpec {
        id: "vscode_vsix_cache",
        category: "dev",
        name: "VS Code 旧扩展包缓存 (CachedExtensionVSIXs)",
        env_base: "APPDATA",
        rel: r"Code\CachedExtensionVSIXs",
        risk: "L1",
        action: "clean_children",
        reason: "扩展安装更新后残留的 VSIX 压缩包，删除不影响已装插件",
    },
    CacheSpec {
        id: "cursor_cache",
        category: "dev",
        name: "Cursor 缓存目录 (Cursor\\Cache)",
        env_base: "APPDATA",
        rel: r"Cursor\Cache",
        risk: "L1",
        action: "clean_children",
        reason: "Cursor 编辑器静态缓存，不影响设置与扩展",
    },
    CacheSpec {
        id: "npm_cache_local",
        category: "dev",
        name: "npm 本地下载缓存 (Local\\npm-cache)",
        env_base: "LOCALAPPDATA",
        rel: "npm-cache",
        risk: "L1",
        action: "clean_children",
        reason: "npm 包下载 tarballs 缓存，可按需重新下载",
    },
    CacheSpec {
        id: "npm_cache",
        category: "dev",
        name: "npm 漫游依赖缓存 (Roaming\\npm-cache)",
        env_base: "APPDATA",
        rel: "npm-cache",
        risk: "L1",
        action: "clean_children",
        reason: "Node.js 包下载缓存",
    },
    CacheSpec {
        id: "pnpm_store_cache",
        category: "dev",
        name: "pnpm 包存储缓存 (pnpm\\store)",
        env_base: "LOCALAPPDATA",
        rel: r"pnpm\store",
        risk: "L2",
        action: "clean_children",
        reason: "pnpm 全局硬链接包存储库，清理后下次 install 重新拉取",
    },
    CacheSpec {
        id: "playwright_browsers",
        category: "dev",
        name: "Playwright 浏览器内核缓存 (ms-playwright)",
        env_base: "LOCALAPPDATA",
        rel: "ms-playwright",
        risk: "L2",
        action: "clean_children",
        reason: "自动化测试多版本浏览器内核缓存（通常数 GB），不跑测试可清理",
    },
    CacheSpec {
        id: "uv_cache",
        category: "dev",
        name: "uv Python 包缓存 (Local\\uv\\cache)",
        env_base: "LOCALAPPDATA",
        rel: r"uv\cache",
        risk: "L1",
        action: "clean_children",
        reason: "uv 解压与 wheel 缓存；推荐配合 UV_CACHE_DIR 重定向到数据盘",
    },
    CacheSpec {
        id: "pip_cache",
        category: "dev",
        name: "pip 下载缓存 (Local\\pip\\Cache)",
        env_base: "LOCALAPPDATA",
        rel: r"pip\Cache",
        risk: "L1",
        action: "clean_children",
        reason: "pip wheel 与 http 缓存，删除不影响已安装 Python 环境",
    },
    CacheSpec {
        id: "huggingface_hub_cache",
        category: "migrate",
        name: "Hugging Face 模型仓库缓存",
        env_base: "USERPROFILE",
        rel: r".cache\huggingface\hub",
        risk: "L2",
        action: "migrate_candidate",
        reason: "本地大模型权重体积较大，建议核对后删除或设 HF_HOME 迁至数据盘",
    },
    CacheSpec {
        id: "ollama_models",
        category: "migrate",
        name: "Ollama 本地模型目录 (.ollama\\models)",
        env_base: "USERPROFILE",
        rel: r".ollama\models",
        risk: "L2",
        action: "migrate_candidate",
        reason: "Ollama 模型权重，建议设置 OLLAMA_MODELS 迁移到独立数据盘",
    },
    CacheSpec {
        id: "app_upgrade_leftovers",
        category: "dev",
        name: "用户目录软件升级残留 (*.new*)",
        env_base: "LOCALAPPDATA",
        rel: "Programs",
        risk: "L2",
        action: "clean_glob",
        reason: "桌面应用更新后遗留的 *.new* 旧解包目录/文件，确认新版正常后可清理",
    },
    CacheSpec {
        id: "c_appdata_ollama_app",
        category: "migrate",
        name: "Ollama C 盘程序目录",
        env_base: "LOCALAPPDATA",
        rel: r"Programs\Ollama",
        risk: "L3",
        action: "migrate_candidate",
        reason: "位于 C 盘用户目录的程序本体，可评估无损迁往独立数据盘",
    },
    CacheSpec {
        id: "c_appdata_claude",
        category: "migrate",
        name: "Claude 桌面版 C 盘目录",
        env_base: "LOCALAPPDATA",
        rel: "AnthropicClaude",
        risk: "L3",
        action: "migrate_candidate",
        reason: "Electron 客户端位于 C 盘 LocalAppData，可评估无损迁移",
    },
    CacheSpec {
        id: "c_appdata_postman",
        category: "migrate",
        name: "Postman C 盘目录",
        env_base: "LOCALAPPDATA",
        rel: "Postman",
        risk: "L3",
        action: "migrate_candidate",
        reason: "位于 C 盘的 Electron 客户端，可评估无损迁移至独立数据盘",
    },
];

pub fn resolve_cache_spec_path(spec: &CacheSpec) -> Option<PathBuf> {
    if spec.env_base == "NONE" {
        Some(PathBuf::from(spec.rel))
    } else {
        std::env::var(spec.env_base).ok().map(|b| PathBuf::from(b).join(spec.rel))
    }
}

pub fn is_aged_installer_file(path: &Path, cutoff_ts: u64) -> bool {
    if !path.is_file() {
        return false;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if !matches!(ext.as_str(), "exe" | "msi" | "msix" | "msixbundle" | "cab" | "zip" | "7z" | "rar" | "iso") {
        return false;
    }
    let mt = path
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX);
    mt <= cutoff_ts
}

pub fn is_new_leftover_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_lowercase().contains(".new"))
        .unwrap_or(false)
}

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

fn has_dir_segment(norm_trimmed: &str, seg: &str) -> bool {
    let mid = format!("\\{seg}\\");
    let end = format!("\\{seg}");
    norm_trimmed.contains(&mid) || norm_trimmed.ends_with(&end)
}

fn resolve_long_win_path(raw: &str) -> String {
    let probe_once = |s: &str| -> Option<String> {
        let w: Vec<u16> = OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect();
        let mut buf = vec![0u16; 512];
        let mut n = unsafe { GetLongPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n as usize >= buf.len() {
            buf.resize(n as usize + 16, 0);
            n = unsafe { GetLongPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        }
        if n > 0 && (n as usize) < buf.len() {
            Some(String::from_utf16_lossy(&buf[..n as usize]))
        } else {
            None
        }
    };
    if let Some(d) = probe_once(raw) {
        return d;
    }
    if raw.contains('~') {
        let parts: Vec<&str> = raw.split('\\').collect();
        for idx in (1..parts.len()).rev() {
            let prefix = parts[..idx].join("\\");
            let probe = if prefix.ends_with(':') { format!("{prefix}\\") } else { prefix };
            if let Some(rp) = probe_once(&probe) {
                let tail = parts[idx..].join("\\");
                return if tail.is_empty() { rp } else { format!("{}\\{tail}", rp.trim_end_matches('\\')) };
            }
        }
    }
    raw.to_string()
}

fn map_local_admin_share(s: &str) -> Option<String> {
    let lower = s.to_lowercase();
    for host in [r"\\localhost\", r"\\127.0.0.1\"] {
        if let Some(rest) = lower.strip_prefix(host) {
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b'$' {
                let drv = s[host.len()..host.len() + 1].to_string();
                let tail = &s[host.len() + 2..];
                return Some(format!("{drv}:{tail}"));
            }
        }
    }
    None
}

fn fold_lexical_dots(s: &str) -> String {
    let is_unc = s.starts_with(r"\\");
    let (prefix, rest) = if is_unc {
        (r"\\".to_string(), s.trim_start_matches('\\'))
    } else if s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
        (s[..2].to_string(), s[2..].trim_start_matches('\\'))
    } else {
        (String::new(), s)
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if !stack.is_empty() && !(is_unc && stack.len() <= 2) {
                stack.pop();
            }
            continue;
        }
        stack.push(seg.trim_end_matches(['.', ' ']));
    }
    if prefix.is_empty() {
        stack.join("\\")
    } else if is_unc {
        format!("{prefix}{}", stack.join("\\"))
    } else {
        format!("{prefix}\\{}", stack.join("\\"))
    }
}

pub fn has_ads_or_dos_device_name(raw: &str) -> bool {
    let s = raw.trim().replace('/', "\\");
    let after_prefix = if let Some(rest) = s.strip_prefix(r"\\?\UNC\").or_else(|| s.strip_prefix(r"\\?\unc\")) {
        rest
    } else if let Some(rest) = s.strip_prefix(r"\\?\").or_else(|| s.strip_prefix(r"\\.\")) {
        rest
    } else {
        &s
    };
    // Check Alternate Data Stream (`:` after drive prefix)
    let body = if after_prefix.len() >= 2
        && after_prefix.as_bytes()[0].is_ascii_alphabetic()
        && after_prefix.as_bytes()[1] == b':'
    {
        &after_prefix[2..]
    } else {
        after_prefix
    };
    if body.contains(':') {
        return true;
    }
    for seg in body.split('\\') {
        let base = seg.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
        if matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL"
                | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
                | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
        ) {
            return true;
        }
    }
    false
}

pub fn normalize_win_path_strict(path: &Path) -> String {
    let mut s = path.to_string_lossy().trim().replace('/', "\\");
    if s.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\")) {
        s = format!(r"\\{}", &s[8..]);
    } else if s.get(..4).is_some_and(|p| p == r"\\?\" || p == r"\\.\") {
        let rest = &s[4..];
        let rl = rest.to_ascii_lowercase();
        if !rl.starts_with("volume{") && !rl.starts_with("globalroot\\") {
            s = rest.to_string();
        }
    }
    if let Some(mapped) = map_local_admin_share(&s) {
        s = mapped;
    }
    // Fold `.`/`..` and strip trailing dots/spaces on segments
    s = fold_lexical_dots(&s);
    if s.contains('~') {
        s = resolve_long_win_path(&s);
    }
    s.to_lowercase()
}

pub fn prepare_recycle_path(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    if s.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\")) {
        s = format!(r"\\{}", &s[8..]);
    } else if s.get(..4).is_some_and(|p| p == r"\\?\" || p == r"\\.\") {
        let rest = &s[4..];
        let rl = rest.to_ascii_lowercase();
        if !rl.starts_with("volume{") && !rl.starts_with("globalroot\\") {
            s = rest.to_string();
        }
    }
    if let Some(mapped) = map_local_admin_share(&s) {
        s = mapped;
    }
    let utf16_len = s.encode_utf16().count();
    if utf16_len >= 248 {
        let w: Vec<u16> = OsStr::new(&s).encode_wide().chain(std::iter::once(0)).collect();
        let mut buf = vec![0u16; 512];
        let mut n = unsafe { GetShortPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n as usize >= buf.len() {
            buf.resize(n as usize + 16, 0);
            n = unsafe { GetShortPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        }
        if n > 0 && (n as usize) < buf.len() {
            return String::from_utf16_lossy(&buf[..n as usize]);
        }
    }
    s
}

/// Checks `FILE_ATTRIBUTE_REPARSE_POINT` via Win32 `GetFileAttributesW` (detects NTFS Junctions
/// accurately, unlike `std::fs::FileType::is_symlink()` which returns false for mount points).
pub fn is_reparse_point_attr(path: &Path) -> bool {
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs != INVALID_FILE_ATTRIBUTES {
        return (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    }
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .map(|m| (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
        .unwrap_or(false)
}

#[allow(dead_code)]
pub fn is_reparse_point_path(path: &Path) -> bool {
    is_reparse_point_attr(path)
}

pub fn contains_nested_reparse_point(root: &Path) -> bool {
    if is_reparse_point_attr(root) {
        return true;
    }
    let Ok(rm) = std::fs::symlink_metadata(root) else {
        return true; // Fail-closed on unreadable root
    };
    if !rm.is_dir() {
        return false;
    }
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        if visited >= 25_000 {
            return true; // Fail-closed when too deep/large to verify safely
        }
        let Ok(rd) = std::fs::read_dir(&cur) else {
            return true; // Fail-closed on unreadable subdirectory
        };
        for ent in rd {
            let Ok(ent) = ent else {
                return true;
            };
            visited += 1;
            if visited >= 25_000 {
                return true;
            }
            let cp = ent.path();
            if is_reparse_point_attr(&cp) {
                return true;
            }
            if ent.file_type().is_ok_and(|ft| ft.is_dir()) {
                stack.push(cp);
            }
        }
    }
    false
}

fn is_under_drive_prefix(trimmed: &str, suffix: &str) -> bool {
    if trimmed.len() >= 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
        trimmed[2..].starts_with(suffix)
    } else {
        false
    }
}

fn is_core_system_blocked(trimmed: &str) -> bool {
    // Reject non-canonical, relative, drive-relative, UNC, Volume{guid}, or GLOBALROOT paths.
    if trimmed.len() <= 3
        || trimmed.starts_with(r"\\")
        || !trimmed.as_bytes()[0].is_ascii_alphabetic()
        || trimmed.as_bytes()[1] != b':'
        || trimmed.as_bytes()[2] != b'\\'
    {
        return true;
    }
    if trimmed.contains(r"\..\") || trimmed.ends_with(r"\..") {
        return true;
    }
    if trimmed.len() == 10 && trimmed.ends_with(":\\windows") {
        return true;
    }
    let drive_prefixes = [
        "\\windows\\system32",
        "\\windows\\syswow64",
        "\\windows\\winsxs",
        "\\windows\\boot",
        "\\windows\\servicing",
        "\\windows\\fonts",
        "\\windows\\installer",
        "\\windows\\inf",
        "\\program files\\",
        "\\program files (x86)\\",
        "\\programdata\\microsoft\\",
        "\\recovery\\",
        "\\$recycle.bin\\",
        "\\system volume information",
    ];
    if drive_prefixes.iter().any(|tok| is_under_drive_prefix(trimmed, tok)) {
        return true;
    }
    let exact_drive_dirs = [
        "\\users",
        "\\programdata",
        "\\program files",
        "\\program files (x86)",
        "\\programdata\\microsoft",
        "\\recovery",
        "\\$recycle.bin",
        "\\pagefile.sys",
        "\\hiberfil.sys",
        "\\swapfile.sys",
    ];
    if exact_drive_dirs.iter().any(|tok| trimmed.len() >= 2 && &trimmed[2..] == *tok) {
        return true;
    }
    if [".git", ".ssh", ".gnupg", ".gemini", ".tidydrive_quarantine"]
        .iter()
        .any(|seg| has_dir_segment(trimmed, seg))
    {
        return true;
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = profile.to_lowercase().replace('/', "\\");
        let p = p.trim_end_matches('\\');
        if trimmed == p
            || trimmed == format!("{p}\\desktop")
            || trimmed == format!("{p}\\appdata")
            || trimmed == format!("{p}\\appdata\\local")
            || trimmed == format!("{p}\\appdata\\roaming")
            || trimmed == format!("{p}\\appdata\\locallow")
        {
            return true;
        }
    }
    false
}

/// Checks whether `path` equals, lies inside, or is an ancestor containing any `L3` rule root.
pub fn is_l3_protected_path(path: &Path) -> bool {
    let norm = normalize_win_path_strict(path);
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.is_empty() {
        return false;
    }
    let mut targets = vec![trimmed.to_string()];
    if is_reparse_point_attr(path) {
        if let Ok(t) = std::fs::read_link(path) {
            let tn = normalize_win_path_strict(&t);
            let tt = tn.trim_end_matches('\\').to_string();
            if !tt.is_empty() {
                targets.push(tt);
            }
        }
    }
    for spec in CACHE_SPECS.iter().filter(|s| s.risk == "L3") {
        let Some(rp) = resolve_cache_spec_path(spec) else { continue; };
        let r_norm = normalize_win_path_strict(&rp);
        let r_trim = r_norm.trim_end_matches('\\');
        if r_trim.is_empty() {
            continue;
        }
        for cur in &targets {
            if cur == r_trim
                || cur.starts_with(&format!("{r_trim}\\"))
                || r_trim.starts_with(&format!("{cur}\\"))
            {
                return true;
            }
        }
    }
    false
}

/// Safe for lossless NTFS Junction migration (allows user profile subdirs like Downloads/Documents/Videos/Pictures
/// and L3 app data directories, while still hard-blocking Windows/ProgramFiles/Desktop/USERPROFILE/.git/.ssh).
#[allow(dead_code)]
pub fn is_safe_for_migration(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() {
        return false;
    }
    let norm = normalize_win_path_strict(path);
    let trimmed = norm.trim_end_matches('\\');
    !is_core_system_blocked(trimmed)
}

pub fn is_safe_to_recycle(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() || has_ads_or_dos_device_name(&raw) {
        return false;
    }
    let norm = normalize_win_path_strict(path);
    let trimmed = norm.trim_end_matches('\\');
    if is_core_system_blocked(trimmed) {
        return false;
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = profile.to_lowercase().replace('/', "\\");
        let p = p.trim_end_matches('\\');
        if trimmed == format!("{p}\\documents")
            || trimmed == format!("{p}\\downloads")
            || trimmed == format!("{p}\\pictures")
            || trimmed == format!("{p}\\videos")
            || trimmed == format!("{p}\\music")
        {
            return false;
        }
    }
    if is_l3_protected_path(path) {
        return false;
    }
    true
}

#[derive(Debug, Clone)]
pub struct CleanupItem {
    pub path: String,
    pub action: String,
}

#[derive(Debug, Clone)]
pub struct CleanupOutcome {
    pub moved_count: usize,
    pub recycled_bytes: u64,
    pub skipped: Vec<(String, String)>,
    pub item_delta: i64,
    pub byte_delta: i64,
    pub recycle_verified: bool,
    pub volume_free_deltas: Vec<(String, i64)>,
}

/// Returns true for un-hydrated OneDrive/iCloud On-Demand cloud placeholder files.
pub fn is_cloud_placeholder(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    const MASK: u32 = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    std::fs::symlink_metadata(path)
        .map(|m| (m.file_attributes() & MASK) != 0)
        .unwrap_or(false)
}

pub fn is_safe_with_exclusions(path: &Path, exclusions: &[String]) -> bool {
    if !is_safe_to_recycle(path) || is_cloud_placeholder(path) {
        return false;
    }
    !hits_user_exclusions(path, exclusions)
}

pub fn hits_user_exclusions(path: &Path, exclusions: &[String]) -> bool {
    let norm = normalize_win_path_strict(path);
    let trimmed = norm.trim_end_matches('\\');
    for ex in exclusions {
        let ex_n = normalize_win_path_strict(Path::new(ex));
        let ex_t = ex_n.trim_end_matches('\\');
        if !ex_t.is_empty() && (trimmed == ex_t || trimmed.starts_with(&format!("{ex_t}\\"))) {
            return true;
        }
    }
    false
}

pub fn contains_excluded_descendant(dir: &Path, exclusions: &[String]) -> bool {
    let norm = normalize_win_path_strict(dir);
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.is_empty() {
        return false;
    }
    let prefix = format!("{trimmed}\\");
    for ex in exclusions {
        let ex_n = normalize_win_path_strict(Path::new(ex));
        let ex_t = ex_n.trim_end_matches('\\');
        if !ex_t.is_empty() && ex_t.starts_with(&prefix) {
            return true;
        }
    }
    false
}

pub fn is_safe_cache_entry(path: &Path, action: &str, exclusions: &[String]) -> bool {
    if hits_user_exclusions(path, exclusions) {
        return false;
    }
    match action {
        // Inspection-only, migration candidates, and constrained child globs/installers never delete `path` itself
        "inspect_only" | "migrate_candidate" | "clean_old_installers" | "clean_old_installers_7" | "clean_glob" => true,
        _ => is_safe_to_recycle(path) && !is_cloud_placeholder(path),
    }
}

#[derive(Debug, Clone)]
pub struct RecyclePolicy {
    pub drive: String,
    pub nuke_on_delete: bool,
    pub max_capacity_mb: u32,
}

fn volume_guid_key_for_drive(drive: &str) -> Option<String> {
    let d = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    if d.len() != 2 || !d.ends_with(':') {
        return None;
    }
    let mp: Vec<u16> = OsStr::new(&format!("{d}\\")).encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 128];
    let ok = unsafe { GetVolumeNameForVolumeMountPointW(mp.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf);
    let start = s.find('{')?;
    let end = s.find('}')?;
    Some(s[start..=end].to_lowercase())
}

fn query_reg_dword(root: windows_sys::Win32::System::Registry::HKEY, subkey: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_DWORD,
    };
    let wk: Vec<u16> = OsStr::new(subkey).encode_wide().chain(std::iter::once(0)).collect();
    let mut hsub: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(root, wk.as_ptr(), 0, KEY_READ, &mut hsub) } != 0 {
        return None;
    }
    let mut dtype = 0u32;
    let mut val = 0u32;
    let mut sz = 4u32;
    let wn: Vec<u16> = OsStr::new(value).encode_wide().chain(std::iter::once(0)).collect();
    let ok = unsafe {
        RegQueryValueExW(
            hsub,
            wn.as_ptr(),
            std::ptr::null(),
            &mut dtype,
            &mut val as *mut u32 as *mut u8,
            &mut sz,
        )
    } == 0
        && dtype == REG_DWORD;
    unsafe { RegCloseKey(hsub) };
    if ok { Some(val) } else { None }
}

/// Inspects Windows Recycle Bin policies: Explorer `NoRecycleFiles` GPO (HKCU/HKLM),
/// global `BitBucket\NukeOnDelete`, and per-volume `BitBucket\Volume\{GUID}` limits.
pub fn inspect_recycle_bin_policy(drives: &[String]) -> Vec<RecyclePolicy> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let gpo_no_recycle = query_reg_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
        "NoRecycleFiles",
    )
    .unwrap_or(0)
        != 0
        || query_reg_dword(
            HKEY_LOCAL_MACHINE,
            r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            "NoRecycleFiles",
        )
        .unwrap_or(0)
            != 0;
    let global_nuke = query_reg_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket",
        "NukeOnDelete",
    )
    .unwrap_or(0)
        != 0;

    let mut policies = Vec::with_capacity(drives.len());
    for d in drives {
        let mut pol = RecyclePolicy {
            drive: d.to_uppercase(),
            nuke_on_delete: gpo_no_recycle || global_nuke,
            max_capacity_mb: 0,
        };
        if let Some(guid) = volume_guid_key_for_drive(d) {
            let key_path = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{guid}");
            if let Some(v) = query_reg_dword(HKEY_CURRENT_USER, &key_path, "NukeOnDelete") {
                pol.nuke_on_delete = gpo_no_recycle || v != 0;
            }
            if let Some(m) = query_reg_dword(HKEY_CURRENT_USER, &key_path, "MaxCapacity") {
                pol.max_capacity_mb = m;
            }
        }
        policies.push(pol);
    }
    policies
}

fn measure_target_bytes(path: &Path) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(meta) if meta.is_dir() => win_native::measure_dir_fast(path, 50_000).total_bytes,
        _ => 0,
    }
}

fn check_recycle_policy_capacity(raw: &str, est_bytes: u64) -> Result<(), String> {
    let norm = normalize_win_path_strict(Path::new(raw));
    if norm.len() >= 3 && norm.as_bytes()[0].is_ascii_alphabetic() && norm.as_bytes()[1] == b':' {
        let drv = norm[..2].to_uppercase();
        if !win_native::list_fixed_drives().iter().any(|d| d.eq_ignore_ascii_case(&drv)) {
            return Err(format!("{drv} 不是本机固定硬盘（U 盘/网络盘可能无回收站，为防永久抹除已拦截）"));
        }
        if let Some(pol) = inspect_recycle_bin_policy(&[drv.clone()]).into_iter().next() {
            if pol.nuke_on_delete {
                return Err(format!("{drv} 盘回收站已设为「直接删除不经回收站」，为防永久抹除已拦截"));
            }
            if pol.max_capacity_mb > 0 {
                let cap_bytes = (pol.max_capacity_mb as u64).saturating_mul(1024 * 1024);
                if est_bytes > cap_bytes {
                    return Err(format!(
                        "目标大小超出 {drv} 盘回收站上限（{} MB），系统会跳过回收站直接抹除，已安全拦截",
                        pol.max_capacity_mb
                    ));
                }
                if let Some(cur) = win_native::query_recycle_bin(Some(&drv)) {
                    if cur.bytes.saturating_add(est_bytes) > cap_bytes {
                        let used_mb = cur.bytes / (1024 * 1024);
                        let add_mb = est_bytes / (1024 * 1024);
                        return Err(format!(
                            "{drv} 盘回收站已占 {used_mb} MB + 本次 {add_mb} MB 超出上限 {} MB（可能挤掉旧回收站项目），请先核对或清理回收站",
                            pol.max_capacity_mb
                        ));
                    }
                }
            }
        }
    } else {
        return Err("仅允许回收本机固定盘符路径".into());
    }
    Ok(())
}

/// Execution-layer hard guard blocking Recycle deletion of game libraries, Unity/Unreal asset packs,
/// WindowsApps, and per-user Program dirs (kept separate from `is_safe_to_recycle` so lossless migration
/// of Steam/app folders remains allowed).
pub fn is_game_or_program_asset_blocked(path: &Path) -> bool {
    let low = normalize_win_path_strict(path);
    const TOKENS: &[&str] = &[
        "\\steamlibrary\\",
        "\\steamapps\\common\\",
        "\\epic games\\",
        "\\wegameapps\\",
        "\\wegame\\",
        "\\riot games\\",
        "\\battle.net\\",
        "\\ubisoft game launcher\\",
        "\\gog galaxy\\games\\",
        "\\origin games\\",
        "\\ea games\\",
        "\\xboxgames\\",
        "_data\\streamingassets\\",
        "_data\\resources",
        "\\windowsapps\\",
        "\\appdata\\local\\programs\\",
    ];
    TOKENS.iter().any(|t| low.contains(t))
}

/// Checks if COM `IFileOperation` can be instantiated on this thread (zero filesystem mutation).
#[cfg(test)]
fn probe_ifileoperation_available() -> bool {
    unsafe {
        let hr_co = CoInitializeEx(std::ptr::null_mut(), 0x2 | 0x4);
        let need_uninit = hr_co == 0 || hr_co == 1;
        let mut p_op: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(&CLSID_FILE_OPERATION, std::ptr::null_mut(), 23, &IID_IFILE_OPERATION, &mut p_op);
        let ok = hr >= 0 && !p_op.is_null();
        if ok {
            let vtbl = (*(p_op as *const ComInterface)).vtbl;
            ((*vtbl).release)(p_op);
        }
        if need_uninit { CoUninitialize(); }
        ok
    }
}

/// Modern Windows 8+ COM Recycle Bin deletion via `IFileOperation` + `FOFX_RECYCLEONDELETE`
/// (strict Recycle semantics, better long-path & error handling than legacy `SHFileOperationW`).
/// Returns `None` if COM `IFileOperation` is unavailable so caller can safely fall back.
fn try_recycle_via_ifileoperation(clean_raw: &str) -> Option<Result<(), String>> {
    unsafe {
        let hr_co = CoInitializeEx(std::ptr::null_mut(), 0x2 | 0x4); // STA | DISABLE_OLE1DDE
        let need_uninit = hr_co == 0 || hr_co == 1;
        struct CoGuard(bool);
        impl Drop for CoGuard {
            fn drop(&mut self) {
                if self.0 { unsafe { CoUninitialize(); } }
            }
        }
        let _co = CoGuard(need_uninit);

        let mut p_op: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr_inst = CoCreateInstance(&CLSID_FILE_OPERATION, std::ptr::null_mut(), 23, &IID_IFILE_OPERATION, &mut p_op);
        if hr_inst < 0 || p_op.is_null() {
            return None; // COM unavailable -> fallback to SHFileOperationW
        }
        struct OpGuard(*mut core::ffi::c_void);
        impl Drop for OpGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let vtbl = (*(self.0 as *const ComInterface)).vtbl;
                        ((*vtbl).release)(self.0);
                    }
                }
            }
        }
        let op = OpGuard(p_op);
        let vtbl = (*(op.0 as *const ComInterface)).vtbl;

        let flags: u32 = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u32
            | FOFX_RECYCLEONDELETE
            | FOFX_ADDUNDORECORD
            | FOFX_EARLYFAILURE;
        let hr_fl = ((*vtbl).set_operation_flags)(op.0, flags);
        if hr_fl < 0 {
            return Some(Err(format!("设置回收站操作标志失败 (hr=0x{hr_fl:08x})")));
        }

        let wide: Vec<u16> = OsStr::new(clean_raw).encode_wide().chain(std::iter::once(0)).collect();
        let mut p_item: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr_it = SHCreateItemFromParsingName(wide.as_ptr(), std::ptr::null_mut(), &IID_ISHELL_ITEM, &mut p_item);
        if hr_it < 0 || p_item.is_null() {
            return Some(Err(format!("无法定位待回收项目 (hr=0x{hr_it:08x})")));
        }
        struct ItemGuard(*mut core::ffi::c_void);
        impl Drop for ItemGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let ivtbl = (*(self.0 as *const ShellItemInterface)).vtbl;
                        ((*ivtbl).release)(self.0);
                    }
                }
            }
        }
        let item = ItemGuard(p_item);

        let hr_del = ((*vtbl).delete_item)(op.0, item.0, std::ptr::null_mut());
        if hr_del < 0 {
            return Some(Err(format!("加入回收队列失败 (hr=0x{hr_del:08x})")));
        }
        let hr_perf = ((*vtbl).perform_operations)(op.0);
        let mut aborted: i32 = 0;
        let _ = ((*vtbl).get_any_operations_aborted)(op.0, &mut aborted);
        if hr_perf >= 0 && aborted == 0 {
            Some(Ok(()))
        } else {
            Some(Err(format!("文件被占用、无权限或已中止 (hr=0x{hr_perf:08x}, aborted={aborted})")))
        }
    }
}

fn recycle_one_path(raw: &str) -> Result<u64, String> {
    let clean_raw = prepare_recycle_path(raw);
    let p = PathBuf::from(&clean_raw);
    if !p.exists() && !is_reparse_point_attr(&p) {
        return Err("路径不存在".to_string());
    }
    if is_reparse_point_attr(&p) || contains_nested_reparse_point(&p) {
        return Err("包含或自身为 NTFS 软连接/联接点，已拦截以防误伤目标盘".to_string());
    }
    if is_cloud_placeholder(&p) {
        return Err("OneDrive/云盘未下载占位文件，已跳过防误删".to_string());
    }
    if is_game_or_program_asset_blocked(&p) {
        return Err("命中游戏库/已安装软件保护，已硬阻断回收".to_string());
    }
    if !is_safe_to_recycle(&p) {
        return Err("命中安全保护名单，已硬阻断".to_string());
    }
    let est_bytes = measure_target_bytes(&p);
    check_recycle_policy_capacity(&clean_raw, est_bytes)?;
    if let Some(res) = try_recycle_via_ifileoperation(&clean_raw) {
        return res.map(|()| est_bytes);
    }
    // Fail-closed: never fall back to legacy SHFileOperationW (lacks strict FOFX_RECYCLEONDELETE guarantee).
    Err("系统回收站 COM 接口不可用，已安全中止（防止误走永久删除）".to_string())
}

#[derive(Debug, Clone, Default)]
pub struct UniquePhysicalStats {
    pub logical_bytes: u64,
    pub unique_bytes: u64,
    pub shared_bytes: u64,
    pub hardlink_files: usize,
    pub file_count: u64,
    pub truncated: bool,
}

fn file_id_and_links(path: &Path) -> Option<(u32, u64, u32, u64)> {
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_SHARE_DELETE: u32 = 4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            core::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            core::ptr::null_mut(),
        )
    };
    if h.is_null() || h == (-1isize) as *mut core::ffi::c_void {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<ByHandleFileInfo>::zeroed();
    let ok = unsafe { GetFileInformationByHandle(h, info.as_mut_ptr()) };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    let idx = ((info.n_file_index_high as u64) << 32) | (info.n_file_index_low as u64);
    let sz = ((info.n_file_size_high as u64) << 32) | (info.n_file_size_low as u64);
    Some((info.dw_volume_serial_number, idx, info.n_number_of_links, sz))
}

/// Deduplicates NTFS hardlinked files by `(vol_serial, file_index)` to avoid over-counting `uv`/`pnpm` stores.
pub fn measure_unique_physical_bytes(root: &Path, max_files: usize, time_budget_ms: u64) -> UniquePhysicalStats {
    let mut out = UniquePhysicalStats::default();
    if !root.exists() || is_reparse_point_attr(root) || !root.is_dir() {
        return out;
    }
    let mut seen: std::collections::HashSet<(u32, u64)> = std::collections::HashSet::new();
    let t0 = Instant::now();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if out.file_count as usize >= max_files || t0.elapsed().as_millis() as u64 >= time_budget_ms {
            out.truncated = true;
            break;
        }
        let Ok(rd) = std::fs::read_dir(&cur) else { continue; };
        for ent in rd.flatten() {
            if out.file_count as usize >= max_files || t0.elapsed().as_millis() as u64 >= time_budget_ms {
                out.truncated = true;
                break;
            }
            let cp = ent.path();
            if is_reparse_point_attr(&cp) {
                continue;
            }
            let Ok(meta) = ent.metadata() else { continue; };
            if meta.is_dir() {
                stack.push(cp);
                continue;
            }
            let sz = meta.len();
            out.file_count += 1;
            out.logical_bytes = out.logical_bytes.saturating_add(sz);
            if let Some((vol, fid, nlinks, real_sz)) = file_id_and_links(&cp) {
                let b = if real_sz > 0 { real_sz } else { sz };
                if nlinks > 1 {
                    out.hardlink_files += 1;
                    if !seen.insert((vol, fid)) {
                        continue;
                    }
                }
                out.unique_bytes = out.unique_bytes.saturating_add(b);
            } else {
                out.unique_bytes = out.unique_bytes.saturating_add(sz);
            }
        }
    }
    out.shared_bytes = out.logical_bytes.saturating_sub(out.unique_bytes);
    out
}

pub fn dir_contains_newer_file_pub(dir: &Path, cutoff_ts: u64, limit: usize) -> bool {
    dir_contains_newer_file(dir, cutoff_ts, limit)
}

fn recycle_batch_via_ifileoperation(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    unsafe {
        let hr_co = CoInitializeEx(std::ptr::null_mut(), 0x2 | 0x4);
        let need_uninit = hr_co == 0 || hr_co == 1;
        struct CoGuard(bool);
        impl Drop for CoGuard {
            fn drop(&mut self) {
                if self.0 { unsafe { CoUninitialize(); } }
            }
        }
        let _co = CoGuard(need_uninit);

        let mut p_op: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr_inst = CoCreateInstance(&CLSID_FILE_OPERATION, std::ptr::null_mut(), 23, &IID_IFILE_OPERATION, &mut p_op);
        if hr_inst < 0 || p_op.is_null() {
            return Err("系统回收站 COM 接口不可用，已安全中止（防止误走永久删除）".into());
        }
        struct OpGuard(*mut core::ffi::c_void);
        impl Drop for OpGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let vtbl = (*(self.0 as *const ComInterface)).vtbl;
                        ((*vtbl).release)(self.0);
                    }
                }
            }
        }
        let op = OpGuard(p_op);
        let vtbl = (*(op.0 as *const ComInterface)).vtbl;
        let flags: u32 = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u32
            | FOFX_RECYCLEONDELETE
            | FOFX_ADDUNDORECORD
            | FOFX_EARLYFAILURE;
        let hr_fl = ((*vtbl).set_operation_flags)(op.0, flags);
        if hr_fl < 0 {
            return Err(format!("设置回收站操作标志失败 (hr=0x{hr_fl:08x})"));
        }
        for raw in paths {
            let wide: Vec<u16> = OsStr::new(raw).encode_wide().chain(std::iter::once(0)).collect();
            let mut p_item: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr_it = SHCreateItemFromParsingName(wide.as_ptr(), std::ptr::null_mut(), &IID_ISHELL_ITEM, &mut p_item);
            if hr_it < 0 || p_item.is_null() {
                return Err(format!("无法定位待回收项目 (hr=0x{hr_it:08x})"));
            }
            let hr_del = ((*vtbl).delete_item)(op.0, p_item, std::ptr::null_mut());
            let ivtbl = (*(p_item as *const ShellItemInterface)).vtbl;
            ((*ivtbl).release)(p_item);
            if hr_del < 0 {
                return Err(format!("加入回收队列失败 (hr=0x{hr_del:08x})"));
            }
        }
        let hr_perf = ((*vtbl).perform_operations)(op.0);
        let mut aborted: i32 = 0;
        let _ = ((*vtbl).get_any_operations_aborted)(op.0, &mut aborted);
        if hr_perf >= 0 && aborted == 0 {
            Ok(())
        } else {
            Err(format!("批量回收部分受阻 (hr=0x{hr_perf:08x}, aborted={aborted})"))
        }
    }
}

struct RecycleBatchPolicyCache {
    fixed_drives: Vec<String>,
    policies: std::collections::HashMap<String, (bool, u64, u64)>, // drv -> (nuke, cap_bytes, projected_used_bytes)
}

impl RecycleBatchPolicyCache {
    fn new(touched_drives: &[String]) -> Self {
        let fixed_drives = win_native::list_fixed_drives();
        let mut policies = std::collections::HashMap::new();
        for pol in inspect_recycle_bin_policy(touched_drives) {
            let cap_bytes = (pol.max_capacity_mb as u64).saturating_mul(1024 * 1024);
            let cur_bytes = win_native::query_recycle_bin(Some(&pol.drive)).map(|q| q.bytes).unwrap_or(0);
            policies.insert(pol.drive.to_uppercase(), (pol.nuke_on_delete, cap_bytes, cur_bytes));
        }
        Self { fixed_drives, policies }
    }

    fn check_and_reserve(&mut self, clean_raw: &str, est_bytes: u64) -> Result<(), String> {
        let norm = normalize_win_path_strict(Path::new(clean_raw));
        if !(norm.len() >= 3 && norm.as_bytes()[0].is_ascii_alphabetic() && norm.as_bytes()[1] == b':') {
            return Err("仅允许回收本机固定盘符路径".into());
        }
        let drv = norm[..2].to_uppercase();
        if !self.fixed_drives.iter().any(|d| d.eq_ignore_ascii_case(&drv)) {
            return Err(format!("{drv} 不是本机固定硬盘（U 盘/网络盘可能无回收站，为防永久抹除已拦截）"));
        }
        let entry = self.policies.entry(drv.clone()).or_insert_with(|| {
            let pol = inspect_recycle_bin_policy(std::slice::from_ref(&drv)).into_iter().next();
            let nuke = pol.as_ref().is_some_and(|p| p.nuke_on_delete);
            let cap = pol.map(|p| (p.max_capacity_mb as u64).saturating_mul(1024 * 1024)).unwrap_or(0);
            let cur = win_native::query_recycle_bin(Some(&drv)).map(|q| q.bytes).unwrap_or(0);
            (nuke, cap, cur)
        });
        if entry.0 {
            return Err(format!("{drv} 盘回收站已设为「直接删除不经回收站」，为防永久抹除已拦截"));
        }
        if entry.1 > 0 {
            let cap_mb = entry.1 / (1024 * 1024);
            if est_bytes > entry.1 {
                return Err(format!("目标大小超出 {drv} 盘回收站上限（{cap_mb} MB），系统会跳过回收站直接抹除，已安全拦截"));
            }
            if entry.2.saturating_add(est_bytes) > entry.1 {
                let used_mb = entry.2 / (1024 * 1024);
                let add_mb = est_bytes / (1024 * 1024);
                return Err(format!("{drv} 盘回收站已占 {used_mb} MB + 本次 {add_mb} MB 超出上限 {cap_mb} MB（可能挤掉旧回收站项目），请先核对或清理回收站"));
            }
            entry.2 = entry.2.saturating_add(est_bytes);
        }
        Ok(())
    }
}

fn flush_recycle_batch(
    batch: &mut Vec<(String, u64)>,
    moved_count: &mut usize,
    recycled_bytes: &mut u64,
    skipped: &mut Vec<(String, String)>,
) {
    if batch.is_empty() {
        return;
    }
    let items: Vec<(String, u64)> = std::mem::take(batch);
    if items.len() == 1 {
        let (path, est) = &items[0];
        match try_recycle_via_ifileoperation(path) {
            Some(Ok(())) => {
                *moved_count += 1;
                *recycled_bytes = recycled_bytes.saturating_add(*est);
            }
            Some(Err(e)) => skipped.push((path.clone(), e)),
            None => skipped.push((path.clone(), "系统回收站 COM 接口不可用，已安全中止（防止误走永久删除）".into())),
        }
        return;
    }
    let raw_paths: Vec<String> = items.iter().map(|(p, _)| p.clone()).collect();
    if recycle_batch_via_ifileoperation(&raw_paths).is_ok() {
        *moved_count += items.len();
        for (_, b) in items {
            *recycled_bytes = recycled_bytes.saturating_add(b);
        }
        return;
    }
    // Partial failure fallback: retry individually on one STA check so healthy siblings succeed and locked items report clearly.
    for (p, est) in items {
        if !Path::new(&p).exists() && !is_reparse_point_attr(Path::new(&p)) {
            *moved_count += 1;
            *recycled_bytes = recycled_bytes.saturating_add(est);
            continue;
        }
        match try_recycle_via_ifileoperation(&p) {
            Some(Ok(())) => {
                *moved_count += 1;
                *recycled_bytes = recycled_bytes.saturating_add(est);
            }
            Some(Err(e)) => skipped.push((p, e)),
            None => skipped.push((p, "系统回收站 COM 接口不可用，已安全中止（防止误走永久删除）".into())),
        }
    }
}

fn dir_contains_newer_file(dir: &Path, cutoff_ts: u64, limit: usize) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            return true; // fail-closed: preserve directory if unreadable
        };
        for ent in rd.flatten() {
            visited += 1;
            if visited >= limit {
                return true; // fail-safe: preserve directory if too large to verify age
            }
            let cp = ent.path();
            if is_reparse_point_attr(&cp) {
                return true;
            }
            if cp.is_dir() {
                stack.push(cp);
            } else {
                let mt = ent
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(u64::MAX);
                if mt > cutoff_ts {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_aged_days(action: &str) -> Option<u64> {
    if action == "clean_children_aged_7" {
        return Some(7);
    }
    action.strip_prefix("clean_children_aged:").and_then(|s| s.parse::<u64>().ok())
}

fn queue_or_dry_run_recycle(
    raw_path: &str,
    dry_run: bool,
    policy_cache: &mut RecycleBatchPolicyCache,
    pending_batch: &mut Vec<(String, u64)>,
    moved_count: &mut usize,
    recycled_bytes: &mut u64,
    skipped: &mut Vec<(String, String)>,
) {
    let clean_raw = prepare_recycle_path(raw_path);
    let p = PathBuf::from(&clean_raw);
    if !p.exists() && !is_reparse_point_attr(&p) {
        skipped.push((raw_path.to_string(), "路径不存在".to_string()));
        return;
    }
    if is_reparse_point_attr(&p) || contains_nested_reparse_point(&p) {
        skipped.push((raw_path.to_string(), "包含或自身为 NTFS 软连接/联接点，已拦截以防误伤目标盘".to_string()));
        return;
    }
    if is_cloud_placeholder(&p) {
        skipped.push((raw_path.to_string(), "OneDrive/云盘未下载占位文件，已跳过防误删".to_string()));
        return;
    }
    if is_game_or_program_asset_blocked(&p) {
        skipped.push((raw_path.to_string(), "命中游戏库/已安装软件保护，已硬阻断回收".to_string()));
        return;
    }
    if !is_safe_to_recycle(&p) {
        skipped.push((raw_path.to_string(), "命中安全保护名单，已硬阻断".to_string()));
        return;
    }
    let est = measure_target_bytes(&p);
    if dry_run {
        *moved_count += 1;
        *recycled_bytes = recycled_bytes.saturating_add(est);
        return;
    }
    if let Err(reason) = policy_cache.check_and_reserve(&clean_raw, est) {
        skipped.push((raw_path.to_string(), reason));
        return;
    }
    pending_batch.push((clean_raw, est));
    if pending_batch.len() >= 128 {
        flush_recycle_batch(pending_batch, moved_count, recycled_bytes, skipped);
    }
}

fn recycle_dir_children_safe(
    dir: &Path,
    exclusions: &[String],
    cutoff_ts: u64,
    dry_run: bool,
    policy_cache: &mut RecycleBatchPolicyCache,
    pending_batch: &mut Vec<(String, u64)>,
    moved_count: &mut usize,
    recycled_bytes: &mut u64,
    skipped: &mut Vec<(String, String)>,
) {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => {
            skipped.push((dir.to_string_lossy().into_owned(), "无法枚举子项（可能无权限）".to_string()));
            return;
        }
    };
    for ent in rd.flatten() {
        let child = ent.path();
        let child_str = child.to_string_lossy().into_owned();
        if hits_user_exclusions(&child, exclusions) {
            skipped.push((child_str, "命中用户保护白名单，已保留子树".to_string()));
            continue;
        }
        if is_l3_protected_path(&child) {
            skipped.push((child_str, "命中 L3 高风险保护规则，已硬阻断".to_string()));
            continue;
        }
        if child.is_dir() && contains_excluded_descendant(&child, exclusions) {
            recycle_dir_children_safe(&child, exclusions, cutoff_ts, dry_run, policy_cache, pending_batch, moved_count, recycled_bytes, skipped);
            continue;
        }
        if cutoff_ts < u64::MAX {
            let mt = ent
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX);
            if mt > cutoff_ts || (child.is_dir() && dir_contains_newer_file(&child, cutoff_ts, 4000)) {
                skipped.push((child_str, "保留期限内的热缓存".to_string()));
                continue;
            }
        }
        if !is_safe_to_recycle(&child) || contains_nested_reparse_point(&child) {
            skipped.push((child_str, "命中安全保护名单或嵌套软连接，已硬阻断".to_string()));
            continue;
        }
        queue_or_dry_run_recycle(&child_str, dry_run, policy_cache, pending_batch, moved_count, recycled_bytes, skipped);
    }
}

pub fn execute_cleanup_items_with_exclusions(items: &[CleanupItem], exclusions: &[String], dry_run: bool) -> CleanupOutcome {
    let mut moved_count = 0usize;
    let mut recycled_bytes = 0u64;
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut pending_batch: Vec<(String, u64)> = Vec::new();

    // Collect affected drives for post-cleanup recycle verification & volume free delta
    let mut touched_drives: Vec<String> = Vec::new();
    for it in items {
        let n = normalize_win_path_strict(Path::new(&it.path));
        if n.len() >= 2 && n.as_bytes()[1] == b':' {
            let d = n[..2].to_uppercase();
            if !touched_drives.contains(&d) {
                touched_drives.push(d);
            }
        }
    }
    let mut policy_cache = RecycleBatchPolicyCache::new(&touched_drives);
    let rb_per_drive_before: Vec<(String, u64, u64)> = if !dry_run {
        touched_drives
            .iter()
            .filter_map(|d| win_native::query_recycle_bin(Some(d)).map(|q| (d.clone(), q.items, q.bytes)))
            .collect()
    } else {
        Vec::new()
    };
    let rb_before = rb_per_drive_before.iter().fold((0u64, 0u64), |acc, q| (acc.0 + q.1, acc.1 + q.2));
    let free_before: Vec<(String, u64)> = if !dry_run {
        touched_drives
            .iter()
            .filter_map(|d| win_native::get_volume_stats(d).map(|s| (d.clone(), s.free_bytes)))
            .collect()
    } else {
        Vec::new()
    };

    for item in items {
        let p = PathBuf::from(&item.path);
        if !p.exists() && !is_reparse_point_attr(&p) {
            skipped.push((item.path.clone(), "路径不存在".to_string()));
            continue;
        }
        if item.action == "inspect_only" || item.action == "migrate_candidate" {
            skipped.push((item.path.clone(), "仅建议查看或无损搬家，已阻断直接删除".to_string()));
            continue;
        }
        if hits_user_exclusions(&p, exclusions) {
            skipped.push((item.path.clone(), "命中用户保护白名单，已跳过".to_string()));
            continue;
        }

        let is_constrained_child = matches!(
            item.action.as_str(),
            "clean_old_installers" | "clean_old_installers_7" | "clean_glob"
        );
        if !is_constrained_child && (!is_safe_to_recycle(&p) || is_game_or_program_asset_blocked(&p)) {
            skipped.push((item.path.clone(), "命中安全/游戏/软件保护名单，已硬阻断".to_string()));
            continue;
        }

        if is_constrained_child && p.is_dir() {
            let age_days = if item.action == "clean_old_installers_7" { 7 } else { 30 };
            let cutoff_ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().saturating_sub(age_days * 86400))
                .unwrap_or(0);
            let Ok(rd) = std::fs::read_dir(&p) else {
                skipped.push((item.path.clone(), "无法枚举目录".to_string()));
                continue;
            };
            for ent in rd.flatten() {
                let child = ent.path();
                let matched = if item.action == "clean_glob" {
                    is_new_leftover_name(&child)
                } else {
                    is_aged_installer_file(&child, cutoff_ts)
                };
                if !matched {
                    continue;
                }
                let child_str = child.to_string_lossy().into_owned();
                if hits_user_exclusions(&child, exclusions) {
                    skipped.push((child_str, "命中用户保护白名单，已跳过".to_string()));
                    continue;
                }
                queue_or_dry_run_recycle(&child_str, dry_run, &mut policy_cache, &mut pending_batch, &mut moved_count, &mut recycled_bytes, &mut skipped);
            }
            continue;
        }

        let aged_days_opt = parse_aged_days(&item.action);
        if (item.action == "clean_children" || aged_days_opt.is_some()) && p.is_dir() {
            let cutoff_ts = if let Some(days) = aged_days_opt {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs().saturating_sub(days * 86400))
                    .unwrap_or(0)
            } else {
                u64::MAX
            };
            recycle_dir_children_safe(
                &p,
                exclusions,
                cutoff_ts,
                dry_run,
                &mut policy_cache,
                &mut pending_batch,
                &mut moved_count,
                &mut recycled_bytes,
                &mut skipped,
            );
        } else if item.action == "clean_file" {
            if p.is_dir() && contains_excluded_descendant(&p, exclusions) {
                recycle_dir_children_safe(&p, exclusions, u64::MAX, dry_run, &mut policy_cache, &mut pending_batch, &mut moved_count, &mut recycled_bytes, &mut skipped);
            } else {
                queue_or_dry_run_recycle(&item.path, dry_run, &mut policy_cache, &mut pending_batch, &mut moved_count, &mut recycled_bytes, &mut skipped);
            }
        } else {
            skipped.push((item.path.clone(), format!("未知清理动作 {}，已安全跳过", item.action)));
        }
    }
    if !dry_run {
        flush_recycle_batch(&mut pending_batch, &mut moved_count, &mut recycled_bytes, &mut skipped);
    }

    let (item_delta, byte_delta, recycle_verified, volume_free_deltas) = if !dry_run && moved_count > 0 {
        let rb_per_drive_after: Vec<(String, u64, u64)> = touched_drives
            .iter()
            .filter_map(|d| win_native::query_recycle_bin(Some(d)).map(|q| (d.clone(), q.items, q.bytes)))
            .collect();
        let rb_after = rb_per_drive_after.iter().fold((0u64, 0u64), |acc, q| (acc.0 + q.1, acc.1 + q.2));
        let id = rb_after.0 as i64 - rb_before.0 as i64;
        let bd = rb_after.1 as i64 - rb_before.1 as i64;
        let per_vol_ok = rb_per_drive_before.iter().all(|(d, b_cnt, _)| {
            rb_per_drive_after
                .iter()
                .find(|(ad, _, _)| ad == d)
                .map(|(_, a_cnt, _)| *a_cnt >= *b_cnt)
                .unwrap_or(false)
        });
        let mut vfd = Vec::new();
        for (d, before) in free_before {
            if let Some(st) = win_native::get_volume_stats(&d) {
                vfd.push((d, st.free_bytes as i64 - before as i64));
            }
        }
        (id, bd, id > 0 && per_vol_ok, vfd)
    } else {
        (0, 0, false, Vec::new())
    };

    CleanupOutcome {
        moved_count,
        recycled_bytes,
        skipped,
        item_delta,
        byte_delta,
        recycle_verified,
        volume_free_deltas,
    }
}

pub fn execute_cleanup_items(items: &[CleanupItem], dry_run: bool) -> CleanupOutcome {
    execute_cleanup_items_with_exclusions(items, &[], dry_run)
}

pub fn send_to_recycle_bin(paths: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let mut moved = Vec::new();
    let mut skipped = Vec::new();
    for raw in paths {
        match recycle_one_path(raw) {
            Ok(_) => moved.push(raw.clone()),
            Err(reason) => skipped.push((raw.clone(), reason)),
        }
    }
    (moved, skipped)
}

pub fn scan_caches_json(include_old_installers: bool) -> String {
    let t0 = Instant::now();
    let mut items_json: Vec<String> = Vec::new();
    let mut reclaimable = 0u64;
    let mut l1_bytes = 0u64;
    let mut l1_count = 0usize;
    let mut l2_bytes = 0u64;
    let mut l2_count = 0usize;

    let resolved: Vec<(DynamicCacheSpec, PathBuf)> = effective_cache_specs()
        .into_iter()
        .filter_map(|spec| {
            let p = resolve_dynamic_cache_spec_path(&spec)?;
            if p.exists() { Some((spec, p)) } else { None }
        })
        .collect();

    let mut measured = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = resolved
            .iter()
            .map(|(spec, p)| {
                scope.spawn(move || {
                    let m = win_native::measure_dir_fast(p, 15_000);
                    (spec.clone(), p.clone(), m)
                })
            })
            .collect();
        for h in handles {
            if let Ok(r) = h.join() {
                if r.2.total_bytes > 0 {
                    measured.push(r);
                }
            }
        }
    });

    if include_old_installers {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let dl = PathBuf::from(profile).join("Downloads");
            let cutoff = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs().saturating_sub(7 * 86400))
                .unwrap_or(0);
            if let Ok(rd) = std::fs::read_dir(&dl) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if !p.is_file() {
                        continue;
                    }
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    if !matches!(ext.as_str(), "exe" | "msi" | "msix" | "msixbundle" | "cab") {
                        continue;
                    }
                    if let Ok(meta) = ent.metadata() {
                        let mt = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(u64::MAX);
                        if mt <= cutoff && meta.len() > 0 {
                            let name = ent.file_name().to_string_lossy().into_owned();
                            let pstr = p.to_string_lossy().into_owned();
                            let sz = meta.len();
                            l2_bytes += sz;
                            l2_count += 1;
                            reclaimable += sz;
                            items_json.push(format!(
                                "{{\"rule_id\":\"eod_old_installer\",\"bucket\":\"old_installers\",\"module\":\"system_app_cache\",\"category\":\"system\",\"name\":\"过期安装包: {n}\",\"path\":\"{p}\",\"drive\":\"C:\",\"risk\":\"L2\",\"action\":\"clean_file\",\"size_bytes\":{sz},\"size_mb\":{mb},\"file_count\":1,\"truncated\":false,\"cleanable\":true,\"reason\":\"下载超过 7 天的安装程序，移入回收站\"}}",
                                n = json_esc(&name),
                                p = json_esc(&pstr),
                                mb = ((sz as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0
                            ));
                        }
                    }
                }
            }
        }
    }

    measured.sort_by(|a, b| b.2.total_bytes.cmp(&a.2.total_bytes));
    for (spec, p, m) in measured {
        let pstr = p.to_string_lossy().into_owned();
        let drv = if pstr.len() >= 2 && pstr.as_bytes()[1] == b':' {
            pstr[..2].to_uppercase()
        } else {
            "C:".to_string()
        };
        let cleanable = !matches!(spec.action.as_str(), "inspect_only" | "migrate_candidate");
        if cleanable {
            reclaimable += m.total_bytes;
            if spec.risk == "L1" {
                l1_bytes += m.total_bytes;
                l1_count += 1;
            } else {
                l2_bytes += m.total_bytes;
                l2_count += 1;
            }
        }
        items_json.push(format!(
            "{{\"rule_id\":\"{id}\",\"module\":\"system_app_cache\",\"category\":\"{cat}\",\"name\":\"{n}\",\"path\":\"{p}\",\"drive\":\"{d}\",\"risk\":\"{r}\",\"action\":\"{act}\",\"size_bytes\":{sz},\"size_mb\":{mb},\"file_count\":{fc},\"truncated\":false,\"cleanable\":{cl},\"reason\":\"{rsn}\"}}",
            id = json_esc(&spec.id),
            cat = json_esc(&spec.category),
            n = json_esc(&spec.name),
            p = json_esc(&pstr),
            d = drv,
            r = json_esc(&spec.risk),
            act = json_esc(&spec.action),
            sz = m.total_bytes,
            mb = ((m.total_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
            fc = m.file_count,
            cl = cleanable,
            rsn = json_esc(&spec.reason),
        ));
    }

    let total_found = items_json.len();
    let elapsed_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    let rec_gb = ((reclaimable as f64 / (1024.0 * 1024.0 * 1024.0)) * 100.0).round() / 100.0;
    let rec_mb = ((reclaimable as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;

    format!(
        "{{\"items\":[{items}],\"total_found\":{total_found},\"reclaimable_bytes\":{reclaimable},\"reclaimable_mb\":{rec_mb},\"reclaimable_gb\":{rec_gb},\"summary\":{{\"l1_bytes\":{l1_bytes},\"l1_count\":{l1_count},\"l2_bytes\":{l2_bytes},\"l2_count\":{l2_count},\"migrate_bytes\":0,\"migrate_count\":0}},\"elapsed_ms\":{elapsed_ms},\"engine\":\"rust_native\"}}",
        items = items_json.join(","),
    )
}

pub fn build_redacted_report_json() -> String {
    let drives = win_native::list_fixed_drives();
    let mut md = String::from(
        "# TidyDrive Native 磁盘健康体检单（脱敏版）\n\n> 本报告由纯 Rust 原生引擎即时生成，不含用户名与隐私明细。\n\n## 磁盘空间概览\n| 盘符 | 总容量 | 已用 | 可用 | 状态 |\n| --- | ---: | ---: | ---: | --- |\n",
    );
    for d in &drives {
        if let Some(s) = win_native::get_volume_stats(d) {
            let fg = ((s.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) * 100.0).round() / 100.0;
            let tg = ((s.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) * 100.0).round() / 100.0;
            let warn = if fg <= 20.0 { "⚠️ 空间偏低" } else { "✅ 正常" };
            md.push_str(&format!(
                "| {} | {} GB | {}% | {} GB | {} |\n",
                s.drive, tg, s.used_pct, fg, warn
            ));
        }
    }
    format!(
        "{{\"redacted\":true,\"filename\":\"TidyDrive_体检单_Native.md\",\"markdown\":\"{}\"}}",
        json_esc(&md)
    )
}

#[derive(Debug, Clone)]
pub struct DynamicCacheSpec {
    pub id: String,
    pub category: String,
    pub name: String,
    pub env_base: String,
    pub rel: String,
    pub risk: String,
    pub action: String,
    pub reason: String,
    pub enabled: bool,
}

impl DynamicCacheSpec {
    pub fn from_static(s: &CacheSpec) -> Self {
        Self {
            id: s.id.to_string(),
            category: s.category.to_string(),
            name: s.name.to_string(),
            env_base: s.env_base.to_string(),
            rel: s.rel.to_string(),
            risk: s.risk.to_string(),
            action: s.action.to_string(),
            reason: s.reason.to_string(),
            enabled: true,
        }
    }
}

pub fn resolve_dynamic_cache_spec_path(spec: &DynamicCacheSpec) -> Option<PathBuf> {
    if spec.env_base == "NONE" {
        Some(PathBuf::from(&spec.rel))
    } else {
        std::env::var(&spec.env_base).ok().map(|b| PathBuf::from(b).join(&spec.rel))
    }
}

fn mini_json_str(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let bytes = obj.as_bytes();
    let mut i = pos + needle.len();
    while i < bytes.len() && (bytes[i] == b':' || bytes[i].is_ascii_whitespace()) { i += 1; }
    if i >= bytes.len() || bytes[i] != b'"' { return None; }
    i += 1;
    let mut out = String::new();
    while i < bytes.len() {
        let ch = obj[i..].chars().next()?;
        i += ch.len_utf8();
        if ch == '\\' {
            let esc = obj[i..].chars().next()?;
            i += esc.len_utf8();
            match esc {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex = obj.get(i..i + 4)?;
                    let cp = u32::from_str_radix(hex, 16).ok()?;
                    if let Some(c) = char::from_u32(cp) { out.push(c); }
                    i += 4;
                }
                other => out.push(other),
            }
            continue;
        }
        if ch == '"' { break; }
        out.push(ch);
    }
    Some(out)
}

fn mini_json_bool(obj: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let bytes = obj.as_bytes();
    let mut i = pos + needle.len();
    while i < bytes.len() && (bytes[i] == b':' || bytes[i].is_ascii_whitespace()) { i += 1; }
    if obj[i..].starts_with("true") { Some(true) }
    else if obj[i..].starts_with("false") { Some(false) }
    else { None }
}

/// Parses optional external `rules_windows.json` cache rule overrides/additions.
/// Security invariant: rejects `..` traversal, unknown `env_base`, and clamps new/overridden
/// cleanable risk to `"L2"` so external files can never silently auto-check or weaken `"L3"` guards.
pub fn parse_rules_windows_json(text: &str) -> Result<Vec<DynamicCacheSpec>, String> {
    let arr_start = text.find('[').ok_or("rules_windows.json 缺少规则数组 '['")?;
    let tail = &text[arr_start..];
    let mut out = Vec::new();
    let mut cur = 0usize;
    while let Some(rel_s) = tail[cur..].find('{') {
        let s = cur + rel_s;
        let Some(rel_e) = tail[s..].find('}') else { break; };
        let obj = &tail[s..=s + rel_e];
        cur = s + rel_e + 1;
        let Some(id) = mini_json_str(obj, "id").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()) else {
            continue;
        };
        let enabled = mini_json_bool(obj, "enabled").unwrap_or(true);
        let env_base = mini_json_str(obj, "env_base").unwrap_or_else(|| "LOCALAPPDATA".into()).trim().to_uppercase();
        if !matches!(env_base.as_str(), "LOCALAPPDATA" | "APPDATA" | "USERPROFILE" | "PROGRAMDATA" | "TEMP" | "NONE") {
            continue;
        }
        let rel = mini_json_str(obj, "rel").unwrap_or_default().trim().to_string();
        if enabled && (rel.is_empty() || rel.contains("..")) {
            continue;
        }
        if enabled && env_base != "NONE" && (rel.contains(':') || rel.starts_with('\\') || rel.starts_with('/')) {
            continue;
        }
        if enabled && env_base == "NONE" && !is_safe_to_recycle(Path::new(&rel)) {
            continue;
        }
        let raw_action = mini_json_str(obj, "action").unwrap_or_else(|| "inspect_only".into());
        let action = if matches!(raw_action.as_str(), "clean_children" | "clean_file" | "inspect_only" | "migrate_candidate") {
            raw_action
        } else {
            "inspect_only".to_string()
        };
        let category = mini_json_str(obj, "category").unwrap_or_else(|| "app".into());
        let name = mini_json_str(obj, "name").unwrap_or_else(|| id.clone());
        let reason = mini_json_str(obj, "reason").unwrap_or_else(|| "来自 rules_windows.json 外部规则（默认保守 L2）".into());
        let risk = match mini_json_str(obj, "risk").as_deref() {
            Some("L3") => "L3".to_string(),
            _ => "L2".to_string(),
        };
        out.push(DynamicCacheSpec { id, category, name, env_base, rel, risk, action, reason, enabled });
    }
    Ok(out)
}

pub fn rules_windows_file_path() -> Option<PathBuf> {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("TidyDrive").join("rules_windows.json");
        if p.is_file() { return Some(p); }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("rules_windows.json");
            if p.is_file() { return Some(p); }
        }
    }
    None
}

pub fn load_rules_windows_overrides() -> Vec<DynamicCacheSpec> {
    rules_windows_file_path()
        .and_then(|fp| std::fs::read_to_string(fp).ok())
        .and_then(|txt| parse_rules_windows_json(&txt).ok())
        .unwrap_or_default()
}

pub fn effective_cache_specs_with(overrides: &[DynamicCacheSpec]) -> Vec<DynamicCacheSpec> {
    let mut specs: Vec<DynamicCacheSpec> = CACHE_SPECS.iter().map(DynamicCacheSpec::from_static).collect();
    for ov in overrides {
        if let Some(existing) = specs.iter_mut().find(|s| s.id == ov.id) {
            // Immutable safety invariant: built-in L3 protection rules can never be disabled or weakened.
            if existing.risk == "L3" {
                continue;
            }
            if !ov.enabled {
                existing.enabled = false;
            } else {
                existing.category = ov.category.clone();
                existing.name = ov.name.clone();
                existing.env_base = ov.env_base.clone();
                existing.rel = ov.rel.clone();
                existing.action = ov.action.clone();
                existing.reason = ov.reason.clone();
                existing.risk = ov.risk.clone(); // clamped to L2/L3 by parser
                existing.enabled = true;
            }
        } else if ov.enabled {
            specs.push(ov.clone());
        }
    }
    specs.into_iter().filter(|s| s.enabled).collect()
}

pub fn effective_cache_specs() -> Vec<DynamicCacheSpec> {
    let ovs = load_rules_windows_overrides();
    effective_cache_specs_with(&ovs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_and_program_paths_blocked_and_ifileoperation_ready() {
        assert!(is_game_or_program_asset_blocked(Path::new(r"F:\SteamLibrary\steamapps\common\Game\pack.pak")));
        assert!(is_game_or_program_asset_blocked(Path::new(r"F:\Naraka\NarakaBladepoint_Data\StreamingAssets\a.bin")));
        assert!(is_game_or_program_asset_blocked(Path::new(r"C:\Users\Demo\AppData\Local\Programs\VSCode\code.exe")));
        assert!(!is_game_or_program_asset_blocked(Path::new(r"C:\Users\Demo\AppData\Local\Temp\x.tmp")));
        assert!(!is_game_or_program_asset_blocked(Path::new(r"D:\Videos\clip.mp4")));
        assert!(probe_ifileoperation_available(), "COM IFileOperation must instantiate cleanly on Windows");
    }

    #[test]
    fn rules_windows_overrides_merge_clamp_and_protect_l3() {
        let l3_id = CACHE_SPECS.iter().find(|s| s.risk == "L3").map(|s| s.id).unwrap_or("");
        let sample = format!(
            r#"[
              {{ "id": "win_user_temp", "enabled": false, "env_base": "LOCALAPPDATA", "rel": "Temp" }},
              {{ "id": "{l3_id}", "enabled": false, "env_base": "LOCALAPPDATA", "rel": "Foo" }},
              {{ "id": "custom_demo_cache", "name": "Demo App Cache", "env_base": "LOCALAPPDATA", "rel": "DemoApp\\Cache", "risk": "L1", "action": "clean_children", "enabled": true }},
              {{ "id": "bad_escape", "env_base": "LOCALAPPDATA", "rel": "..\\Windows\\System32", "enabled": true }},
              {{ "id": "bad_sys32", "env_base": "NONE", "rel": "C:\\Windows\\System32", "enabled": true }}
            ]"#
        );
        let parsed = parse_rules_windows_json(&sample).expect("parse ok");
        assert!(!parsed.iter().any(|s| s.id == "bad_escape"));
        assert!(!parsed.iter().any(|s| s.id == "bad_sys32"));
        let demo = parsed.iter().find(|s| s.id == "custom_demo_cache").expect("demo added");
        assert_eq!(demo.risk, "L2", "external rules must clamp L1 -> L2");

        let merged = effective_cache_specs_with(&parsed);
        assert!(!merged.iter().any(|s| s.id == "win_user_temp"));
        if !l3_id.is_empty() {
            assert!(merged.iter().any(|s| s.id == l3_id), "L3 rule must stay protected");
        }
        assert!(merged.iter().any(|s| s.id == "custom_demo_cache"));
    }

    #[test]
    fn guardrails_block_system_and_user_roots() {
        assert!(!is_safe_to_recycle(Path::new(r"C:\")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Users")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\ProgramData")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Windows")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Windows\System32\cmd.exe")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Windows\Boot\BCD")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Program Files\App")));
        assert!(!is_safe_to_recycle(Path::new(r"D:\repo\.git\HEAD")));
        assert!(!is_safe_to_recycle(Path::new(r"D:\repo\.git")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\swapfile.sys")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\pagefile.sys")));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Windows.")));
        assert!(!is_safe_to_recycle(Path::new(r"\\?\C:\Windows\System32\cmd.exe")));
        assert!(!is_safe_to_recycle(Path::new(r"\\localhost\C$\Windows\System32\cmd.exe")));
        assert!(!is_safe_to_recycle(Path::new(r"\\127.0.0.1\C$\Windows\System32\cmd.exe")));
        assert!(!is_safe_to_recycle(Path::new(r"\\?\UNC\localhost\C$\Windows")));
        assert!(!is_safe_to_recycle(Path::new(r"\\?\UNC\srv\share\foo")));
        assert!(is_safe_to_recycle(Path::new(r"C:\Users\Test\AppData\Local\Temp\my.github.tmp")));
        assert!(is_safe_to_recycle(Path::new(r"C:\Users\Test\AppData\Local\Temp\foo.tmp")));
        assert!(is_safe_to_recycle(Path::new(r"D:\notes\program files\tmp\a.tmp")));
        assert_eq!(prepare_recycle_path(r"\\?\C:\Temp\a.tmp"), r"C:\Temp\a.tmp");
        assert_eq!(prepare_recycle_path(r"\\?\UNC\localhost\C$\Temp\a.tmp"), r"C:\Temp\a.tmp");

        // P0-6: migration allows Downloads/Documents/Videos/Pictures while recycle still blocks them
        if let Ok(prof) = std::env::var("USERPROFILE") {
            let dl = PathBuf::from(&prof).join("Downloads");
            assert!(!is_safe_to_recycle(&dl));
            assert!(is_safe_for_migration(&dl));
            assert!(!is_safe_for_migration(&PathBuf::from(&prof)));
        }

        // P0-3: L3 protected descendants must be blocked even with clean_file action
        if let Ok(prof) = std::env::var("USERPROFILE") {
            let l3_child = PathBuf::from(&prof).join(r"Documents\xwechat_files\MsgCache\foo.tmp");
            assert!(is_l3_protected_path(&l3_child));
            assert!(!is_safe_to_recycle(&l3_child));
            let rules_ids: std::collections::HashSet<&str> = CACHE_SPECS.iter().map(|s| s.id).collect();
            assert_eq!(rules_ids.len(), CACHE_SPECS.len());
            for s in CACHE_SPECS.iter().filter(|s| s.risk == "L3") {
                assert!(!s.action.starts_with("clean"));
            }
        }

        // P0-2: Deeply nested (>1 level) user exclusion preserved while disposable sibling recycled
        let base = std::env::temp_dir().join("tidydrive_excl_subtree_test");
        let _ = std::fs::remove_dir_all(&base);
        let keep = base.join("SubDir").join("KeepImportant");
        let disp_in_sub = base.join("SubDir").join("disposable.tmp");
        let wipe = base.join("WipeSub");
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::create_dir_all(&wipe).unwrap();
        std::fs::write(keep.join("a.txt"), b"keep").unwrap();
        std::fs::write(&disp_in_sub, b"1234").unwrap();
        std::fs::write(wipe.join("b.txt"), b"wipe12").unwrap();
        let out = execute_cleanup_items_with_exclusions(
            &[CleanupItem { path: base.to_string_lossy().into(), action: "clean_children".into() }],
            &[keep.to_string_lossy().into()],
            true,
        );
        assert_eq!(out.moved_count, 2, "must recurse into SubDir and recycle disposable.tmp + WipeSub");
        assert_eq!(out.recycled_bytes, 10);
        assert_eq!(out.skipped.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dry_run_clean_children_measures_children_without_deleting_parent() {
        let base = std::env::temp_dir().join("tidydrive_native_dry_run_test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let child = base.join("sample.bin");
        std::fs::write(&child, vec![7u8; 4096]).unwrap();

        let out = execute_cleanup_items(
            &[CleanupItem {
                path: base.to_string_lossy().into_owned(),
                action: "clean_children".to_string(),
            }],
            true,
        );
        assert_eq!(out.moved_count, 1);
        assert_eq!(out.recycled_bytes, 4096);
        assert!(out.skipped.is_empty());
        assert!(base.is_dir() && child.is_file());

        // Aged-7 mode must skip a newly created file cleanly even during dry-run!
        let out_aged = execute_cleanup_items(
            &[CleanupItem {
                path: base.to_string_lossy().into_owned(),
                action: "clean_children_aged_7".to_string(),
            }],
            true,
        );
        assert_eq!(out_aged.moved_count, 0);
        assert_eq!(out_aged.skipped.len(), 1);

        // inspect_only & clean_glob safety checks
        let new_dir = base.join("app.new.1");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("old.bin"), vec![9u8; 512]).unwrap();
        let out_glob = execute_cleanup_items(
            &[CleanupItem { path: base.to_string_lossy().into_owned(), action: "clean_glob".to_string() }],
            true,
        );
        assert_eq!(out_glob.moved_count, 1);
        assert_eq!(out_glob.recycled_bytes, 512);
        let out_insp = execute_cleanup_items(
            &[CleanupItem { path: child.to_string_lossy().into_owned(), action: "inspect_only".to_string() }],
            false,
        );
        assert_eq!(out_insp.moved_count, 0);
        assert!(child.is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scans_real_caches_fast() {
        let t0 = Instant::now();
        let j = scan_caches_json(true);
        let ms = t0.elapsed().as_millis();
        assert!(j.contains("reclaimable_bytes"));
        println!("NATIVE_CACHE_SCAN: elapsed={}ms bytes_len={}", ms, j.len());
    }

    #[test]
    fn lexical_dots_ads_dos_guards_and_unique_hardlink_bytes() {
        // `\..\` lexical folding prevents exclusion / System32 bypass
        let bypass = Path::new(r"C:\Temp\..\Windows\System32\cmd.exe");
        assert_eq!(normalize_win_path_strict(bypass), r"c:\windows\system32\cmd.exe");
        assert!(!is_safe_to_recycle(bypass));

        // ADS and DOS reserved device names hard-blocked
        assert!(has_ads_or_dos_device_name(r"C:\Temp\a.txt:hidden"));
        assert!(has_ads_or_dos_device_name(r"C:\Temp\CON.txt"));
        assert!(has_ads_or_dos_device_name(r"C:\Temp\NUL"));
        assert!(has_ads_or_dos_device_name(r"C:\Temp\COM1"));
        assert!(!has_ads_or_dos_device_name(r"C:\Temp\report_2026.pdf"));
        assert!(!is_safe_to_recycle(Path::new(r"C:\Temp\a.txt:stream")));

        // Real NTFS hardlink deduplication test
        let dir = std::env::temp_dir().join(format!("tidydrive_uniq_hl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("orig.bin");
        let b = dir.join("link.bin");
        std::fs::write(&a, vec![7u8; 4096]).unwrap();
        if std::fs::hard_link(&a, &b).is_ok() {
            let st = measure_unique_physical_bytes(&dir, 100, 2000);
            assert_eq!(st.logical_bytes, 8192);
            assert_eq!(st.unique_bytes, 4096, "hardlink must not double-count physical space");
            assert_eq!(st.shared_bytes, 4096);
            assert_eq!(st.hardlink_files, 2);
        }
        // dir_contains_newer_file_pub detects freshly written file
        assert!(dir_contains_newer_file_pub(&dir, 0, 100));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

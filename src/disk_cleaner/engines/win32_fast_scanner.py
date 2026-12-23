"""Built-in zero-dependency Win32 FindFirstFileExW multi-threaded disk scanner."""

from __future__ import annotations

import ctypes
import os
import threading
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from ctypes import wintypes
from pathlib import Path
from typing import Any, Callable

from ..core.guardrails import (
    CLOUD_PLACEHOLDER_MASK,
    FILE_ATTRIBUTE_REPARSE_POINT,
    is_cloud_placeholder,
    is_reparse_point,
)

FILE_ATTRIBUTE_DIRECTORY = 0x0010
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
FIND_EX_INFO_BASIC = 1
FIND_EX_SEARCH_NAME_MATCH = 0
FIND_FIRST_EX_LARGE_FETCH = 0x00000002
ERROR_NO_MORE_FILES = 18


class _WIN32_FIND_DATAW(ctypes.Structure):
    _fields_ = [
        ("dwFileAttributes", wintypes.DWORD),
        ("ftCreationTime", wintypes.FILETIME),
        ("ftLastAccessTime", wintypes.FILETIME),
        ("ftLastWriteTime", wintypes.FILETIME),
        ("nFileSizeHigh", wintypes.DWORD),
        ("nFileSizeLow", wintypes.DWORD),
        ("dwReserved0", wintypes.DWORD),
        ("dwReserved1", wintypes.DWORD),
        ("cFileName", wintypes.WCHAR * 260),
        ("cAlternateFileName", wintypes.WCHAR * 14),
    ]


if os.name == "nt":
    _kernel32 = ctypes.windll.kernel32
    _find_first = _kernel32.FindFirstFileExW
    _find_first.argtypes = [
        wintypes.LPCWSTR,
        ctypes.c_int,
        ctypes.POINTER(_WIN32_FIND_DATAW),
        ctypes.c_int,
        wintypes.LPVOID,
        wintypes.DWORD,
    ]
    _find_first.restype = wintypes.HANDLE

    _find_next = _kernel32.FindNextFileW
    _find_next.argtypes = [wintypes.HANDLE, ctypes.POINTER(_WIN32_FIND_DATAW)]
    _find_next.restype = wintypes.BOOL

    _find_close = _kernel32.FindClose
    _find_close.argtypes = [wintypes.HANDLE]
    _find_close.restype = wintypes.BOOL

    class _BY_HANDLE_FILE_INFORMATION(ctypes.Structure):
        _fields_ = [
            ("dwFileAttributes", wintypes.DWORD),
            ("ftCreationTime", wintypes.FILETIME),
            ("ftLastAccessTime", wintypes.FILETIME),
            ("ftLastWriteTime", wintypes.FILETIME),
            ("dwVolumeSerialNumber", wintypes.DWORD),
            ("nFileSizeHigh", wintypes.DWORD),
            ("nFileSizeLow", wintypes.DWORD),
            ("nNumberOfLinks", wintypes.DWORD),
            ("nFileIndexHigh", wintypes.DWORD),
            ("nFileIndexLow", wintypes.DWORD),
        ]

    _create_file_meta = _kernel32.CreateFileW
    _create_file_meta.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.LPVOID,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    _create_file_meta.restype = wintypes.HANDLE

    _get_file_info = _kernel32.GetFileInformationByHandle
    _get_file_info.argtypes = [wintypes.HANDLE, ctypes.POINTER(_BY_HANDLE_FILE_INFORMATION)]
    _get_file_info.restype = wintypes.BOOL

    _close_meta_handle = _kernel32.CloseHandle
    _close_meta_handle.argtypes = [wintypes.HANDLE]
    _close_meta_handle.restype = wintypes.BOOL
else:  # pragma: no cover
    _find_first = None
    _find_next = None
    _find_close = None
    _create_file_meta = None
    _get_file_info = None
    _close_meta_handle = None


def get_file_link_identity(path: str | Path) -> tuple[int, int, int, int] | None:
    """Return (vol_serial, file_index, n_links, size_bytes) via Win32 or os.stat fallback."""
    p_str = str(path)
    if os.name == "nt" and _create_file_meta is not None and _get_file_info is not None:
        h = _create_file_meta(p_str, 0, 0x00000007, None, 3, 0, None)
        if not h or h == INVALID_HANDLE_VALUE:
            return None
        try:
            info = _BY_HANDLE_FILE_INFORMATION()
            if not _get_file_info(h, ctypes.byref(info)):
                return None
            idx = (int(info.nFileIndexHigh) << 32) | int(info.nFileIndexLow)
            sz = (int(info.nFileSizeHigh) << 32) | int(info.nFileSizeLow)
            return int(info.dwVolumeSerialNumber), idx, int(info.nNumberOfLinks), sz
        finally:
            _close_meta_handle(h)
    try:
        st = os.lstat(p_str)
        return int(st.st_dev), int(st.st_ino), int(st.st_nlink), int(st.st_size)
    except OSError:
        return None


def measure_unique_physical_bytes(
    root_path: str | Path,
    *,
    max_files: int = 8_000,
    time_budget_sec: float = 0.8,
) -> dict[str, Any]:
    """Deduplicate NTFS hardlinked files by (vol_serial, file_index) to prevent size inflation."""
    root = Path(os.path.expandvars(str(root_path)))
    if not root.exists() or is_reparse_point(root) or not root.is_dir():
        return {"logical_bytes": 0, "unique_bytes": 0, "hardlink_shared_bytes": 0, "hardlink_files": 0, "truncated": False}

    seen_ids: set[tuple[int, int]] = set()
    logical_bytes = 0
    unique_bytes = 0
    hardlink_files = 0
    files_checked = 0
    truncated = False
    started = time.monotonic()
    stack = [str(root)]

    while stack:
        cur = stack.pop()
        if files_checked >= max_files or (time.monotonic() - started) >= time_budget_sec:
            truncated = True
            break
        try:
            entries = _iter_win32_entries(cur)
        except OSError:
            continue
        for name, is_dir, is_rep, size_b, _mt in entries:
            if is_rep:
                continue
            full = os.path.join(cur, name)
            if is_dir:
                stack.append(full)
                continue
            files_checked += 1
            if files_checked > max_files or (time.monotonic() - started) >= time_budget_sec:
                truncated = True
                break
            logical_bytes += size_b
            ident = get_file_link_identity(full)
            if ident is None:
                unique_bytes += size_b
                continue
            vol_id, f_idx, n_links, real_sz = ident
            sz = real_sz or size_b
            if n_links > 1:
                hardlink_files += 1
                key = (vol_id, f_idx)
                if key in seen_ids:
                    continue
                seen_ids.add(key)
            unique_bytes += sz

    return {
        "logical_bytes": logical_bytes,
        "unique_bytes": unique_bytes,
        "hardlink_shared_bytes": max(0, logical_bytes - unique_bytes),
        "hardlink_files": hardlink_files,
        "files_checked": files_checked,
        "truncated": truncated,
    }


def _long_win_pattern(folder: str) -> str:
    clean = folder.rstrip("\\/")
    if clean.startswith("\\\\?\\"):
        return clean + "\\*"
    if len(clean) >= 240 and not clean.startswith("\\\\"):
        return "\\\\?\\" + clean + "\\*"
    return clean + "\\*"


def _filetime_to_unix(ft: wintypes.FILETIME) -> float:
    raw = (ft.dwHighDateTime << 32) | ft.dwLowDateTime
    if raw <= 116444736000000000:
        return 0.0
    return (raw - 116444736000000000) / 10_000_000.0


def _iter_win32_entries(folder: str) -> list[tuple[str, bool, bool, int, float]]:
    """Return list of (name, is_dir, is_reparse, size_bytes, mtime) using FindFirstFileExW."""
    if os.name != "nt" or _find_first is None:
        out: list[tuple[str, bool, bool, int, float]] = []
        with os.scandir(folder) as it:
            for e in it:
                rep = e.is_symlink()
                is_dir = e.is_dir(follow_symlinks=False)
                st = e.stat(follow_symlinks=False)
                out.append((e.name, is_dir, rep, 0 if is_dir else int(st.st_size), float(st.st_mtime)))
        return out

    data = _WIN32_FIND_DATAW()
    handle = _find_first(
        _long_win_pattern(folder),
        FIND_EX_INFO_BASIC,
        ctypes.byref(data),
        FIND_EX_SEARCH_NAME_MATCH,
        None,
        FIND_FIRST_EX_LARGE_FETCH,
    )
    if handle == INVALID_HANDLE_VALUE or not handle:
        return []

    entries: list[tuple[str, bool, bool, int, float]] = []
    try:
        while True:
            name = data.cFileName
            if name not in (".", ".."):
                attrs = int(data.dwFileAttributes)
                is_rep = bool(attrs & FILE_ATTRIBUTE_REPARSE_POINT)
                is_dir = bool(attrs & FILE_ATTRIBUTE_DIRECTORY)
                size = 0 if is_dir else ((int(data.nFileSizeHigh) << 32) | int(data.nFileSizeLow))
                mtime = _filetime_to_unix(data.ftLastWriteTime)
                entries.append((name, is_dir, is_rep, size, mtime))
            if not _find_next(handle, ctypes.byref(data)):
                break
    finally:
        _find_close(handle)
    return entries


def scan_tree_win32_fast(
    root_path: str | Path,
    *,
    max_depth: int = 3,
    top_n: int = 20,
    min_file_mb: int = 50,
    node_budget: int = 200_000,
    time_budget_sec: float = 6.0,
    excluded_paths: list[str] | None = None,
    max_workers: int | None = None,
    progress_cb: Callable[[int, int, int, str], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> dict[str, Any]:
    """Scan `root_path` concurrently using Win32 FindFirstFileExW (LARGE_FETCH)."""
    root = Path(os.path.expandvars(str(root_path)))
    if not root.exists():
        raise FileNotFoundError(f"Path not found: {root}")

    root_resolved = str(root.resolve())
    min_file_bytes = max(1, int(min_file_mb)) * 1024 * 1024
    excluded_norms = tuple(
        os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
        for p in (excluded_paths or [])
        if str(p).strip()
    )

    def _is_excluded(p: str) -> bool:
        if not excluded_norms:
            return False
        norm = os.path.abspath(p).rstrip("\\/").lower()
        return any(norm == ex or norm.startswith(ex + "\\") for ex in excluded_norms)

    started = time.monotonic()
    deadline = started + max(0.2, float(time_budget_sec))

    # Depth 0: gather immediate children so subtrees can be fanned out across threads.
    top_entries = _iter_win32_entries(root_resolved)
    root_direct_bytes = 0
    top_dirs_to_scan: list[str] = []
    large_files: list[dict[str, Any]] = []
    skipped_reparse = 0
    nodes_visited = len(top_entries)

    for name, is_dir, is_rep, size, mtime in top_entries:
        full_path = os.path.join(root_resolved, name)
        if _is_excluded(full_path):
            continue
        if is_rep:
            skipped_reparse += 1
            continue
        if is_dir:
            if max_depth >= 1:
                top_dirs_to_scan.append(full_path)
        else:
            root_direct_bytes += size
            if size >= min_file_bytes:
                large_files.append(
                    {"path": full_path, "size_bytes": size, "mtime": mtime, "engine": "win32_native"}
                )

    budget_lock = threading.Lock()
    shared_visited = nodes_visited

    def _scan_bucket(bucket_path: str) -> tuple[str, int, list[dict[str, Any]], int, int, int, bool]:
        nonlocal shared_visited
        total = 0
        bucket_large: list[dict[str, Any]] = []
        visited = 0
        rep_count = 0
        err_count = 0
        trunc = False
        stack: list[tuple[str, int]] = [(bucket_path, 1)]

        while stack:
            if (cancel_event is not None and cancel_event.is_set()) or time.monotonic() >= deadline:
                trunc = True
                break
            with budget_lock:
                if shared_visited >= node_budget:
                    trunc = True
                    break
            cur_dir, depth = stack.pop()
            try:
                children = _iter_win32_entries(cur_dir)
            except OSError:
                err_count += 1
                continue

            visited += len(children)
            with budget_lock:
                shared_visited += len(children)

            for cname, c_is_dir, c_is_rep, c_size, c_mtime in children:
                cpath = os.path.join(cur_dir, cname)
                if _is_excluded(cpath):
                    continue
                if c_is_rep:
                    rep_count += 1
                    continue
                if c_is_dir:
                    if depth < max_depth:
                        stack.append((cpath, depth + 1))
                else:
                    total += c_size
                    if c_size >= min_file_bytes:
                        bucket_large.append(
                            {"path": cpath, "size_bytes": c_size, "mtime": c_mtime, "engine": "win32_native"}
                        )
        return bucket_path, total, bucket_large, visited, rep_count, err_count, trunc

    dir_sizes: dict[str, int] = defaultdict(int)
    truncated = False
    errors = 0

    total_buckets = len(top_dirs_to_scan)
    if progress_cb is not None:
        progress_cb(0, total_buckets, nodes_visited, root_resolved)

    if top_dirs_to_scan:
        workers = max_workers or min(8, max(2, os.cpu_count() or 4), total_buckets)
        done_buckets = 0
        with ThreadPoolExecutor(max_workers=workers) as pool:
            fut_map = {pool.submit(_scan_bucket, p): p for p in top_dirs_to_scan}
            for fut in as_completed(fut_map):
                b_path, b_total, b_large, b_vis, b_rep, b_err, b_trunc = fut.result()
                done_buckets += 1
                dir_sizes[b_path] = b_total
                large_files.extend(b_large)
                nodes_visited += b_vis
                skipped_reparse += b_rep
                errors += b_err
                if b_trunc:
                    truncated = True
                if progress_cb is not None:
                    with budget_lock:
                        live_nodes = shared_visited
                    progress_cb(done_buckets, total_buckets, live_nodes, b_path)

    measured_total = root_direct_bytes + sum(dir_sizes.values())
    top_dirs = [
        {"path": k, "size_bytes": v}
        for k, v in sorted(dir_sizes.items(), key=lambda kv: kv[1], reverse=True)
    ][:top_n]
    large_files.sort(key=lambda x: x["size_bytes"], reverse=True)

    return {
        "root": root_resolved,
        "measured_bytes": measured_total,
        "top_directories": top_dirs,
        "large_files": large_files[:top_n],
        "engine": "win32_native",
        "stats": {
            "nodes_visited": nodes_visited,
            "truncated": truncated,
            "cancelled": bool(cancel_event is not None and cancel_event.is_set()),
            "skipped_reparse_points": skipped_reparse,
            "permission_or_io_errors": errors,
            "elapsed_ms": round((time.monotonic() - started) * 1000, 1),
        },
    }


def filter_unique_physical_matches(
    matches: list[tuple[Path, bool]],
) -> list[tuple[Path, bool]]:
    """Collapse NTFS hardlinks pointing to the same (vol_serial, file_index), preserving any is_ref=True."""
    if len(matches) < 2:
        return matches
    kept: list[tuple[Path, bool]] = []
    seen_inodes: dict[tuple[int, int], int] = {}
    for p, is_ref in matches:
        ident = get_file_link_identity(p)
        if ident is None or (ident[0] == 0 and ident[1] == 0):
            kept.append((p, is_ref))
            continue
        key = (ident[0], ident[1])
        if key in seen_inodes:
            idx = seen_inodes[key]
            if is_ref and not kept[idx][1]:
                kept[idx] = (p, True)
            continue
        seen_inodes[key] = len(kept)
        kept.append((p, is_ref))
    return kept


def is_migration_artifact_path(path: str | Path) -> bool:
    """Return True if any segment belongs to an internal migration backup or staging directory."""
    parts = str(path).replace("/", "\\").lower().split("\\")
    for seg in parts:
        if ".bak_migrate_" in seg or seg.startswith(".restoring_") or ".restored_old_" in seg:
            return True
    return False


def build_duplicate_group(
    *,
    digest: str,
    size_bytes: int,
    matches: list[tuple[Path, bool]],
    has_references: bool,
    engine: str,
) -> dict[str, Any] | None:
    """Validate and construct a duplicate group dict with accurate reclaimable space."""
    physical = filter_unique_physical_matches(matches)
    if len(physical) < 2:
        return None
    if has_references and all(is_ref for _, is_ref in physical):
        return None
    non_ref_count = sum(1 for _, is_ref in physical if not is_ref)
    if non_ref_count <= 0:
        return None
    physical_sorted = sorted(physical, key=lambda item: (not item[1], str(item[0]).lower()))
    reclaimable_copies = min(len(physical_sorted) - 1, non_ref_count)
    return {
        "hash": digest,
        "size_bytes": size_bytes,
        "reclaimable_bytes": size_bytes * reclaimable_copies,
        "files": [
            {"path": str(p), "size_bytes": size_bytes, "is_reference": is_ref}
            for p, is_ref in physical_sorted
        ],
        "engine": engine,
    }


def list_files_for_dedup_win32(
    roots: list[tuple[Path, bool]],
    *,
    min_bytes: int,
    max_files: int = 80_000,
    excluded_paths: list[str] | None = None,
    protected_ref_dirs: list[str] | None = None,
    cancel_event: threading.Event | None = None,
    progress_cb: Callable[[int, str], None] | None = None,
) -> dict[int, list[tuple[Path, bool, float]]]:
    """Collect candidate files >= `min_bytes` grouped by size via Win32 FindFirstFileExW."""
    def _canon_norm(raw_p: str | Path) -> str:
        exp = os.path.expandvars(str(raw_p))
        try:
            return str(Path(exp).resolve()).rstrip("\\/").lower()
        except OSError:
            return os.path.abspath(exp).rstrip("\\/").lower()

    excluded_norms = tuple(
        _canon_norm(p)
        for p in (excluded_paths or [])
        if str(p).strip()
    )
    ref_prefixes = tuple(
        sorted(
            {
                _canon_norm(r)
                for r, is_ref in roots
                if is_ref
            }
            | {
                _canon_norm(p)
                for p in (protected_ref_dirs or [])
                if str(p).strip()
            }
        )
    )

    def _is_excluded(p: str) -> bool:
        if is_migration_artifact_path(p):
            return True
        norm = _canon_norm(p)
        return any(
            norm == ex or norm.startswith(ex + os.sep) or norm.startswith(ex + "\\") or norm.startswith(ex + "/")
            for ex in excluded_norms
        )

    def _is_in_ref(norm_p: str) -> bool:
        return any(
            norm_p == rp or norm_p.startswith(rp + os.sep) or norm_p.startswith(rp + "\\") or norm_p.startswith(rp + "/")
            for rp in ref_prefixes
        )

    by_size: dict[int, list[tuple[Path, bool, float]]] = defaultdict(list)
    seen: set[str] = set()
    scanned = 0
    dirs_walked = 0

    # Visit reference dirs first so overlapping files always keep is_ref=True
    ordered_roots = sorted(roots, key=lambda item: not item[1])

    for root, is_ref in ordered_roots:
        if cancel_event is not None and cancel_event.is_set():
            break
        if scanned >= max_files:
            break
        if is_reparse_point(root) or _is_excluded(str(root)):
            continue
        stack = [str(root)]
        while stack and scanned < max_files:
            if cancel_event is not None and cancel_event.is_set():
                break
            cur = stack.pop()
            dirs_walked += 1
            if progress_cb is not None and dirs_walked % 40 == 1:
                progress_cb(scanned, cur)
            try:
                if os.name == "nt" and _find_first is not None:
                    data = _WIN32_FIND_DATAW()
                    h = _find_first(
                        _long_win_pattern(cur),
                        FIND_EX_INFO_BASIC,
                        ctypes.byref(data),
                        FIND_EX_SEARCH_NAME_MATCH,
                        None,
                        FIND_FIRST_EX_LARGE_FETCH,
                    )
                    if not h or h == INVALID_HANDLE_VALUE:
                        continue
                    raw_entries: list[tuple[str, bool, bool, bool, int, float]] = []
                    try:
                        while True:
                            nm = data.cFileName
                            if nm not in (".", ".."):
                                attrs = int(data.dwFileAttributes)
                                is_d = bool(attrs & FILE_ATTRIBUTE_DIRECTORY)
                                is_r = bool(attrs & FILE_ATTRIBUTE_REPARSE_POINT)
                                is_cloud = bool(attrs & CLOUD_PLACEHOLDER_MASK)
                                sz = 0 if is_d else ((int(data.nFileSizeHigh) << 32) | int(data.nFileSizeLow))
                                mt = _filetime_to_unix(data.ftLastWriteTime)
                                raw_entries.append((nm, is_d, is_r, is_cloud, sz, mt))
                            if not _find_next(h, ctypes.byref(data)):
                                break
                    finally:
                        _find_close(h)
                else:
                    raw_entries = [
                        (nm, is_d, is_r, is_cloud_placeholder(os.path.join(cur, nm)), sz, mt)
                        for nm, is_d, is_r, sz, mt in _iter_win32_entries(cur)
                    ]
            except OSError:
                continue
            for name, is_dir, is_rep, is_cloud, size, mtime in raw_entries:
                if scanned >= max_files or (cancel_event is not None and cancel_event.is_set()):
                    break
                if is_rep or is_cloud:
                    continue
                if is_dir:
                    if name.lower() in {".git", "$recycle.bin", "system volume information"} or is_migration_artifact_path(name):
                        continue
                    full = os.path.join(cur, name)
                    if not _is_excluded(full):
                        stack.append(full)
                else:
                    if size >= min_bytes:
                        full = os.path.join(cur, name)
                        norm = _canon_norm(full)
                        if norm not in seen and not _is_excluded(full):
                            seen.add(norm)
                            effective_ref = bool(is_ref or _is_in_ref(norm))
                            by_size[size].append((Path(full), effective_ref, mtime))
                            scanned += 1
    return by_size


_MEDIA_EXTS = {
    ".mp4", ".mkv", ".mov", ".avi", ".flv", ".wmv", ".webm", ".ts", ".m4v",
    ".mp3", ".wav", ".flac", ".aac", ".m4a", ".ogg",
    ".jpg", ".jpeg", ".png", ".webp", ".gif", ".bmp", ".tif", ".tiff", ".heic", ".raw", ".cr2", ".nef",
    ".psd", ".psb", ".prproj", ".aep", ".drp",
}
_DEV_AI_EXTS = {
    ".gguf", ".safetensors", ".pt", ".pth", ".ckpt", ".onnx", ".bin", ".weights",
    ".py", ".ipynb", ".js", ".ts", ".tsx", ".jsx", ".rs", ".go", ".cpp", ".c", ".h", ".java", ".cs",
    ".whl", ".conda", ".lock", ".wasm", ".pdb", ".lib", ".obj",
}
_APP_ARCHIVE_EXTS = {
    ".exe", ".msi", ".msix", ".appx", ".dll", ".iso", ".img", ".vhd", ".vhdx", ".vmdk", ".ova",
    ".zip", ".7z", ".rar", ".tar", ".gz", ".bz2", ".xz", ".zst", ".apk", ".ipa", ".dmg",
}
_DOCS_OFFICE_EXTS = {
    ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".md", ".txt", ".csv",
    ".json", ".yaml", ".yml", ".xml", ".toml", ".epub", ".mobi", ".azw3", ".xmind", ".one",
}
_TEMP_EXTS = {".tmp", ".temp", ".dmp", ".bak", ".old"}


def classify_file_category(full_path: str, file_name: str = "") -> str:
    """Classify a file into everyday Apple-style storage categories using ext + path hints."""
    name_low = (file_name or os.path.basename(full_path)).lower()
    ext = os.path.splitext(name_low)[1]
    plow = full_path.lower()

    if ext in _TEMP_EXTS or "\\.bak_migrate_" in plow:
        return "cache_temp"
    if any(tok in plow for tok in ("\\docker\\", "\\ollama\\", "\\huggingface\\", "\\comfyui\\", "\\stable-diffusion", "\\lmstudio\\")):
        return "dev_ai"
    if any(tok in plow for tok in ("\\steam", "\\epic games\\", "\\wegame", "\\riot games\\", "\\genshin", "\\mihoyo", "\\games\\")):
        return "apps_archives"
    if ext in _MEDIA_EXTS or any(
        tok in plow
        for tok in ("\\jianyingpro\\", "\\capcut\\", "\\premiere\\", "\\after effects\\", "\\davinci\\")
    ):
        return "media_video"
    if ext in _DEV_AI_EXTS or any(
        tok in plow
        for tok in (
            "\\node_modules\\",
            "\\.venv\\",
            "\\venv\\",
            "\\.git\\",
            "\\ollama\\",
            "\\huggingface\\",
            "\\comfyui\\",
            "\\stable-diffusion",
            "\\lmstudio\\",
            "\\docker\\",
            "\\miniconda",
            "\\anaconda",
            "\\.cargo\\",
            "\\.gradle\\",
            "\\projects\\",
            "\\workspace\\",
            "\\repos\\",
        )
    ):
        return "dev_ai"
    if ext in _APP_ARCHIVE_EXTS:
        return "apps_archives"
    if ext in _DOCS_OFFICE_EXTS:
        return "docs_office"
    if any(tok in plow for tok in ("\\cache\\", "\\code cache\\", "\\crashdumps\\", "\\tempfiles\\")):
        return "cache_temp"
    if any(
        tok in plow
        for tok in (
            "\\installers\\",
            "\\program files",
            "\\steam",
            "\\epic games\\",
            "\\wegame",
            "\\riot games\\",
            "\\genshin",
            "\\mihoyo",
            "\\games\\",
            "\\unity\\",
            "\\unreal",
        )
    ):
        return "apps_archives"
    if any(tok in plow for tok in ("\\documents\\", "\\obsidian", "\\notes\\")):
        return "docs_office"
    return "other_used"


def scan_drive_breakdown_win32(
    drive_root: str | Path,
    *,
    max_depth: int = 5,
    top_n: int = 25,
    min_file_mb: int = 20,
    node_budget: int = 120_000,
    time_budget_sec: float = 2.0,
    excluded_paths: list[str] | None = None,
    progress_cb: Callable[[int, int, int, str], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> dict[str, Any]:
    """Single-pass concurrent scan classifying drive folders & large files by everyday category."""
    root = Path(os.path.expandvars(str(drive_root)))
    if not root.exists():
        raise FileNotFoundError(f"Path not found: {root}")

    root_resolved = str(root.resolve())
    min_file_bytes = max(1, int(min_file_mb)) * 1024 * 1024
    excluded_norms = tuple(
        os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
        for p in (excluded_paths or [])
        if str(p).strip()
    )

    def _is_excluded(p: str) -> bool:
        if not excluded_norms:
            return False
        norm = os.path.abspath(p).rstrip("\\/").lower()
        return any(norm == ex or norm.startswith(ex + "\\") for ex in excluded_norms)

    started = time.monotonic()
    deadline = started + max(0.2, float(time_budget_sec))
    top_entries = _iter_win32_entries(root_resolved)

    cat_bytes: dict[str, int] = defaultdict(int)
    cat_samples: dict[str, list[dict[str, Any]]] = defaultdict(list)
    large_files: list[dict[str, Any]] = []
    top_dirs_to_scan: list[str] = []
    nodes_visited = len(top_entries)
    skip_sys = {"$recycle.bin", "system volume information", "$windows.~bt"}

    for name, is_dir, is_rep, size, mtime in top_entries:
        if is_rep or name.lower() in skip_sys:
            continue
        full_path = os.path.join(root_resolved, name)
        if _is_excluded(full_path):
            continue
        if is_dir:
            top_dirs_to_scan.append(full_path)
        else:
            cat = classify_file_category(full_path, name)
            cat_bytes[cat] += size
            if size >= min_file_bytes:
                entry = {"path": full_path, "name": name, "size_bytes": size, "category": cat, "is_dir": False, "mtime": mtime}
                large_files.append(entry)
                cat_samples[cat].append(entry)

    budget_lock = threading.Lock()
    shared_visited = nodes_visited

    def _walk_top(folder_path: str) -> tuple[str, int, int, dict[str, int], list[dict[str, Any]], dict[str, list[dict[str, Any]]], int, bool]:
        nonlocal shared_visited
        total = 0
        files = 0
        local_cat: dict[str, int] = defaultdict(int)
        local_large: list[dict[str, Any]] = []
        local_samples: dict[str, list[dict[str, Any]]] = defaultdict(list)
        visited = 0
        trunc = False
        stack: list[tuple[str, int]] = [(folder_path, 1)]

        while stack:
            if (cancel_event is not None and cancel_event.is_set()) or time.monotonic() >= deadline:
                trunc = True
                break
            with budget_lock:
                if shared_visited >= node_budget:
                    trunc = True
                    break
            cur, depth = stack.pop()
            try:
                children = _iter_win32_entries(cur)
            except OSError:
                continue
            visited += len(children)
            with budget_lock:
                shared_visited += len(children)
            for cname, cis_dir, crep, csize, cmt in children:
                if crep:
                    continue
                cpath = os.path.join(cur, cname)
                if _is_excluded(cpath):
                    continue
                if cis_dir:
                    if cname.lower() in skip_sys:
                        continue
                    if depth < max_depth:
                        stack.append((cpath, depth + 1))
                else:
                    total += csize
                    files += 1
                    cat = classify_file_category(cpath, cname)
                    local_cat[cat] += csize
                    if csize >= min_file_bytes:
                        item = {"path": cpath, "name": cname, "size_bytes": csize, "category": cat, "is_dir": False, "mtime": cmt}
                        local_large.append(item)
                        local_samples[cat].append(item)
        return folder_path, total, files, local_cat, local_large, local_samples, visited, trunc

    top_folders: list[dict[str, Any]] = []
    truncated = False
    total_buckets = len(top_dirs_to_scan)
    if progress_cb is not None:
        progress_cb(0, total_buckets, nodes_visited, root_resolved)

    if top_dirs_to_scan:
        workers = min(8, max(2, os.cpu_count() or 4), total_buckets)
        done_b = 0
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futs = {pool.submit(_walk_top, p): p for p in top_dirs_to_scan}
            for fut in as_completed(futs):
                fpath, ftotal, ffiles, fcat, flarge, fsamples, fvis, ftrunc = fut.result()
                done_b += 1
                nodes_visited += fvis
                if ftrunc:
                    truncated = True
                for k, v in fcat.items():
                    cat_bytes[k] += v
                large_files.extend(flarge)
                for k, slist in fsamples.items():
                    cat_samples[k].extend(slist)

                dom_cat = max(fcat.items(), key=lambda kv: kv[1])[0] if fcat else "other_used"
                folder_rec = {
                    "path": fpath,
                    "name": os.path.basename(fpath) or fpath,
                    "size_bytes": ftotal,
                    "file_count": ffiles,
                    "category": dom_cat,
                    "is_dir": True,
                }
                if ftotal > 0:
                    top_folders.append(folder_rec)
                    cat_samples[dom_cat].append(folder_rec)
                if progress_cb is not None:
                    with budget_lock:
                        live = shared_visited
                    progress_cb(done_b, total_buckets, live, fpath)

    top_folders.sort(key=lambda x: x["size_bytes"], reverse=True)
    large_files.sort(key=lambda x: x["size_bytes"], reverse=True)
    capped_samples: dict[str, list[dict[str, Any]]] = {}
    for k, arr in cat_samples.items():
        arr.sort(key=lambda x: x["size_bytes"], reverse=True)
        capped_samples[k] = arr[:18]

    return {
        "root": root_resolved,
        "category_bytes": dict(cat_bytes),
        "top_folders": top_folders[:top_n],
        "large_files": large_files[:top_n],
        "category_samples": capped_samples,
        "stats": {
            "nodes_visited": nodes_visited,
            "truncated": truncated,
            "cancelled": bool(cancel_event is not None and cancel_event.is_set()),
            "elapsed_ms": round((time.monotonic() - started) * 1000, 1),
        },
    }

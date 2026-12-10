"""Atomic file replacement and PID-validated lock utilities.

Inspired by Windows transient sharing retries (EACCES/EBUSY/EPERM) and
cross-process `.lock` takeover guards for reliable desktop coordination.
"""

from __future__ import annotations

import ctypes
import errno
import hashlib
import json
import os
import secrets
import time
from contextlib import contextmanager
from ctypes import wintypes
from pathlib import Path
from typing import Any, Callable, Iterator

_TRANSIENT_WIN_ERRORS = {errno.EACCES, errno.EBUSY, errno.EPERM}
_TRANSIENT_WINERRORS = {5, 32, 33}  # ERROR_ACCESS_DENIED, SHARING_VIOLATION, LOCK_VIOLATION
_PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
_STILL_ACTIVE = 259


def _is_transient_windows_error(exc: OSError) -> bool:
    if os.name != "nt":
        return False
    winerr = getattr(exc, "winerror", None)
    return exc.errno in _TRANSIENT_WIN_ERRORS or winerr in _TRANSIENT_WINERRORS


def is_pid_alive(pid: int) -> bool:
    """Return True if a Windows/POSIX process with `pid` is still active."""
    if pid <= 0 or pid > 0x7FFFFFFF:
        return False
    if pid == os.getpid():
        return True
    if os.name == "nt":
        kernel32 = ctypes.windll.kernel32
        open_proc = kernel32.OpenProcess
        open_proc.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        open_proc.restype = wintypes.HANDLE

        get_exit = kernel32.GetExitCodeProcess
        get_exit.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        get_exit.restype = wintypes.BOOL

        close_handle = kernel32.CloseHandle
        close_handle.argtypes = [wintypes.HANDLE]
        close_handle.restype = wintypes.BOOL

        handle = open_proc(_PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not handle:
            err = kernel32.GetLastError()
            # Access denied (5) means process exists under higher privilege.
            return err == 5
        try:
            exit_code = wintypes.DWORD(0)
            if not get_exit(handle, ctypes.byref(exit_code)):
                return False
            return exit_code.value == _STILL_ACTIVE
        finally:
            close_handle(handle)
    try:
        os.kill(pid, 0)
        return True
    except OSError as exc:
        return exc.errno != errno.ESRCH


def _cleanup_stale_atomic_tmps(path: Path, *, max_age_sec: float = 3600.0) -> None:
    """Opportunistically prune ancient `.tmp` leftovers from hard-killed processes without touching active writers."""
    prefix = f"{path.name}."
    now = time.time()
    try:
        for sibling in path.parent.iterdir():
            if sibling.name.startswith(prefix) and sibling.name.endswith(".tmp"):
                try:
                    if (now - sibling.stat().st_mtime) >= max_age_sec:
                        sibling.unlink(missing_ok=True)
                except OSError:
                    continue
    except OSError:
        pass


def write_text_atomic(path: Path, content: str, encoding: str = "utf-8") -> None:
    """Write `content` to a sibling temp file and atomically replace `path`."""
    path.parent.mkdir(parents=True, exist_ok=True)
    _cleanup_stale_atomic_tmps(path)
    tmp_path = path.parent / f"{path.name}.{secrets.token_hex(6)}.tmp"
    try:
        fd = os.open(
            str(tmp_path),
            os.O_WRONLY | os.O_CREAT | os.O_EXCL,
            0o600,
        )
        try:
            data = content.encode(encoding)
            view = memoryview(data)
            written = 0
            while written < len(data):
                written += os.write(fd, view[written:])
            os.fsync(fd)
        finally:
            os.close(fd)

        _retry_transient_win(lambda: os.replace(tmp_path, path), max_attempts=9, initial_delay=0.02)
    except BaseException:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except OSError:
            pass
        raise


def _retry_transient_win(
    op: Callable[[], None],
    *,
    max_attempts: int = 9,
    initial_delay: float = 0.02,
    max_delay: float = 0.25,
) -> None:
    """Retry transient Windows file/folder lock errors (Defender/Indexer handles)."""
    delay = initial_delay
    for attempt in range(max_attempts):
        try:
            op()
            return
        except OSError as exc:
            if not _is_transient_windows_error(exc) or attempt >= max_attempts - 1:
                raise
            time.sleep(delay)
            delay = min(delay * 2.0, max_delay)


def rename_path_with_retry(src: Path, dst: Path, *, max_attempts: int = 9) -> None:
    """Rename a file or directory with Windows transient lock retry backoff."""
    _retry_transient_win(lambda: src.rename(dst), max_attempts=max_attempts, initial_delay=0.03, max_delay=0.25)


def write_json_atomic(path: Path, payload: Any) -> None:
    """Serialize `payload` as UTF-8 JSON and replace `path` atomically."""
    text = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    write_text_atomic(path, text, encoding="utf-8")


def _try_take_over_dead_lock(lock_path: Path, *, orphan_grace_sec: float = 0.05) -> bool:
    try:
        st = lock_path.stat()
        record = lock_path.read_text(encoding="utf-8")
    except OSError:
        return False
    stripped = record.strip()
    if stripped.isdigit():
        holder_pid = int(stripped)
        if is_pid_alive(holder_pid):
            return False
    else:
        # Process crashed between O_EXCL lock creation and writing its PID (0-byte / partial lock).
        if (time.time() - st.st_mtime) < orphan_grace_sec:
            return False
        holder_pid = -1

    digest = hashlib.sha256(record.encode("utf-8")).hexdigest()[:16]
    claim_path = lock_path.parent / f"{lock_path.name}.takeover-{digest}"
    try:
        fd = os.open(str(claim_path), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            os.write(fd, f"{os.getpid()}\n".encode("ascii"))
        finally:
            os.close(fd)
    except OSError:
        return False

    try:
        try:
            current = lock_path.read_text(encoding="utf-8")
        except OSError:
            return False
        if current != record or (holder_pid > 0 and is_pid_alive(holder_pid)):
            return False
        try:
            lock_path.unlink()
            return True
        except OSError:
            return False
    finally:
        try:
            claim_path.unlink()
        except OSError:
            pass


@contextmanager
def file_lock(target_path: Path, timeout_sec: float = 5.0) -> Iterator[None]:
    """Serialize writers across threads/processes using a `<target>.lock` guard."""
    target_path.parent.mkdir(parents=True, exist_ok=True)
    lock_path = target_path.parent / f"{target_path.name}.lock"
    deadline = time.monotonic() + timeout_sec
    acquired = False

    while True:
        try:
            fd = os.open(str(lock_path), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            try:
                os.write(fd, f"{os.getpid()}\n".encode("ascii"))
            finally:
                os.close(fd)
            acquired = True
            break
        except OSError as exc:
            if exc.errno not in (errno.EEXIST, errno.EPERM, errno.EACCES):
                raise
            if _try_take_over_dead_lock(lock_path):
                continue
            if time.monotonic() >= deadline:
                raise TimeoutError(f"Timed out waiting for lock: {lock_path}") from exc
            time.sleep(0.03)

    try:
        yield
    finally:
        if acquired:
            try:
                if lock_path.exists():
                    content = lock_path.read_text(encoding="utf-8").strip()
                    if content == str(os.getpid()):
                        lock_path.unlink()
            except OSError:
                pass

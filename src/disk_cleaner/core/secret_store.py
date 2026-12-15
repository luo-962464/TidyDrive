"""Isolated DPAPI-encrypted secret storage for AI provider API keys."""

from __future__ import annotations

import base64
import ctypes
import hashlib
import hmac
import json
import os
from ctypes import wintypes
from pathlib import Path
from typing import Any

from .atomic_io import file_lock, write_json_atomic

CRYPTPROTECT_UI_FORBIDDEN = 0x01
_BASE_ENTROPY = b"TidyDrive::AISecret::v1"


class _DATA_BLOB(ctypes.Structure):
    _fields_ = [
        ("cbData", wintypes.DWORD),
        ("pbData", ctypes.POINTER(ctypes.c_char)),
    ]


def normalize_endpoint_key(provider: str, base_url: str) -> str:
    """Return canonical fingerprint for (provider, base_url) endpoint binding."""
    prov = str(provider or "").strip().lower()
    url = str(base_url or "").strip().rstrip("/").lower()
    raw = f"{prov}|{url}".encode("utf-8")
    return hashlib.sha256(raw).hexdigest()[:24]


def mask_secret(raw_key: str) -> str:
    """Return UI-safe masked preview without exposing raw key material."""
    val = str(raw_key or "").strip()
    if not val:
        return ""
    if len(val) <= 8:
        return "*" * len(val)
    return f"{val[:4]}{'*' * max(4, min(12, len(val) - 8))}{val[-4:]}"


def _dpapi_protect(plaintext: bytes, entropy: bytes) -> bytes:
    crypt32 = ctypes.windll.crypt32
    kernel32 = ctypes.windll.kernel32
    crypt32.CryptProtectData.argtypes = [
        ctypes.POINTER(_DATA_BLOB),
        wintypes.LPCWSTR,
        ctypes.POINTER(_DATA_BLOB),
        ctypes.c_void_p,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(_DATA_BLOB),
    ]
    crypt32.CryptProtectData.restype = wintypes.BOOL
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p

    in_buf = ctypes.create_string_buffer(plaintext, len(plaintext))
    ent_buf = ctypes.create_string_buffer(entropy, len(entropy))
    in_blob = _DATA_BLOB(len(plaintext), in_buf)
    ent_blob = _DATA_BLOB(len(entropy), ent_buf)
    out_blob = _DATA_BLOB()

    ok = crypt32.CryptProtectData(
        ctypes.byref(in_blob),
        "TidyDrive AISecret",
        ctypes.byref(ent_blob),
        None,
        None,
        CRYPTPROTECT_UI_FORBIDDEN,
        ctypes.byref(out_blob),
    )
    if not ok:
        raise OSError(ctypes.get_last_error(), "DPAPI CryptProtectData failed")
    try:
        return ctypes.string_at(out_blob.pbData, out_blob.cbData)
    finally:
        if out_blob.pbData:
            kernel32.LocalFree(out_blob.pbData)


def _dpapi_unprotect(ciphertext: bytes, entropy: bytes) -> bytes:
    crypt32 = ctypes.windll.crypt32
    kernel32 = ctypes.windll.kernel32
    crypt32.CryptUnprotectData.argtypes = [
        ctypes.POINTER(_DATA_BLOB),
        ctypes.c_void_p,
        ctypes.POINTER(_DATA_BLOB),
        ctypes.c_void_p,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(_DATA_BLOB),
    ]
    crypt32.CryptUnprotectData.restype = wintypes.BOOL
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p

    in_buf = ctypes.create_string_buffer(ciphertext, len(ciphertext))
    ent_buf = ctypes.create_string_buffer(entropy, len(entropy))
    in_blob = _DATA_BLOB(len(ciphertext), in_buf)
    ent_blob = _DATA_BLOB(len(entropy), ent_buf)
    out_blob = _DATA_BLOB()

    ok = crypt32.CryptUnprotectData(
        ctypes.byref(in_blob),
        None,
        ctypes.byref(ent_blob),
        None,
        None,
        CRYPTPROTECT_UI_FORBIDDEN,
        ctypes.byref(out_blob),
    )
    if not ok:
        raise OSError(ctypes.get_last_error(), "DPAPI CryptUnprotectData failed")
    try:
        return ctypes.string_at(out_blob.pbData, out_blob.cbData)
    finally:
        if out_blob.pbData:
            kernel32.LocalFree(out_blob.pbData)


def _posix_xor_stream(payload: bytes, entropy: bytes, nonce: bytes) -> bytes:
    """Fallback keyed stream transform when running unit tests on non-Windows hosts."""
    out = bytearray(len(payload))
    counter = 0
    idx = 0
    while idx < len(payload):
        block = hmac.new(entropy, nonce + counter.to_bytes(4, "big"), hashlib.sha256).digest()
        for b in block:
            if idx >= len(payload):
                break
            out[idx] = payload[idx] ^ b
            idx += 1
        counter += 1
    return bytes(out)


class SecretStore:
    """Per-workspace encrypted credential vault keeping API keys out of settings.json."""

    def __init__(self, vault_path: str | Path) -> None:
        self.vault_path = Path(vault_path)

    @classmethod
    def for_settings(cls, settings_path: str | Path) -> "SecretStore":
        sp = Path(settings_path)
        return cls(sp.parent / "ai_secrets.vault.json")

    def _read_vault(self) -> dict[str, Any]:
        if not self.vault_path.exists():
            return {"version": 1, "entries": {}}
        try:
            data = json.loads(self.vault_path.read_text(encoding="utf-8"))
            if isinstance(data, dict) and isinstance(data.get("entries"), dict):
                return data
        except Exception:
            pass
        return {"version": 1, "entries": {}}

    @staticmethod
    def _entropy(profile_id: str, endpoint_fp: str) -> bytes:
        return _BASE_ENTROPY + b"|" + profile_id.encode("utf-8") + b"|" + endpoint_fp.encode("utf-8")

    def _seal(self, secret: str, profile_id: str, endpoint_fp: str) -> tuple[str, str]:
        raw = secret.encode("utf-8")
        entropy = self._entropy(profile_id, endpoint_fp)
        if os.name == "nt":
            blob = _dpapi_protect(raw, entropy)
            return "dpapi_v1", base64.b64encode(blob).decode("ascii")
        nonce = os.urandom(16)
        cipher = _posix_xor_stream(raw, entropy, nonce)
        mac = hmac.new(entropy, nonce + cipher, hashlib.sha256).digest()
        return "hmac_v1", base64.b64encode(nonce + mac + cipher).decode("ascii")

    def _unseal(self, scheme: str, cipher_b64: str, profile_id: str, endpoint_fp: str) -> str:
        blob = base64.b64decode(cipher_b64.encode("ascii"))
        entropy = self._entropy(profile_id, endpoint_fp)
        if scheme == "dpapi_v1":
            if os.name != "nt":
                return ""
            return _dpapi_unprotect(blob, entropy).decode("utf-8")
        if scheme == "hmac_v1":
            if len(blob) < 48:
                return ""
            nonce = blob[:16]
            mac = blob[16:48]
            cipher = blob[48:]
            expected = hmac.new(entropy, nonce + cipher, hashlib.sha256).digest()
            if not hmac.compare_digest(mac, expected):
                return ""
            return _posix_xor_stream(cipher, entropy, nonce).decode("utf-8")
        return ""

    def set_secret(
        self,
        profile_id: str,
        secret: str,
        *,
        provider: str,
        base_url: str,
    ) -> dict[str, Any]:
        pid = str(profile_id or "").strip()
        val = str(secret or "").strip()
        if not pid:
            raise ValueError("profile_id required")
        endpoint_fp = normalize_endpoint_key(provider, base_url)
        with file_lock(self.vault_path):
            vault = self._read_vault()
            entries = vault.setdefault("entries", {})
            if not val:
                entries.pop(pid, None)
                write_json_atomic(self.vault_path, vault)
                return {"has_api_key": False, "api_key_masked": "", "endpoint_fp": endpoint_fp}
            scheme, cipher_b64 = self._seal(val, pid, endpoint_fp)
            masked = mask_secret(val)
            entries[pid] = {
                "scheme": scheme,
                "endpoint_fp": endpoint_fp,
                "masked": masked,
                "ciphertext": cipher_b64,
            }
            write_json_atomic(self.vault_path, vault)
        return {"has_api_key": True, "api_key_masked": masked, "endpoint_fp": endpoint_fp}

    def get_secret(
        self,
        profile_id: str,
        *,
        provider: str,
        base_url: str,
    ) -> str:
        pid = str(profile_id or "").strip()
        if not pid:
            return ""
        endpoint_fp = normalize_endpoint_key(provider, base_url)
        vault = self._read_vault()
        entry = vault.get("entries", {}).get(pid)
        if not isinstance(entry, dict):
            return ""
        if entry.get("endpoint_fp") != endpoint_fp:
            return ""
        try:
            return self._unseal(
                str(entry.get("scheme", "")),
                str(entry.get("ciphertext", "")),
                pid,
                endpoint_fp,
            )
        except Exception:
            return ""

    def get_meta(
        self,
        profile_id: str,
        *,
        provider: str,
        base_url: str,
    ) -> dict[str, Any]:
        pid = str(profile_id or "").strip()
        endpoint_fp = normalize_endpoint_key(provider, base_url)
        vault = self._read_vault()
        entry = vault.get("entries", {}).get(pid)
        if not isinstance(entry, dict) or entry.get("endpoint_fp") != endpoint_fp:
            return {"has_api_key": False, "api_key_masked": "", "endpoint_fp": endpoint_fp}
        return {
            "has_api_key": bool(entry.get("ciphertext")),
            "api_key_masked": str(entry.get("masked", "")),
            "endpoint_fp": endpoint_fp,
        }

    def delete_secret(self, profile_id: str) -> None:
        pid = str(profile_id or "").strip()
        if not pid or not self.vault_path.exists():
            return
        with file_lock(self.vault_path):
            vault = self._read_vault()
            if pid in vault.get("entries", {}):
                vault["entries"].pop(pid, None)
                write_json_atomic(self.vault_path, vault)

    def clear_all(self) -> None:
        if not self.vault_path.exists():
            return
        with file_lock(self.vault_path):
            write_json_atomic(self.vault_path, {"version": 1, "entries": {}})

# TidyDrive

**English** | [简体中文](README.zh-CN.md)

[![M8ven Score](https://m8ven.ai/badge/mcp/luo-962464/tidydrive)](https://m8ven.ai/mcp/luo-962464/tidydrive?s=readme)

> Zero-dependency Apple Liquid Glass Windows storage organizer: instant `$MFT` & Win32 disk insight, Recycle-Bin-first safe cleanup, lossless NTFS Junction migration & restore, zero-loss hardlink deduplication, smart Downloads archiving, built-in offline/API AI inspector, and gated MCP Server.

---

## ✨ Key Features

- **Zero External Dependencies**: Built purely on Python 3.12+ standard library + Win32 `ctypes` (`dependencies = []`). Works out of the box with no third-party cleaner required.
- **Safety & Guardrails First**:
  - Standard deletions always go to the **Windows Recycle Bin** first (`SHFileOperationW`), blocking silent permanent deletion if a drive disables the Recycle Bin or exceeds capacity limits.
  - System roots (`Windows`, `Program Files`, user profile roots, `.git`, `.ssh`, `.gnupg`) and un-hydrated cloud placeholders (OneDrive) are hard-blocked by immutable guardrails.
  - Real-time SQLite operation ledger (`ledger.db`) tracks every cleanup, archive, hardlink merge, and migration.
- **Lossless Migration & Restore**:
  - Transactional `robocopy` + exact file/byte integrity check + native NTFS Junction (`IO_REPARSE_TAG_MOUNT_POINT`) migration with `.bak_migrate` backup.
  - Includes broken-junction diagnostics, conflict-safe repair, hot/cold drive presets (Steam / Epic / Ollama / HuggingFace / ComfyUI), and full **Restore Back to Origin**.
- **New-PC Anti-Bloat & Daily Sentinels**:
  - One-click developer/AI environment redirects (`UV_CACHE_DIR`, `PIP_CACHE_DIR`, `NPM_CONFIG_CACHE`, `HF_HOME`, `OLLAMA_MODELS`, `CARGO_HOME`, `GRADLE_USER_HOME`) and safe pre-mount junctions.
  - **Space Thief Diagnosis** comparing historical snapshots to pinpoint sudden bloat, plus **3-second End-of-Day Cleanup**.
- **Deduplication & Hardlink Merging**:
  - 3-stage `Size -> Head/Tail 64KB BLAKE2b -> Full SHA-256` with SQLite cache, reference-drive lock protection, pagination, and **zero-loss same-volume NTFS hardlink merging**.
- **Smart Archiving & Privacy-Redacted Reports**:
  - Preview and organize cluttered `Downloads` / `Desktop` files into tidy category subfolders with conflict-safe renaming (`file (1).ext`).
  - Export redacted Markdown health reports and multi-aspect Bento share cards (`3:4 / 9:16 / 1:1 / 16:9`) with Windows usernames stripped automatically.
- **Instant Local Search & `$MFT`**:
  - BFS user-priority SQLite file index with USN Journal freshness tracking, plus optional Administrator NTFS `$MFT` direct volume parsing.
- **MCP Ready**:
  - Exposes 27 annotated MCP tools to Claude Desktop / Antigravity / Cursor, physically isolating all destructive actions behind `APP_ONLY_META` local UI confirmation.

---

## 🚀 Quick Start

### 1. Silent Desktop App Launch (Recommended)
- **GitHub Releases**: Download the latest release from [Releases](https://github.com/luo-962464/TidyDrive/releases), extract all files to a normal folder, and double-click **`TidyDrive.exe`** (native GUI `/target:winexe` launcher with zero console flash).
- **Source Checkout (Windows)**:
  - Build `TidyDrive.exe` locally with Windows' built-in .NET compiler: run `launcher_src\build_launcher.cmd`
  - Or run directly in PowerShell:

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<path-to-repo>\src"
pythonw -m disk_cleaner --app
```

### 2. Read-only CLI Diagnosis

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<path-to-repo>\src"
python -m disk_cleaner --diagnose
```

### 3. MCP Server Configuration (`mcp_config.json`)

```json
{
  "mcpServers": {
    "tidydrive": {
      "command": "python",
      "args": ["-m", "disk_cleaner", "--mcp"],
      "env": {
        "PYTHONUTF8": "1",
        "PYTHONPATH": "<path-to-repo>/src"
      }
    }
  }
}
```

---

## 🛡️ Security & Disclaimer

- Unsigned scripts/binaries modifying files in `C:\Users` or user environment variables may trigger heuristic alerts in third-party antivirus software until code-signed. All operations are previewable, logged locally, and routed to the Recycle Bin by default.
- **Disclaimer**: Provided under the [MIT License](LICENSE) on an "AS-IS" basis. Always close active apps before migration, keep `.bak_migrate` backups until verified, and double-check AI folder suggestions before deleting personal data.

---

## 🧪 Running Tests

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<path-to-repo>\src"
python -m unittest discover -s tests -v
```

---

## 🔐 Code Signing Policy

- Official Windows release builds of **TidyDrive** are compiled reproducibly via GitHub Actions (`.github/workflows/release.yml`) directly from public source code.
- Only repository maintainers can trigger signed release tags after review and passing tests.
- Free open-source code signing is planned via [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).
- Security issues and privacy guarantees are documented in [SECURITY.md](SECURITY.md).

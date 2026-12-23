# TidyDrive · 磁盘轻收纳

[![M8ven Score](https://m8ven.ai/badge/mcp/luo-962464/tidydrive)](https://m8ven.ai/mcp/luo-962464/tidydrive?s=readme)

> Zero-dependency Apple Liquid Glass Windows storage organizer: instant `$MFT` & Win32 disk insight, Recycle-Bin-first safe cleanup, lossless `mklink /J` folder migration & rollback, hardlink-aware deduplication, built-in offline/API AI inspector, and gated MCP Server.
>
> 零外部依赖的苹果液态玻璃风格 Windows 磁盘轻收纳工具：内置 `$MFT` 与 Win32 多线程透视、默认先进回收站的安全瘦身、支持搬回原位的无损搬家、硬链接感知跨盘去重、内置 AI 文件夹识别，以及权限可控的 MCP AI 联动接口。

---

## ✨ 核心特性 · Key Features

- **开箱即用 · Zero External Dependencies**: Built purely on Python 3.12 stdlib + Win32 `ctypes`. No third-party cleaner, Everything, or WizTree installation required.
- **安全可逆 · Safety & Guardrails First**:
  - Standard deletions always go to the **Windows Recycle Bin** first (`SHFileOperationW`).
  - System folders (`Windows\System32`, `Program Files`, user profile roots, `.git`, `.ssh`) and un-hydrated cloud files (OneDrive placeholders) are protected by hard-coded guardrails.
  - Real-time operation ledger (`ledger.db`) tracks what was moved and when.
- **无损搬家与一键搬回 · Lossless Migration & Restore**:
  - Transactional `robocopy` + byte/count integrity check + native NTFS Junction (`IO_REPARSE_TAG_MOUNT_POINT`) migration with `.bak_migrate` backup.
  - Includes broken-junction diagnostics, live repair, and full **Restore Back to Origin (一键搬回原位)**.
- **跨盘去重 · Hardlink-Aware Deduplication**:
  - 3-stage `Size -> Head/Tail 64KB BLAKE2b -> Full SHA-256` with SQLite cache, NTFS hardlink collapsing, reference-drive lock protection, and paginated group cleanup.
- **内置全盘搜索 & `$MFT` · Instant Local Index & `$MFT`**:
  - Built-in SQLite file index + optional Administrator NTFS `$MFT` direct volume parsing for sub-second drive breakdown and file lookup.
- **战报海报 & 双语 · Bento Share Poster (`3:4 / 9:16 / 1:1 / 16:9`) & Bilingual (`中文 / EN`)**:
  - Multi-aspect-ratio sanitized Bento share cards (privacy masking toggle included) and sanitized Markdown diagnostic reports — zero usernames or private folders leaked.
- **MCP Ready**: Expose gated `read` / `propose` tools to Claude Desktop / Antigravity / Cursor with app-only human confirmation for destructive execution.

---

## 🚀 快速启动 · Quick Start

### 1. 桌面无黑框启动（推荐） / Silent Desktop App Launch
- **Portable Release**: Download the green portable zip from Releases, extract all files, and double-click **`TidyDrive.exe`** (native GUI `/target:winexe` launcher with zero terminal flash).
- **Source Checkout (Windows)**:
  - Build `TidyDrive.exe` locally using Windows built-in .NET compiler: run `launcher_src\build_launcher.cmd`
  - Or run directly in PowerShell:

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<path-to-repo>\src"
pythonw -m disk_cleaner --app
```

### 2. 终端只读体检 / Read-only CLI Diagnosis

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<path-to-repo>\src"
python -m disk_cleaner --diagnose
```

### 3. 接入 AI 客户端 / MCP Server Configuration (`mcp_config.json`)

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

## 🛡️ 关于安全软件提示与免责说明 / Security & Safety Notice

- Because unsigned scripts modifying files in `C:\Users` or environment variables may trigger heuristic alerts in third-party AV monitors until code-signed, all actions are strictly previewed first, logged locally, and routed to the Recycle Bin.
- **Disclaimer**: Provided under the [MIT License](LICENSE) on an "AS-IS" basis. Always close active apps before migration, keep `.bak_migrate` backups until you verify apps work cleanly, and double-check AI folder suggestions before deleting personal data.

---

## 🧪 运行测试 · Running Tests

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

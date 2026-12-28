# TidyDrive

**English** | [简体中文](README.zh-CN.md)

[![M8ven Score](https://m8ven.ai/badge/mcp/luo-962464/tidydrive)](https://m8ven.ai/mcp/luo-962464/tidydrive?s=readme)

> Easy, safe Windows disk cleaner & C/D drive organizer — a single **~5.2 MB pure-Rust native app** (`TidyDriveGlass.exe`) with zero runtime dependencies, Recycle-Bin-first safety, plain-language guidance, and an optional Python/MCP companion.

![TidyDrive Light Overview](docs/images/overview-light.png)
![TidyDrive Dark Overview](docs/images/overview-dark.png)

---

## ✨ Why Everyday Users Love TidyDrive

- **Single Portable File (~5.2 MB, No Installer)**: Built in pure Rust + native GPU rendering (`wgpu` / DirectX 12) with static CRT linking (`+crt-static`). No Python, Node, WebView2, or extra runtime needed.
- **One-Click Safe Cleanup**: Open the app and click **Quick Scan ›** right on the Overview card. Safe junk is pre-selected automatically — your chats, photos, and personal files are protected by default.
- **Recycle Bin First**: Every regular cleanup sends files to the **Windows Recycle Bin** first so you can restore anything by mistake.
- **Smart Space Insight & Hold Box**:
  - See what fills `C:` / `D:` / `E:` visually with interactive colored bars and instant folder browsing.
  - **Deep Find** automatically discovers forgotten app caches and upgrade leftovers across all drives — move them to a **7-day Hold Box** first, then delete permanently only after everything runs smoothly.
- **Safe Duplicate Finder**: Automatically picks the best green **Keep** copy per group, verifies files byte-for-byte before deleting, and supports same-drive space-saving merging.
- **Move Big Folders Safely**: Relocate large app data or cache folders off `C:` to `D:`/`E:` while keeping your apps working normally — with pre-move safety checks, backups, and one-click rollback.
- **Quick AI Inspector (Offline-First)**: Don't recognize a folder? Right-click → ask what it is, or drag & drop it onto the window. Works offline out of the box, with optional encrypted API key support for DeepSeek, Qwen, Gemini, Claude, Kimi, GLM, or local Ollama.

---

## 🚀 Quick Start (Native Desktop App)

### 1. Download & Run
1. Go to [GitHub Releases](https://github.com/luo-962464/TidyDrive/releases) and download **`TidyDrive-Glass-win64.exe`** (and `SHA256SUMS-native.txt` to verify).
2. Double-click to run directly — no installation required.
3. **If Windows SmartScreen warns "Windows protected your PC"**:
   - Step 1: Click **More info** (*更多信息*).
   - Step 2: Click **Run anyway** (*仍要运行*).
   - *(Tip: Because this is an independent open-source app without a commercial EV certificate yet, SmartScreen shows this prompt until community trust builds up.)*

### Verify File Integrity (SHA-256)
```powershell
Get-FileHash .\TidyDrive-Glass-win64.exe -Algorithm SHA256
```
Compare the output against `SHA256SUMS-native.txt` from the same release page.

### 2. Build From Source (Rust)
```powershell
cd native_wgpu
cargo test --release
cargo build --release
# Output: native_wgpu\target\release\TidyDriveGlass.exe
```

---

## 🧰 Optional: Python CLI & MCP Companion (For Developers / AI Tools)

The original zero-dependency Python 3.12+ line remains in `src/disk_cleaner/` for headless diagnosis and MCP integration with Claude Desktop / Cursor / Antigravity:

```powershell
# Read-only CLI diagnosis
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<path-to-repo>\src"
python -m disk_cleaner --diagnose

# Legacy Python tests
python -m unittest discover -s tests -v
```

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

## 🛡️ Safety, Privacy & Disclaimer

- Standard deletions always go to the **Windows Recycle Bin** first. Core Windows folders, user profile roots, `.git`/`.ssh` keys, and un-downloaded cloud placeholders (OneDrive) are hard-blocked.
- Optional AI features mask Windows usernames by default and store API keys encrypted locally on your PC.
- **Unsigned heuristic note**: Antivirus tools may occasionally flag unsigned apps that move folders in `C:\Users` or update user settings. Review the source code or verify the SHA-256 hash before whitelisting.
- **Disclaimer**: Provided under the [MIT License](LICENSE) on an "AS-IS" basis. Close active apps before moving their folders, and keep backups until verified.

---

## 🔐 Release & Code Signing Policy

- Native Windows releases are built reproducibly via GitHub Actions (`.github/workflows/release-native.yml`) directly from public source code with `SHA256SUMS-native.txt` published alongside the binary.
- Legacy Python releases remain documented under `.github/workflows/release.yml`.
- We plan to reapply for free open-source code signing via [SignPath Foundation](https://signpath.org/) as community adoption grows.
- See [SECURITY.md](SECURITY.md) for security and privacy details.

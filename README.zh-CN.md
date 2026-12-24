# TidyDrive · 磁盘轻收纳

[English](README.md) | **简体中文**

[![M8ven Score](https://m8ven.ai/badge/mcp/luo-962464/tidydrive)](https://m8ven.ai/mcp/luo-962464/tidydrive?s=readme)

> 零外部依赖的苹果液态玻璃风格 Windows 磁盘轻收纳工具：内置 `$MFT` 与 Win32 多线程透视、默认先进回收站的安全瘦身、支持搬回原位的无损搬家、同盘硬链接零损去重、下载区智能归档、内置离线/API AI 文件夹识别，以及权限隔离的 MCP AI 联动接口。

---

## ✨ 核心特性

- **零外部依赖 · 开箱即用**：纯 Python 3.12+ 标准库 + Win32 `ctypes` 实现（`dependencies = []`），无需额外安装第三方清理或索引工具。
- **安全护栏与可逆兜底**：
  - 常规清理一律优先送入 **Windows 回收站**（`SHFileOperationW`）；若所在盘禁用了回收站或目标超过容量上限，自动硬拦截，防止静默永久删除。
  - 硬编码保护系统核心目录（`Windows`、`Program Files`、用户根目录、`.git`、`.ssh`、`.gnupg`）以及未下载到本地的云盘占位符（OneDrive）。
  - 内置 SQLite 本地操作账本（`ledger.db`），完整记录每次清理、归档、硬链接合并与搬家操作。
- **无损搬家与一键搬回**：
  - 事务级 `robocopy` + 全树文件数/字节严格校验 + 原生 NTFS Junction 软连接迁移，自动保留 `.bak_migrate` 备份。
  - 支持断链/篡改巡检修复、游戏与 AI 模型冷热盘互换预设（Steam / Epic / Ollama / HuggingFace / ComfyUI）以及**一键搬回原位**。
- **装机防爆与日常高频哨兵**：
  - 一键重定向 7 项开发/AI 环境变量（`UV_CACHE_DIR`、`PIP_CACHE_DIR`、`NPM_CONFIG_CACHE`、`HF_HOME`、`OLLAMA_MODELS`、`CARGO_HOME`、`GRADLE_USER_HOME`）并支持空目录预挂载。
  - **「谁偷走了我的空间」**历史快照突减排查 + **「今日收工一键清场」**（3 秒极速模式）。
- **跨盘去重与零损硬链接合体**：
  - `体积 -> 头尾 64KB BLAKE2b -> 全量 SHA-256` 三段式精确比对，支持基准盘锁定保护、分页清理，以及**同盘 NTFS 硬链接合体**（所有路径照常可读，物理仅占 1 份空间）。
- **智能归档与脱敏分享报告**：
  - 预览并整理杂乱的「下载 / 桌面」顶层文件到分类子目录，遇同名文件自动改名（`文件名 (1).ext`）绝不覆盖。
  - 一键导出隐去 Windows 用户名与隐私目录的 Markdown 体检单与多比例 Bento 瘦身战报卡片（`3:4 / 9:16 / 1:1 / 16:9`）。
- **内置全盘搜索与 `$MFT`**：
  - BFS 用户目录优先的 SQLite 本地文件索引 + USN Journal 新鲜度游标检测；管理员模式下可直读 NTFS `$MFT` 秒算全盘分布。
- **MCP 安全联动**：
  - 内置 27 个带完整 `ToolAnnotations` 的 MCP 工具，所有删除/搬家等破坏性操作均标为 `APP_ONLY_META`，物理隔离在本地 UI 内由人确认执行。

---

## 🚀 快速启动

### 1. 桌面无黑框启动（推荐）
- **正式发布包**：前往 [Releases](https://github.com/luo-962464/TidyDrive/releases) 下载最新版本，完整解压到普通文件夹后双击 **`TidyDrive.exe`**（原生 `/target:winexe` 零黑框启动器）。
- **源码运行（Windows）**：
  - 可运行 `launcher_src\build_launcher.cmd` 用系统自带 .NET 编译器编译 `TidyDrive.exe`；
  - 或直接在 PowerShell 中启动：

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<仓库路径>\src"
pythonw -m disk_cleaner --app
```

### 2. 终端只读体检

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<仓库路径>\src"
python -m disk_cleaner --diagnose
```

### 3. 接入 AI 客户端（`mcp_config.json`）

```json
{
  "mcpServers": {
    "tidydrive": {
      "command": "python",
      "args": ["-m", "disk_cleaner", "--mcp"],
      "env": {
        "PYTHONUTF8": "1",
        "PYTHONPATH": "<仓库路径>/src"
      }
    }
  }
}
```

---

## 🛡️ 关于安全软件提示与免责说明

- 未完成商业/开源代码签名前，操作 `C:\Users` 或环境变量可能会触发部分杀软（360 / 火绒 / Defender）的启发式提示。本项目全部动作先预览、有账本、默认先进回收站，源码完全公开透明。
- **免责声明**：本项目基于 [MIT License](LICENSE) 按现状（AS-IS）提供。迁移前请先关闭相关占用软件，确认运行正常后再清理 `.bak_migrate` 备份，清理前请核对 AI 给出的目录建议。

---

## 🧪 运行测试

```powershell
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<仓库路径>\src"
python -m unittest discover -s tests -v
```

---

## 🔐 代码签名政策（Code Signing Policy）

- **TidyDrive** 官方 Windows 发布包均通过 GitHub Actions（`.github/workflows/release.yml`）直接从公开源码可复现构建。
- 仅仓库维护者在代码审核与全量测试通过后方可触发正式发布标签。
- 免费开源代码签名计划通过 [SignPath.io](https://signpath.io/) 申请，证书由 [SignPath Foundation](https://signpath.org/) 颁发。
- 安全漏洞反馈与隐私保障机制详见 [SECURITY.md](SECURITY.md)。

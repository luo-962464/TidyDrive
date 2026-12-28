# TidyDrive · 一键清理 C/D 盘小助手

[English](README.md) | **简体中文**

[![M8ven Score](https://m8ven.ai/badge/mcp/luo-962464/tidydrive)](https://m8ven.ai/mcp/luo-962464/tidydrive?s=readme)

> 简单、放心、不折腾的 Windows 清理工具：**约 5.2 MB 单文件纯 Rust 原生软件**（`TidyDriveGlass.exe`），不用装环境、双击即用，界面通俗易懂，所有常规清理默认先放进 Windows 回收站。

![TidyDrive 浅色概览](docs/images/overview-light.png)
![TidyDrive 深色概览](docs/images/overview-dark.png)

---

## ✨ 为什么普通用户也能放心用

- **单文件免安装（约 5.2 MB）**：纯 Rust 原生编写，GPU 液态玻璃界面（`wgpu` / DirectX 12），静态打包无运行库依赖，不需要安装 Python 或 WebView2。
- **首页一键体检清理**：打开就能在首页点 **一键体检清理 ›**，会自动勾选安全可删的缓存垃圾；聊天记录、照片和重要文档默认受保护不会动。
- **删错了还能找回**：所有日常清理默认一律送入 **Windows 回收站**，不怕手滑误删。
- **深度找垃圾 + 7 天暂存箱**：
  - 自动帮你扫出全盘容易漏掉的旧缓存、软件升级残留和重复缓存。
  - 不确定的大缓存可以先点 **先存 7 天** 放进暂存箱，观察几天软件运行正常后再彻底删除，随时能一键放回原位。
- **更好懂的找重复文件**：每组自动标出 1 份绿色「建议保留」，删前核对文件内容完全一致；同盘重复文件还支持「合并」只占一份空间。
- **大文件夹安全搬家**：把占 C 盘的大文件夹挪到 D/E 盘，搬前自动做 5 项安全检查，搬后软件照常打开，还留备份支持一键搬回。
- **随手问这是啥**：看不懂某个文件夹能不能删？右键点 **帮我看看这是啥**，或直接把文件拖进窗口。默认离线分析零上传；也可按需填入 DeepSeek / 通义千问 / Gemini / Claude / Kimi / 智谱 / 本地 Ollama（密钥仅本机加密保存）。

---

## 🚀 快速开始（原生桌面版）

### 1. 下载即用
1. 前往 [GitHub Releases](https://github.com/luo-962464/TidyDrive/releases) 下载 **`TidyDrive-Glass-win64.exe`**（建议同时查看同页面的 `SHA256SUMS-native.txt`）。
2. 双击直接打开，无需安装。
3. **如果 Windows 提示「Windows 已保护你的电脑」**：
   - 第 1 步：点击 **更多信息**（More info）。
   - 第 2 步：点击 **仍要运行**（Run anyway）。
   - *说明：开源免费软件暂未购买商业签名证书，Windows 默认会对新软件弹出该提示，可核对下方校验码确认文件未被篡改。*

### 核对文件校验码（SHA-256）
```powershell
Get-FileHash .\TidyDrive-Glass-win64.exe -Algorithm SHA256
```
把输出的哈希值与同版本 Release 页面的 `SHA256SUMS-native.txt` 核对一致即可。

### 2. 从源码构建（Rust）
```powershell
cd native_wgpu
cargo test --release
cargo build --release
# 产物位置：native_wgpu\target\release\TidyDriveGlass.exe
```

---

## 🧰 可选：Python 命令行与 MCP 接口（开发者 / AI 工具联动）

仓库中的零依赖 Python 3.12+ 版本（`src/disk_cleaner/`）仍保留作为命令行诊断与 MCP 联动工具：

```powershell
# 终端只读体检
$env:PYTHONUTF8 = "1"
$env:PYTHONPATH = "<仓库路径>\src"
python -m disk_cleaner --diagnose

# 运行 Python 单元测试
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
        "PYTHONPATH": "<仓库路径>/src"
      }
    }
  }
}
```

---

## 🛡️ 安全承诺与免责说明

- 常规清理 100% 默认送入 **Windows 回收站**；系统核心目录、用户根目录、`.git`/`.ssh` 及 OneDrive 未下载云端文件均为硬阻断保护。
- 在线 AI 问诊默认隐去 Windows 用户名；API Key 仅在本机加密保存。
- **杀软误报说明**：未签名的软件在搬家或修改用户配置时，可能会被 360 / 火绒 / Defender 提示拦截。全部源码公开可审，确认校验码一致后加入信任即可。
- **免责声明**：本项目基于 [MIT License](LICENSE) 按现状（AS-IS）提供。搬家前请先关闭对应软件，确认运行正常后再清理备份。

---

## 🔐 发布构建与代码签名政策

- 原生 Windows 发布包通过 GitHub Actions（`.github/workflows/release-native.yml`）直接从公开源码自动构建，并同步生成 `SHA256SUMS-native.txt`。
- 原 Python 版发布流程仍保留在 `.github/workflows/release.yml`。
- 后续随着社区使用量增长，计划再次向 [SignPath Foundation](https://signpath.org/) 申请免费开源代码签名。
- 隐私与安全策略详见 [SECURITY.md](SECURITY.md)。

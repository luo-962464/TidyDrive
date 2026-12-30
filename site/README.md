# TidyDrive 中文下载官网（`tidydrive.aililuo.xyz`）

纯静态、零外部 CDN 依赖的 Apple Liquid Glass 风格下载页，直接跟随主仓库托管。

## 目录说明

- `index.html` / `styles.css` / `app.js`：浅色/深色双主题（含 `<head>` 防闪白预读脚本）、微信/QQ 与移动端下载提示、SmartScreen 图文指引、PowerShell 校验命令与 SHA-256 一键复制、42 秒中文演示视频懒加载弹窗（含章节跳转与错误兜底）、30 分钟缓存的 GitHub Star 引导。
- `latest.json`：版本、体积、校验值、演示视频地址、下载源与页脚备案号**唯一数据源**（`release-native.yml` 在打 `v2.*` Tag 时自动回填）。
- `assets/`：本地压缩后的实机截图与裁图、3.2 MB `demo-v2.3.mp4`、`demo-poster.webp`、`og-cover.jpg`、`apple-touch-icon.png`。
- `favicon.ico`（8.4 KB）/ `404.html` / `sitemap.xml` / `robots.txt`。

> 本地直接双击 `index.html` 即可预览（浏览器拦截 `file://` 的 `fetch` 时自动使用 HTML 内联默认值）；测试微信/手机提示可访问 `?preview=wechat` 或 `?preview=mobile`。

## 备案下号后上线清单

### 1. 填写备案号（改 1 个文件）
在 `site/latest.json` 的 `site` 字段填入：
```json
"icpNumber": "冀ICP备XXXXXXXX号-1",
"mpsNumber": "冀公网安备 XXXXXXXXXXXXXX 号",
"mpsCode": "XXXXXXXXXXXXXX"
```
页脚会自动渲染可点击的工信部与公安联网备案链接。

### 2. 部署网页到 `tidydrive.aililuo.xyz`
- **首选 · 阿里云 ESA Pages**：仓库根目录已放置 [`../esa.jsonc`](../esa.jsonc)（输出目录 `./site`）。先在 ESA 站点管理添加 `aililuo.xyz`（加速区域选中国内地）→ 启用后在 ESA Pages 绑定 `luo-962464/TidyDrive` → 绑定子域名 `tidydrive.aililuo.xyz` 自动签发 SSL。
- **备选 · 北京轻量机 Nginx**（若 `2027-03-13` 前不想开 ESA 套餐）：直接把 `site/` 上传至服务器静态目录，Nginx 配置 TLS 即可；安装包仍走 CNB 不占用服务器带宽。

### 3. 接入 `cnb.cool` 国内高速下载主链
1. 在 `https://cnb.cool` 新建公开仓库（例如 `cnb.cool/luo-962464/TidyDrive`），生成访问令牌。
2. 在 GitHub 仓库配置：
   - **Variable** `CNB_REPO_URL`：`https://cnb.cool/你的组织/TidyDrive.git`
   - **Secret** `CNB_TOKEN`：刚生成的 CNB 令牌
3. 推送 `v2.*` Tag 后，[`.github/workflows/sync-cnb.yml`](../.github/workflows/sync-cnb.yml) 自动把代码和 Tag 同步到 CNB，[`.cnb.yml`](../.cnb.yml) 自动建 Release 并附带 `TidyDrive-Glass-win64.exe` 与 `SHA256SUMS-native.txt`。
4. 在 CNB Release 页右键复制 `.exe` 真实下载直链，填进 `site/latest.json` 的 `downloads.cnMirror`，官网主按钮会自动切换为「国内高速下载（CNB 镜像）」，GitHub 直链自动退为备用。

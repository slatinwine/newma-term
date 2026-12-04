# newma-term

![newma-term](docs/screenshot.png)

跨平台多标签分屏终端（Windows / macOS / Linux）。**Tauri 2 + portable-pty + xterm.js**，单二进制、无 Electron、无捆绑 Node、无 CDN。

启动即用：中文/IME、任意 TUI 程序（vim/htop 类）。
一个诚实、好用的纯终端——没有 AI 功能，没有花活。

## 安装

从 [Releases](./releases) 下载对应平台包：

- **Windows**：zip 解压双击 `newma-term.exe`——绿色免安装，单文件 8.5MB，
  配置与 WebView 数据都在 exe 旁边，删目录即卸载。需 Win10 1809+ /
  Win11（[WebView2 运行时](https://developer.microsoft.com/microsoft-edge/webview2/)，Win11 自带）。
- **macOS**：`.dmg`（Apple Silicon 与 Intel 双包）。首次打开若提示未验证开发者，
  右键 → 打开，或在 系统设置 → 隐私与安全性 里放行。
- **Linux**：`.AppImage`（chmod +x 后直接跑）或 `.deb`。需要 WebKitGTK 4.1
  （主流发行版自带或一条命令装）。

未签名二进制可能被杀软误报，自行放行即可。**macOS / Linux 包由 CI 构建，
暂未经实机逐一验证，遇到问题请提 issue。**

## 使用

- 打开后默认起一个 shell 标签：Windows 用 PowerShell（装了 pwsh 自动优先），
  macOS/Linux 用 `$SHELL`（默认 zsh / bash）
- `Ctrl+,` 打开设置：不透明度 / 磨砂 / 字号（**macOS 上 Ctrl 均可换成 ⌘**）
- 快捷键见下表；分屏后拖中间的分割条可调比例

## 功能

- **多标签**：增删/切换，shell 标题自动同步到标签
- **配色主题**：Dracula（暗色，默认）/ One Light（浅色）/ Tokyo Night，设置里即时切换并持久化
- **递归分屏**：向右/向下无限分割，分隔条可拖拽调比例（15%–85%），单子节点自动收缩
- **半透明 + 磨砂**：背景不透明度 40%–100% 可调，可开毛玻璃——Windows 走未公开
  `ACCENT_ENABLE_ACRYLICBLURBEHIND` API（Windows Terminal 同款实时透出模糊），
  macOS 走原生 `NSVisualEffectView`，Linux 无统一系统磨砂（仅透明），设置即时生效并持久化
- **融合式标题栏**：标签栏即标题栏（无系统边框），空白处拖动窗口
- **每窗格独立 ConPTY**：关窗格即杀进程，关窗全杀，不留孤儿 shell
- 输出流式 UTF-8 解码（跨 chunk 中文半字符不乱码）

## 快捷键（Ghostty 键位）

| 键 | 功能 |
|---|---|
| `Ctrl+Shift+T` / `Ctrl+Shift+W` | 新标签 / 关窗格 |
| `Ctrl+Shift+E` / `Ctrl+Shift+O` | 向右 / 向下分屏 |
| `Ctrl+Shift+方向` | 窗格间移动焦点 |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 切换标签 |
| `Ctrl+,` / `Esc` | 打开 / 关闭设置 |

## 从源码构建

前置：Rust stable、Node.js（仅用于同步 vendor 文件）。

```
npm install
npm run vendor            # 拷 xterm.js 到 ui/vendor/（离线，不引 CDN）
npx tauri build           # 当前平台出包
```

Windows 上在本仓库用 Git Bash 开发时，直接 cargo 会被 GNU link.exe 遮蔽 MSVC，
用 `scripts\check-msvc.cmd build`（内部只是设好 vcvars 再跑 cargo）。

产物：`src-tauri/target/debug/newma-term.exe`（单文件，WebView2 数据目录在 exe 旁）。

## 架构

```
src-tauri/src/main.rs   Rust：多 PTY 池（HashMap<u32, PtyInstance>）
                        pty_create/write/resize/kill 按 id 寻址
                        输出 → base64 → 事件（带 id）→ 前端路由
ui/index.html           单文件前端（withGlobalTauri，无构建链）
                        xterm.js + addon-fit vendored 在 ui/vendor/
ui/vendor/              构建机 npm install 后生成，不入库
```

职责切分：**Rust 管进程与字节流，前端管渲染与解码**。每窗格独立 TextDecoder 维护跨 chunk 状态；`pty_create` 与首批输出事件有竞态，前端缓冲后冲放。

## 已知限制

- 磨砂：Windows 走未公开 API（`SetWindowCompositionAttribute`，系统更新理论上可能变化）；
  macOS 原生 vibrancy；**Linux 无系统级磨砂**（透明需要桌面合成器，主流桌面默认开启）
- macOS / Linux 包由 CI 构建，尚未在实机完整验收
- 分屏比例不持久化（窗口重开复位均分）
- 关标签无确认（无会话保持概念，接入 newma 会话后再考虑）

## License

MIT

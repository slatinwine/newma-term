# newma-term

Windows 原生多标签分屏终端。**Tauri 2 + ConPTY + xterm.js**，单个 exe、无 Electron、无捆绑 Node、无 CDN。

启动即用：中文/IME、任意 TUI 程序（vim/htop 类）。
AI 原生是规划中的灵魂功能（Ctrl+K 自然语言 → 命令 → 执行，大脑为 [newma](../newma-cli)），当前版本先做一个诚实、好用的纯终端。

## 功能

- **多标签**：增删/切换，shell 标题自动同步到标签
- **递归分屏**：向右/向下无限分割，分隔条可拖拽调比例（15%–85%），单子节点自动收缩
- **半透明 + 磨砂**：背景不透明度 40%–100% 可调，可开亚克力毛玻璃（未公开
  `ACCENT_ENABLE_ACRYLICBLURBEHIND` API，Windows Terminal 同款实时透出模糊），
  设置即时生效并持久化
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

## 构建

前置：Rust（MSVC toolchain）、Node.js（仅用于同步 vendor 文件）。

```
npm install
npm run vendor            # 拷 xterm.js 到 ui/vendor/（离线，不引 CDN）
scripts\check-msvc.cmd build   # 必须！避免 Git Bash 的 GNU link.exe 遮蔽 MSVC
```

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

- Windows only（ConPTY + WebView2）
- 磨砂走未公开 API（`SetWindowCompositionAttribute`），系统更新理论上可能变化
- 分屏比例不持久化（窗口重开复位均分）
- 关标签无确认（无会话保持概念，接入 newma 会话后再考虑）

## License

MIT

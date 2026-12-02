// newma-term：Windows 原生多标签分屏终端（Tauri + ConPTY + xterm.js）
//
// 独立项目；规划中的 AI 功能（Ctrl+K 自然语言→命令）由 newma-cli 可选提供。
// 职责划分：Rust 管 PTY 池与窗口效果（输出事件带 pty id 由前端路由，
// 输入/resize/kill 按 id 寻址），前端 xterm.js 管每个 pane 的渲染/解码。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use base64::Engine;
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use tauri::ipc::InvokeError;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

/// 单个 PTY 会话。manage 要求 Sync，句柄只有 Send，全部包 Mutex 的话
/// 粒度太粗，改成外层 HashMap 整体一把锁（多终端场景锁竞争可忽略）。
struct PtyInstance {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send>,
}

struct Ptys(Mutex<HashMap<u32, PtyInstance>>);

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

fn from_io(e: std::io::Error) -> InvokeError {
    InvokeError::from(e.to_string())
}

fn err(e: impl std::fmt::Display) -> InvokeError {
    InvokeError::from(e.to_string())
}

/// 调试日志：exe 旁（双击运行 console 闪退看不到输出）
fn log(msg: &str) {
    use std::io::Write;
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("newma-term.log"))
            {
                let _ = writeln!(f, "[{msg}]");
            }
        }
    }
}

/// 选默认 shell：pwsh 优先，回落 powershell
fn default_shell() -> &'static str {
    if let Ok(path) = std::env::var("ProgramFiles") {
        let pwsh = format!("{path}\\PowerShell\\7\\pwsh.exe");
        if std::path::Path::new(&pwsh).exists() {
            return "pwsh.exe";
        }
    }
    "powershell.exe"
}

#[tauri::command]
fn pty_create(
    cwd: Option<String>,
    app: AppHandle,
    ptys: State<'_, Ptys>,
) -> Result<u32, InvokeError> {
    let pty_system: Box<dyn PtySystem> = Box::new(NativePtySystem::default());
    // 初始尺寸先给常规值，前端 fit 后立刻 resize 校正
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(err)?;

    let mut cmd = CommandBuilder::new(default_shell());
    cmd.cwd(cwd.unwrap_or_else(
        || std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()),
    ));
    let child = pair.slave.spawn_command(cmd).map_err(err)?;
    drop(pair.slave); // 关掉 slave 句柄，EOF 语义才正确

    let mut reader = pair.master.try_clone_reader().map_err(err)?;
    let writer = pair.master.take_writer().map_err(err)?;

    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);

    // 读线程：原始字节 → base64 → 事件（前端按 id 路由 + 流式解码）
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let b64 = &base64::engine::general_purpose::STANDARD;
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break, // EOF/错误：shell 退出
                Ok(n) => {
                    let payload = b64.encode(&buf[..n]);
                    // 单发射失败不终止（窗口可能正在关闭）
                    let _ = handle.emit(
                        "pty-output",
                        serde_json::json!({ "id": id, "data": payload }),
                    );
                }
            }
        }
        let _ = handle.emit("pty-exit", serde_json::json!({ "id": id }));
    });

    ptys.0
        .lock()
        .map_err(err)?
        .insert(id, PtyInstance { master: pair.master, writer, child });
    log(&format!("pty_create: id={id}"));
    Ok(id)
}

#[tauri::command]
fn pty_write(id: u32, data: String, ptys: State<'_, Ptys>) -> Result<(), InvokeError> {
    let mut map = ptys.0.lock().map_err(err)?;
    match map.get_mut(&id) {
        // 已退出的 pane 静默丢弃（事件竞态窗口内可能还有输入）
        None => Ok(()),
        Some(p) => {
            p.writer.write_all(data.as_bytes()).map_err(from_io)?;
            p.writer.flush().map_err(from_io)
        }
    }
}

#[tauri::command]
fn pty_resize(id: u32, cols: u16, rows: u16, ptys: State<'_, Ptys>) -> Result<(), InvokeError> {
    let map = ptys.0.lock().map_err(err)?;
    match map.get(&id) {
        None => Ok(()),
        Some(p) => p
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(err),
    }
}

#[tauri::command]
fn pty_kill(id: u32, ptys: State<'_, Ptys>) -> Result<(), InvokeError> {
    if let Some(mut p) = ptys.0.lock().map_err(err)?.remove(&id) {
        let _ = p.child.kill();
        drop(p); // 顺带关闭 master/writer → 读线程收 EOF → pty-exit 事件
    }
    log(&format!("pty_kill: id={id}"));
    Ok(())
}

// ---- 窗口控制（自绘标题栏用；自定义命令不走 capability 体系，最省事）----

fn main_window(app: &AppHandle) -> Option<tauri::webview::WebviewWindow> {
    app.get_webview_window("main")
}

#[tauri::command]
fn win_min(app: AppHandle) {
    if let Some(w) = main_window(&app) {
        let _ = w.minimize();
    }
}

#[tauri::command]
fn win_max_toggle(app: AppHandle) {
    if let Some(w) = main_window(&app) {
        if w.is_maximized().unwrap_or(false) {
            let _ = w.unmaximize();
        } else {
            let _ = w.maximize();
        }
    }
}

#[tauri::command]
fn win_close(app: AppHandle) {
    if let Some(w) = main_window(&app) {
        let _ = w.close();
    }
}

/// 半透明的"糊"：Acrylic（Win11 亚克力模糊）。关 = 清除效果恢复纯透明。
/// "透"的浓度由前端背景 rgba 控制，两者独立。
#[tauri::command]
fn win_set_blur(app: AppHandle, enabled: bool) -> Result<(), InvokeError> {
    let Some(w) = main_window(&app) else {
        return Ok(());
    };
    if !enabled {
        // 空效果列表即清除
        let none = tauri::window::EffectsBuilder::new().effects(Vec::new()).build();
        return w.set_effects(none).map_err(err);
    }
    let effects = tauri::window::EffectsBuilder::new()
        .effect(tauri::window::Effect::Acrylic)
        .state(tauri::window::EffectState::Active)
        .build();
    w.set_effects(effects).map_err(err)
}

fn main() {
    // 本机安全软件会拒新编译 exe 写 C 盘用户目录（WebView2 数据目录默认在
    // %LOCALAPPDATA%），照 newma-desktop 的做法指到 exe 旁
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", dir.join("webview-data"));
        }
    }

    tauri::Builder::default()
        .manage(Ptys(Mutex::new(HashMap::new())))
        .invoke_handler(tauri::generate_handler![
            pty_create,
            pty_write,
            pty_resize,
            pty_kill,
            win_min,
            win_max_toggle,
            win_close,
            win_set_blur
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            log(&format!("build 失败: {e}"));
            panic!("Tauri 初始化失败: {e}");
        })
        .run(|app, event| {
            if let RunEvent::Exit = event {
                // 全部杀掉，不留孤儿 shell
                if let Some(ptys) = app.try_state::<Ptys>() {
                    if let Ok(mut map) = ptys.0.lock() {
                        for (_, mut p) in map.drain() {
                            let _ = p.child.kill();
                        }
                    }
                }
                log("exit: 全部 PTY 已清理");
            }
        });
}

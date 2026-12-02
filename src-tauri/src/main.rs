// newma-term：Tauri + ConPTY + xterm.js
//
// 职责划分：Rust 管 PTY 生命周期与字节流（输出事件 base64、输入命令、
// resize 命令），前端 xterm.js 管渲染/解码（TextDecoder 流式，跨 chunk
// 的 UTF-8 半字符不炸——中文正确性的关键）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::{Read, Write};
use std::sync::Mutex;

use base64::Engine;
use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
use tauri::{Emitter, Manager, RunEvent, State};
use tauri::ipc::InvokeError;

/// 全局 PTY 句柄（单终端 v1：一个窗口一个 PTY）。
/// manage 要求 Sync，句柄本身只有 Send，所以全部包 Mutex。
struct Pty {
    master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send>>,
}

fn from_io(e: std::io::Error) -> InvokeError {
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
fn pty_write(data: String, pty: State<'_, Pty>) -> Result<(), InvokeError> {
    let mut w = pty.writer.lock().map_err(|e| InvokeError::from(e.to_string()))?;
    w.write_all(data.as_bytes()).map_err(from_io)?;
    w.flush().map_err(from_io)
}

#[tauri::command]
fn pty_resize(cols: u16, rows: u16, pty: State<'_, Pty>) -> Result<(), InvokeError> {
    pty.master
        .lock()
        .map_err(|e| InvokeError::from(e.to_string()))?
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| InvokeError::from(e.to_string()))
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
        .setup(|app| {
            log("setup: 进入（窗口已创建）");
            let pty_system: Box<dyn PtySystem> = Box::new(NativePtySystem::default());

            // 初始尺寸先给个常规值，前端 fit 后立刻 resize 校正
            let pair = pty_system
                .openpty(PtySize {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| -> Box<dyn std::error::Error> { format!("openpty 失败: {e}").into() })?;

            let mut cmd = CommandBuilder::new(default_shell());
            cmd.cwd(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()));
            let child = pair
                .slave
                .spawn_command(cmd)
                .map_err(|e| -> Box<dyn std::error::Error> { format!("spawn shell 失败: {e}").into() })?;
            drop(pair.slave); // 关掉 slave 句柄，EOF 语义才正确

            let mut reader = pair
                .master
                .try_clone_reader()
                .map_err(|e| -> Box<dyn std::error::Error> { format!("clone reader 失败: {e}").into() })?;
            let mut writer = pair
                .master
                .take_writer()
                .map_err(|e| -> Box<dyn std::error::Error> { format!("take_writer 失败: {e}").into() })?;

            // 读线程：原始字节 → base64 → 事件（前端流式解码）
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                let b64 = &base64::engine::general_purpose::STANDARD;
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break, // EOF/错误：shell 退出
                        Ok(n) => {
                            let payload = b64.encode(&buf[..n]);
                            // 单发射失败不终止（窗口可能正在关闭）
                            let _ = handle.emit("pty-output", payload);
                        }
                    }
                }
                let _ = handle.emit("pty-exit", ());
            });

            app.manage(Pty {
                master: Mutex::new(pair.master),
                writer: Mutex::new(writer),
                child: Mutex::new(child),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![pty_write, pty_resize])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            log(&format!("build 失败: {e}"));
            panic!("Tauri 初始化失败: {e}");
        })
        .run(|app, event| {
            if let RunEvent::Exit = event {
                if let Some(pty) = app.try_state::<Pty>() {
                    if let Ok(mut child) = pty.child.lock() {
                        let _ = child.kill();
                    }
                }
            }
        });
}

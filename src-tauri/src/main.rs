// newma-term：多标签分屏终端（Tauri + portable-pty + xterm.js）
//
// 跨平台：Windows 用 ConPTY、macOS/Linux 用 Unix PTY（portable-pty 抽象统一），
// 磨砂效果按平台实现（Windows=未公开 accent API，macOS=NSVisualEffectView，
// Linux=无系统级磨砂，仅透明）。职责划分：Rust 管 PTY 池与窗口效果（输出事件带
// pty id 由前端路由，输入/resize/kill 按 id 寻址），前端 xterm.js 管渲染/解码。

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

/// 选默认 shell：Windows 下 pwsh 优先回落 powershell；Unix 下 $SHELL 回落系统默认
fn default_shell() -> String {
    #[cfg(windows)]
    {
        if let Ok(path) = std::env::var("ProgramFiles") {
            let pwsh = format!("{path}\\PowerShell\\7\\pwsh.exe");
            if std::path::Path::new(&pwsh).exists() {
                return "pwsh.exe".into();
            }
        }
        "powershell.exe".into()
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".into()
            } else {
                "/bin/bash".into()
            }
        })
    }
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
    let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    cmd.cwd(cwd.unwrap_or_else(|| {
        std::env::var(home_key).unwrap_or_else(|_| ".".into())
    }));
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

// ---- 磨砂：按平台实现 ----
// Windows：未公开 accent API 直接作用于主窗口。SetWindowCompositionAttribute
//   (ACCENT_ENABLE_ACRYLICBLURBEHIND) = Windows Terminal 同款实时透出模糊。
//   tint=0（纯模糊），"透"的浓度由前端 body rgba 控制。（此前的 DWMBT backdrop
//   只采壁纸不透窗口；双层垫窗法边缘会露框——均弃用。）
// macOS：NSVisualEffectView（window-vibrancy crate），系统原生材质。
// Linux：无统一系统级磨砂（各合成器私有），仅窗口透明，此命令为 no-op。

#[cfg(windows)]
#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32, // AARRGGBB tint；0 = 纯模糊无底色
    animation: u32,
}

#[cfg(windows)]
#[repr(C)]
struct WinCompAttrData {
    attrib: u32, // 19 = WCA_ACCENT_POLICY
    data: *const AccentPolicy,
    size: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const u8) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *const core::ffi::c_void;
}

// SetWindowCompositionAttribute 是未公开 API，不在导入库里，运行时取地址
#[cfg(windows)]
type SwcaFn = unsafe extern "system" fn(isize, *const WinCompAttrData) -> i32;

#[cfg(windows)]
fn set_accent(hwnd: isize, state: u32, color: u32) {
    unsafe {
        let user32 = GetModuleHandleA(b"user32.dll\0".as_ptr());
        if user32 == 0 {
            return;
        }
        let proc: Option<SwcaFn> =
            std::mem::transmute(GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr()));
        let Some(swca) = proc else { return };
        let policy = AccentPolicy { state, flags: 0, color, animation: 0 };
        let data = WinCompAttrData {
            attrib: 19,
            data: &policy,
            size: std::mem::size_of::<AccentPolicy>() as u32,
        };
        swca(hwnd, &data);
    }
}

#[tauri::command]
fn win_set_blur(app: AppHandle, enabled: bool) -> Result<(), InvokeError> {
    let Some(w) = main_window(&app) else {
        return Ok(());
    };
    #[cfg(windows)]
    {
        let main = match w.hwnd() {
            Ok(h) => h.0 as isize,
            Err(_) => return Ok(()),
        };
        log(&format!("win_set_blur: enabled={enabled} main={main:#x}"));
        if enabled {
            // 4 = ACCENT_ENABLE_ACRYLICBLURBEHIND，tint 全透（浓度交给前端）
            set_accent(main, 4, 0);
        } else {
            set_accent(main, 1 /* ACCENT_DISABLE */, 0);
        }
    }
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{NSVisualEffectMaterial, NSVisualEffectState};
        log(&format!("win_set_blur(mac): enabled={enabled}"));
        // apply 返回 Result<()>，clear 返回 Result<bool>（是否清到效果），统一映射成 ()
        let r: Result<(), window_vibrancy::Error> = if enabled {
            // 签名（0.5.3）：apply_vibrancy(window, effect, state, radius)
            window_vibrancy::apply_vibrancy(
                &w,
                NSVisualEffectMaterial::UnderWindowBackground,
                Some(NSVisualEffectState::Active),
                None,
            )
            .map(|_| ())
        } else {
            window_vibrancy::clear_vibrancy(&w).map(|_| ())
        };
        if let Err(e) = r {
            log(&format!("vibrancy 失败: {e}"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = &w;
        log("win_set_blur(linux): 无系统磨砂，忽略");
    }
    let _ = enabled;
    Ok(())
}

fn main() {
    // Windows：本机安全软件会拒新编译 exe 写 C 盘用户目录（WebView2 数据目录默认在
    // %LOCALAPPDATA%），照 newma-desktop 的做法指到 exe 旁
    #[cfg(windows)]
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

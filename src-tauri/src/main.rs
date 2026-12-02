// newma-term：Windows 原生多标签分屏终端（Tauri + ConPTY + xterm.js）
//
// 独立项目；规划中的 AI 功能（Ctrl+K 自然语言→命令）由 newma-cli 可选提供。
// 职责划分：Rust 管 PTY 池与窗口效果（输出事件带 pty id 由前端路由，
// 输入/resize/kill 按 id 寻址），前端 xterm.js 管每个 pane 的渲染/解码。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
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

// ---- 磨砂：双层窗口法 ----
// 实测结论（2026-12-02，Win11 26200）：
//  · DWMBT_* 系统 backdrop 只采样壁纸、不透后方窗口（微软为 Win11 应用设计）
//  · ACCENT_ENABLE_ACRYLICBLURBEHIND 才是"实时透出+模糊"（Windows Terminal 同款），
//    但要求窗口有传统渲染路径；本应用主窗口是 NOREDIRECTIONBITMAP
//    （Tauri transparent 实现），accent 在其上无效（实测纯黑）
// 破局：垫一个普通 Win32 窗口在主窗口正下方（WS_POPUP、不画背景），
// 对它应用 accent acrylic——模糊真实生效；主窗口 WebView 透明处露出磨砂。
// 跟随：tauri Moved/Resized/Focused 事件即时同步 + 200ms timer 兜底
// （z 序维护、主窗口最小化时隐藏）。

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    h_background: isize, // 0 = 不画背景，accent 模糊层直接可见
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: isize,
}

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32, // AARRGGBB tint
    animation: u32,
}

#[repr(C)]
struct WinCompAttrData {
    attrib: u32, // 19 = WCA_ACCENT_POLICY
    data: *const AccentPolicy,
    size: u32,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32, class: *const u16, name: *const u16, style: u32,
        x: i32, y: i32, w: i32, h: i32, parent: isize, menu: isize,
        inst: isize, param: *const core::ffi::c_void,
    ) -> isize;
    fn DefWindowProcW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn GetWindowRect(hwnd: isize, r: *mut Rect) -> i32;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn SetTimer(
        hwnd: isize,
        id: usize,
        ms: u32,
        cb: Option<unsafe extern "system" fn(isize, u32, usize, u32)>,
    ) -> usize;
    fn KillTimer(hwnd: isize, id: usize) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const u8) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *const core::ffi::c_void;
}

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020; // 鼠标穿透（边缘露出时不挡点击）
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const WM_TIMER: u32 = 0x0113;
const WM_DESTROY: u32 = 0x0002;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static BG_HWND: AtomicIsize = AtomicIsize::new(0);
static BG_WANTED: AtomicBool = AtomicBool::new(false);

// SetWindowCompositionAttribute 是未公开 API，不在导入库里，运行时取地址
type SwcaFn = unsafe extern "system" fn(isize, *const WinCompAttrData) -> i32;

fn set_accent_tint(hwnd: isize, state: u32, color: u32) {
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

/// bg 窗口贴到主窗口正下方（z 序 = main 之下第一位）并同步矩形
fn sync_bg_window(bg: isize, main: isize) {
    unsafe {
        let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(main, &mut r) == 0 {
            return;
        }
        SetWindowPos(
            bg, main, r.left, r.top, r.right - r.left, r.bottom - r.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

unsafe extern "system" fn bg_wnd_proc(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_TIMER {
        let main = MAIN_HWND.load(Ordering::SeqCst);
        if main != 0 {
            if IsIconic(main) != 0 {
                ShowWindow(hwnd, SW_HIDE); // 主窗口最小化时不能留磨砂幽灵
            } else if BG_WANTED.load(Ordering::SeqCst) {
                sync_bg_window(hwnd, main);
            }
        }
        return 0;
    }
    if msg == WM_DESTROY {
        KillTimer(hwnd, 1);
        BG_HWND.store(0, Ordering::SeqCst);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn ensure_bg_window(main: isize) {
    if BG_HWND.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        let inst = GetModuleHandleA(std::ptr::null());
        let mut class_name: Vec<u16> = "NewmaTermBg".encode_utf16().collect();
        class_name.push(0);
        let wc = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(bg_wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: inst,
            h_icon: 0,
            h_cursor: 0,
            h_background: 0,
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: 0,
        };
        let _ = RegisterClassExW(&wc); // 重复注册返回 0，忽略
        let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(main, &mut r);
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
            class_name.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            r.left, r.top, r.right - r.left, r.bottom - r.top,
            0, 0, inst, std::ptr::null(),
        );
        if hwnd == 0 {
            log("bg window 创建失败");
            return;
        }
        BG_HWND.store(hwnd, Ordering::SeqCst);
        SetTimer(hwnd, 1, 200, None);
        log(&format!("bg window: {hwnd:#x}"));
    }
}

#[tauri::command]
fn win_set_blur(app: AppHandle, enabled: bool) -> Result<(), InvokeError> {
    let Some(w) = main_window(&app) else {
        return Ok(());
    };
    let main = match w.hwnd() {
        Ok(h) => h.0 as isize,
        Err(_) => return Ok(()),
    };
    MAIN_HWND.store(main, Ordering::SeqCst);
    BG_WANTED.store(enabled, Ordering::SeqCst);
    log(&format!("win_set_blur: enabled={enabled} main={main:#x}"));
    if enabled {
        ensure_bg_window(main);
        let bg = BG_HWND.load(Ordering::SeqCst);
        if bg != 0 {
            // tint：轻底色（~31% 深灰蓝），"透"的浓度仍由前端 body rgba 主导
            set_accent_tint(bg, 4 /* ACCENT_ENABLE_ACRYLICBLURBEHIND */, 0x50_26_27_20);
            sync_bg_window(bg, main);
            unsafe { ShowWindow(bg, SW_SHOW) };
        }
    } else {
        let bg = BG_HWND.load(Ordering::SeqCst);
        if bg != 0 {
            unsafe { ShowWindow(bg, SW_HIDE) };
            set_accent_tint(bg, 1 /* ACCENT_DISABLE */, 0);
        }
    }
    Ok(())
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
        .on_window_event(|_window, event| {
            // 磨砂背景窗口即时跟随主窗口（事件驱动；200ms timer 另有兜底）
            if matches!(
                event,
                tauri::WindowEvent::Moved(_)
                    | tauri::WindowEvent::Resized(_)
                    | tauri::WindowEvent::Focused(true)
            ) {
                let bg = BG_HWND.load(Ordering::SeqCst);
                let main = MAIN_HWND.load(Ordering::SeqCst);
                if bg != 0 && main != 0 && BG_WANTED.load(Ordering::SeqCst) {
                    sync_bg_window(bg, main);
                }
            }
        })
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
                let bg = BG_HWND.load(Ordering::SeqCst);
                if bg != 0 {
                    unsafe { DestroyWindow(bg) };
                }
                log("exit: 全部 PTY 已清理");
            }
        });
}

// Prevents additional console window on Windows in release, DO NOT REMOVE!!
// 启动期的 panic 通过 panic hook 落盘 + 弹原生错误框，不再依赖控制台。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;

/// 弹一个原生错误框。
///
/// 为什么需要它：release 版是 `windows_subsystem = "windows"`（没有控制台），
/// 而 `[profile.release]` 又有 `panic = "abort"`。两者叠加的后果是——启动阶段
/// 任何 panic 都静默消失：没有窗口、没有日志、没有提示，用户看到的只是
/// 「双击了但什么都没发生」。所以 panic 时必须主动弹一个框把原因说出来。
///
/// 直接调 Win32 `MessageBoxW`，不额外引入 crate：`user32` 本来就被 Tauri 链接着。
/// `MessageBoxW` 自己会泵消息循环，在主线程调用是安全的。
#[cfg(windows)]
fn show_error_dialog(text: &str) {
    // 供自动化测试/诊断用：设了这个环境变量就不弹框，避免卡住无人值守的运行。
    if std::env::var_os("NOTEAPP_NO_DIALOG").is_some() {
        return;
    }
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let body = to_wide(text);
    let caption = to_wide("笔记软件启动失败");
    // 0x10 = MB_ICONERROR，0x40000 = MB_TOPMOST
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            caption.as_ptr(),
            0x0000_0010 | 0x0004_0000,
        );
    }
}

#[cfg(not(windows))]
fn show_error_dialog(_text: &str) {}

/// 把诊断信息同时写到 exe 同目录的 startup.log。
/// 这样即使 release 版没有控制台、panic 又 abort，也能留下可读的痕迹。
fn log_line(tag: &str, msg: &str) {
    let path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("startup.log")))
        .unwrap_or_else(|| std::path::PathBuf::from("startup.log"));
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] [{tag}] {msg}");
        let _ = f.flush();
    }
    // 控制台子系统下也能在终端看到
    println!("[{tag}] {msg}");
}

fn main() {
    log_line("boot", "main() entered");
    log_line(
        "env",
        &format!(
            "exe={:?} cwd={:?}",
            std::env::current_exe(),
            std::env::current_dir()
        ),
    );

    // 捕获 panic：release 下 panic=abort，所以必须先设 hook 再触发
    std::panic::set_hook(Box::new(|info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "未知 panic".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "?".to_string());
        log_line("PANIC", &format!("{msg} @ {loc}"));
        // 没有这一步，用户只看到「双击没反应」。宁可弹个框，也不要静默退出。
        show_error_dialog(&format!(
            "启动过程中发生错误：\n\n{msg}\n\n位置：{loc}\n\n详细信息已写入程序目录下的 startup.log。"
        ));
    }));

    log_line("boot", "calling app_lib::run()");
    app_lib::run();
    log_line("boot", "app_lib::run() returned normally");
}

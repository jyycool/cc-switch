//! 补 `tauri-plugin-single-instance` 在 Windows 上漏掉的几种情况，保证只运行一个 AI-Stack：
//!
//! - 连着启动两次：插件先占锁、再建接收窗口。第二个实例在这中间启动时看到锁却找不到窗口，
//!   会照常运行下去。[`StartupTurn`] 让实例排队启动，前一个建好窗口才轮到下一个。
//! - 已有实例以管理员身份运行：普通权限打不开它的锁，插件当成没有别的实例。[`begin`] 提示并退出。
//! - 已有实例占着锁却没有接收窗口：插件会再开一个。[`finish`] 提示并退出。

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
};

/// 插件的锁名：`{identifier}-sim`
const PLUGIN_MUTEX: &str = "com.ccswitch.desktop-sim";
/// 插件的接收窗口：类名 `{identifier}-sic`，标题 `{identifier}-siw`
const RECEIVER_CLASS: &str = "com.ccswitch.desktop-sic";
const RECEIVER_TITLE: &str = "com.ccswitch.desktop-siw";
const STARTUP_MUTEX: &str = "com.ccswitch.desktop-startup";
const STARTUP_TIMEOUT_MS: u32 = 10_000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// `Err` 是系统错误码
fn open_mutex(name: &str) -> Result<HANDLE, u32> {
    // SAFETY: 名字以 0 结尾，在调用期间有效；不占有锁。
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide(name).as_ptr()) };
    if handle.is_null() {
        // SAFETY: 紧跟在失败的调用后面读取。
        Err(unsafe { GetLastError() })
    } else {
        Ok(handle)
    }
}

/// 轮到本实例启动。要在取得它的线程上释放；进程退出时系统会自动放开。
pub struct StartupTurn(isize);

impl StartupTurn {
    /// 等前一个实例建好接收窗口。等不到（它卡住了）也继续，不能让应用打不开。
    fn wait(name: &str, timeout_ms: u32) -> Option<Self> {
        let handle = open_mutex(name).ok()?;
        // SAFETY: 句柄刚取得，仍然有效。
        match unsafe { WaitForSingleObject(handle, timeout_ms) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Some(Self(handle as isize)),
            _ => {
                // SAFETY: 没等到锁，只关句柄。
                unsafe { CloseHandle(handle) };
                None
            }
        }
    }
}

impl Drop for StartupTurn {
    fn drop(&mut self) {
        // SAFETY: 本实例占有这把锁，句柄只在这里关闭。
        unsafe {
            ReleaseMutex(self.0 as HANDLE);
            CloseHandle(self.0 as HANDLE);
        }
    }
}

fn show_message(text: &str) {
    // SAFETY: 两个字符串都以 0 结尾，在调用期间有效。
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide(text).as_ptr(),
            wide("AI-Stack").as_ptr(),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

/// 在单实例插件之前调用。已有实例以管理员身份运行时提示并退出。
pub fn begin() -> Option<StartupTurn> {
    let turn = StartupTurn::wait(STARTUP_MUTEX, STARTUP_TIMEOUT_MS);
    match open_mutex(PLUGIN_MUTEX) {
        // 只是探一下，插件会自己再开
        // SAFETY: 句柄刚取得，只在这里关闭。
        Ok(handle) => unsafe {
            CloseHandle(handle);
        },
        Err(ERROR_ACCESS_DENIED) => {
            show_message(
                "AI-Stack 已经以管理员身份在运行，请从系统托盘打开它；\
                 或在托盘里退出后重新启动。\n\n\
                 AI-Stack is already running as administrator. Open it from the system tray, \
                 or quit it there and start it again.",
            );
            std::process::exit(0);
        }
        Err(code) => log::warn!("检查是否已有实例失败: {code}"),
    }
    turn
}

/// 在单实例插件之后调用。插件看到别的实例占着锁、却找不到它的接收窗口时（那个实例卡住了，
/// 或正在退出）会照常运行下去；这里确认接收窗口是自己建的，不是就提示并退出。
pub fn finish(turn: Option<StartupTurn>) {
    drop(turn);
    if !owns_receiver_window() {
        show_message(
            "AI-Stack 已经在运行，但没有响应。请在任务管理器里结束 cc-switch.exe，再重新打开。\n\n\
             AI-Stack is already running but not responding. End cc-switch.exe in Task Manager, \
             then open it again.",
        );
        std::process::exit(0);
    }
}

fn owns_receiver_window() -> bool {
    let mut owner = 0;
    // SAFETY: 两个字符串都以 0 结尾；窗口不存在时句柄是空的，`owner` 保持 0。
    unsafe {
        let window = FindWindowW(wide(RECEIVER_CLASS).as_ptr(), wide(RECEIVER_TITLE).as_ptr());
        GetWindowThreadProcessId(window, &mut owner);
    }
    owner == std::process::id()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn plugin_names_follow_the_app_identifier() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let identifier = config["identifier"].as_str().unwrap();
        assert_eq!(PLUGIN_MUTEX, format!("{identifier}-sim"));
        assert_eq!(RECEIVER_CLASS, format!("{identifier}-sic"));
        assert_eq!(RECEIVER_TITLE, format!("{identifier}-siw"));
    }

    #[test]
    fn instances_start_one_after_another() {
        const NAME: &str = "aistack-startup-turn-test";
        let first = StartupTurn::wait(NAME, 0).expect("nobody else is starting");
        // 锁归线程所有，另一个线程就相当于另一个实例
        let second = std::thread::spawn(|| {
            assert!(StartupTurn::wait(NAME, 50).is_none());
            let started = Instant::now();
            assert!(StartupTurn::wait(NAME, 10_000).is_some());
            started.elapsed()
        });
        std::thread::sleep(Duration::from_millis(400));
        drop(first);
        assert!(second.join().unwrap() >= Duration::from_millis(100));
    }
}

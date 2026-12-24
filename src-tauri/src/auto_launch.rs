use crate::error::AppError;
use auto_launch::{AutoLaunch, AutoLaunchBuilder};

/// 获取 macOS 上的 .app bundle 路径
/// 将 `/path/to/CC Switch.app/Contents/MacOS/CC Switch` 转换为 `/path/to/CC Switch.app`
#[cfg(target_os = "macos")]
fn get_macos_app_bundle_path(exe_path: &std::path::Path) -> Option<std::path::PathBuf> {
    let path_str = exe_path.to_string_lossy();
    // 查找 .app/Contents/MacOS/ 模式
    if let Some(app_pos) = path_str.find(".app/Contents/MacOS/") {
        let app_bundle_end = app_pos + 4; // ".app" 的结束位置
        Some(std::path::PathBuf::from(&path_str[..app_bundle_end]))
    } else {
        None
    }
}

const APP_NAME: &str = "CC Switch";

/// 开机自启的启动项带上它，用来和用户自己打开应用区分
#[cfg(target_os = "windows")]
const AUTOSTART_ARG: &str = "--autostart";

/// 用户自己打开了应用（双击快捷方式等），不是开机自启：这时一定要显示主窗口，「静默启动」和
/// 上次的轻量模式只管开机自启。macOS 的登录项带不了参数，分不出来，和 Linux 一起保持原样。
pub fn opened_by_user() -> bool {
    #[cfg(target_os = "windows")]
    return !std::env::args().any(|arg| arg == AUTOSTART_ARG);
    #[cfg(not(target_os = "windows"))]
    false
}

/// 以前版本写的启动项没有 [`AUTOSTART_ARG`]，指向本程序的补上。指向别的程序的不动；
/// 不走 `enable`，它会把用户在任务管理器里停用的启动项重新启用。
#[cfg(target_os = "windows")]
pub fn upgrade_auto_launch_entry() {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(run) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ | KEY_SET_VALUE,
    ) else {
        return;
    };
    let Ok(entry) = run.get_value::<String, _>(APP_NAME) else {
        return;
    };
    if let Some(upgraded) = with_autostart_arg(&entry, &exe.to_string_lossy()) {
        match run.set_value(APP_NAME, &upgraded) {
            Ok(()) => log::info!("已更新开机自启的启动项"),
            Err(e) => log::warn!("更新开机自启的启动项失败: {e}"),
        }
    }
}

#[cfg(target_os = "windows")]
fn with_autostart_arg(entry: &str, exe: &str) -> Option<String> {
    entry
        .trim()
        .eq_ignore_ascii_case(exe)
        .then(|| format!("{exe} {AUTOSTART_ARG}"))
}

/// 初始化 AutoLaunch 实例
fn get_auto_launch() -> Result<AutoLaunch, AppError> {
    let exe_path =
        std::env::current_exe().map_err(|e| AppError::Message(format!("无法获取应用路径: {e}")))?;

    // macOS 需要使用 .app bundle 路径，否则 AppleScript login item 会打开终端
    #[cfg(target_os = "macos")]
    let app_path = get_macos_app_bundle_path(&exe_path).unwrap_or(exe_path);

    #[cfg(not(target_os = "macos"))]
    let app_path = exe_path;

    // 使用 AutoLaunchBuilder 消除平台差异
    // macOS: 使用 AppleScript 方式（默认），需要 .app bundle 路径
    // Windows/Linux: 使用注册表/XDG autostart
    let mut builder = AutoLaunchBuilder::new();
    builder
        .set_app_name(APP_NAME)
        .set_app_path(&app_path.to_string_lossy());
    #[cfg(target_os = "windows")]
    builder.set_args(&[AUTOSTART_ARG]);
    let auto_launch = builder
        .build()
        .map_err(|e| AppError::Message(format!("创建 AutoLaunch 失败: {e}")))?;

    Ok(auto_launch)
}

/// 启用开机自启
pub fn enable_auto_launch() -> Result<(), AppError> {
    let auto_launch = get_auto_launch()?;
    auto_launch
        .enable()
        .map_err(|e| AppError::Message(format!("启用开机自启失败: {e}")))?;
    log::info!("已启用开机自启");
    Ok(())
}

/// 禁用开机自启
pub fn disable_auto_launch() -> Result<(), AppError> {
    let auto_launch = get_auto_launch()?;
    auto_launch
        .disable()
        .map_err(|e| AppError::Message(format!("禁用开机自启失败: {e}")))?;
    log::info!("已禁用开机自启");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[allow(unused_imports)]
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn only_our_old_startup_entry_gets_the_autostart_argument() {
        let exe = r"C:\Program Files\AI-Stack\cc-switch.exe";
        let upgraded = format!("{exe} --autostart");
        // auto-launch 没有参数时也会留一个空格
        assert_eq!(
            with_autostart_arg(&format!("{exe} "), exe),
            Some(upgraded.clone())
        );
        assert_eq!(with_autostart_arg(&upgraded, exe), None);
        assert_eq!(
            with_autostart_arg(r"C:\Program Files\CC Switch\cc-switch.exe ", exe),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_valid() {
        let exe_path = std::path::Path::new("/Applications/CC Switch.app/Contents/MacOS/CC Switch");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(
            result,
            Some(std::path::PathBuf::from("/Applications/CC Switch.app"))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_with_spaces() {
        let exe_path =
            std::path::Path::new("/Users/test/My Apps/CC Switch.app/Contents/MacOS/CC Switch");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(
            result,
            Some(std::path::PathBuf::from(
                "/Users/test/My Apps/CC Switch.app"
            ))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_not_in_bundle() {
        let exe_path = std::path::Path::new("/usr/local/bin/cc-switch");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(result, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_dev_build() {
        // 开发环境下的路径通常不在 .app bundle 内
        let exe_path = std::path::Path::new("/Users/dev/project/target/debug/cc-switch");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(result, None);
    }
}

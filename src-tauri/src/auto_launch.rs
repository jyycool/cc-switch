use crate::error::AppError;
use auto_launch::{AutoLaunch, AutoLaunchBuilder};

/// 获取 macOS 上的 .app bundle 路径
/// 将 `/path/to/AI-Stack.app/Contents/MacOS/CC Switch` 转换为 `/path/to/AI-Stack.app`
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

const APP_NAME: &str = "AI-Stack";
#[cfg(target_os = "windows")]
const LEGACY_APP_NAME: &str = "CC Switch";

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

/// 以前版本写的启动项：名字是 `CC Switch`、程序叫 `cc-switch.exe`、没有 [`AUTOSTART_ARG`]。属于
/// 本程序的换成现在的写法，别的程序的不动。不走 `enable`，它会把用户在任务管理器里停用的启动项
/// 重新启用。
#[cfg(target_os = "windows")]
pub fn upgrade_auto_launch_entry() {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};
    use winreg::RegKey;

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let open = |path: &str| {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, KEY_READ | KEY_SET_VALUE)
    };
    let Ok(run) = open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run") else {
        return;
    };
    for name in [LEGACY_APP_NAME, APP_NAME] {
        let Ok(entry) = run.get_value::<String, _>(name) else {
            continue;
        };
        let Some(upgraded) = upgraded_entry(&entry, &exe.to_string_lossy()) else {
            continue;
        };
        if name == LEGACY_APP_NAME {
            // 任务管理器里的「已停用」按名字另记，要一起带过去
            if let Ok(approved) =
                open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run")
            {
                if let Ok(state) = approved.get_raw_value(name) {
                    let _ = approved.set_raw_value(APP_NAME, &state);
                    let _ = approved.delete_value(name);
                }
            }
        }
        match run.set_value(APP_NAME, &upgraded) {
            Ok(()) => {
                if name == LEGACY_APP_NAME {
                    let _ = run.delete_value(name);
                }
                log::info!("已更新开机自启的启动项");
            }
            Err(e) => log::warn!("更新开机自启的启动项失败: {e}"),
        }
    }
}

/// 启动项 `entry` 属于 `exe`（或同一目录里改名前的 `cc-switch.exe`）而写法过时时，返回新的写法。
#[cfg(target_os = "windows")]
fn upgraded_entry(entry: &str, exe: &str) -> Option<String> {
    let current = format!("{exe} {AUTOSTART_ARG}");
    let program = entry.trim();
    let program = program
        .strip_suffix(AUTOSTART_ARG)
        .map_or(program, str::trim_end);
    let renamed = std::path::Path::new(exe).with_file_name("cc-switch.exe");
    let ours = program.eq_ignore_ascii_case(exe)
        || program.eq_ignore_ascii_case(&renamed.to_string_lossy());
    (ours && entry != current).then_some(current)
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
    fn only_our_old_startup_entry_is_rewritten() {
        let exe = r"C:\Program Files\AI-Stack\ai-stack.exe";
        let current = format!("{exe} --autostart");
        for old in [
            // auto-launch 没有参数时也会留一个空格
            r"C:\Program Files\AI-Stack\ai-stack.exe ",
            r"C:\Program Files\AI-Stack\cc-switch.exe ",
            r"C:\Program Files\AI-Stack\cc-switch.exe --autostart",
        ] {
            assert_eq!(upgraded_entry(old, exe), Some(current.clone()), "{old}");
        }
        for kept in [
            current.as_str(),
            r"C:\Program Files\CC Switch\cc-switch.exe --autostart",
        ] {
            assert_eq!(upgraded_entry(kept, exe), None, "{kept}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_valid() {
        let exe_path = std::path::Path::new("/Applications/AI-Stack.app/Contents/MacOS/AI-Stack");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(
            result,
            Some(std::path::PathBuf::from("/Applications/AI-Stack.app"))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_with_spaces() {
        let exe_path =
            std::path::Path::new("/Users/test/My Apps/AI-Stack.app/Contents/MacOS/AI-Stack");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(
            result,
            Some(std::path::PathBuf::from("/Users/test/My Apps/AI-Stack.app"))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_not_in_bundle() {
        let exe_path = std::path::Path::new("/usr/local/bin/ai-stack");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(result, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_get_macos_app_bundle_path_dev_build() {
        // 开发环境下的路径通常不在 .app bundle 内
        let exe_path = std::path::Path::new("/Users/dev/project/target/debug/ai-stack");
        let result = get_macos_app_bundle_path(exe_path);
        assert_eq!(result, None);
    }
}

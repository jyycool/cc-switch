#[cfg(target_os = "macos")]
use std::process::Command;

#[cfg(target_os = "macos")]
fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.metadata()
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// 在 OxideTerm 里新建标签执行 `argv`（程序和参数原样传递，不经 shell）。
///
/// 用它自带的命令行工具：`oxideterm terminal --cwd <目录> -- <程序> [参数…]`，2.3.2 起才有
/// `terminal` 子命令，更早的版本会以非零状态退出。应用没在运行时由它启动。
#[cfg(target_os = "macos")]
pub(crate) fn open_oxideterm_tab(argv: &[&str], cwd: Option<&str>) -> Result<(), String> {
    let home = crate::config::get_home_dir();
    let cli = oxideterm_cli_candidates(&home)
        .into_iter()
        .find(|path| path.is_file() && is_executable_file(path))
        .ok_or_else(|| {
            "OxideTerm CLI not found. Install OxideTerm 2.3.2 or later to /Applications or ~/Applications.".to_string()
        })?;
    run_oxideterm_cli(&cli, &build_oxideterm_args(argv, cwd, &home))
}

#[cfg(target_os = "macos")]
fn build_oxideterm_args(argv: &[&str], cwd: Option<&str>, home: &std::path::Path) -> Vec<String> {
    // 不给目录时它用调用方的当前目录，从访达启动的 CC Switch 是 `/`，所以改用主目录。
    let cwd = cwd
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| home.to_string_lossy().into_owned());
    ["terminal", "--cwd", &cwd, "--"]
        .into_iter()
        .chain(argv.iter().copied())
        .map(str::to_string)
        .collect()
}

#[cfg(target_os = "macos")]
fn run_oxideterm_cli(cli: &std::path::Path, args: &[String]) -> Result<(), String> {
    use std::process::Stdio;

    // 应用没在运行时，CLI 直接拉起 GUI 进程，GUI 会继承它的输出管道：用 `output()` 会一直
    // 等到用户退出 OxideTerm，所以输出必须丢弃，只看退出码。
    let status = Command::new(cli)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to launch OxideTerm CLI: {e}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Failed to launch OxideTerm (exit code: {:?}). OxideTerm 2.3.2 or later is required.",
            status.code()
        ))
    }
}

/// CLI 随应用分发在 `Contents/Resources/cli-bin/<架构>/` 下，不要求用户先在设置里安装；
/// 装在别处的应用，靠用户安装的 `~/.local/bin/oxideterm` 链接找到。
#[cfg(target_os = "macos")]
fn oxideterm_cli_candidates(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut candidates = Vec::new();
    for applications in [
        std::path::PathBuf::from("/Applications"),
        home.join("Applications"),
    ] {
        for target in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
            candidates.push(applications.join(format!(
                "OxideTerm.app/Contents/Resources/cli-bin/{target}/oxideterm"
            )));
        }
    }
    candidates.push(home.join(".local/bin/oxideterm"));
    candidates
}

/// POSIX 单引号转义。
///
/// **必须是单引号**：双引号内 `$(...)`、反引号、`$VAR` 照常展开，而这里包的是
/// `projectDir`——会话历史里记录的真实项目路径，macOS 允许目录名含 `$` `(` `)`，
/// 所以一个名为 `$(...)` 的目录就足以让命令替换在用户终端里执行。
///
/// 单引号内不做任何展开，唯一的特例是 `'` 自身无法被表示：用「闭合-转义-重开」
/// 的 `'\''` 序列绕过。
pub(crate) fn shell_escape(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn oxideterm_passes_cwd_and_command_as_separate_arguments() {
        let home = std::path::Path::new("/Users/me");
        let argv = ["/bin/zsh", "-lic", "claude --resume abc-123"];
        assert_eq!(
            build_oxideterm_args(&argv, Some("/tmp/project $(id -un)"), home),
            vec![
                "terminal",
                "--cwd",
                "/tmp/project $(id -un)",
                "--",
                "/bin/zsh",
                "-lic",
                "claude --resume abc-123",
            ]
        );
        // 没有目录时落到主目录，不用 CC Switch 自己的当前目录。
        assert_eq!(build_oxideterm_args(&argv, None, home)[2], "/Users/me");
        assert_eq!(build_oxideterm_args(&argv, Some(" "), home)[2], "/Users/me");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn oxideterm_cli_is_found_in_the_app_bundle_and_install_location() {
        let candidates = oxideterm_cli_candidates(std::path::Path::new("/Users/me"));
        for expected in [
            "/Applications/OxideTerm.app/Contents/Resources/cli-bin/aarch64-apple-darwin/oxideterm",
            "/Users/me/Applications/OxideTerm.app/Contents/Resources/cli-bin/x86_64-apple-darwin/oxideterm",
            "/Users/me/.local/bin/oxideterm",
        ] {
            assert!(candidates.contains(&std::path::PathBuf::from(expected)));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn oxideterm_cli_run_does_not_wait_for_the_app_it_starts() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("oxideterm");
        // 假 CLI：后台进程继承输出并继续运行，就像冷启动时被拉起的 GUI。
        std::fs::write(&cli, "#!/bin/sh\nsleep 20 &\nexit \"$1\"\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = std::time::Instant::now();
        assert!(run_oxideterm_cli(&cli, &["0".to_string()]).is_ok());
        // 旧版没有 `terminal` 子命令，以非零状态退出，要报错让调用方回退。
        assert!(run_oxideterm_cli(&cli, &["2".to_string()]).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
    }

    #[test]
    fn shell_escape_neutralizes_command_substitution_in_directory_names() {
        // 这些字符在 macOS 目录名里全部合法，而 `cwd` 就是会话历史里的
        // `projectDir`——一个名为 `$(...)` 的目录必须原样落到 `cd` 后面，
        // 不能被 shell 求值。旧的双引号实现对这三种全部失守。
        assert_eq!(shell_escape("/tmp/$(id -un)"), "'/tmp/$(id -un)'");
        assert_eq!(shell_escape("/tmp/`id -un`"), "'/tmp/`id -un`'");
        assert_eq!(shell_escape("/tmp/$HOME"), "'/tmp/$HOME'");
    }

    #[test]
    fn shell_escape_handles_embedded_single_quote() {
        // 单引号是单引号包裹法唯一表示不了的字符，靠「闭合-转义-重开」绕过。
        assert_eq!(shell_escape("/tmp/it's"), r"'/tmp/it'\''s'");
    }
}

//! Oh My Pi 会话：格式沿用 Pi（会话树、活动分支、转录块），差异见 `pi::Dialect`。

use super::pi::{self, Dialect, SessionLayout, SessionRootResolution};
use crate::session_manager::{SessionMessage, SessionMeta};
use std::path::{Path, PathBuf};

pub(crate) const OMP: Dialect = Dialect {
    provider_id: "omp",
    label: "Oh My Pi",
    resolve_root: resolve_session_root,
    resume_command,
    title_slot: true,
    model_selector: true,
};

/// omp 与 Pi 共用 `PI_CODING_AGENT_SESSION_DIR`（上游行为）；未设置时按 profile 放在数据目录下。
fn resolve_session_root() -> SessionRootResolution {
    if let Some(raw) = std::env::var_os("PI_CODING_AGENT_SESSION_DIR").filter(|raw| !raw.is_empty())
    {
        let root = PathBuf::from(&raw);
        return if root.is_absolute() {
            SessionRootResolution::Available {
                root,
                layout: SessionLayout::Flat,
            }
        } else {
            SessionRootResolution::RequiresProjectContext {
                configured_path: raw.to_string_lossy().into_owned(),
            }
        };
    }
    match crate::omp_config::get_omp_data_dir() {
        Ok(dir) => SessionRootResolution::Available {
            root: dir.join("sessions"),
            layout: SessionLayout::ProjectDirectories,
        },
        Err(error) => SessionRootResolution::Unavailable {
            reason: error.to_string(),
        },
    }
}

pub fn session_roots() -> Vec<PathBuf> {
    pi::session_roots_for(&OMP)
}

pub fn scan_sessions() -> Vec<SessionMeta> {
    pi::scan_sessions_for(&OMP)
}

pub fn load_messages(path: &Path) -> Result<Vec<SessionMessage>, String> {
    pi::load_messages_for(&OMP, path)
}

fn resume_command(source: &str) -> Result<String, String> {
    let agent = crate::omp_config::get_omp_agent_dir().map_err(|error| error.to_string())?;
    let native_agent =
        crate::omp_config::get_omp_native_agent_dir().map_err(|error| error.to_string())?;
    let profile = if agent == native_agent {
        crate::omp_config::get_omp_active_profile().map_err(|error| error.to_string())?
    } else {
        None
    };
    let profile = profile.as_deref().unwrap_or("default");
    let mut variables: Vec<(&str, std::borrow::Cow<str>)> = vec![
        ("OMP_PROFILE", profile.into()),
        ("PI_PROFILE", profile.into()),
        ("PI_CODING_AGENT_DIR", agent.to_string_lossy()),
    ];
    // Clear GUI-unset directory variables too: inheriting the terminal's
    // profile/XDG paths would select different native state.
    for variable in [
        "PI_CONFIG_DIR",
        "PI_CODING_AGENT_SESSION_DIR",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        let value = std::env::var(variable).unwrap_or_default();
        variables.push((variable, value.into()));
    }
    // One-click terminal launch is macOS/POSIX only; elsewhere the command is pasted
    // into the user's shell. `VAR=value cmd` prefix assignments are POSIX-only syntax,
    // so Windows targets PowerShell instead (the Windows Terminal default): single-
    // quoted `$env:NAME='value'` assignments keep `\` and the verbatim `\\?\` prefix
    // literal, with a lone `'` escaped by doubling.
    #[cfg(windows)]
    {
        let assignments = variables
            .iter()
            .map(|(name, value)| format!("$env:{name}='{}'", value.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join("; ");
        Ok(format!(
            "{assignments}; omp --resume '{}'",
            source.replace('\'', "''")
        ))
    }
    #[cfg(not(windows))]
    {
        use crate::session_manager::terminal::shell_escape;
        let assignments = variables
            .iter()
            .map(|(name, value)| format!("{name}={}", shell_escape(value)))
            .collect::<Vec<_>>()
            .join(" ");
        Ok(format!(
            "{assignments} omp --resume {}",
            shell_escape(source)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::omp_config::test_support::TestAgentDir;

    use serial_test::serial;

    struct SessionDirEnv(Option<std::ffi::OsString>);
    impl SessionDirEnv {
        fn set(path: Option<&Path>) -> Self {
            let previous = std::env::var_os("PI_CODING_AGENT_SESSION_DIR");
            if let Some(path) = path {
                std::env::set_var("PI_CODING_AGENT_SESSION_DIR", path);
            } else {
                std::env::remove_var("PI_CODING_AGENT_SESSION_DIR");
            }
            Self(previous)
        }
    }
    impl Drop for SessionDirEnv {
        fn drop(&mut self) {
            if let Some(previous) = &self.0 {
                std::env::set_var("PI_CODING_AGENT_SESSION_DIR", previous);
            } else {
                std::env::remove_var("PI_CODING_AGENT_SESSION_DIR");
            }
        }
    }

    #[test]
    #[serial]
    fn relative_custom_root_never_falls_back_to_default_history() {
        let _agent = TestAgentDir::new();
        let _env = SessionDirEnv::set(Some(Path::new(".omp/project-sessions")));
        assert!(matches!(
            resolve_session_root(),
            SessionRootResolution::RequiresProjectContext { .. }
        ));
        assert!(load_messages(Path::new("/tmp/any.jsonl"))
            .unwrap_err()
            .contains("cannot be globally resolved"));
        assert!(session_roots().is_empty());
        assert!(scan_sessions().is_empty());
    }

    #[cfg(unix)]
    #[test]
    #[serial]
    fn resume_preserves_custom_agent_directory_and_quotes_absolute_source() {
        let _agent = TestAgentDir::new();
        let _env = SessionDirEnv::set(None);
        let directory = crate::omp_config::get_omp_agent_dir().unwrap();
        let source = directory.join("sessions/project/quote'$(false) name.jsonl");
        let command = resume_command(source.to_str().unwrap()).unwrap();
        let shell=format!("omp() {{ printf '%s\\n' \"$OMP_PROFILE\" \"$PI_CODING_AGENT_DIR\" \"$@\"; }}; {command}");
        let result = std::process::Command::new("sh")
            .arg("-c")
            .arg(shell)
            .env("OMP_PROFILE", "wrong-shell-profile")
            .env("PI_PROFILE", "wrong-shell-profile")
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(
            String::from_utf8(result.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            vec![
                "default",
                directory.to_str().unwrap(),
                "--resume",
                source.to_str().unwrap()
            ]
        );
    }

    /// resume_command 读取进程环境（profile、XDG、会话目录），断言完整命令前先清干净。
    #[cfg(windows)]
    struct SavedEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
    #[cfg(windows)]
    impl SavedEnv {
        fn cleared(names: &[&'static str]) -> Self {
            let saved = names
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect();
            for name in names {
                std::env::remove_var(name);
            }
            Self(saved)
        }
    }
    #[cfg(windows)]
    impl Drop for SavedEnv {
        fn drop(&mut self) {
            for (name, previous) in &self.0 {
                match previous {
                    Some(previous) => std::env::set_var(name, previous),
                    None => std::env::remove_var(name),
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[serial]
    fn resume_command_uses_powershell_env_assignments() {
        let _agent = TestAgentDir::new();
        let _env = SavedEnv::cleared(&[
            "OMP_PROFILE",
            "PI_PROFILE",
            "PI_CONFIG_DIR",
            "PI_CODING_AGENT_DIR",
            "PI_CODING_AGENT_SESSION_DIR",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ]);
        let directory = crate::omp_config::get_omp_agent_dir().unwrap();
        let source = directory
            .join(r"sessions\project\quote'$(false) name.jsonl")
            .to_string_lossy()
            .into_owned();
        let command = resume_command(&source).unwrap();
        let quote = |value: &str| value.replace('\'', "''");
        assert_eq!(
            command,
            format!(
                "$env:OMP_PROFILE='default'; $env:PI_PROFILE='default'; \
                 $env:PI_CODING_AGENT_DIR='{}'; $env:PI_CONFIG_DIR=''; \
                 $env:PI_CODING_AGENT_SESSION_DIR=''; $env:XDG_DATA_HOME=''; \
                 $env:XDG_STATE_HOME=''; $env:XDG_CACHE_HOME=''; \
                 omp --resume '{}'",
                quote(&directory.to_string_lossy()),
                quote(&source),
            )
        );
    }
}

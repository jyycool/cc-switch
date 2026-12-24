//! 把改名前的数据带到 AI-Stack 自己的位置。
//!
//! 以前沿用上游 CC Switch 的名字：数据目录 `~/.cc-switch`、数据库 `cc-switch.db`、应用标识
//! `com.ccswitch.desktop`。现在是 `~/.ai-stack`、`ai-stack.db`、`com.aistack.desktop`。
//!
//! 第一次启动（还没有 `~/.ai-stack`）时把旧目录整个**复制**过来：先复制到旁边的临时目录，
//! 全部成功才改名过去，不会留下只有一半的数据目录；旧目录不动，装着 CC Switch 的人可以继续用。
//! 复制失败时这次运行继续用旧目录（见 [`active_dir`]），下次启动再试。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::error::AppError;

const LEGACY_DIR: &str = ".cc-switch";
const LEGACY_DB: &str = "cc-switch.db";
const LEGACY_IDENTIFIER: &str = "com.ccswitch.desktop";
const DB: &str = "ai-stack.db";
const IDENTIFIER: &str = "com.aistack.desktop";
const STAGING_PREFIX: &str = ".ai-stack.importing-";
const STAGING_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(3600);
/// 旧目录里这些不带过来：日志只说明旧版本的运行情况。
const SKIPPED: &[&str] = &["logs"];
/// 这些只是历史备份，个别文件读不了不该挡住整个迁移。
const BEST_EFFORT: &[&str] = &["backups", "skill-backups", "toolsearch-backups"];

/// 迁移没成功：这次运行用的旧数据目录（`get_app_config_dir` 在没有覆盖时返回它）。
static LEGACY_ACTIVE: OnceLock<PathBuf> = OnceLock::new();
/// 自定义数据目录里的旧数据库没能改名：这次运行继续用旧文件。
static LEGACY_DB_ACTIVE: OnceLock<()> = OnceLock::new();
/// 迁移早于日志初始化，先攒着。
static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(text: String) {
    if let Ok(mut notes) = NOTES.lock() {
        notes.push(text);
    }
}

/// 日志可用之后把迁移过程写进去。
pub fn log_notes() {
    if let Ok(mut notes) = NOTES.lock() {
        for text in notes.drain(..) {
            log::info!("[数据迁移] {text}");
        }
    }
}

/// 改名前的默认数据目录。以前写进各工具配置里的路径可能还指着它。
pub fn default_dir() -> PathBuf {
    crate::config::get_home_dir().join(LEGACY_DIR)
}

/// 迁移没成功、这次还在用的旧数据目录。
pub fn active_dir() -> Option<&'static Path> {
    LEGACY_ACTIVE.get().map(PathBuf::as_path)
}

/// `dir` 里的数据库文件。
pub fn db_path_in(dir: &Path) -> PathBuf {
    let legacy = LEGACY_ACTIVE.get().is_some() || LEGACY_DB_ACTIVE.get().is_some();
    dir.join(if legacy { LEGACY_DB } else { DB })
}

/// 启动时最先调用：早于读设置、开日志、开数据库和建窗口。
pub fn migrate() {
    let home = crate::config::get_home_dir();
    let new = home.join(crate::config::APP_DIR_NAME);
    if has_entries(&new) {
        return;
    }
    copy_app_data();

    let sources = sources(&home);
    let Some(main) = sources.last() else {
        return;
    };
    match import(&sources, &new) {
        Ok(()) => {
            note(format!("已从 {} 复制到 {}", main.display(), new.display()));
            for source in &sources {
                follow_up(source, &new);
            }
        }
        // 另一个实例先完成了
        Err(_) if has_entries(&new) => {}
        Err(error) => {
            note(format!("复制旧数据失败，这次继续用旧目录: {error}"));
            let dir = sources
                .iter()
                .rev()
                .find(|dir| dir.join(LEGACY_DB).exists())
                .unwrap_or(main);
            let _ = LEGACY_ACTIVE.set(dir.clone());
        }
    }
}

/// 用户自定义的数据目录：目录位置是用户选的，不搬，只把里面的数据库复制成新名字。
pub fn migrate_custom_dir(dir: &Path) {
    let (old, new) = (dir.join(LEGACY_DB), dir.join(DB));
    if LEGACY_ACTIVE.get().is_some() || new.exists() || !old.exists() {
        return;
    }
    let staged = dir.join(format!(".{DB}.importing"));
    let result = remove_db(&staged)
        .and_then(|()| copy_db(&old, &staged))
        .and_then(|()| publish_db(&staged, &new));
    match result {
        Ok(()) => note(format!("已把 {} 复制为 {DB}", old.display())),
        Err(error) => {
            note(format!("复制数据库失败，这次继续用 {LEGACY_DB}: {error}"));
            let _ = remove_db(&staged);
            let _ = LEGACY_DB_ACTIVE.set(());
        }
    }
}

fn has_entries(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// 旧数据目录，后面的覆盖前面的。
fn sources(home: &Path) -> Vec<PathBuf> {
    let default = home.join(LEGACY_DIR);
    let mut sources = Vec::new();
    // v3.10.3 在 Windows 上把数据写到过 `%HOME%\.cc-switch`（HOME 可能由 Git 等工具设成别处）。
    // 默认位置没有数据库时，数据还在那边。
    #[cfg(windows)]
    if std::env::var_os("CC_SWITCH_TEST_HOME").is_none() && !default.join(LEGACY_DB).exists() {
        if let Some(other) = std::env::var("HOME")
            .ok()
            .filter(|home| !home.trim().is_empty())
            .map(|home| PathBuf::from(home.trim()).join(LEGACY_DIR))
            .filter(|dir| *dir != default && dir.join(LEGACY_DB).exists())
        {
            sources.push(other);
        }
    }
    if default.is_dir() {
        sources.push(default);
    }
    sources
}

/// 把 `sources` 复制成 `new`：要么完整出现，要么不出现。
fn import(sources: &[PathBuf], new: &Path) -> Result<(), AppError> {
    let parent = new
        .parent()
        .ok_or_else(|| AppError::Config("数据目录没有上级目录".into()))?;
    // 复制到一半被强行结束留下的；刚改过的可能是另一个实例正在复制
    for entry in fs::read_dir(parent)
        .map_err(|e| AppError::io(parent, e))?
        .flatten()
    {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGING_PREFIX)
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > STAGING_MAX_AGE))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let staging = parent.join(format!("{STAGING_PREFIX}{}", std::process::id()));
    let result = fill(sources, &staging, new).and_then(|()| {
        // 只会删掉空目录；有内容时 `migrate` 不会走到这里
        let _ = fs::remove_dir(new);
        fs::rename(&staging, new).map_err(|e| AppError::io(new, e))
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn fill(sources: &[PathBuf], staging: &Path, new: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    crate::config::ensure_private_default_app_config_dir(staging)?;
    #[cfg(not(unix))]
    fs::create_dir_all(staging).map_err(|e| AppError::io(staging, e))?;

    for source in sources {
        for entry in fs::read_dir(source).map_err(|e| AppError::io(source, e))? {
            let entry = entry.map_err(|e| AppError::io(source, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if SKIPPED.contains(&name.as_str())
                || name.starts_with("crash.log")
                || is_db_file(&name)
            {
                continue;
            }
            // 旧版本升级数据库前留的 `cc-switch.db.…-backup-…`
            let target = match name.strip_prefix(LEGACY_DB) {
                Some(rest) => staging.join(format!("{DB}{rest}")),
                None => staging.join(entry.file_name()),
            };
            let best_effort = BEST_EFFORT.contains(&name.as_str());
            copy_entry(&entry.path(), &target, source, new, best_effort)?;
        }
        let db = source.join(LEGACY_DB);
        if db.exists() {
            let target = staging.join(DB);
            remove_db(&target)?;
            copy_db(&db, &target)?;
        }
    }
    Ok(())
}

fn is_db_file(name: &str) -> bool {
    name.strip_prefix(LEGACY_DB)
        .is_some_and(|rest| matches!(rest, "" | "-wal" | "-shm" | "-journal"))
}

fn copy_entry(
    from: &Path,
    to: &Path,
    old_root: &Path,
    new_root: &Path,
    best_effort: bool,
) -> Result<(), AppError> {
    let result = copy_entry_inner(from, to, old_root, new_root, best_effort);
    match result {
        Err(error) if best_effort => {
            note(format!("没有复制 {}: {error}", from.display()));
            Ok(())
        }
        other => other,
    }
}

fn copy_entry_inner(
    from: &Path,
    to: &Path,
    old_root: &Path,
    new_root: &Path,
    best_effort: bool,
) -> Result<(), AppError> {
    let meta = fs::symlink_metadata(from).map_err(|e| AppError::io(from, e))?;
    if meta.file_type().is_symlink() {
        // 链接都是能重建的（账号目录共享 ~/.claude 等），建不了不算失败
        if let Err(error) = copy_link(from, to, old_root, new_root) {
            note(format!("没有复制链接 {}: {error}", from.display()));
        }
    } else if meta.is_dir() {
        fs::create_dir_all(to).map_err(|e| AppError::io(to, e))?;
        for entry in fs::read_dir(from).map_err(|e| AppError::io(from, e))? {
            let entry = entry.map_err(|e| AppError::io(from, e))?;
            copy_entry(
                &entry.path(),
                &to.join(entry.file_name()),
                old_root,
                new_root,
                best_effort,
            )?;
        }
        #[cfg(unix)]
        fs::set_permissions(to, meta.permissions()).map_err(|e| AppError::io(to, e))?;
    } else if meta.is_file() {
        fs::copy(from, to).map_err(|e| AppError::io(from, e))?;
    }
    Ok(())
}

/// 指向旧目录里面的链接改成指向新目录，其余原样。
fn copy_link(from: &Path, to: &Path, old_root: &Path, new_root: &Path) -> Result<(), AppError> {
    let target = read_link(from)?;
    let target = match target.strip_prefix(old_root) {
        Ok(rest) => new_root.join(rest),
        Err(_) => target,
    };
    #[cfg(windows)]
    if from.is_file() {
        fs::copy(from, to).map_err(|e| AppError::io(from, e))?;
        return Ok(());
    }
    crate::agy_config::create_dir_link(&target, to)
}

fn read_link(link: &Path) -> Result<PathBuf, AppError> {
    let target = fs::read_link(link).map_err(|e| AppError::io(link, e))?;
    // Windows 的目录联接读出来带 `\\?\`
    #[cfg(windows)]
    if let Some(plain) = target.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        return Ok(PathBuf::from(plain));
    }
    Ok(target)
}

/// 用 SQLite 的备份接口复制，还没合并的 WAL 内容和正在运行的旧版本都不影响一致性。数据库
/// 读不了时原样复制文件，交给启动流程照常提示。
fn copy_db(from: &Path, to: &Path) -> Result<(), AppError> {
    if let Err(error) = backup_db(from, to) {
        note(format!("数据库无法读取，改为原样复制文件: {error}"));
        remove_db(to)?;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let source = with_suffix(from, suffix);
            if source.exists() {
                fs::copy(&source, with_suffix(to, suffix)).map_err(|e| AppError::io(&source, e))?;
            }
        }
    }
    Ok(())
}

fn backup_db(from: &Path, to: &Path) -> Result<(), rusqlite::Error> {
    use rusqlite::{backup, Connection, OpenFlags};
    let source = Connection::open_with_flags(
        from,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut target = Connection::open(to)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(to, fs::Permissions::from_mode(0o600));
    }
    let backup = backup::Backup::new(&source, &mut target)?;
    for _ in 0..50 {
        if backup.step(-1)? == backup::StepResult::Done {
            return Ok(());
        }
        // 旧版本正在写
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        None,
    ))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}

fn remove_db(path: &Path) -> Result<(), AppError> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let file = with_suffix(path, suffix);
        match fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(AppError::io(&file, e))
            }
            _ => {}
        }
    }
    Ok(())
}

/// 主文件最后改名：它出现就代表复制完成。
fn publish_db(from: &Path, to: &Path) -> Result<(), AppError> {
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let source = with_suffix(from, suffix);
        if source.exists() {
            fs::rename(&source, with_suffix(to, suffix)).map_err(|e| AppError::io(&source, e))?;
        }
    }
    Ok(())
}

/// 数据目录之外、记着旧位置或旧名字的东西。旧目录还在，哪一步没做成都不影响使用。
fn follow_up(old: &Path, new: &Path) {
    relink_skills(&old.join("skills"), &new.join("skills"));
    #[cfg(target_os = "macos")]
    crate::services::claude_account::copy_keychain_logins(old, new);

    let codex = crate::codex_config::get_codex_config_dir();
    copy_if_missing(
        &codex.join(crate::codex_config::LEGACY_MODEL_CATALOG_FILENAME),
        &crate::codex_config::get_codex_model_catalog_path(),
    );
    copy_if_missing(
        &crate::dsh_config::legacy_profile_receipt_path(),
        &crate::dsh_config::profile_receipt_path(),
    );
}

/// 各工具的 skills 目录里指向旧目录的链接改指新目录。
fn relink_skills(old: &Path, new: &Path) {
    for app in crate::app_config::AppType::all() {
        let Ok(dir) = crate::services::SkillService::get_app_skills_dir(&app) else {
            continue;
        };
        relink_dir(&dir, old, new);
    }
}

fn relink_dir(dir: &Path, old: &Path, new: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for link in entries.flatten().map(|entry| entry.path()) {
        if !fs::symlink_metadata(&link).is_ok_and(|meta| meta.file_type().is_symlink()) {
            continue;
        }
        let Ok(target) = read_link(&link) else {
            continue;
        };
        let Some(moved) = target
            .strip_prefix(old)
            .ok()
            .map(|rest| new.join(rest))
            .filter(|moved| moved.exists())
        else {
            continue;
        };
        let result = crate::agy_config::remove_link(&link).and_then(|()| {
            crate::agy_config::create_dir_link(&moved, &link).inspect_err(|_| {
                let _ = crate::agy_config::create_dir_link(&target, &link);
            })
        });
        if let Err(error) = result {
            note(format!("没有更新技能链接 {}: {error}", link.display()));
        }
    }
}

fn copy_if_missing(from: &Path, to: &Path) {
    if from.is_file() && !to.exists() {
        if let Some(parent) = to.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(error) = fs::copy(from, to) {
            note(format!("没有复制 {}: {error}", from.display()));
        }
    }
}

/// 系统的应用数据目录按应用标识分：自定义数据目录的位置、窗口大小，Windows 上还有主题等界面偏好。
fn copy_app_data() {
    let named = |base: Option<PathBuf>, file: &str| {
        base.map(|base| {
            (
                base.join(LEGACY_IDENTIFIER).join(file),
                base.join(IDENTIFIER).join(file),
            )
        })
    };
    for (from, to) in [
        named(dirs::data_dir(), "app_paths.json"),
        named(dirs::config_dir(), ".window-state.json"),
    ]
    .into_iter()
    .flatten()
    {
        copy_if_missing(&from, &to);
    }
    #[cfg(windows)]
    if let Some((from, to)) = named(dirs::data_local_dir(), "EBWebView") {
        let storage = Path::new("Default").join("Local Storage");
        let (from, target) = (from.join(&storage), to.join(&storage));
        if !to.exists() && from.is_dir() {
            if let Err(error) = copy_entry(&from, &target, &from, &target, false) {
                note(format!("没有复制界面偏好: {error}"));
                let _ = fs::remove_dir_all(&target);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn seed(dir: &Path, value: &str) -> Connection {
        fs::create_dir_all(dir).unwrap();
        let conn = Connection::open(dir.join(LEGACY_DB)).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA journal_mode=WAL; CREATE TABLE t(v TEXT); INSERT INTO t VALUES('{value}');"
        ))
        .unwrap();
        conn
    }

    fn value(db: &Path) -> String {
        Connection::open(db)
            .unwrap()
            .query_row("SELECT v FROM t", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn identifier_matches_the_bundle() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["identifier"], IDENTIFIER);
    }

    #[test]
    fn copies_everything_under_the_new_names_and_keeps_the_old_directory() {
        let home = tempfile::tempdir().unwrap();
        let (old, new) = (home.path().join(LEGACY_DIR), home.path().join(".ai-stack"));
        // 连接开着：最新内容还在 WAL 里，也相当于旧版本正在运行
        let running = seed(&old, "providers");
        fs::write(old.join("settings.json"), "{}").unwrap();
        fs::write(old.join("cc-switch.db.v3-backup-1"), "b").unwrap();
        fs::write(old.join("crash.log"), "old").unwrap();
        fs::create_dir_all(old.join("logs")).unwrap();
        fs::write(old.join("logs/cc-switch.log"), "old").unwrap();
        fs::create_dir_all(old.join("skills/demo")).unwrap();
        fs::write(old.join("skills/demo/SKILL.md"), "s").unwrap();

        import(std::slice::from_ref(&old), &new).unwrap();

        assert_eq!(value(&new.join(DB)), "providers");
        let mut names: Vec<_> = fs::read_dir(&new)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with("ai-stack.db-"))
            .collect();
        names.sort();
        assert_eq!(
            names,
            [DB, "ai-stack.db.v3-backup-1", "settings.json", "skills"]
        );
        assert_eq!(
            fs::read_to_string(new.join("skills/demo/SKILL.md")).unwrap(),
            "s"
        );
        drop(running);
        assert_eq!(value(&old.join(LEGACY_DB)), "providers");
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 2);
    }

    #[test]
    fn later_sources_win() {
        let home = tempfile::tempdir().unwrap();
        let (first, second) = (home.path().join("a"), home.path().join("b"));
        seed(&first, "other-home");
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("settings.json"), "1").unwrap();
        fs::write(second.join("settings.json"), "2").unwrap();
        let new = home.path().join("new");
        import(&[first, second], &new).unwrap();
        assert_eq!(value(&new.join(DB)), "other-home");
        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "2");
    }

    #[test]
    fn an_unreadable_database_is_copied_as_is() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join(LEGACY_DB), "not a database").unwrap();
        let new = home.path().join("new");
        import(&[old], &new).unwrap();
        assert_eq!(fs::read(new.join(DB)).unwrap(), b"not a database");
    }

    #[test]
    fn a_failed_copy_leaves_no_new_directory() {
        let home = tempfile::tempdir().unwrap();
        let new = home.path().join("new");
        assert!(import(&[home.path().join("missing")], &new).is_err());
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn custom_directory_gets_the_new_database_name_once() {
        let dir = tempfile::tempdir().unwrap();
        drop(seed(dir.path(), "custom"));
        migrate_custom_dir(dir.path());
        let db = db_path_in(dir.path());
        assert_eq!(db, dir.path().join(DB));
        assert_eq!(value(&db), "custom");
        Connection::open(&db)
            .unwrap()
            .execute("UPDATE t SET v='newer'", [])
            .unwrap();
        migrate_custom_dir(dir.path());
        assert_eq!(value(&db), "newer");
        assert!(dir.path().join(LEGACY_DB).exists());
    }

    #[test]
    fn links_into_the_old_directory_follow_the_move() {
        let home = tempfile::tempdir().unwrap();
        let (old, new) = (home.path().join("old"), home.path().join("new"));
        let (tool, other) = (home.path().join("tool"), home.path().join("other"));
        for dir in [&old.join("skills/demo"), &tool, &other] {
            fs::create_dir_all(dir).unwrap();
        }
        let link = crate::agy_config::create_dir_link;
        link(&old.join("skills/demo"), &tool.join("demo")).unwrap();
        link(&other, &tool.join("mine")).unwrap();
        link(&old.join("skills/demo"), &old.join("inner")).unwrap();

        import(std::slice::from_ref(&old), &new).unwrap();
        relink_dir(&tool, &old.join("skills"), &new.join("skills"));

        assert_eq!(
            read_link(&tool.join("demo")).unwrap(),
            new.join("skills/demo")
        );
        assert_eq!(read_link(&tool.join("mine")).unwrap(), other);
        assert_eq!(
            read_link(&new.join("inner")).unwrap(),
            new.join("skills/demo")
        );
    }
}

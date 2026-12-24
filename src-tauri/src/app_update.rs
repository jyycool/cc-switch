//! 应用更新：向 AI-Stack 平台查询新版本，下载、校验 SHA-256 后运行安装包，装不装由用户确认。
//! 自动下载开关打开时，提前在后台把新版本下好。
//!
//! 接口是 `GET {ISSUER}/api/market/apps/{APP_SLUG}/update`，不需要登录；平台只有 Windows 和
//! macOS 的安装包。应用没上架、没有对应安装包时平台回答「没有新版本」，不报错。
//!
//! 下载好的安装包放在进程级缓存里，不放在前端：轻量模式会销毁主窗口，React 状态跟着没了，
//! 后台下好的包不能跟着丢。主窗口重建后用 [`status`] 取回「已下载、待安装」。
//!
//! 只缓存在内存里（十几 MB），不落盘：落盘的包下次启动要重新校验、还要处理残留，换来的只是
//! 退出后不用再下一次，不值。

use crate::sync_utils::MutexExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use crate::services::aistack::{is_secure_url, load_config, AiStackConfig};
use crate::services::aistack_platform::APP_SLUG;

/// 待安装的版本变了就发给前端：载荷是 `Option<ReadyUpdate>`，`null` 表示缓存作废了
/// （版本被撤回），提示要收起。
pub const UPDATE_READY_EVENT: &str = "app-update-ready";

/// 启动后第一次检查的延迟：避开启动时的接管、导入等重活。
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(60);
/// CC Switch 常驻托盘，一挂就是几天；只在启动时查一次，这个开关就形同虚设。
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// 平台上比当前更新的版本
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdate {
    pub version: String,
    pub notes: Option<String>,
    /// 当前版本低于平台设的最低可用版本：必须升级才能继续用
    pub force: bool,
    #[serde(skip)]
    download_url: String,
    #[serde(skip)]
    file_name: String,
    /// 小写十六进制；外部下载地址的安装包可能没有
    #[serde(skip)]
    sha256: String,
}

/// 平台统一响应 `{code, message, data}`
#[derive(Deserialize)]
struct Envelope {
    code: i64,
    #[serde(default)]
    message: String,
    data: Option<UpdateData>,
}

#[derive(Deserialize)]
struct UpdateData {
    has_update: bool,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    latest_version: String,
    #[serde(default)]
    release_notes: String,
    #[serde(default)]
    download_url: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    sha256: String,
}

struct PendingUpdate {
    update: AppUpdate,
    bytes: Vec<u8>,
}

static PENDING: Mutex<Option<PendingUpdate>> = Mutex::new(None);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
/// 弹窗、关于页、托盘三个入口共用：同一时间只能有一次安装（安装会替换应用、做退出清理）。
static INSTALLING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReadyUpdate {
    pub version: String,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoUpdateStatus {
    /// 这台机器能不能自动安装（便携版、Linux 不行）。
    pub supported: bool,
    /// 自动下载开关（设备级）。前端查到新版本时据此立刻触发下载，不用等后台循环。
    pub enabled: bool,
    pub downloading: bool,
    /// 已下载、待安装的版本。开关关着时不报（关掉即视为不要了）。
    pub ready: Option<ReadyUpdate>,
    /// 有应用在用路由服务：重启会切断进行中的请求，安装提示里要写明。
    pub routing_in_use: bool,
}

/// 便携版：可执行文件旁边有 `portable.ini`。便携版没有安装器，只能去下载页手动换。
pub fn is_portable() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("portable.ini").is_file()))
        .unwrap_or(false)
}

/// 平台只有 Windows 和 macOS 的安装包；便携版不能用安装包原地升级。
pub fn auto_install_supported() -> bool {
    !is_portable() && platform_name().is_some()
}

fn enabled() -> bool {
    crate::settings::get_settings().auto_update_enabled
}

fn pending_guard() -> std::sync::MutexGuard<'static, Option<PendingUpdate>> {
    PENDING.lock_recover()
}

/// 已下载、待安装的版本；开关关着时视为没有。
pub fn ready() -> Option<ReadyUpdate> {
    if !enabled() {
        return None;
    }
    pending_guard().as_ref().map(|pending| ReadyUpdate {
        version: pending.update.version.clone(),
        notes: pending.update.notes.clone(),
    })
}

pub fn status(routing_in_use: bool) -> AutoUpdateStatus {
    AutoUpdateStatus {
        supported: auto_install_supported(),
        enabled: enabled(),
        downloading: DOWNLOADING.load(Ordering::SeqCst),
        ready: ready(),
        routing_in_use,
    }
}

/// 缓存里这个安装包（复制一份）。不从缓存取走：安装失败时还能再装，离线也能重试；
/// 安装成功进程就退出了，缓存不用清。
fn pending_bytes_for(update: &AppUpdate) -> Option<Vec<u8>> {
    pending_guard()
        .as_ref()
        .filter(|pending| pending.update.sha256 == update.sha256)
        .map(|pending| pending.bytes.clone())
}

/// 离线时的退路：检查不了更新，就装已经下好的那个版本（同样只复制、不取走）。
pub fn any_pending() -> Option<(AppUpdate, Vec<u8>)> {
    pending_guard()
        .as_ref()
        .map(|pending| (pending.update.clone(), pending.bytes.clone()))
}

/// 缓存作废（服务器上已经没有这个版本了）：清掉，并让前端提示和托盘入口一起收起。
pub fn discard_pending(app: &AppHandle) {
    if pending_guard().take().is_some() {
        log::info!("已下载的应用更新不再可用，已丢弃");
        let _ = app.emit(UPDATE_READY_EVENT, None::<ReadyUpdate>);
        crate::tray::refresh_tray_menu(app);
    }
}

/// 安装期间持有；安装失败返回时随 drop 释放，成功时进程直接退出 / 重启。
pub struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALLING.store(false, Ordering::SeqCst);
    }
}

pub fn is_installing() -> bool {
    INSTALLING.load(Ordering::SeqCst)
}

/// 拿到安装权；已经有一次安装在跑就返回 `None`。
pub fn begin_install() -> Option<InstallGuard> {
    // 不能写 `then_some(InstallGuard)`：守卫会先构造出来，拿不到安装权时随即 drop，
    // 反而把别人持有的锁清掉。
    if INSTALLING.swap(true, Ordering::SeqCst) {
        None
    } else {
        Some(InstallGuard)
    }
}

fn platform_name() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("windows")
    } else if cfg!(target_os = "macos") {
        Some("macos")
    } else {
        None
    }
}

/// 向平台查有没有新版本；已是最新时返回 `None`
pub async fn check(app: &AppHandle) -> Result<Option<AppUpdate>, String> {
    let platform =
        platform_name().ok_or_else(|| "Linux 版不支持检查更新，请手动下载新版本".to_string())?;
    let version = app.package_info().version.to_string();
    check_with(&load_config(), platform, &version).await
}

async fn check_with(
    config: &AiStackConfig,
    platform: &str,
    version: &str,
) -> Result<Option<AppUpdate>, String> {
    config.validate_issuer().map_err(|e| e.to_string())?;
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let response = crate::proxy::http_client::get()
        .get(format!(
            "{}/api/market/apps/{APP_SLUG}/update",
            config.issuer()
        ))
        .query(&[("platform", platform), ("arch", arch), ("version", version)])
        .timeout(CHECK_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("检查更新失败: {e}"))?;
    let status = response.status();
    let envelope: Envelope = response
        .json()
        .await
        .map_err(|_| format!("检查更新失败：平台返回了无法识别的内容（{status}）"))?;
    if envelope.code != 0 {
        return Err(format!("检查更新失败：{}", envelope.message));
    }
    let Some(data) = envelope.data.filter(|data| data.has_update) else {
        return Ok(None);
    };
    if !is_secure_url(&data.download_url) {
        return Err("检查更新失败：平台给的下载地址不是 https 网址".into());
    }
    Ok(Some(AppUpdate {
        version: data.latest_version.trim_start_matches(['v', 'V']).into(),
        notes: Some(data.release_notes).filter(|notes| !notes.trim().is_empty()),
        force: data.force,
        download_url: data.download_url,
        file_name: data.file_name,
        sha256: data.sha256.trim().to_ascii_lowercase(),
    }))
}

impl AppUpdate {
    /// 安装包类型；不认识的不在应用内运行
    fn installer_extension(&self) -> Option<&'static str> {
        let extension = self.file_name.rsplit('.').next()?.to_ascii_lowercase();
        let known: &[&str] = if cfg!(target_os = "windows") {
            &["msi", "exe"]
        } else {
            &["dmg", "pkg"]
        };
        known.iter().find(|known| **known == extension).copied()
    }

    /// 能不能在应用内下载安装。没有 SHA-256 就确认不了包是完整的，交给浏览器下载。
    pub fn installs_in_app(&self) -> bool {
        auto_install_supported() && !self.sha256.is_empty() && self.installer_extension().is_some()
    }

    pub fn open_in_browser(&self, app: &AppHandle) -> Result<(), String> {
        crate::host_open::open_url(app, &self.download_url)
            .map_err(|e| format!("打开下载页面失败: {e}"))
    }

    /// 下载并校验 SHA-256；`on_progress` 收到（已下载，总大小）
    async fn download(&self, on_progress: impl Fn(u64, Option<u64>)) -> Result<Vec<u8>, String> {
        let response = crate::proxy::http_client::get()
            .get(&self.download_url)
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .and_then(|response| response.error_for_status())
            .map_err(|e| format!("下载更新失败: {e}"))?;
        let total = response.content_length();
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.map_err(|e| format!("下载更新失败: {e}"))?);
            on_progress(bytes.len() as u64, total);
        }
        if format!("{:x}", Sha256::digest(&bytes)) != self.sha256 {
            return Err("下载的安装包校验不通过，可能没有下载完整，请重试".into());
        }
        Ok(bytes)
    }

    /// 已经在后台下好就用缓存的包，否则现在下载
    pub async fn fetch(&self, on_progress: impl Fn(u64, Option<u64>)) -> Result<Vec<u8>, String> {
        if let Some(bytes) = pending_bytes_for(self) {
            log::info!("使用已下载的应用更新: {}", self.version);
            return Ok(bytes);
        }
        log::info!("开始下载应用更新: {}", self.version);
        self.download(on_progress).await
    }

    /// 把安装包写到临时目录，顺带清掉上次留下的
    pub fn write_installer(&self, bytes: &[u8]) -> Result<PathBuf, String> {
        let extension = self
            .installer_extension()
            .ok_or_else(|| "不支持的安装包类型".to_string())?;
        let dir = std::env::temp_dir().join("aistack-update");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(format!("aistack-update.{extension}"));
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, bytes))
            .map_err(|e| format!("保存安装包失败: {e}"))?;
        Ok(path)
    }
}

/// 启动安装包，不等它结束：调用方随后要退出本应用。
pub fn launch_installer(app: &AppHandle, path: &std::path::Path) -> Result<(), String> {
    // 装完由 MSI 重新打开应用（AUTOLAUNCHAPP）。/passive 没有模态框，安装目录里有文件被占用时，
    // Windows Installer 会不经确认直接重启系统（#8534），所以要带 REBOOT=ReallySuppress。
    #[cfg(target_os = "windows")]
    if path.extension().is_some_and(|extension| extension == "msi") {
        return std::process::Command::new("msiexec.exe")
            .arg("/i")
            .arg(path)
            .args(["/passive", "REBOOT=ReallySuppress", "AUTOLAUNCHAPP=True"])
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("启动安装包失败: {e}"));
    }
    crate::host_open::open_path(app, path).map_err(|e| format!("打开安装包失败: {e}"))
}

struct DownloadingFlag;

impl Drop for DownloadingFlag {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

/// 检查并下载最新版本，放进缓存，然后通知前端和托盘。已经下好同一版本就直接返回。
/// 同时只跑一份：正在下载时再调用，返回当前缓存（可能为空）。
pub async fn download_latest(app: &AppHandle) -> Result<Option<ReadyUpdate>, String> {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return Ok(ready());
    }
    let _flag = DownloadingFlag;

    let Some(update) = check(app).await? else {
        // 已是最新（或缓存的版本被撤回了）：缓存的包不能再装。
        discard_pending(app);
        return Ok(None);
    };
    if !update.installs_in_app() {
        return Ok(None);
    }

    let cached_same_package = pending_guard()
        .as_ref()
        .is_some_and(|pending| pending.update.sha256 == update.sha256);
    if cached_same_package {
        return Ok(ready());
    }

    log::info!("后台下载应用更新: {}", update.version);
    let bytes = update.download(|_, _| {}).await?;
    log::info!("应用更新已下载，等待用户确认安装: {}", update.version);

    let ready_update = ReadyUpdate {
        version: update.version.clone(),
        notes: update.notes.clone(),
    };
    *pending_guard() = Some(PendingUpdate { update, bytes });

    let _ = app.emit(UPDATE_READY_EVENT, Some(&ready_update));
    crate::tray::refresh_tray_menu(app);
    Ok(Some(ready_update))
}

/// 开关打开时，启动一分钟后检查一次，之后每 6 小时一次。
///
/// 开发构建不跑：dev 和正式版共用 `~/.cc-switch/settings.json`，开着开关的话每次 `pnpm dev`
/// 都会下一遍正式安装包，而 dev 二进制根本装不了。需要时在关于页手动触发。
pub fn spawn_background_loop(app: AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        loop {
            if enabled() && auto_install_supported() {
                if let Err(e) = download_latest(&app).await {
                    log::warn!("自动更新下载失败: {e}");
                }
            }
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 本机假平台：记下请求行，按路径回答
    async fn platform(update: serde_json::Value) -> (AiStackConfig, std::sync::Arc<Mutex<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let config = AiStackConfig {
            issuer: issuer.clone(),
            ..AiStackConfig::default()
        };
        let checked = std::sync::Arc::new(Mutex::new(String::new()));
        let seen = checked.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = head.lines().next().unwrap_or("").to_string();
                let (extra, body) = if line.contains("/update?") {
                    *seen.lock_recover() = line;
                    (
                        "200 OK".to_string(),
                        update.to_string().replace("{base}", &issuer),
                    )
                } else if line.contains("/download") {
                    (
                        format!("302 Found\r\nLocation: {issuer}/file"),
                        String::new(),
                    )
                } else {
                    ("200 OK".to_string(), "installer".to_string())
                };
                let reply = format!(
                    "HTTP/1.1 {extra}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        (config, checked)
    }

    fn available(sha256: &str) -> serde_json::Value {
        serde_json::json!({"code": 0, "message": "ok", "data": {
            "has_update": true, "force": true, "current_version": "4.0.56",
            "latest_version": "4.1.0", "min_supported_version": "4.1.0",
            "release_notes": "1. 新增 xxx", "download_url": "{base}/download?platform=windows",
            "file_name": "aistack-v4.1.0-Windows.msi", "size_bytes": 9,
            "sha256": sha256, "published_at": "2026-12-01 10:00:00"
        }})
    }

    #[tokio::test]
    async fn reads_the_platform_update_and_verifies_the_download() {
        let sha256 = format!("{:x}", Sha256::digest(b"installer"));
        let (config, checked) = platform(available(&sha256.to_uppercase())).await;
        let update = check_with(&config, "windows", "4.0.56")
            .await
            .unwrap()
            .unwrap();
        assert!(checked.lock_recover().starts_with(&format!(
            "GET /api/market/apps/{APP_SLUG}/update?platform=windows&arch="
        )));
        assert!(checked.lock_recover().contains("&version=4.0.56 "));
        assert_eq!(update.version, "4.1.0");
        assert_eq!(update.notes.as_deref(), Some("1. 新增 xxx"));
        assert!(update.force);
        // 下载地址先 302 再到文件
        assert_eq!(update.download(|_, _| {}).await.unwrap(), b"installer");

        let (config, _) = platform(available(&"0".repeat(64))).await;
        let tampered = check_with(&config, "windows", "4.0.56")
            .await
            .unwrap()
            .unwrap();
        assert!(tampered
            .download(|_, _| {})
            .await
            .unwrap_err()
            .contains("校验不通过"));
    }

    #[tokio::test]
    async fn no_update_errors_and_unsafe_downloads_are_told_apart() {
        let (config, _) = platform(serde_json::json!({"code": 0, "message": "ok", "data": {
            "has_update": false, "force": false, "current_version": "4.0.56",
            "latest_version": "", "min_supported_version": "", "release_notes": "",
            "download_url": "", "file_name": "", "size_bytes": 0, "sha256": "",
            "published_at": null
        }}))
        .await;
        assert_eq!(check_with(&config, "macos", "4.0.56").await, Ok(None));

        let (config, _) = platform(
            serde_json::json!({"code": 400, "message": "客户端版本号格式不正确", "data": null}),
        )
        .await;
        let error = check_with(&config, "macos", "x").await.unwrap_err();
        assert!(error.contains("客户端版本号格式不正确"));

        let mut unsafe_url = available("");
        unsafe_url["data"]["download_url"] = "http://example.com/a.msi".into();
        let (config, _) = platform(unsafe_url).await;
        assert!(check_with(&config, "windows", "4.0.56").await.is_err());
    }

    #[test]
    fn only_one_install_runs_at_a_time_and_failure_releases_it() {
        let first = begin_install().expect("first install gets the slot");
        assert!(is_installing());
        assert!(begin_install().is_none(), "second entry point is refused");
        // 被拒的那次不能顺手把锁放掉，第三个入口照样要被拒
        assert!(is_installing());
        assert!(
            begin_install().is_none(),
            "third entry point is refused too"
        );
        drop(first); // 安装失败返回
        assert!(!is_installing());
        let again = begin_install();
        assert!(again.is_some());
    }
}

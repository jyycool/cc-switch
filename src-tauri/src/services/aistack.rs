//! 「使用 AI-Stack 登录」：OAuth 2.0 授权码 + PKCE（公开客户端），按接入文档 11.3 的桌面方式实现。
//!
//! - 用系统浏览器打开授权页，平台登录后跳到 `aiswitch://callback?code=…&state=…`，系统把这个
//!   链接交给本应用（`lib.rs` 的 `handle_deeplink_url`），再由 `deliver_callback` 交给等待中的登录。
//!   等待中的登录同时存一份到 `aistack_login.json`：软件中途重启过，回调回来也能接着登录。
//! - 登录成功后用 access_token 取「该用户 × 本应用」的专用 API Key（`api_key` scope），
//!   「一键配置 AI-Stack」用它在各应用里加一张卡；余额用这把 Key 查询。
//! - 令牌和 Key 只写进 `~/.cc-switch/aistack_auth.json`（Unix 下 0600），不进数据库、不写日志。
//! - 平台地址和 client_id 只认 `aistack_platform.rs` 里的 `ISSUER`、`CLIENT_ID`，不能在软件里改，配置文件里写了也不生效。
//! - 充值页地址放在 `~/.cc-switch/aistack.json`，设置页可改。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::Emitter;
use tokio::sync::oneshot;

use crate::config::{get_app_config_dir, write_json_file, write_json_file_private};
use crate::error::AppError;
use crate::services::aistack_platform::{CLIENT_ID, ISSUER, REDIRECT_URI};
use crate::sync_utils::MutexExt;

/// `ISSUER` 还是这个占位值时不能登录
const PLACEHOLDER_ISSUER: &str = "https://api.example.com";
const SCOPES: &str = "openid profile email tenant api_key";
/// 授权码 5 分钟有效，用户在浏览器里登录（含两步验证）给足时间
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
/// access_token 到期前这么久就先刷新，免得请求途中过期
const REFRESH_MARGIN_SECS: i64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AiStackConfig {
    /// 不读也不写配置文件、不经过前端，始终是内置的 `ISSUER`、`CLIENT_ID`
    #[serde(skip, default = "builtin_issuer")]
    pub issuer: String,
    #[serde(skip, default = "builtin_client_id")]
    pub client_id: String,
    /// 「充值」按钮打开的页面；留空时打开 issuer
    #[serde(default)]
    pub recharge_url: String,
}

fn builtin_issuer() -> String {
    ISSUER.to_string()
}

fn builtin_client_id() -> String {
    CLIENT_ID.to_string()
}

impl Default for AiStackConfig {
    fn default() -> Self {
        Self {
            issuer: builtin_issuer(),
            client_id: builtin_client_id(),
            recharge_url: String::new(),
        }
    }
}

impl AiStackConfig {
    pub fn issuer(&self) -> &str {
        self.issuer.trim().trim_end_matches('/')
    }

    fn validate(&self) -> Result<(), AppError> {
        if self.client_id.trim().is_empty() {
            return Err(platform_not_built_in());
        }
        self.validate_issuer()
    }

    /// 能不能连平台；不需要登录的接口只看这个
    pub fn validate_issuer(&self) -> Result<(), AppError> {
        let issuer = self.issuer();
        if issuer == PLACEHOLDER_ISSUER {
            return Err(platform_not_built_in());
        }
        if url::Url::parse(issuer).is_err() {
            return Err(AppError::InvalidInput(
                "AI-Stack 服务地址不是有效的网址".into(),
            ));
        }
        if !is_secure_url(issuer) {
            return Err(AppError::InvalidInput(
                "AI-Stack 服务地址必须是 https 网址".into(),
            ));
        }
        Ok(())
    }

    pub fn recharge_page(&self) -> String {
        let url = self.recharge_url.trim();
        if url.is_empty() {
            self.issuer().to_string()
        } else {
            url.to_string()
        }
    }
}

fn platform_not_built_in() -> AppError {
    AppError::InvalidInput(
        "这个安装包没有内置 AI-Stack 平台信息，请联系管理员获取正式安装包".into(),
    )
}

/// https，或本机的 http（开发调试用）
pub fn is_secure_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        url.scheme() == "https" || (url.scheme() == "http" && loopback)
    })
}

/// 展示给前端的用户信息（来自 userinfo，不含任何令牌）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStackUser {
    pub sub: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub preferred_username: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub tenant_name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAuth {
    /// 令牌属于哪套环境：换了 issuer / client_id 后旧令牌作废
    issuer: String,
    client_id: String,
    access_token: String,
    refresh_token: Option<String>,
    /// Unix 秒
    access_expires_at: i64,
    api_key: Option<String>,
    user: AiStackUser,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStackSession {
    pub logged_in: bool,
    pub user: Option<AiStackUser>,
    pub issuer: String,
    pub configured: bool,
    /// 最近一次登录失败的原因；登录成功或重新登录后清空
    pub login_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStackBalance {
    pub currency: String,
    pub available: f64,
}

fn config_path() -> std::path::PathBuf {
    get_app_config_dir().join("aistack.json")
}

fn auth_path() -> std::path::PathBuf {
    get_app_config_dir().join("aistack_auth.json")
}

/// 令牌文件的读改写串行
static AUTH_LOCK: Mutex<()> = Mutex::new(());
/// 同一时间只刷新一次：刷新令牌会轮换，拿同一个旧令牌刷两次会让平台作废整个授权
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// 正在等回调的登录。同一时间只留一个：取走或换掉它，等待的一方就收到「已取消」。
static PENDING_LOGIN: Mutex<Option<PendingLogin>> = Mutex::new(None);

/// 会话变了（登录成功或失败）：前端收到后重新读 `aistack_get_session`
const SESSION_EVENT: &str = "aistack-session-changed";
static LOGIN_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// 正在用授权码换令牌的登录数
static EXCHANGING: AtomicUsize = AtomicUsize::new(0);

type CallbackParams = Vec<(String, String)>;

struct PendingLogin {
    state: String,
    callback: oneshot::Sender<CallbackParams>,
}

/// 等回调的登录在磁盘上的副本
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedLogin {
    state: String,
    verifier: String,
    /// Unix 秒
    started_at: i64,
}

fn login_path() -> std::path::PathBuf {
    get_app_config_dir().join("aistack_login.json")
}

fn load_saved_login() -> Option<SavedLogin> {
    serde_json::from_slice(&std::fs::read(login_path()).ok()?).ok()
}

fn clear_saved_login() {
    let _ = std::fs::remove_file(login_path());
}

fn notify_session_changed(app: &tauri::AppHandle) {
    if let Err(error) = app.emit(SESSION_EVENT, ()) {
        log::warn!("通知 AI-Stack 会话变化失败: {error}");
    }
}

pub fn load_config() -> AiStackConfig {
    std::fs::read(config_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_config(config: &AiStackConfig) -> Result<(), AppError> {
    let mut config = config.clone();
    config.recharge_url = config.recharge_url.trim().to_string();
    write_json_file(&config_path(), &config)
}

fn load_auth(config: &AiStackConfig) -> Option<StoredAuth> {
    let bytes = std::fs::read(auth_path()).ok()?;
    let auth: StoredAuth = serde_json::from_slice(&bytes).ok()?;
    (auth.issuer == config.issuer() && auth.client_id == config.client_id.trim()).then_some(auth)
}

fn save_auth(auth: &StoredAuth) -> Result<(), AppError> {
    write_json_file_private(&auth_path(), auth)
}

fn clear_auth() {
    let path = auth_path();
    if path.exists() {
        if let Err(error) = std::fs::remove_file(&path) {
            log::warn!("删除 AI-Stack 登录信息失败: {error}");
        }
    }
}

pub fn session() -> AiStackSession {
    let config = load_config();
    let auth = load_auth(&config);
    AiStackSession {
        logged_in: auth.is_some(),
        user: auth.map(|auth| auth.user),
        issuer: config.issuer().to_string(),
        configured: config.validate().is_ok(),
        login_error: LOGIN_ERROR.lock_recover().clone(),
    }
}

fn random_token(bytes: usize) -> String {
    let mut out = Vec::with_capacity(bytes);
    while out.len() < bytes {
        out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    out.truncate(bytes);
    URL_SAFE_NO_PAD.encode(out)
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// token / revoke 端点的错误体：`{"error": "...", "error_description": "..."}`
fn oauth_error(status: reqwest::StatusCode, body: &Value) -> AppError {
    let code = body.get("error").and_then(Value::as_str).unwrap_or("");
    let description = body
        .get("error_description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = match code {
        "access_denied" => "你所在的组织尚未购买本应用，请由组织管理员在应用市场购买后重新登录".into(),
        "invalid_client" => format!("AI-Stack 拒绝了本应用（invalid_client）：请联系管理员检查内置的 client_id 是否正确、应用是否登记为公开客户端。{description}"),
        "invalid_grant" => "登录已失效，请重新登录 AI-Stack".into(),
        "temporarily_unavailable" => "请求过于频繁，请稍后再试".into(),
        "" => format!("AI-Stack 返回 HTTP {status}"),
        _ => format!("AI-Stack 登录失败：{code} {description}"),
    };
    AppError::Message(message.trim().to_string())
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

async fn post_token(
    config: &AiStackConfig,
    form: &[(&str, &str)],
) -> Result<TokenResponse, AppError> {
    let response = crate::proxy::http_client::get()
        .post(format!("{}/oauth2/token", config.issuer()))
        .timeout(HTTP_TIMEOUT)
        .form(form)
        .send()
        .await
        .map_err(|e| AppError::Message(format!("连接 AI-Stack 失败: {e}")))?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(oauth_error(status, &body));
    }
    serde_json::from_value(body)
        .map_err(|e| AppError::Message(format!("AI-Stack 令牌响应格式不对: {e}")))
}

async fn fetch_userinfo(
    config: &AiStackConfig,
    access_token: &str,
) -> Result<AiStackUser, AppError> {
    let response = crate::proxy::http_client::get()
        .get(format!("{}/oauth2/userinfo", config.issuer()))
        .timeout(HTTP_TIMEOUT)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| AppError::Message(format!("读取 AI-Stack 用户信息失败: {e}")))?;
    if !response.status().is_success() {
        return Err(AppError::Message(format!(
            "读取 AI-Stack 用户信息失败：HTTP {}",
            response.status()
        )));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| AppError::Message(format!("AI-Stack 用户信息格式不对: {e}")))?;
    user_from_claims(&body)
        .ok_or_else(|| AppError::Message("AI-Stack 用户信息格式不对: 缺少 sub".into()))
}

/// userinfo 的字段按 OIDC 标准是下划线写法（`preferred_username`），也认驼峰写法。
/// 本地文件和前端用驼峰，所以不直接反序列化成 `AiStackUser`。
fn user_from_claims(claims: &Value) -> Option<AiStackUser> {
    let text = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| claims.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .find(|value| !value.is_empty())
            .map(str::to_string)
    };
    Some(AiStackUser {
        sub: text(&["sub"])?,
        name: text(&["name"]),
        preferred_username: text(&["preferred_username", "preferredUsername"]),
        email: text(&["email"]),
        tenant_name: text(&["tenant_name", "tenantName"]),
        role: text(&["role"]),
    })
}

/// 取「该用户 × 本应用」的专用 API Key（文档 8.1），没有时平台会自动创建
async fn fetch_api_key(config: &AiStackConfig, access_token: &str) -> Result<String, AppError> {
    let response = crate::proxy::http_client::get()
        .get(format!("{}/oauth2/api-key", config.issuer()))
        .timeout(HTTP_TIMEOUT)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| AppError::Message(format!("获取 AI-Stack API Key 失败: {e}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN {
        return Err(AppError::Message(
            "本应用没有开通 api_key 权限，请联系 AI-Stack 平台管理员开通后重新登录".into(),
        ));
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AppError::Message("AI-Stack 登录已失效，请重新登录".into()));
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(AppError::Message(format!(
            "获取 AI-Stack API Key 失败：HTTP {status}"
        )));
    }
    body.get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
        .ok_or_else(|| AppError::Message("AI-Stack 没有返回 API Key".into()))
}

/// `url` 是不是登录回调。有的浏览器会在 `callback` 后面补一个 `/`。
pub fn is_login_callback(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .is_some_and(|base| base.trim_end_matches('/') == REDIRECT_URI)
}

#[derive(Debug)]
enum CallbackOutcome {
    /// 交给了等待中的登录
    Delivered,
    /// 软件重启过，没有登录在等，但磁盘上有这次登录：接着完成它
    Resume(CallbackParams, SavedLogin),
    /// 有登录在等，但这条回调不是它的
    Ignored,
    /// 没有任何登录与它对应
    Unknown,
}

/// 给系统送来的回调找到对应的登录。state 对不上的不影响正在等的登录：
/// 任何网页都能打开这个链接，不能让它打断或顶替正在进行的登录。
fn match_callback(url: &str) -> CallbackOutcome {
    let params: CallbackParams = url::Url::parse(url)
        .map(|url| {
            url.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let state = param(&params, "state").map(str::to_string);
    let mut pending = PENDING_LOGIN.lock_recover();
    if let Some(login) = pending.take() {
        if state.as_deref() != Some(login.state.as_str()) {
            *pending = Some(login);
            return CallbackOutcome::Ignored;
        }
        clear_saved_login();
        return match login.callback.send(params) {
            Ok(()) => CallbackOutcome::Delivered,
            Err(_) => CallbackOutcome::Unknown,
        };
    }
    match load_saved_login() {
        Some(saved)
            if state.as_deref() == Some(saved.state.as_str())
                && now_secs() - saved.started_at < LOGIN_TIMEOUT.as_secs() as i64 =>
        {
            clear_saved_login();
            CallbackOutcome::Resume(params, saved)
        }
        _ => CallbackOutcome::Unknown,
    }
}

/// 处理系统送来的登录回调
pub fn deliver_callback(app: &tauri::AppHandle, url: &str) {
    match match_callback(url) {
        CallbackOutcome::Delivered => log::info!("AI-Stack 登录回调已收到"),
        CallbackOutcome::Ignored => log::warn!("AI-Stack 登录回调与正在等待的登录不符，已忽略"),
        CallbackOutcome::Resume(params, saved) => {
            log::info!("AI-Stack 登录回调已收到，继续重启前的登录");
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = complete_login(&load_config(), &params, &saved.verifier).await;
                notify_session_changed(&app);
            });
        }
        CallbackOutcome::Unknown => {
            log::warn!("没有与这条 AI-Stack 登录回调对应的登录");
            // 登录页的「重新打开」会把用过的回调再送一次，正在登录或已有结果时不用理会
            if EXCHANGING.load(Ordering::SeqCst) == 0 && !session().logged_in {
                LOGIN_ERROR
                    .lock_recover()
                    .get_or_insert_with(|| "这次登录已失效，请重新点「登录 AI-Stack」".into());
                notify_session_changed(app);
            }
        }
    }
}

/// 登记一次新的登录，顶掉上一次
fn begin_login(state: &str, verifier: &str) -> oneshot::Receiver<CallbackParams> {
    let (callback, receiver) = oneshot::channel();
    let mut pending = PENDING_LOGIN.lock_recover();
    let saved = SavedLogin {
        state: state.to_string(),
        verifier: verifier.to_string(),
        started_at: now_secs(),
    };
    if let Err(error) = write_json_file_private(&login_path(), &saved) {
        log::warn!("保存等待中的 AI-Stack 登录失败: {error}");
    }
    *pending = Some(PendingLogin {
        state: state.to_string(),
        callback,
    });
    LOGIN_ERROR.lock_recover().take();
    receiver
}

/// 这次登录不再等了；已经被新的登录顶掉时不动新的
fn end_login(state: &str) {
    let mut pending = PENDING_LOGIN.lock_recover();
    if pending.as_ref().is_some_and(|login| login.state == state) {
        *pending = None;
        clear_saved_login();
    }
}

/// 记下失败原因：弹出的提示几秒就没了，用户这时多半还在看浏览器
fn login_failed(error: AppError) -> AppError {
    log::warn!("AI-Stack 登录失败: {error}");
    *LOGIN_ERROR.lock_recover() = Some(error.to_string());
    error
}

/// `aiswitch://` 要指向正在运行的这个程序。安装包会登记它，但直接运行 exe、
/// 或电脑上还有另一份时，浏览器打不开软件或者打开的是另一份。
#[cfg(windows)]
fn ensure_scheme_registered(app: &tauri::AppHandle) {
    use tauri_plugin_deep_link::DeepLinkExt;
    let deep_link = app.deep_link();
    if !matches!(deep_link.is_registered(crate::deeplink::SCHEME), Ok(true)) {
        if let Err(error) = deep_link.register(crate::deeplink::SCHEME) {
            log::warn!("登记 aiswitch:// 协议失败: {error}");
        }
    }
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// 完整登录；不论成败都通知所有窗口，发起登录的窗口可能已经重建
pub async fn login(app: &tauri::AppHandle) -> Result<AiStackSession, AppError> {
    let result = run_login(app).await;
    notify_session_changed(app);
    result
}

/// 开浏览器 → 等回调 → 换令牌 → 读用户信息 → 取专用 API Key → 保存
async fn run_login(app: &tauri::AppHandle) -> Result<AiStackSession, AppError> {
    let config = load_config();
    config.validate()?;

    let state = random_token(16);
    let nonce = random_token(16);
    let verifier = random_token(32);

    let mut authorize = url::Url::parse(&format!("{}/oauth2/authorize", config.issuer()))
        .map_err(|e| AppError::InvalidInput(e.to_string()))?;
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", config.client_id.trim())
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPES)
        .append_pair("state", &state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &pkce_challenge(&verifier))
        .append_pair("code_challenge_method", "S256");

    #[cfg(windows)]
    ensure_scheme_registered(app);
    let callback = begin_login(&state, &verifier);
    if let Err(error) = crate::host_open::open_url(app, authorize.as_str()) {
        end_login(&state);
        return Err(login_failed(AppError::Message(error)));
    }
    let params = match tokio::time::timeout(LOGIN_TIMEOUT, callback).await {
        Ok(Ok(params)) => params,
        Ok(Err(_)) => return Err(AppError::Message("已取消登录".into())),
        Err(_) => {
            end_login(&state);
            return Err(login_failed(AppError::Message(
                "登录超时：没有收到浏览器的登录结果。请重新登录，浏览器询问时选择打开应用；如果软件是以管理员身份运行的，请改为普通方式打开".into(),
            )));
        }
    };
    complete_login(&config, &params, &verifier).await
}

/// 收到回调之后的部分，失败时记下原因
async fn complete_login(
    config: &AiStackConfig,
    params: &[(String, String)],
    verifier: &str,
) -> Result<AiStackSession, AppError> {
    EXCHANGING.fetch_add(1, Ordering::SeqCst);
    let result = finish_login(config, params, verifier).await;
    EXCHANGING.fetch_sub(1, Ordering::SeqCst);
    result.map_err(login_failed)
}

/// `params` 的 state 已在 `match_callback` 里核对过
async fn finish_login(
    config: &AiStackConfig,
    params: &[(String, String)],
    verifier: &str,
) -> Result<AiStackSession, AppError> {
    if let Some(error) = param(params, "error") {
        let message = match error {
            "access_denied" => "你取消了授权，或所在组织尚未购买本应用".to_string(),
            other => format!(
                "AI-Stack 授权失败：{other} {}",
                param(params, "error_description").unwrap_or("")
            ),
        };
        return Err(AppError::Message(message.trim().to_string()));
    }
    let code =
        param(params, "code").ok_or_else(|| AppError::Message("登录回调缺少授权码".into()))?;

    let client_id = config.client_id.trim();
    let tokens = post_token(
        config,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", code),
            ("redirect_uri", REDIRECT_URI),
            ("code_verifier", verifier),
        ],
    )
    .await?;
    let user = fetch_userinfo(config, &tokens.access_token).await?;
    let api_key = fetch_api_key(config, &tokens.access_token).await.ok();

    let auth = StoredAuth {
        issuer: config.issuer().to_string(),
        client_id: client_id.to_string(),
        access_expires_at: now_secs() + tokens.expires_in.unwrap_or(3600),
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        api_key,
        user,
    };
    {
        let _guard = AUTH_LOCK.lock_recover();
        save_auth(&auth)?;
    }
    LOGIN_ERROR.lock_recover().take();
    log::info!("AI-Stack 登录成功");
    Ok(session())
}

pub fn cancel_login() {
    let mut pending = PENDING_LOGIN.lock_recover();
    if pending.take().is_some() {
        clear_saved_login();
    }
}

fn not_logged_in() -> AppError {
    AppError::Message("还没有登录 AI-Stack".into())
}

/// 有效的 access_token；快过期就用 refresh_token 换新的（新 refresh_token 立即保存）
async fn valid_access_token(config: &AiStackConfig) -> Result<String, AppError> {
    let fresh = |auth: &StoredAuth| auth.access_expires_at - REFRESH_MARGIN_SECS > now_secs();
    let auth = load_auth(config).ok_or_else(not_logged_in)?;
    if fresh(&auth) {
        return Ok(auth.access_token);
    }

    let _refreshing = REFRESH_LOCK.lock().await;
    // 等锁期间别的请求可能已经刷新过，重读一次
    let auth = load_auth(config).ok_or_else(not_logged_in)?;
    if fresh(&auth) {
        return Ok(auth.access_token);
    }
    let refresh = auth
        .refresh_token
        .ok_or_else(|| AppError::Message("AI-Stack 登录已过期，请重新登录".into()))?;
    let result = post_token(
        config,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", config.client_id.trim()),
            ("refresh_token", &refresh),
        ],
    )
    .await;

    // 请求期间用户可能退出或换了账号：结果只能写回刷新前的那次登录
    let _guard = AUTH_LOCK.lock_recover();
    let mut latest = load_auth(config)
        .filter(|latest| latest.refresh_token.as_deref() == Some(refresh.as_str()))
        .ok_or_else(|| AppError::Message("AI-Stack 登录状态已变更，请重试".into()))?;
    let tokens = match result {
        Ok(tokens) => tokens,
        Err(error) => {
            // invalid_grant：授权已失效，本地登录一并清掉，界面回到未登录
            if error.to_string().contains("重新登录") {
                clear_auth();
            }
            return Err(error);
        }
    };
    latest.access_token = tokens.access_token.clone();
    latest.access_expires_at = now_secs() + tokens.expires_in.unwrap_or(3600);
    if tokens.refresh_token.is_some() {
        latest.refresh_token = tokens.refresh_token;
    }
    save_auth(&latest)?;
    Ok(tokens.access_token)
}

/// 本应用的专用 API Key：有存的就用；没有（登录时没取到，或被用户停用后要重建）就现取并保存
pub async fn api_key(force_refresh: bool) -> Result<String, AppError> {
    let config = load_config();
    let auth = load_auth(&config).ok_or_else(not_logged_in)?;
    if !force_refresh {
        if let Some(key) = auth.api_key.filter(|key| !key.is_empty()) {
            return Ok(key);
        }
    }
    let token = valid_access_token(&config).await?;
    let key = fetch_api_key(&config, &token).await?;
    let _guard = AUTH_LOCK.lock_recover();
    // 取 Key 期间换了账号的话，不能把旧账号的 Key 存到新账号上
    if let Some(mut latest) = load_auth(&config).filter(|latest| latest.user.sub == auth.user.sub) {
        latest.api_key = Some(key.clone());
        save_auth(&latest)?;
    }
    Ok(key)
}

async fn query_balance(
    config: &AiStackConfig,
    key: &str,
) -> Result<Option<AiStackBalance>, AppError> {
    let response = crate::proxy::http_client::get()
        .get(format!("{}/api/apikey/balance", config.issuer()))
        .timeout(HTTP_TIMEOUT)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| AppError::Message(format!("查询 AI-Stack 余额失败: {e}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Ok(None);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() || body.get("code").and_then(Value::as_i64) != Some(0) {
        let message = body.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(AppError::Message(
            format!("查询 AI-Stack 余额失败：{status} {message}")
                .trim()
                .to_string(),
        ));
    }
    let data = body.get("data").cloned().unwrap_or(Value::Null);
    Ok(Some(AiStackBalance {
        currency: data
            .get("currency")
            .and_then(Value::as_str)
            .unwrap_or("USD")
            .to_string(),
        available: data.get("available").and_then(Value::as_f64).unwrap_or(0.0),
    }))
}

/// 余额（文档 8.3）。Key 被停用时平台下次读取会新建一把，这里重取一次再查。
pub async fn balance() -> Result<AiStackBalance, AppError> {
    let config = load_config();
    let key = api_key(false).await?;
    if let Some(balance) = query_balance(&config, &key).await? {
        return Ok(balance);
    }
    let key = api_key(true).await?;
    query_balance(&config, &key)
        .await?
        .ok_or_else(|| AppError::Message("AI-Stack API Key 已失效，请重新登录".into()))
}

/// 平台给这把 Key 开放的一个聊天模型
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlatformModel {
    pub id: String,
    pub name: String,
    pub context: Option<u64>,
    pub output: Option<u64>,
}

/// 这把 Key 能用的聊天模型（不含图片、视频、向量等）。Key 被停用时重取一把再试，
/// `api_key_in_use` 换成新的。
pub async fn chat_models(
    issuer: &str,
    api_key_in_use: &mut String,
) -> Result<Vec<PlatformModel>, AppError> {
    let models = match list_models(issuer, api_key_in_use).await? {
        Some(models) => models,
        None => {
            *api_key_in_use = api_key(true).await?;
            list_models(issuer, api_key_in_use)
                .await?
                .ok_or_else(|| AppError::Message("AI-Stack API Key 已失效，请重新登录".into()))?
        }
    };
    if models.is_empty() {
        return Err(AppError::Message(
            "AI-Stack 没有返回可用的模型，请联系平台管理员".into(),
        ));
    }
    Ok(models)
}

/// `None`：Key 失效
async fn list_models(issuer: &str, key: &str) -> Result<Option<Vec<PlatformModel>>, AppError> {
    let response = crate::proxy::http_client::get()
        .get(format!("{issuer}/api/apikey/models?category=chat"))
        .bearer_auth(key)
        .timeout(HTTP_TIMEOUT)
        .send()
        .await
        .map_err(|e| AppError::Message(format!("获取 AI-Stack 模型列表失败：{e}")))?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Ok(None);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let list = body.pointer("/data/list").and_then(Value::as_array);
    if !status.is_success() || body.get("code").and_then(Value::as_i64) != Some(0) {
        let message = body.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(AppError::Message(
            format!("获取 AI-Stack 模型列表失败：{status} {message}")
                .trim()
                .to_string(),
        ));
    }
    let mut models: Vec<PlatformModel> = Vec::new();
    for item in list.into_iter().flatten() {
        let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("").trim();
        let tokens = |key: &str| item.get(key).and_then(Value::as_u64).filter(|n| *n > 0);
        let id = text("model_id");
        if id.is_empty() || models.iter().any(|model| model.id == id) {
            continue;
        }
        let name = text("model_name");
        models.push(PlatformModel {
            id: id.to_string(),
            name: if name.is_empty() { id } else { name }.to_string(),
            context: tokens("max_context_tokens"),
            output: tokens("max_output_tokens"),
        });
    }
    Ok(Some(models))
}

/// 模型名里的版本号，如 `claude-sonnet-4-5-20250929` → `[4, 5]`（日期不算）
fn model_version(id: &str) -> Vec<u32> {
    id.split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .filter(|number| *number < 100)
        .collect()
}

/// 名字含 `family` 的模型里版本最新的，再取名字最短的（不带 `-mini`、`-thinking` 这类后缀）
pub fn newest_model<'a>(models: &'a [PlatformModel], family: &str) -> Option<&'a str> {
    models
        .iter()
        .map(|model| model.id.as_str())
        .filter(|id| id.to_ascii_lowercase().contains(family))
        .max_by_key(|id| (model_version(id), std::cmp::Reverse(id.len())))
}

/// 默认模型：先按 `preferred` 再按编程常用的系列依次找，都没有时用列表里的第一个。
/// 用户之后可以在卡片里改。
pub fn pick_model<'a>(models: &'a [PlatformModel], preferred: &[&str]) -> Option<&'a str> {
    preferred
        .iter()
        .chain(&["claude-sonnet", "gpt-5", "claude", "gpt"])
        .find_map(|family| newest_model(models, family))
        .or_else(|| models.first().map(|model| model.id.as_str()))
}

/// 退出：撤销 refresh_token（作废该授权下全部令牌），再删本地文件。撤销失败也照样退出。
pub async fn logout() -> Result<(), AppError> {
    let config = load_config();
    let auth = {
        let _guard = AUTH_LOCK.lock_recover();
        let auth = load_auth(&config);
        clear_auth();
        auth
    };
    if let Some(token) = auth.and_then(|auth| auth.refresh_token) {
        let result = crate::proxy::http_client::get()
            .post(format!("{}/oauth2/revoke", config.issuer()))
            .timeout(HTTP_TIMEOUT)
            .form(&[
                ("token", token.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", config.client_id.trim()),
            ])
            .send()
            .await;
        if let Err(error) = result {
            log::warn!("撤销 AI-Stack 令牌失败: {error}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn pkce_challenge_matches_rfc7636_example() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn pick_model_prefers_the_newest_plain_coding_model() {
        let pick = |ids: &[&str]| {
            let models: Vec<PlatformModel> = ids
                .iter()
                .map(|id| PlatformModel {
                    id: id.to_string(),
                    ..Default::default()
                })
                .collect();
            pick_model(&models, &[]).map(str::to_string)
        };
        assert_eq!(
            pick(&[
                "gpt-5.2",
                "claude-sonnet-4-20250514",
                "claude-sonnet-4-5-20250929-thinking",
                "claude-sonnet-4-5-20250929",
            ])
            .as_deref(),
            Some("claude-sonnet-4-5-20250929")
        );
        assert_eq!(
            pick(&["deepseek-chat", "gpt-5-mini", "gpt-5"]).as_deref(),
            Some("gpt-5")
        );
        assert_eq!(
            pick(&["deepseek-chat", "qwen3"]).as_deref(),
            Some("deepseek-chat")
        );
        assert_eq!(pick(&[]), None);
    }

    /// 本机假平台：核对请求路径和 Key，返回一份模型列表
    #[tokio::test]
    async fn chat_models_reads_the_platform_model_list() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let body = r#"{"code":0,"message":"ok","data":{"list":[
                {"id":1,"model_id":"deepseek-chat","model_name":"","max_context_tokens":0},
                {"id":2,"model_id":"claude-sonnet-5","model_name":"Claude Sonnet 5",
                 "max_context_tokens":200000,"max_output_tokens":64000}]}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
        });
        let mut key = "sk-test".to_string();
        assert_eq!(
            chat_models(&issuer, &mut key).await.unwrap(),
            [
                PlatformModel {
                    id: "deepseek-chat".into(),
                    name: "deepseek-chat".into(),
                    ..Default::default()
                },
                PlatformModel {
                    id: "claude-sonnet-5".into(),
                    name: "Claude Sonnet 5".into(),
                    context: Some(200_000),
                    output: Some(64_000),
                },
            ]
        );
        let request = server.await.unwrap();
        assert!(request.starts_with("get /api/apikey/models?category=chat "));
        assert!(request.contains("authorization: bearer sk-test"));
    }

    #[test]
    fn random_tokens_use_the_pkce_alphabet_and_length() {
        let verifier = random_token(32);
        assert_eq!(verifier.len(), 43);
        assert!(verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(verifier, random_token(32));
    }

    #[test]
    fn config_requires_https_issuer_and_client_id() {
        let mut config = AiStackConfig {
            issuer: "https://ai-stack.example/".into(),
            client_id: "aic_123".into(),
            recharge_url: String::new(),
        };
        assert!(config.validate().is_ok());
        assert_eq!(config.issuer(), "https://ai-stack.example");
        assert_eq!(config.recharge_page(), "https://ai-stack.example");
        config.issuer = "http://api.example.com".into();
        assert!(config.validate().is_err());
        config.issuer = "http://127.0.0.1:8080".into();
        assert!(config.validate().is_ok());
        config.client_id = " ".into();
        assert!(config.validate().is_err());
        config.issuer = PLACEHOLDER_ISSUER.into();
        assert!(config.validate().is_err());
    }

    #[test]
    #[serial_test::serial]
    fn platform_values_in_the_config_file_are_ignored() {
        let _home = crate::test_support::TestHome::new();
        write_json_file(
            &config_path(),
            &serde_json::json!({
                "issuer": "https://other.example",
                "clientId": "other-client",
                "rechargeUrl": "https://pay.example"
            }),
        )
        .unwrap();
        let config = load_config();
        assert_eq!(config.issuer, ISSUER);
        assert_eq!(config.client_id, CLIENT_ID);
        assert_eq!(config.recharge_url, "https://pay.example");

        save_config(&config).unwrap();
        let saved = std::fs::read_to_string(config_path()).unwrap();
        assert!(!saved.contains("issuer") && !saved.contains("clientId"));
    }

    #[test]
    fn only_the_registered_address_is_a_login_callback() {
        for url in [
            "aiswitch://callback?code=a&state=b",
            "aiswitch://callback/?code=a&state=b",
        ] {
            assert!(is_login_callback(url), "{url}");
        }
        for url in [
            "aiswitch://v1/import?resource=provider",
            "aiswitch://callback2?code=a",
            "aiswitch://callback/other?code=a",
            "ccswitch://callback?code=a",
        ] {
            assert!(!is_login_callback(url), "{url}");
        }
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn callback_reaches_the_waiting_login_only_with_its_state() {
        let _home = crate::test_support::TestHome::new();
        let mut waiting = begin_login("expected", "v");
        for url in [
            "aiswitch://callback?code=evil",
            "aiswitch://callback?code=evil&state=other",
        ] {
            assert!(matches!(match_callback(url), CallbackOutcome::Ignored));
        }
        assert!(waiting.try_recv().is_err());
        // 伪造的回调没有打断登录，真正的回调仍然能到
        let url = "aiswitch://callback/?code=abc&state=expected";
        assert!(matches!(match_callback(url), CallbackOutcome::Delivered));
        let params = waiting.await.unwrap();
        assert_eq!(param(&params, "code"), Some("abc"));
        // 同一条回调只用一次
        assert!(matches!(match_callback(url), CallbackOutcome::Unknown));
    }

    #[test]
    #[serial_test::serial]
    fn callback_resumes_a_login_after_a_restart() {
        let _home = crate::test_support::TestHome::new();
        let url = "aiswitch://callback?code=abc&state=s1";
        let _waiting = begin_login("s1", "verifier-1");
        // 软件重启：内存里的等待没了，磁盘上的还在
        PENDING_LOGIN.lock_recover().take();
        assert!(matches!(
            match_callback("aiswitch://callback?code=abc&state=other"),
            CallbackOutcome::Unknown
        ));
        let CallbackOutcome::Resume(params, saved) = match_callback(url) else {
            panic!("login should resume");
        };
        assert_eq!(param(&params, "code"), Some("abc"));
        assert_eq!(saved.verifier, "verifier-1");
        assert!(matches!(match_callback(url), CallbackOutcome::Unknown));

        // 过期的不再接着登录
        let mut expired = saved;
        expired.started_at -= LOGIN_TIMEOUT.as_secs() as i64;
        write_json_file_private(&login_path(), &expired).unwrap();
        assert!(matches!(match_callback(url), CallbackOutcome::Unknown));
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_new_login_or_cancel_ends_the_waiting_one() {
        let _home = crate::test_support::TestHome::new();
        let first = begin_login("one", "v");
        let second = begin_login("two", "v");
        assert!(first.await.is_err());
        end_login("one");
        assert!(matches!(
            match_callback("aiswitch://callback?code=abc&state=two"),
            CallbackOutcome::Delivered
        ));
        assert!(second.await.is_ok());

        let third = begin_login("three", "v");
        cancel_login();
        assert!(third.await.is_err());
        assert!(!login_path().exists());
    }

    /// 本机假平台，按接入文档的响应走完换令牌、读用户信息、取 Key
    async fn platform(token_status: u16) -> AiStackConfig {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = AiStackConfig {
            issuer: format!("http://{}", listener.local_addr().unwrap()),
            client_id: "aic_123".into(),
            recharge_url: String::new(),
        };
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, body) = if head.starts_with("POST /oauth2/token") {
                    match token_status {
                        200 => (
                            200,
                            r#"{"access_token":"aio_at_x","token_type":"Bearer","expires_in":3600,"refresh_token":"aio_rt_x","scope":"openid","id_token":"x"}"#,
                        ),
                        other => (
                            other,
                            r#"{"error":"invalid_client","error_description":"client authentication failed"}"#,
                        ),
                    }
                } else if head.starts_with("GET /oauth2/userinfo") {
                    (
                        200,
                        r#"{"sub":"1024","preferred_username":"alice@org-1","name":"Alice","updated_at":1792593072,"email_verified":false,"tenant_id":"88","tenant_name":"Acme Inc.","role":"admin"}"#,
                    )
                } else {
                    (200, r#"{"id":42,"key":"sk-9f"}"#)
                };
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        config
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn login_saves_the_user_and_keeps_the_failure_reason() {
        let _home = crate::test_support::TestHome::new();
        let params = vec![("code".to_string(), "abc".to_string())];

        let config = platform(401).await;
        assert!(complete_login(&config, &params, "v").await.is_err());
        assert!(session().login_error.unwrap().contains("invalid_client"));
        assert!(load_auth(&config).is_none());

        let config = platform(200).await;
        complete_login(&config, &params, "v").await.unwrap();
        assert!(session().login_error.is_none());
        let auth = load_auth(&config).unwrap();
        assert_eq!(auth.user.preferred_username.as_deref(), Some("alice@org-1"));
        assert_eq!(auth.user.tenant_name.as_deref(), Some("Acme Inc."));
        assert_eq!(auth.api_key.as_deref(), Some("sk-9f"));
    }

    #[test]
    fn userinfo_accepts_standard_and_camel_case_claims() {
        for claims in [
            serde_json::json!({"sub": "u1", "preferred_username": "alice", "tenant_name": "Team"}),
            serde_json::json!({"sub": "u1", "preferredUsername": "alice", "tenantName": "Team"}),
        ] {
            let user = user_from_claims(&claims).unwrap();
            assert_eq!(user.preferred_username.as_deref(), Some("alice"));
            assert_eq!(user.tenant_name.as_deref(), Some("Team"));
        }
        assert!(user_from_claims(&serde_json::json!({"name": "no sub"})).is_none());
    }

    fn expired_auth(config: &AiStackConfig) -> StoredAuth {
        StoredAuth {
            issuer: config.issuer().to_string(),
            client_id: config.client_id.clone(),
            access_token: "old-access".into(),
            refresh_token: Some("old-refresh".into()),
            access_expires_at: 0,
            api_key: Some("sk-old".into()),
            user: AiStackUser {
                sub: "u1".into(),
                ..Default::default()
            },
        }
    }

    /// 本机假令牌端点：每次请求过 200ms 才返回新令牌，并数请求次数
    async fn token_server() -> (
        AiStackConfig,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = AiStackConfig {
            issuer: format!("http://{}", listener.local_addr().unwrap()),
            client_id: "aic_123".into(),
            recharge_url: String::new(),
        };
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let body = r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600}"#;
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        (config, hits)
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn concurrent_requests_refresh_the_token_once() {
        let _home = crate::test_support::TestHome::new();
        let (config, hits) = token_server().await;
        save_auth(&expired_auth(&config)).unwrap();
        let (a, b, c) = tokio::join!(
            valid_access_token(&config),
            valid_access_token(&config),
            valid_access_token(&config)
        );
        for token in [a, b, c] {
            assert_eq!(token.unwrap(), "new-access");
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let saved = load_auth(&config).unwrap();
        assert_eq!(saved.refresh_token.as_deref(), Some("new-refresh"));
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn refresh_does_not_undo_a_logout_or_an_account_change() {
        let _home = crate::test_support::TestHome::new();
        let (config, _) = token_server().await;

        save_auth(&expired_auth(&config)).unwrap();
        let (result, _) = tokio::join!(valid_access_token(&config), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            clear_auth();
        });
        assert!(result.is_err());
        assert!(load_auth(&config).is_none());

        save_auth(&expired_auth(&config)).unwrap();
        let mut other = expired_auth(&config);
        other.user.sub = "u2".into();
        other.refresh_token = Some("other-refresh".into());
        let (result, _) = tokio::join!(valid_access_token(&config), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            save_auth(&other).unwrap();
        });
        assert!(result.is_err());
        let saved = load_auth(&config).unwrap();
        assert_eq!(saved.user.sub, "u2");
        assert_eq!(saved.refresh_token.as_deref(), Some("other-refresh"));
    }
}

//! 「使用 AI-Stack 登录」：OAuth 2.0 授权码 + PKCE（公开客户端），按接入文档 11.3 的桌面方式实现。
//!
//! - 用系统浏览器打开授权页，回调走回环地址 `http://127.0.0.1:<随机端口>/callback`
//!   （平台登记 `http://127.0.0.1/callback`，端口不参与匹配），不需要注册自定义协议。
//! - 登录成功后用 access_token 取「该用户 × 本应用」的专用 API Key（`api_key` scope），
//!   「一键配置 AI-Stack」用它在各应用里加一张卡；余额用这把 Key 查询。
//! - 令牌和 Key 只写进 `~/.cc-switch/aistack_auth.json`（Unix 下 0600），不进数据库、不写日志。
//! - 平台地址（issuer）只认代码里的 `ISSUER`，不能在软件里改，配置文件里写了也不生效。
//! - client_id、充值页地址放在 `~/.cc-switch/aistack.json`，设置页可改；client_id 没填时用 `CLIENT_ID`。

use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::config::{get_app_config_dir, write_json_file, write_json_file_private};
use crate::error::AppError;
use crate::sync_utils::MutexExt;

/// AI-Stack 平台地址：登录、余额和模型调用都用它。https 开头，末尾不带 `/v1`。
/// 发版前换成正式地址；还是占位值时不能登录。
const ISSUER: &str = PLACEHOLDER_ISSUER;
/// 平台分配的 client_id（公开客户端，不是密钥）；设置页没填时用它
const CLIENT_ID: &str = "";
const PLACEHOLDER_ISSUER: &str = "https://api.example.com";
const SCOPES: &str = "openid profile email tenant api_key";
/// 授权码 5 分钟有效，用户在浏览器里登录（含两步验证）给足时间
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// 回调连接建立后这么久还没发来请求行就关掉
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
/// access_token 到期前这么久就先刷新，免得请求途中过期
const REFRESH_MARGIN_SECS: i64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AiStackConfig {
    /// 不读也不写配置文件、不经过前端，始终是内置的 `ISSUER`
    #[serde(skip, default = "builtin_issuer")]
    pub issuer: String,
    pub client_id: String,
    /// 「充值」按钮打开的页面；留空时打开 issuer
    #[serde(default)]
    pub recharge_url: String,
}

fn builtin_issuer() -> String {
    ISSUER.to_string()
}

impl Default for AiStackConfig {
    fn default() -> Self {
        Self {
            issuer: builtin_issuer(),
            client_id: CLIENT_ID.to_string(),
            recharge_url: String::new(),
        }
    }
}

impl AiStackConfig {
    fn issuer(&self) -> &str {
        self.issuer.trim().trim_end_matches('/')
    }

    fn validate(&self) -> Result<(), AppError> {
        let issuer = self.issuer();
        if issuer == PLACEHOLDER_ISSUER {
            return Err(AppError::InvalidInput(
                "这个安装包没有内置 AI-Stack 平台地址，请联系管理员获取正式安装包".into(),
            ));
        }
        let parsed = url::Url::parse(issuer)
            .map_err(|_| AppError::InvalidInput("AI-Stack 服务地址不是有效的网址".into()))?;
        let loopback = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
            return Err(AppError::InvalidInput(
                "AI-Stack 服务地址必须是 https 网址".into(),
            ));
        }
        if self.client_id.trim().is_empty() {
            return Err(AppError::InvalidInput(
                "还没有填写 AI-Stack 的 client_id，请在设置里填写平台分配的值".into(),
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
static LOGIN_CANCEL: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

pub fn load_config() -> AiStackConfig {
    let mut config: AiStackConfig = std::fs::read(config_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if config.client_id.trim().is_empty() {
        config.client_id = CLIENT_ID.to_string();
    }
    config
}

pub fn save_config(config: &AiStackConfig) -> Result<(), AppError> {
    let mut config = config.clone();
    config.client_id = config.client_id.trim().to_string();
    if config.client_id == CLIENT_ID {
        // 沿用内置值就不写进文件，以后安装包换了内置值也跟着换
        config.client_id.clear();
    }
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
        "invalid_client" => format!("AI-Stack 拒绝了本应用（invalid_client）：请检查设置里的 client_id 是否正确、应用是否登记为公开客户端。{description}"),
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

/// 回调页面：浏览器停在这里，告诉用户回到应用
fn callback_page(ok: bool, message: &str) -> String {
    let title = if ok { "登录成功" } else { "登录失败" };
    let body = format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;margin:0;background:#f6f7f9\">\
         <div style=\"text-align:center\"><h2 style=\"margin:0 0 8px\">{title}</h2><p style=\"color:#666;margin:0\">{}</p></div></body></html>",
        html_escape(message)
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

type Callback = (Vec<(String, String)>, tokio::net::TcpStream);

/// 等一次打到 `/callback` 的请求，返回它的查询参数。每个连接单独读：浏览器会预先建一些
/// 不发请求的连接，不能让它们挡住真正的回调。
async fn wait_for_callback(listener: TcpListener) -> Result<Callback, AppError> {
    // 返回时 JoinSet 一起丢弃，还没读完的连接随之关闭
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted
                    .map_err(|e| AppError::Message(format!("等待登录回调失败: {e}")))?;
                connections.spawn(async move {
                    tokio::time::timeout(CALLBACK_READ_TIMEOUT, read_callback(stream))
                        .await
                        .ok()
                        .flatten()
                });
            }
            Some(finished) = connections.join_next() => {
                if let Ok(Some(callback)) = finished {
                    return Ok(callback);
                }
            }
        }
    }
}

/// 读一个连接的请求行；不是 `/callback`（如浏览器自己请求的 `/favicon.ico`）就回 404。
async fn read_callback(mut stream: tokio::net::TcpStream) -> Option<Callback> {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    // 只需要请求行
    while len < buf.len() {
        let n = match stream.read(&mut buf[len..]).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        len += n;
        if buf[..len].windows(2).any(|w| w == b"\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..len]);
    let target = head.lines().next()?.split_whitespace().nth(1)?;
    let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/callback" {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return None;
    }
    let params = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    Some((params, stream))
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// 完整登录：开浏览器 → 等回调 → 换令牌 → 读用户信息 → 取专用 API Key → 保存
pub async fn login(app: &tauri::AppHandle) -> Result<AiStackSession, AppError> {
    let config = load_config();
    config.validate()?;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| AppError::Message(format!("无法在本机监听登录回调: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| AppError::Message(e.to_string()))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let state = random_token(16);
    let nonce = random_token(16);
    let verifier = random_token(32);

    let mut authorize = url::Url::parse(&format!("{}/oauth2/authorize", config.issuer()))
        .map_err(|e| AppError::InvalidInput(e.to_string()))?;
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", config.client_id.trim())
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", SCOPES)
        .append_pair("state", &state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &pkce_challenge(&verifier))
        .append_pair("code_challenge_method", "S256");

    // 同一时间只留一个登录：再点一次登录就取消上一个
    let (cancel_tx, cancel_rx) = oneshot::channel();
    if let Some(previous) = LOGIN_CANCEL.lock_recover().replace(cancel_tx) {
        let _ = previous.send(());
    }

    crate::host_open::open_url(app, authorize.as_str()).map_err(AppError::Message)?;

    let outcome = tokio::select! {
        result = tokio::time::timeout(LOGIN_TIMEOUT, wait_for_callback(listener)) => match result {
            Ok(result) => result,
            Err(_) => Err(AppError::Message("登录超时，请重新登录".into())),
        },
        _ = cancel_rx => Err(AppError::Message("已取消登录".into())),
    };
    let (params, mut stream) = outcome?;

    let result = finish_login(&config, &params, &state, &redirect_uri, &verifier).await;
    let page = match &result {
        Ok(_) => callback_page(true, "已登录 AI-Stack，可以关闭此页面并回到应用。"),
        Err(error) => callback_page(false, &error.to_string()),
    };
    let _ = stream.write_all(page.as_bytes()).await;
    let _ = stream.shutdown().await;
    result
}

async fn finish_login(
    config: &AiStackConfig,
    params: &[(String, String)],
    expected_state: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<AiStackSession, AppError> {
    // 先校验 state：不一致的回调直接丢弃（文档第 6 节）
    if param(params, "state") != Some(expected_state) {
        return Err(AppError::Message(
            "登录回调校验失败（state 不匹配），请重新登录".into(),
        ));
    }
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
            ("redirect_uri", redirect_uri),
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
    Ok(session())
}

pub fn cancel_login() {
    if let Some(sender) = LOGIN_CANCEL.lock_recover().take() {
        let _ = sender.send(());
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

/// 新建卡片时用的模型：取平台给这把 Key 开放的模型列表，从里面挑一个。
/// Key 被停用时重取一把再试，`api_key` 换成新的。
pub async fn default_model(issuer: &str, api_key_in_use: &mut String) -> Result<String, AppError> {
    let mut result = list_models(issuer, api_key_in_use).await;
    if matches!(&result, Err(e) if e.contains("HTTP 401") || e.contains("HTTP 403")) {
        *api_key_in_use = api_key(true).await?;
        result = list_models(issuer, api_key_in_use).await;
    }
    let models =
        result.map_err(|e| AppError::Message(format!("获取 AI-Stack 模型列表失败: {e}")))?;
    pick_model(&models)
        .map(str::to_string)
        .ok_or_else(|| AppError::Message("AI-Stack 没有返回可用的模型，请联系平台管理员".into()))
}

async fn list_models(issuer: &str, key: &str) -> Result<Vec<String>, String> {
    let models = crate::services::model_fetch::fetch_models(
        &format!("{issuer}/v1"),
        key,
        false,
        None,
        None,
        None,
        None,
        false,
    )
    .await?;
    Ok(models.into_iter().map(|model| model.id).collect())
}

/// 模型名里的版本号，如 `claude-sonnet-4-5-20250929` → `[4, 5]`（日期不算）
fn model_version(id: &str) -> Vec<u32> {
    id.split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .filter(|number| *number < 100)
        .collect()
}

/// 按编程常用的系列依次找，同系列取版本最新的，再取名字最短的（不带 `-mini`、`-thinking`
/// 这类后缀）；都没有时用列表里的第一个。用户之后可以在卡片里改。
fn pick_model(models: &[String]) -> Option<&str> {
    ["claude-sonnet", "gpt-5", "claude", "gpt"]
        .iter()
        .find_map(|family| {
            models
                .iter()
                .filter(|id| id.to_ascii_lowercase().contains(family))
                .max_by_key(|id| (model_version(id), std::cmp::Reverse(id.len())))
        })
        .or_else(|| models.first())
        .map(String::as_str)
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
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            pick_model(&ids).map(str::to_string)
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
    async fn default_model_reads_the_platform_model_list() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let body = r#"{"data":[{"id":"deepseek-chat"},{"id":"claude-sonnet-5"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
        });
        let mut key = "sk-test".to_string();
        assert_eq!(
            default_model(&issuer, &mut key).await.unwrap(),
            "claude-sonnet-5"
        );
        let request = server.await.unwrap();
        assert!(request.starts_with("get /v1/models "));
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
    fn issuer_in_the_config_file_is_ignored() {
        let _home = crate::test_support::TestHome::new();
        write_json_file(
            &config_path(),
            &serde_json::json!({"issuer": "https://other.example", "clientId": "aic_123"}),
        )
        .unwrap();
        let config = load_config();
        assert_eq!(config.issuer, ISSUER);
        assert_eq!(config.client_id, "aic_123");

        save_config(&config).unwrap();
        let saved = std::fs::read_to_string(config_path()).unwrap();
        assert!(!saved.contains("issuer"));
    }

    #[tokio::test]
    async fn callback_listener_skips_other_paths_and_returns_query() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiter = tokio::spawn(wait_for_callback(listener));
        let mut other = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        other
            .write_all(b"GET /favicon.ico HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream
            .write_all(b"GET /callback?code=abc&state=xyz HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let (params, _) = waiter.await.unwrap().unwrap();
        assert_eq!(param(&params, "code"), Some("abc"));
        assert_eq!(param(&params, "state"), Some("xyz"));
    }

    #[tokio::test]
    async fn idle_connections_do_not_block_the_callback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let waiter = tokio::spawn(wait_for_callback(listener));
        // 浏览器预先建好、一直不发请求的连接
        let _idle = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /callback?code=abc HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let (params, _) = tokio::time::timeout(Duration::from_secs(3), waiter)
            .await
            .expect("callback is not blocked")
            .unwrap()
            .unwrap();
        assert_eq!(param(&params, "code"), Some("abc"));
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

    #[test]
    fn mismatched_state_is_rejected_before_any_request() {
        let config = AiStackConfig {
            issuer: "https://api.example.com".into(),
            client_id: "aic_123".into(),
            recharge_url: String::new(),
        };
        let params = vec![
            ("code".to_string(), "abc".to_string()),
            ("state".to_string(), "other".to_string()),
        ];
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime
            .block_on(finish_login(
                &config,
                &params,
                "expected",
                "http://127.0.0.1:1/callback",
                "v",
            ))
            .unwrap_err();
        assert!(error.to_string().contains("state"));
    }
}

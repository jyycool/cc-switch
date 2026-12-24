//! AI-Stack 平台的内置信息。发版前在这里换成正式值；软件里不能修改，两个都填好才能登录。

/// 平台地址：登录、余额和模型调用都用它。https 开头，末尾不带 `/v1`。
pub const ISSUER: &str = "https://api.example.com";

/// 平台分配的 client_id（公开客户端，不是密钥，不要填 client_secret）。
/// 在平台登记时回调地址填 `http://127.0.0.1/callback`，
/// 权限填 `openid profile email tenant api_key`。
pub const CLIENT_ID: &str = "";

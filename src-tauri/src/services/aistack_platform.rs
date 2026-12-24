//! AI-Stack 平台的内置信息。发版前在这里换成正式值；软件里不能修改。
//! `ISSUER` 和 `CLIENT_ID` 都填好才能登录，`ISSUER` 和 `APP_SLUG` 填对才能检查更新。

/// 平台地址：登录、余额、模型调用和检查更新都用它。https 开头，末尾不带 `/v1`。
pub const ISSUER: &str = "https://api.example.com";

/// 软件在平台应用市场里的「短地址」，检查更新用它。和管理后台填的不一致时，软件查不到新版本。
pub const APP_SLUG: &str = "aistack-desktop";

/// 平台分配的 client_id（公开客户端，不是密钥，不要填 client_secret）。
/// 在平台登记时回调地址填下面的 `REDIRECT_URI`，权限填 `openid profile email tenant api_key`。
pub const CLIENT_ID: &str = "";

/// 登录回调地址：系统把它交给本应用（协议在 `tauri.conf.json` 和 `Info.plist` 登记）。
/// 平台登记的回调地址要和它一字不差。
pub const REDIRECT_URI: &str = "aiswitch://callback";

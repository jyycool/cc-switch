//! 「使用 AI-Stack 登录」与「一键配置 AI-Stack」命令（逻辑见 `services::aistack`）。

use std::str::FromStr;

use tauri::{AppHandle, State};

use crate::app_config::AppType;
use crate::deeplink::{import_provider_from_deeplink, DeepLinkImportRequest};
use crate::error::AppError;
use crate::services::aistack::{self, AiStackBalance, AiStackConfig, AiStackSession};
use crate::services::ProviderService;
use crate::store::AppState;

/// 「一键配置」加出来的卡片打这个分类：供应商页按它分到「AI-Stack」一组
pub const AISTACK_CATEGORY: &str = "aistack";
const AISTACK_PROVIDER_NAME: &str = "AI-Stack";

#[tauri::command]
pub fn aistack_get_config() -> AiStackConfig {
    aistack::load_config()
}

#[tauri::command]
pub fn aistack_set_config(config: AiStackConfig) -> Result<AiStackSession, String> {
    aistack::save_config(&config)?;
    Ok(aistack::session())
}

#[tauri::command]
pub fn aistack_get_session() -> AiStackSession {
    aistack::session()
}

#[tauri::command]
pub async fn aistack_login(app: AppHandle) -> Result<AiStackSession, String> {
    aistack::login(&app).await.map_err(Into::into)
}

#[tauri::command]
pub fn aistack_cancel_login() {
    aistack::cancel_login();
}

#[tauri::command]
pub async fn aistack_logout() -> Result<AiStackSession, String> {
    aistack::logout().await?;
    Ok(aistack::session())
}

#[tauri::command]
pub async fn aistack_get_balance() -> Result<AiStackBalance, String> {
    aistack::balance().await.map_err(Into::into)
}

/// 「充值」打开的页面
#[tauri::command]
pub async fn aistack_open_recharge(app: AppHandle) -> Result<(), String> {
    let url = aistack::load_config().recharge_page();
    crate::host_open::open_url(&app, &url)
}

/// 一键配置：用本应用的专用 API Key 在 `app` 里加一张「AI-Stack」卡并切过去。已经有
/// AI-Stack 卡时不再新建，直接切到它。返回卡片 id。
#[tauri::command]
pub async fn aistack_configure_app(
    state: State<'_, AppState>,
    app: String,
) -> Result<String, String> {
    let app_type = AppType::from_str(&app).map_err(|e| e.to_string())?;
    let api_key = aistack::api_key(false).await?;
    let issuer = aistack::load_config()
        .issuer
        .trim()
        .trim_end_matches('/')
        .to_string();
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        configure_app(&state, &app_type, &app, &issuer, &api_key)
    })
    .await
    .map_err(|e| format!("一键配置失败: {e}"))?
    .map_err(Into::into)
}

fn configure_app(
    state: &AppState,
    app_type: &AppType,
    app: &str,
    issuer: &str,
    api_key: &str,
) -> Result<String, AppError> {
    let existing = state
        .db
        .get_all_providers(app_type)?
        .into_values()
        .find(|provider| provider.category.as_deref() == Some(AISTACK_CATEGORY));
    if let Some(provider) = existing {
        if !app_type.spec().additive {
            ProviderService::switch(state, app_type.clone(), &provider.id)?;
        }
        return Ok(provider.id);
    }

    let request = DeepLinkImportRequest {
        version: "v1".into(),
        resource: "provider".into(),
        app: Some(app.to_string()),
        name: Some(AISTACK_PROVIDER_NAME.into()),
        enabled: Some(true),
        homepage: Some(issuer.to_string()),
        endpoint: Some(issuer.to_string()),
        api_key: Some(api_key.to_string()),
        ..Default::default()
    };
    let id = import_provider_from_deeplink(state, request)?;
    if let Some(mut provider) = state.db.get_provider_by_id(&id, app_type)? {
        provider.category = Some(AISTACK_CATEGORY.into());
        state.db.save_provider(app_type, &provider)?;
    }
    Ok(id)
}

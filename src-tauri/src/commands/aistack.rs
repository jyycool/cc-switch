//! 「使用 AI-Stack 登录」与「一键配置 AI-Stack」命令（逻辑见 `services::aistack`）。

use std::str::FromStr;

use serde_json::{json, Value};
use tauri::{AppHandle, State};

use crate::app_config::AppType;
use crate::deeplink::{import_provider_from_deeplink, DeepLinkImportRequest};
use crate::error::AppError;
use crate::provider::Provider;
use crate::services::aistack::{self, AiStackBalance, AiStackConfig, AiStackSession};
use crate::services::ProviderService;
use crate::store::AppState;

/// 「一键配置」加出来的卡片打这个分类：供应商页按它分到「AI-Stack」一组
pub const AISTACK_CATEGORY: &str = "aistack";
const AISTACK_PROVIDER_NAME: &str = "AI-Stack";
/// WorkBuddy、CodeBuddy 的模型要写完整的接口地址
const CHAT_COMPLETIONS: &str = "/chat/completions";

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
/// AI-Stack 卡时不再新建，把它的 Key 和地址换成当前登录的，再切到它。返回卡片 id。
#[tauri::command]
pub async fn aistack_configure_app(
    state: State<'_, AppState>,
    app: String,
) -> Result<String, String> {
    let app_type = AppType::from_str(&app).map_err(|e| e.to_string())?;
    let mut api_key = aistack::api_key(false).await?;
    let issuer = aistack::load_config()
        .issuer
        .trim()
        .trim_end_matches('/')
        .to_string();
    let state = state.inner().clone();

    // 累加式应用的卡片没有模型就存不进去，或者选不到模型。已有的卡沿用它自己的模型
    let model = if app_type.spec().additive && existing_card(&state, &app_type)?.is_none() {
        Some(aistack::default_model(&issuer, &mut api_key).await?)
    } else {
        None
    };

    tauri::async_runtime::spawn_blocking(move || {
        apply_aistack_card(&state, &app_type, &issuer, &api_key, model.as_deref())
    })
    .await
    .map_err(|e| format!("一键配置失败: {e}"))?
    .map_err(Into::into)
}

/// 卡片里的接口地址。Claude、Gemini 的客户端自己补版本段，填服务根地址；OpenAI 格式的
/// 客户端只在后面接 `/chat/completions` 或 `/responses`，要带 `/v1`。
fn api_base(app_type: &AppType, issuer: &str) -> String {
    match app_type {
        AppType::Claude | AppType::ClaudeDesktop | AppType::Gemini | AppType::Agy => {
            issuer.to_string()
        }
        _ => format!("{issuer}/v1"),
    }
}

fn existing_card(state: &AppState, app_type: &AppType) -> Result<Option<Provider>, AppError> {
    Ok(state
        .db
        .get_all_providers(app_type)?
        .into_values()
        .find(|provider| provider.category.as_deref() == Some(AISTACK_CATEGORY)))
}

/// 把卡片里旧的 Key、地址换成新的，其余设置（模型、用户加的字段）不动。
/// Codex、Grok Build 的配置是一整段 TOML，换里面带引号的值。
fn replace_connection(value: &mut Value, old: (&str, &str), new: (&str, &str)) {
    match value {
        Value::String(text) => {
            for (old, new) in [(old.0, new.0), (old.1, new.1)] {
                if old.is_empty() || old == new {
                    continue;
                }
                if text.trim_end_matches('/') == old {
                    *text = new.to_string();
                } else if text.strip_suffix(CHAT_COMPLETIONS) == Some(old) {
                    *text = format!("{new}{CHAT_COMPLETIONS}");
                } else {
                    *text = text.replace(&format!("\"{old}\""), &format!("\"{new}\""));
                }
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| replace_connection(item, old, new)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| replace_connection(item, old, new)),
        _ => {}
    }
}

/// 在 `app_type` 里加上（或更新）AI-Stack 卡并启用它。`model` 只在新建累加式应用的卡片时要给，
/// 其余应用用自己的默认模型。
pub fn apply_aistack_card(
    state: &AppState,
    app_type: &AppType,
    issuer: &str,
    api_key: &str,
    model: Option<&str>,
) -> Result<String, AppError> {
    let base = api_base(app_type, issuer);

    if let Some(mut provider) = existing_card(state, app_type)? {
        let id = provider.id.clone();
        let (old_base, old_key) = provider.resolve_usage_credentials(app_type);
        let before = provider.settings_config.clone();
        replace_connection(
            &mut provider.settings_config,
            (&old_base, &old_key),
            (&base, api_key),
        );
        if provider.settings_config != before {
            ProviderService::update(state, app_type.clone(), None, provider)?;
        }
        match app_type {
            AppType::Kimi | AppType::Copilot | AppType::Qoder => {
                ProviderService::add_to_live_config(state, app_type.clone(), &id)?
            }
            _ => {
                ProviderService::switch(state, app_type.clone(), &id)?;
            }
        }
        return Ok(id);
    }

    // CodeBuddy 的卡片就是一个模型，id 是模型名，深链接导入不支持它
    if matches!(app_type, AppType::Codebuddy) {
        let model =
            model.ok_or_else(|| AppError::InvalidInput("CodeBuddy 的卡片需要一个模型".into()))?;
        let mut provider = Provider::with_id(
            model.to_string(),
            AISTACK_PROVIDER_NAME.to_string(),
            json!({
                "name": model,
                "vendor": AISTACK_PROVIDER_NAME,
                "url": format!("{base}{CHAT_COMPLETIONS}"),
                "apiKey": api_key,
                "supportsToolCall": true,
            }),
            Some(issuer.to_string()),
        );
        provider.category = Some(AISTACK_CATEGORY.into());
        ProviderService::add(state, app_type.clone(), provider, true)?;
        return Ok(model.to_string());
    }

    let endpoint = if matches!(app_type, AppType::WorkBuddy) {
        format!("{base}{CHAT_COMPLETIONS}")
    } else {
        base
    };
    let request = DeepLinkImportRequest {
        version: "v1".into(),
        resource: "provider".into(),
        app: Some(app_type.as_str().to_string()),
        name: Some(AISTACK_PROVIDER_NAME.into()),
        enabled: Some(true),
        homepage: Some(issuer.to_string()),
        endpoint: Some(endpoint),
        api_key: Some(api_key.to_string()),
        model: model.map(str::to_string),
        ..Default::default()
    };
    let id = import_provider_from_deeplink(state, request)?;
    if let Some(mut provider) = state.db.get_provider_by_id(&id, app_type)? {
        provider.category = Some(AISTACK_CATEGORY.into());
        state.db.save_provider(app_type, &provider)?;
    }
    Ok(id)
}

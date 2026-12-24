//! 「使用 AI-Stack 登录」与「一键配置 AI-Stack」命令（逻辑见 `services::aistack`）。

use std::str::FromStr;

use serde_json::{json, Value};
use tauri::{AppHandle, State};

use crate::app_config::AppType;
use crate::deeplink::{import_provider_from_deeplink, DeepLinkImportRequest};
use crate::error::AppError;
use crate::provider::{ClaudeDesktopMode, ClaudeDesktopModelRoute, ClaudeStackModel, Provider};
use crate::services::aistack::{
    self, newest_model, pick_model, AiStackBalance, AiStackConfig, AiStackSession, PlatformModel,
};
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

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigureResult {
    id: String,
    /// 卡片里现有的平台模型数；0 是这个应用的卡片没有模型列表
    models: usize,
    /// 卡片配好了，但模型列表没加上
    models_error: Option<String>,
}

/// 一键配置：用本应用的专用 API Key 在 `app` 里加一张「AI-Stack」卡并切过去，再把卡片的
/// 模型列表换成平台现有的聊天模型。已经有 AI-Stack 卡时不再新建，把它的 Key 和地址换成当前
/// 登录的，同样换掉模型列表，再切到它。
#[tauri::command]
pub async fn aistack_configure_app(
    state: State<'_, AppState>,
    app: String,
) -> Result<ConfigureResult, String> {
    let app_type = AppType::from_str(&app).map_err(|e| e.to_string())?;
    let mut api_key = aistack::api_key(false).await?;
    let issuer = aistack::load_config()
        .issuer
        .trim()
        .trim_end_matches('/')
        .to_string();
    let state = state.inner().clone();

    let models = aistack::chat_models(&issuer, &mut api_key).await;
    // 累加式应用的卡片没有模型就存不进去；其余应用取不到列表也能配置
    let needs_model = app_type.spec().additive && existing_card(&state, &app_type)?.is_none();
    let (models, fetch_error) = match models {
        Ok(models) => (models, None),
        Err(error) if needs_model => return Err(error.into()),
        Err(error) => {
            log::warn!("一键配置没有取到模型列表: {error}");
            (Vec::new(), Some(error.to_string()))
        }
    };

    tauri::async_runtime::spawn_blocking(move || {
        let model = default_model(&app_type, &models);
        let id = apply_aistack_card(&state, &app_type, &issuer, &api_key, model)?;
        let (models, models_error) =
            match replace_models(&state, &app_type, &id, &issuer, &api_key, &models) {
                Ok(count) => (count, fetch_error),
                Err(error) => {
                    log::warn!("一键配置没有加上模型列表: {error}");
                    (0, Some(error.to_string()))
                }
            };
        Ok::<_, AppError>(ConfigureResult {
            id,
            models,
            models_error,
        })
    })
    .await
    .map_err(|e| format!("一键配置失败: {e}"))?
    .map_err(Into::into)
}

/// 新建卡片时的默认模型。返回 `None` 时用应用自己的默认：Claude 的模型写在模型映射里
/// （[`map_claude_models`]），Gemini CLI 只认 Gemini 模型。
fn default_model<'a>(app_type: &AppType, models: &'a [PlatformModel]) -> Option<&'a str> {
    match app_type {
        AppType::Claude | AppType::ClaudeDesktop | AppType::Agy => None,
        AppType::Gemini => newest_model(models, "gemini"),
        AppType::Codex => pick_model(models, CODEX_FAMILIES),
        AppType::GrokBuild => pick_model(models, &["grok"]),
        _ => pick_model(models, &[]),
    }
}

const CODEX_FAMILIES: &[&str] = &["codex", "gpt-5", "gpt"];
/// 平台没给窗口时用的保守值，Kimi 要求每个模型都有（同深链接导入）
const KIMI_CONTEXT_SIZE: u64 = 131_072;

/// 清空卡片的模型列表，换成平台现有的模型，返回列表里的个数。原来的默认模型平台还有就保留，
/// 应用里正设为默认、不许移除的旧模型也留着。
/// `models` 为空（没取到）时什么都不动。
/// Gemini CLI、Grok Build 的卡片只有一个模型，Antigravity 自己向平台取列表，都返回 0。
pub fn replace_models(
    state: &AppState,
    app_type: &AppType,
    id: &str,
    issuer: &str,
    api_key: &str,
    models: &[PlatformModel],
) -> Result<usize, AppError> {
    if models.is_empty() {
        return Ok(0);
    }
    if matches!(app_type, AppType::Codebuddy) {
        return replace_codebuddy_cards(state, issuer, api_key, models);
    }
    let Some(mut provider) = state.db.get_provider_by_id(id, app_type)? else {
        return Ok(0);
    };
    let old_models = provider.settings_config["models"].clone();
    let settings = &mut provider.settings_config;
    let mut count = models.len();
    match app_type {
        AppType::Claude => {
            let default = map_claude_models(settings, models);
            provider.meta.get_or_insert_default().stack_models = Some(
                default_first(models, &default)
                    .map(|model| ClaudeStackModel {
                        model: model.id.clone(),
                        display_name: (model.name != model.id).then(|| model.name.clone()),
                        one_m: false,
                    })
                    .collect(),
            );
        }
        AppType::ClaudeDesktop => {
            let meta = provider.meta.get_or_insert_default();
            // 直连卡只能写 claude-* 的模型；映射卡的四档由用户自己配
            if meta.claude_desktop_mode == Some(ClaudeDesktopMode::Proxy) {
                return Ok(0);
            }
            let routes: std::collections::HashMap<_, _> = models
                .iter()
                .filter(|model| crate::claude_desktop_config::is_claude_safe_model_id(&model.id))
                .map(|model| {
                    let route = ClaudeDesktopModelRoute {
                        model: model.id.clone(),
                        label_override: None,
                        supports_1m: None,
                    };
                    (model.id.clone(), route)
                })
                .collect();
            count = routes.len();
            meta.claude_desktop_model_routes = routes;
        }
        AppType::Codex => replace_codex_models(settings, models)?,
        AppType::Gemini | AppType::GrokBuild | AppType::Agy | AppType::Codebuddy => return Ok(0),
        AppType::Kimi => {
            // 模型表是全局的，键带供应商 id 前缀
            settings["models"] = models
                .iter()
                .map(|model| {
                    let entry = json!({
                        "model": model.id,
                        "display_name": model.name,
                        "max_context_size": model.context.unwrap_or(KIMI_CONTEXT_SIZE),
                        "capabilities": ["tool_use"],
                    });
                    (format!("{id}/{}", model.id), entry)
                })
                .collect::<serde_json::Map<_, _>>()
                .into();
        }
        AppType::OpenCode | AppType::ZCode | AppType::Mcode | AppType::Dsh => {
            settings["models"] = models
                .iter()
                .map(|model| {
                    let mut entry = json!({ "name": model.name });
                    if let (Some(context), Some(output)) = (model.context, model.output) {
                        entry["limit"] = json!({ "context": context, "output": output });
                    }
                    (model.id.clone(), entry)
                })
                .collect::<serde_json::Map<_, _>>()
                .into();
        }
        AppType::OpenClaw
        | AppType::Hermes
        | AppType::Pi
        | AppType::Omp
        | AppType::Qoder
        | AppType::Copilot
        | AppType::WorkBuddy => {
            // 每个应用的字段名：模型 ID、显示名、上下文窗口
            let (id_key, name_key, context_key) = match app_type {
                AppType::Hermes => ("id", "name", "context_length"),
                AppType::Qoder => ("model", "displayName", "contextWindow"),
                AppType::Copilot => ("id", "name", "maxContextWindowTokens"),
                AppType::WorkBuddy => ("id", "name", "maxInputTokens"),
                _ => ("id", "name", "contextWindow"),
            };
            let list: Vec<Value> = models
                .iter()
                .map(|model| {
                    let mut entry = json!({ id_key: model.id, name_key: model.name });
                    if let Some(context) = model.context {
                        entry[context_key] = context.into();
                    }
                    match app_type {
                        AppType::WorkBuddy => entry["supportsToolCall"] = true.into(),
                        AppType::Qoder => {
                            entry["capabilities"] = json!({ "tools": true, "vision": false });
                        }
                        _ => {}
                    }
                    entry
                })
                .collect();
            settings["models"] = list.into();
            // Qoder 另外记着默认模型
            if matches!(app_type, AppType::Qoder) && !offered(models, &settings["model"]) {
                settings["model"] = pick_model(models, &[]).into();
            }
        }
    }
    match ProviderService::update(state, app_type.clone(), None, provider.clone()) {
        Err(error) if matches!(app_type, AppType::Kimi | AppType::Mcode | AppType::Copilot) => {
            log::info!("保留 {app_type:?} 正在用的旧模型: {error}");
            keep_models_in_use(state, app_type, provider, &old_models)?;
        }
        result => {
            result?;
        }
    }
    Ok(count)
}

/// 这几个应用不许移除正设为默认的模型，不然默认会指向不存在的模型。旧模型逐个移除，
/// 应用不让移除的留下。
fn keep_models_in_use(
    state: &AppState,
    app_type: &AppType,
    mut provider: Provider,
    old_models: &Value,
) -> Result<(), AppError> {
    let update = |provider: &Provider| {
        ProviderService::update(state, app_type.clone(), None, provider.clone())
    };
    let new_models = provider.settings_config["models"].clone();
    // 列表是对象（键是模型）或数组（元素的 id 是模型）
    if let (Some(old), Some(new)) = (old_models.as_object(), new_models.as_object()) {
        let retired: Vec<_> = old
            .iter()
            .filter(|(key, _)| !new.contains_key(*key))
            .collect();
        for (key, model) in &retired {
            provider.settings_config["models"][key.as_str()] = (*model).clone();
        }
        update(&provider)?;
        for (key, _) in retired {
            let mut without = provider.clone();
            if let Some(models) = without.settings_config["models"].as_object_mut() {
                models.shift_remove(key);
            }
            if update(&without).is_ok() {
                provider = without;
            }
        }
    } else if let (Some(old), Some(new)) = (old_models.as_array(), new_models.as_array()) {
        let retired: Vec<_> = old
            .iter()
            .filter(|model| !new.iter().any(|kept| kept["id"] == model["id"]))
            .collect();
        provider.settings_config["models"] =
            new.iter().chain(retired.iter().copied()).cloned().collect();
        update(&provider)?;
        for model in retired {
            let mut without = provider.clone();
            if let Some(models) = without.settings_config["models"].as_array_mut() {
                models.retain(|kept| kept["id"] != model["id"]);
            }
            if update(&without).is_ok() {
                provider = without;
            }
        }
    }
    Ok(())
}

fn offered(models: &[PlatformModel], id: &Value) -> bool {
    models.iter().any(|model| *id == model.id)
}

/// 默认模型排第一：Claude、Codex 的列表第一行就是默认模型
fn default_first<'a>(
    models: &'a [PlatformModel],
    default: &'a str,
) -> impl Iterator<Item = &'a PlatformModel> {
    let is_default = move |model: &&PlatformModel| model.id == default;
    models
        .iter()
        .filter(is_default)
        .chain(models.iter().filter(move |model| !is_default(model)))
}

/// Claude Code 直连时，`/model` 里只有默认模型和几个档位，换成平台有的模型；现在配的平台还有
/// 就保留。返回默认模型。
fn map_claude_models(settings: &mut Value, models: &[PlatformModel]) -> String {
    let first = pick_model(models, &[]);
    for (key, family) in [
        ("ANTHROPIC_MODEL", None),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", Some("claude-opus")),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", Some("claude-sonnet")),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", Some("claude-haiku")),
        ("ANTHROPIC_DEFAULT_FABLE_MODEL", Some("claude-fable")),
    ] {
        if !offered(models, &settings["env"][key]) {
            let model = family.and_then(|family| newest_model(models, family));
            settings["env"][key] = model.or(first).into();
        }
    }
    settings["env"]["ANTHROPIC_MODEL"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Codex 的模型目录和默认模型
fn replace_codex_models(settings: &mut Value, models: &[PlatformModel]) -> Result<(), AppError> {
    let mut config: toml_edit::DocumentMut = settings["config"]
        .as_str()
        .unwrap_or_default()
        .parse()
        .map_err(|e| AppError::Config(format!("Codex 配置不是有效的 TOML: {e}")))?;
    let current = config.get("model").and_then(|model| model.as_str());
    let default = current
        .filter(|id| models.iter().any(|model| model.id == *id))
        .or_else(|| pick_model(models, CODEX_FAMILIES))
        .unwrap_or_default()
        .to_string();
    if current != Some(default.as_str()) {
        config["model"] = toml_edit::value(default.as_str());
        settings["config"] = config.to_string().into();
    }
    let list: Vec<Value> = default_first(models, &default)
        .map(|model| {
            let mut entry = json!({ "model": model.id, "displayName": model.name });
            if let Some(context) = model.context {
                entry["contextWindow"] = context.into();
            }
            entry
        })
        .collect();
    settings["modelCatalog"] = json!({ "models": list });
    Ok(())
}

/// CodeBuddy 一张卡就是一个模型：删掉平台没有的 AI-Stack 卡，再给每个平台模型一张
fn replace_codebuddy_cards(
    state: &AppState,
    issuer: &str,
    api_key: &str,
    models: &[PlatformModel],
) -> Result<usize, AppError> {
    let app_type = AppType::Codebuddy;
    let base = api_base(&app_type, issuer);
    let existing = state.db.get_all_providers(&app_type)?;
    for (id, card) in &existing {
        if card.category.as_deref() == Some(AISTACK_CATEGORY)
            && !models.iter().any(|model| model.id == *id)
        {
            // CodeBuddy 正设为默认的模型不许删，留着
            if let Err(error) = ProviderService::delete(state, app_type.clone(), id) {
                log::warn!("没有删掉旧的 CodeBuddy 模型 {id}: {error}");
            }
        }
    }
    let mut count = 0;
    for model in models {
        let card = codebuddy_card(issuer, &base, api_key, model);
        match existing.get(&model.id) {
            None => {
                ProviderService::add(state, app_type.clone(), card, true)?;
            }
            Some(old) if old.category.as_deref() == Some(AISTACK_CATEGORY) => {
                if old.settings_config != card.settings_config {
                    let mut updated = old.clone();
                    updated.name = card.name;
                    updated.settings_config = card.settings_config;
                    ProviderService::update(state, app_type.clone(), None, updated)?;
                }
            }
            // 用户用别家供应商配了同名模型，不去覆盖
            Some(_) => continue,
        }
        count += 1;
    }
    Ok(count)
}

fn codebuddy_card(issuer: &str, base: &str, api_key: &str, model: &PlatformModel) -> Provider {
    let mut settings = json!({
        "name": model.name,
        "vendor": AISTACK_PROVIDER_NAME,
        "url": format!("{base}{CHAT_COMPLETIONS}"),
        "apiKey": api_key,
        "supportsToolCall": true,
    });
    if let Some(context) = model.context {
        settings["maxInputTokens"] = context.into();
    }
    let mut provider = Provider::with_id(
        model.id.clone(),
        if model.name == model.id {
            AISTACK_PROVIDER_NAME.to_string()
        } else {
            format!("{AISTACK_PROVIDER_NAME} {}", model.name)
        },
        settings,
        Some(issuer.to_string()),
    );
    provider.category = Some(AISTACK_CATEGORY.into());
    provider
}

/// 把卡片的 Key 和地址换成当前登录的
fn refresh_connection(
    state: &AppState,
    app_type: &AppType,
    mut provider: Provider,
    base: &str,
    api_key: &str,
) -> Result<(), AppError> {
    let (old_base, old_key) = provider.resolve_usage_credentials(app_type);
    let before = provider.settings_config.clone();
    replace_connection(
        &mut provider.settings_config,
        (&old_base, &old_key),
        (base, api_key),
    );
    if provider.settings_config != before {
        ProviderService::update(state, app_type.clone(), None, provider)?;
    }
    Ok(())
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

/// 在 `app_type` 里加上（或更新）AI-Stack 卡并启用它。`model` 是新建卡片的默认模型：累加式应用
/// 必须给，其余应用没给时用自己的默认。
pub fn apply_aistack_card(
    state: &AppState,
    app_type: &AppType,
    issuer: &str,
    api_key: &str,
    model: Option<&str>,
) -> Result<String, AppError> {
    let base = api_base(app_type, issuer);

    if let Some(provider) = existing_card(state, app_type)? {
        let id = provider.id.clone();
        refresh_connection(state, app_type, provider, &base, api_key)?;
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
        let model_info = PlatformModel {
            id: model.to_string(),
            name: model.to_string(),
            ..Default::default()
        };
        let provider = codebuddy_card(issuer, &base, api_key, &model_info);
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

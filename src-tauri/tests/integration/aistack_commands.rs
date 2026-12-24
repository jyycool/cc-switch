//! 「一键配置 AI-Stack」：每个应用都能加上卡片，再点一次只更新 Key 和地址。

use std::path::Path;

use cc_switch_lib::{apply_aistack_card, replace_models, AppType, PlatformModel};

use crate::support::{create_test_state, ensure_test_home, reset_test_fs, test_mutex};

const ISSUER: &str = "https://ai-stack.example";

#[test]
fn one_click_setup_works_for_every_app_and_refreshes_the_key() {
    let _guard = test_mutex().lock().unwrap_or_else(|e| e.into_inner());
    let mut failures = Vec::new();
    for app in AppType::all() {
        reset_test_fs();
        let state = create_test_state().unwrap();
        if let Err(problem) = check(&state, &app) {
            failures.push(format!("{}: {problem}", app.as_str()));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

fn check(state: &cc_switch_lib::AppState, app: &AppType) -> Result<(), String> {
    let apply = |issuer: &str, key: &str| {
        let model = app.spec().additive.then_some("claude-sonnet-5");
        apply_aistack_card(state, app, issuer, key, model).map_err(|e| e.to_string())
    };
    let read = |id: &str| {
        state
            .db
            .get_provider_by_id(id, app)
            .map_err(|e| e.to_string())?
            .ok_or("card missing")
            .map_err(str::to_string)
    };
    let expected_base = |issuer: &str| match app {
        AppType::Claude | AppType::ClaudeDesktop | AppType::Gemini | AppType::Agy => {
            issuer.to_string()
        }
        _ => format!("{issuer}/v1"),
    };

    let id = apply(ISSUER, "sk-first")?;
    let card = read(&id)?;
    if card.category.as_deref() != Some("aistack") {
        return Err(format!("category {:?}", card.category));
    }
    let connection = card.resolve_usage_credentials(app);
    if connection != (expected_base(ISSUER), "sk-first".to_string()) {
        return Err(format!("first connection {connection:?}"));
    }

    // 每个应用用自己的 Key：前一个应用留下的配置文件不会让后一个误通过
    let second_key = format!("sk-second-{}", app.as_str());

    // 换账号后再点一次：还是同一张卡，Key 和地址是新的，模型不变
    let again = apply("https://other.example", &second_key)?;
    if again != id {
        return Err(format!("created a second card {again}"));
    }
    let card = read(&id)?;
    let connection = card.resolve_usage_credentials(app);
    if connection != (expected_base("https://other.example"), second_key.clone()) {
        return Err(format!("refreshed connection {connection:?}"));
    }
    let text = card.settings_config.to_string();
    if text.contains("sk-first") || text.contains(ISSUER) {
        return Err(format!("stale values left: {text}"));
    }
    if app.spec().additive && !text.contains("claude-sonnet-5") && id != "claude-sonnet-5" {
        return Err(format!("model lost: {text}"));
    }
    // 应用自己的配置文件里也要是新 Key
    if !live_files_contain(ensure_test_home(), &second_key) {
        return Err("no live config file has the new key".into());
    }

    // 卡片的模型列表换成平台的：平台没有的去掉，再配置一次结果不变
    let models = [
        ("claude-sonnet-5", Some(200_000), Some(64_000)),
        ("claude-opus-5", Some(200_000), Some(64_000)),
        ("gpt-5.2", Some(272_000), None),
        ("qwen/Qwen3.5-Max:free", None, None),
    ]
    .map(|(id, context, output)| PlatformModel {
        id: id.into(),
        name: format!("Name of {id}"),
        context,
        output,
    });
    let add = |models: &[PlatformModel]| {
        replace_models(
            state,
            app,
            &id,
            "https://other.example",
            &second_key,
            models,
        )
        .map_err(|e| format!("replace models: {e}"))
    };
    let expected = match app {
        AppType::Gemini | AppType::GrokBuild | AppType::Agy => 0,
        AppType::ClaudeDesktop => 2,
        _ => models.len(),
    };
    let retired = PlatformModel {
        id: "retired-model".into(),
        name: "retired-model".into(),
        ..Default::default()
    };
    add(&[retired])?;
    if matches!(app, AppType::Kimi) {
        // Kimi 正用着的默认模型不许移除：只留它
        let list = read(&id)?.settings_config["models"].clone();
        if list.as_object().map(|list| list.len()) != Some(2) {
            return Err(format!("expected the new model and the default: {list}"));
        }
    }
    let count = add(&models)?;
    if count != expected {
        return Err(format!("{count} models instead of {expected}"));
    }
    let stored = |state: &cc_switch_lib::AppState| {
        let cards = state.db.get_all_providers(app).unwrap();
        serde_json::to_value(&cards).unwrap()
    };
    let cards = stored(state);
    let text = cards.to_string();
    if text.contains("retired-model") || live_files_contain(ensure_test_home(), "retired-model") {
        return Err(format!("the old list is still there: {cards}"));
    }
    for model in &models[..expected] {
        if !text.contains(&model.id) {
            return Err(format!("{} missing in {cards}", model.id));
        }
        // Claude Code 的列表只在聚合模式发布，直连时写档位
        let listed_live = !matches!(app, AppType::Claude);
        if listed_live && !live_files_contain(ensure_test_home(), &model.id) {
            return Err(format!("{} not in the live config", model.id));
        }
    }
    add(&models)?;
    if stored(state) != cards {
        return Err("replacing the models twice changed the card".into());
    }

    let card = read(&id)?;
    let settings = &card.settings_config;
    if matches!(app, AppType::Claude)
        && (settings["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"] != "claude-opus-5"
            || settings["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"] != "claude-sonnet-5")
    {
        return Err(format!("model mapping {settings}"));
    }
    if matches!(app, AppType::Codex) {
        // 导入时写的 gpt-5-codex 平台没有，换成平台有的，并排在目录第一行
        let config = settings["config"].as_str().unwrap_or_default();
        if !config.contains("model = \"gpt-5.2\"")
            || settings["modelCatalog"]["models"][0]["model"] != "gpt-5.2"
        {
            return Err(format!("default model {settings}"));
        }
    }
    Ok(())
}

/// 测试家目录里（CC Switch 自己的数据目录除外）有没有文件含 `needle`
fn live_files_contain(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                entry.file_name() != ".cc-switch" && live_files_contain(&path, needle)
            } else {
                std::fs::read_to_string(&path).is_ok_and(|text| text.contains(needle))
            }
        })
    })
}

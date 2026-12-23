//! 「一键配置 AI-Stack」：每个应用都能加上卡片，再点一次只更新 Key 和地址。

use std::path::Path;

use cc_switch_lib::{apply_aistack_card, AppType};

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
    if connection
        != (
            expected_base("https://other.example"),
            second_key.clone(),
        )
    {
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

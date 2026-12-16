//! ZCode provider commands
//!
//! ZCode (zcode.z.ai) uses additive mode — users may already have providers
//! configured in `~/.zcode/v2/provider_config.json`. These commands mirror the OpenCode /
//! Hermes import commands.

// ============================================================================
// ZCode Provider Commands
// ============================================================================

/// Get provider ids in the ZCode live config.
#[tauri::command]
pub fn get_zcode_live_provider_ids() -> Result<Vec<String>, String> {
    crate::zcode_config::get_providers()
        .map(|providers| providers.keys().cloned().collect())
        .map_err(|e| e.to_string())
}

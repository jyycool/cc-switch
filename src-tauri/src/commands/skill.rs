//! Skills 命令层
//!
//! v3.10.0+ 统一管理架构：
//! - 支持三应用开关（Claude/Codex/Gemini）
//! - SSOT 存储在 ~/.cc-switch/skills/

use crate::services::skill::SkillService;
use std::sync::Arc;

/// SkillService 状态包装
pub struct SkillServiceState(pub Arc<SkillService>);

// ========== 统一管理命令 ==========

// ========== 发现功能命令 ==========

// ========== 仓库管理命令 ==========

// ========== 仓库访问令牌（#9666） ==========
//
// 令牌按主机存在本机（钥匙串或 0600 文件），不进数据库、不随同步。读写钥匙串在 macOS
// 上会起 `security` 子进程，都放到阻塞线程里做。

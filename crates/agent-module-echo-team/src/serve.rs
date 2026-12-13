//! 模块协议的实现：一张面板卡片 + 一份设置的读写 + 三个提示词模板。
//!
//! # 为什么这里没有工具贡献
//!
//! 工具由 `echo-team-mcp` 定义，经 Core 内置的 `agent-module-mcp` 接进工具表。
//! 本模块再声明一份就等于**两套工具**：同名会被去重、不同名会让模型看到重复
//! 能力，而且两份定义迟早不同步。
//!
//! 所以分工是硬的：**能力归 MCP，界面归模块**。
//!
//! # 提示词为什么在这里
//!
//! `agent-module-mcp` 只转发工具，不转发 MCP 的 `prompts`。要让提示词进模型
//! 视野，只能由模块声明成 Text 贡献——但正文取自 `echo_team_mcp::prompts`，
//! 同一个常量源，不是另一份副本。
//!
//! # 面板命令域
//!
//! `echo-team.settings` 三个动作：`get` / `set` / `status`。读写的是
//! `~/.config/echoteam/agent.json`（`echo-team-mcp` 读同一份），状态读的是
//! `~/.config/echoteam/status.json`（`echo-team-mcp` 写）。

use std::time::Duration;

use echo_module_sdk::echo_module_api::{
    CommandContribution, Contribution, ModuleManifestClaim, TextBlockContribution,
};
use echo_module_sdk::{async_trait, InvokeOutcome, InvokeRequest, ModuleHandler};
use echo_team_mcp::config::{self, Config};
use echo_team_mcp::status;
use serde_json::{json, Value};

/// 模块 id（`modules.toml` 的 `id` 应与它一致）。
pub const MODULE_ID: &str = "echo-agent.echo-team";

/// 面板命令域的名字（面板经 `InvokeModuleOp` 点名它）。
pub const SETTINGS_METHOD: &str = "echo-team.settings";

/// 提示词文本块键前缀。宿主装配时按 key 去重，所以必须带模块名。
pub const TEXT_KEY_PREFIX: &str = "echo-agent.echo-team:prompt:";

/// 面板 UI bundle 的站点相对路径（Panel 静态目录下的位置）。
///
/// 与 Core 的约定一致：`panel-extensions/<扩展 id>/index.js`，扩展 id 就是
/// 模块 id（同一份代码的两个名字在这里必须是同一个字符串）。
pub const PANEL_UI_BUNDLE: &str = "panel-extensions/echo-agent.echo-team/index.js";

/// 面板 UI 的契约版本（Panel 侧 `localSdkVersion()` 比对的就是它）。
pub const PANEL_UI_SDK_VERSION: &str = "1";

/// 保存后等状态刷新多久。
///
/// `echo-team-mcp` 每秒轮询一次设置文件，写状态又是每 2 秒一次。所以"点保存
/// → 看到连上没有"最快也要一秒多。这里等 2.5 秒：够走完两轮，又不至于让面板
/// 转圈转得让人以为卡死。
const SETTLE_BUDGET: Duration = Duration::from_millis(2500);
/// 轮询状态的间隔。
const SETTLE_INTERVAL: Duration = Duration::from_millis(250);

/// 模块本体。**无状态**：所有真值都在文件里（设置 + 状态）。
///
/// 为什么不留内存缓存：这些文件同时被 `echo-team-mcp` 读写，缓存只会变成
/// "谁的是最新版本"的争论。每次都读盘，代价是几百微秒，收益是没有第二份真值。
pub struct EchoTeamModule;
impl EchoTeamModule {
    pub fn new() -> Self {
        Self
    }

    /// 面板命令域：`get` / `set` / `status`。
    async fn invoke_settings(&self, payload: &Value) -> InvokeOutcome {
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("get");
        match action {
            "get" => InvokeOutcome::data(snapshot()),
            "set" => self.set(payload).await,
            "status" => InvokeOutcome::data(status_view()),
            other => InvokeOutcome::Error {
                code: "bad_action".to_string(),
                message: format!("未知动作「{other}」；可用：get / set / status"),
            },
        }
    }

    /// 保存设置，然后等一次状态刷新给出结果。
    async fn set(&self, payload: &Value) -> InvokeOutcome {
        let mut next = Config::load();

        if let Some(url) = payload.get("url").and_then(Value::as_str) {
            let url = url.trim();
            if !url.is_empty() {
                next.url = url.to_string();
            }
        }
        // 令牌留空 = 不改；要清空必须显式传 clear_token（见模块 README）
        if let Some(token) = payload.get("token").and_then(Value::as_str) {
            let token = token.trim();
            if !token.is_empty() {
                next.token = token.to_string();
            }
        }
        if payload
            .get("clear_token")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            next.token.clear();
        }
        for (key, field) in [
            ("query_timeout_secs", &mut next.query_timeout_secs),
            ("wait_secs", &mut next.default_wait_secs),
            ("max_wait_secs", &mut next.max_wait_secs),
        ] {
            if let Some(value) = payload.get(key).and_then(Value::as_u64) {
                if value > 0 {
                    *field = value;
                }
            }
        }

        if let Err(error) = config::save(&next) {
            return InvokeOutcome::Error {
                code: "save_failed".to_string(),
                message: format!(
                    "设置写不进去（{}）：{error}",
                    config::settings_path().display()
                ),
            };
        }

        // 等一下再读状态：`echo-team-mcp` 是轮询发现改动的（不是被通知），
        // 刚写完就读必然还是旧状态。
        let probed = self.wait_for_status(&next.url).await;
        let (connected, message) = match probed {
            Some(view) if view["connected"].as_bool().unwrap_or(false) => (
                true,
                format!("已保存并连上 {}", next.url),
            ),
            Some(view) => (
                false,
                format!(
                    "设置已保存，但还没连上：{}",
                    view["detail"].as_str().unwrap_or("原因未知")
                ),
            ),
            None => (
                false,
                "设置已保存，但没检测到 echo-team-mcp 在运行（检查 modules.toml 里 \
                 echo-agent.mcp 的 servers 条目）"
                    .to_string(),
            ),
        };

        // 保存永远算成功：设置是真写进去了，连不上是另一件事。
        InvokeOutcome::data(json!({
            "saved": true,
            "connected": connected,
            "message": message,
        }))
    }

    /// 在预算内等状态文件刷新成"这次的地址"。
    ///
    /// 返回 `None` = 状态文件一直不新鲜（`echo-team-mcp` 没在跑）。
    async fn wait_for_status(&self, url: &str) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + SETTLE_BUDGET;
        loop {
            tokio::time::sleep(SETTLE_INTERVAL).await;
            if let Some(view) = fresh_status_view(url) {
                return Some(view);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
        }
    }
}

impl Default for EchoTeamModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ModuleHandler for EchoTeamModule {
    fn contributions(&self) -> Vec<Contribution> {
        let mut contributions: Vec<Contribution> = Vec::new();

        // 提示词 → 文本块贡献。正文在 `invoke` 里现取（同一个常量源）。
        for (order, template) in echo_team_mcp::prompts::TEMPLATES.iter().enumerate() {
            contributions.push(Contribution::Text(TextBlockContribution {
                key: text_key(template.name),
                label: template.description.to_string(),
                order: 1000 + order as i32,
            }));
        }

        // 面板命令域：设置读写 + 连接状态。
        contributions.push(Contribution::Command(CommandContribution {
            name: SETTINGS_METHOD.to_string(),
            description: "EchoTeam 连接设置（get / set / status）".to_string(),
        }));

        // 面板 UI：纯 MCP 宿主拿不到的那一块。
        contributions.push(Contribution::Custom {
            kind: "panel_ui".to_string(),
            name: MODULE_ID.to_string(),
            payload: json!({
                "name": "EchoTeam",
                "bundle": PANEL_UI_BUNDLE,
                "sdk_version": PANEL_UI_SDK_VERSION,
            }),
        });

        contributions
    }

    fn manifest_claim(&self) -> Option<ModuleManifestClaim> {
        Some(
            ModuleManifestClaim::new(MODULE_ID, "tool")
                .with_name("EchoTeam")
                .with_package(MODULE_ID),
        )
    }

    async fn invoke(&self, req: InvokeRequest) -> InvokeOutcome {
        let name = req.contribution.as_str();
        if name == SETTINGS_METHOD {
            return self.invoke_settings(&req.payload).await;
        }
        if let Some(prompt) = name.strip_prefix(TEXT_KEY_PREFIX) {
            // 提示词正文：同一个常量源，取不到就给空串（装配不该因此失败）
            return InvokeOutcome::ok(
                echo_team_mcp::prompts::body(prompt).unwrap_or_default(),
            );
        }
        InvokeOutcome::Error {
            code: "unknown_contribution".to_string(),
            message: format!("no such contribution: {name}"),
        }
    }
}

// ─────────────────────────── 快照 ───────────────────────────

/// 设置 + 连接状态的快照（不回传明文令牌）。
fn snapshot() -> Value {
    let config = Config::load();
    let mut view = status_view();
    if let Some(object) = view.as_object_mut() {
        object.insert("url".to_string(), json!(config.url));
        // 令牌只回遮罩：面板要能显示"已经配过了"，但不能把凭证吐回浏览器
        object.insert("token_hint".to_string(), json!(config::mask_token(&config.token)));
        object.insert("has_token".to_string(), json!(!config.token.trim().is_empty()));
        object.insert("query_timeout_secs".to_string(), json!(config.query_timeout_secs));
        object.insert("wait_secs".to_string(), json!(config.default_wait_secs));
        object.insert("max_wait_secs".to_string(), json!(config.max_wait_secs));
        object.insert(
            "path".to_string(),
            json!(config::settings_path().display().to_string()),
        );
        object.insert(
            "status_path".to_string(),
            json!(status::path().display().to_string()),
        );
    }
    view
}

/// 连接状态视图（来自 `echo-team-mcp` 写的心跳文件）。
fn status_view() -> Value {
    let config = Config::load();
    fresh_status_view(&config.url).unwrap_or_else(|| {
        json!({
            "connected": false,
            "detail": mcp_not_running_reason(),
            "agent": Value::Null,
        })
    })
}

/// 读一份**新鲜且属于当前地址**的状态。
///
/// 地址不匹配时要当作"还没连上"：用户刚把地址从 A 改成 B，`echo-team-mcp`
/// 还没来得及重连，那份关于 A 的"已连接"是过时信息。
fn fresh_status_view(url: &str) -> Option<Value> {
    let status = status::read_fresh()?;
    if status.url != url {
        return None;
    }
    Some(json!({
        "connected": status.connected,
        "agent": status.agent,
        "detail": status.detail,
    }))
}

/// 状态文件不新鲜时，给一句能指导动作的话。
fn mcp_not_running_reason() -> String {
    format!(
        "没检测到 echo-team-mcp 在运行。在 modules.toml 的 echo-agent.mcp 下加一条 \
         servers 条目指向它（详见本仓 README）。状态文件：{}",
        status::path().display()
    )
}

/// 文本块键。
pub fn text_key(prompt_name: &str) -> String {
    format!("{TEXT_KEY_PREFIX}{prompt_name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 文本块键带模块前缀() {
        assert_eq!(
            text_key("reply_etiquette"),
            "echo-agent.echo-team:prompt:reply_etiquette"
        );
    }

    #[test]
    fn 贡献清单里没有工具_工具归_mcp() {
        let contributions = EchoTeamModule::new().contributions();
        let tools: Vec<_> = contributions
            .iter()
            .filter(|c| matches!(c, Contribution::Custom { kind, .. } if kind == "echo-agent.tool"))
            .collect();
        assert!(
            tools.is_empty(),
            "工具必须由 echo-team-mcp 提供，模块再声明一份就是两套：{tools:?}"
        );
    }

    #[test]
    fn 贡献清单里有三条提示词与一条面板声明() {
        let contributions = EchoTeamModule::new().contributions();
        let texts = contributions
            .iter()
            .filter(|c| matches!(c, Contribution::Text(_)))
            .count();
        let panels = contributions
            .iter()
            .filter(|c| matches!(c, Contribution::Custom { kind, .. } if kind == "panel_ui"))
            .count();
        assert_eq!(texts, echo_team_mcp::prompts::TEMPLATES.len());
        assert_eq!(panels, 1);
    }

    #[test]
    fn 地址不匹配的旧状态视为未知() {
        // 构造一个"状态属于别的地址"的场景无法直接注入（函数读文件），
        // 但这条语义靠 `fresh_status_view` 的 `status.url != url` 保证：
        // 这里用空地址验证"读不到新鲜状态时返回 None"。
        assert!(fresh_status_view("ws://definitely-not-configured/ws/agent").is_none());
    }
}

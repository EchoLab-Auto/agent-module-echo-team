//! 模块协议的实现：把 MCP 那边的工具与提示词交给 Core，另加一条面板命令域。
//!
//! # 一份 MCP 定义，两个出口
//!
//! | 出口 | 给谁 | 形状 |
//! |---|---|---|
//! | `Custom{kind:"echo-agent.tool"}` | 模型 | 工具名 + JSON Schema |
//! | `Text{key}` | 提示词装配 | 每轮读一次正文 |
//! | `Custom{kind:"panel_ui"}` | 面板 | 侧边栏卡片（纯 MCP 宿主拿不到的东西） |
//!
//! 前两个的内容都来自 `echoteam-mcp`（工具表 / 提示词模板）。**本模块不定义
//! 工具名、不定义提示词正文**——它只是搬运。这样同一个 crate 编成独立 MCP
//! server 给第三方宿主用时，看到的仍是同一批东西。
//!
//! # 为什么工具声明用常量而不是问会话
//!
//! `contributions()` 是**同步**的（`Register` 要求结果已经就绪），而"问会话
//! 要工具表"是异步的。两个办法：握手期缓存进内存，或者直接用 MCP server
//! crate 里那份常量。
//!
//! 这里选后者：`echoteam_mcp::tools::all()` 就是 MCP server `tools/list` 的
//! 返回值本身（同一份代码、同一个函数）。于是**没配上令牌时工具也照样出现在
//! 工具表里**，调用时给一句"还没填令牌"——而不是从工具表里凭空消失（那会让
//! 用户以为模块坏了，而且面板里连按钮都点不到）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use echo_module_sdk::echo_module_api::{
    CommandContribution, Contribution, ModuleManifestClaim, TextBlockContribution,
};
use echo_module_sdk::{async_trait, InvokeOutcome, InvokeRequest, ModuleHandler};
use rmcp::model::JsonObject;
use serde_json::{json, Value};

use crate::config;
use crate::mcp_host::McpHost;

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

/// 一次"Team 通不通"的探测结果。
struct Probe {
    /// 能问到身份 = 通的。
    ok: bool,
    /// 身份首行（`我是 Echo（@echo，id=…）`），只用于面板展示。
    agent: Option<String>,
    /// 给人看的原因或身份全文。
    detail: String,
}

/// `set` / `status` 的重试窗口：刚重建会话时 WS 还在握手中。
const PROBE_BUDGET: Duration = Duration::from_millis(2500);
/// 重试间隔。250ms × 10 次以内——够 WS 握手，又不会让面板转圈太久。
const PROBE_INTERVAL: Duration = Duration::from_millis(250);

/// 模块本体。
pub struct EchoTeamModule {
    host: Arc<McpHost>,
}

impl EchoTeamModule {
    /// 用当前设置起模块（含第一代 MCP 会话）。
    pub async fn start() -> Self {
        let settings = config::load();
        Self {
            host: Arc::new(McpHost::start(settings).await),
        }
    }

    /// 面板命令域：`get` / `set` / `status`。
    async fn invoke_settings(&self, payload: &Value) -> InvokeOutcome {
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("get");

        match action {
            "get" => InvokeOutcome::data(self.snapshot().await),
            "set" => self.set(payload).await,
            "status" => self.status().await,
            other => InvokeOutcome::Error {
                code: "bad_action".to_string(),
                message: format!("未知动作「{other}」；可用：get / set / status"),
            },
        }
    }

    /// 设置 + 连接状态的快照（不回传明文令牌）。
    async fn snapshot(&self) -> Value {
        let settings = self.host.settings().await;
        let session = self.host.session().await;
        // `connected` 必须是"真的能问到身份"，不是"进程里有个会话对象"。
        // 两者差得很远：MCP 会话在 Team 连不上时照样能建起来（工具表是静态的），
        // 拿它当连接状态会让面板在服务器宕机时显示「已连接」。
        let probe = self.probe(Duration::ZERO).await;
        json!({
            "url": settings.url,
            // 令牌只回一个可辨认的遮罩：面板要能显示"已经配过了"，
            // 但不能把凭证再吐回浏览器（那等于把它写进 DevTools 历史）。
            "token_hint": mask_token(&settings.token),
            "has_token": !settings.token.trim().is_empty(),
            "query_timeout_secs": settings.query_timeout_secs,
            "wait_secs": settings.wait_secs,
            "max_wait_secs": settings.max_wait_secs,
            "connected": probe.ok,
            "agent": probe.agent,
            "tool_count": session.as_ref().map(|s| s.tools.len()).unwrap_or_default(),
            "prompt_count": session.as_ref().map(|s| s.prompts.len()).unwrap_or_default(),
            "path": config::path().display().to_string(),
        })
    }

    /// 保存设置并重建会话；返回这次连接的结果（成功或明确原因）。
    async fn set(&self, payload: &Value) -> InvokeOutcome {
        let current = self.host.settings().await;
        let mut next = current.clone();

        if let Some(url) = payload.get("url").and_then(Value::as_str) {
            let url = url.trim();
            if !url.is_empty() {
                next.url = url.to_string();
            }
        }
        // 令牌单独判：空字符串意思是"不改"，要清空必须显式传 clear_token。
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
            ("wait_secs", &mut next.wait_secs),
            ("max_wait_secs", &mut next.max_wait_secs),
        ] {
            if let Some(value) = payload.get(key).and_then(Value::as_u64) {
                if value > 0 {
                    *field = value;
                }
            }
        }

        // 先落盘再连接：连接失败时用户至少不用重新输一遍令牌。
        if let Err(error) = config::save(&next) {
            return InvokeOutcome::Error {
                code: "save_failed".to_string(),
                message: format!("设置写不进去（{}）：{error}", config::path().display()),
            };
        }

        match self.host.apply(next.clone()).await {
            Ok((tools, prompts)) => {
                // MCP 会话建立 ≠ Team 连得上（见 `probe` 的注释），所以这里再问一次
                // 身份。刚建连，给它两秒半的宽限。
                let probe = self.probe(PROBE_BUDGET).await;
                InvokeOutcome::data(json!({
                    "saved": true,
                    "connected": probe.ok,
                    "tool_count": tools,
                    "prompt_count": prompts,
                    "message": if probe.ok {
                        format!(
                            "已保存并连上 {}（{} 个工具，{} 个提示词）",
                            next.url, tools, prompts
                        )
                    } else {
                        format!("设置已保存，但 Team 连不上：{}", probe.detail)
                    },
                }))
            }
            Err(error) => InvokeOutcome::data(json!({
                "saved": true,
                "connected": false,
                // 连接失败不算保存失败：设置是真写进去了，用户改天网络好了就通。
                "message": format!("设置已保存，但连不上：{error}"),
            })),
        }
    }

    /// 用现有会话问一次身份（顺带证明链路真的是通的）。
    async fn status(&self) -> InvokeOutcome {
        let probe = self.probe(PROBE_BUDGET).await;
        InvokeOutcome::data(json!({
            "connected": probe.ok,
            "message": probe.detail,
        }))
    }

    /// 问一次 `team_whoami`，判定"Team 到底通不通"。
    ///
    /// 为什么不看 `session.is_some()`：MCP 会话在 Team 连不上时照样建得起来
    /// （工具表是静态的）。把"有个会话对象"当成"连上了"，面板就会在服务器
    /// 宕机时显示「已连接」——这正是这套模块最该避免的那种谎报。
    ///
    /// `budget` 是**重试窗口**：刚重建会话时 WS 还在握手中，第一次问大概率
    /// 得到「正在连接」。给一点耐心，比让用户看到"连不上"然后又神奇恢复要好。
    async fn probe(&self, budget: Duration) -> Probe {
        let Some(session) = self.host.session().await else {
            return Probe {
                ok: false,
                agent: None,
                detail: self
                    .host
                    .settings()
                    .await
                    .missing()
                    .unwrap_or("MCP 会话尚未建立")
                    .to_string(),
            };
        };

        let deadline = Instant::now() + budget;
        loop {
            match session.call_tool("team_whoami", None).await {
                Ok(result) if !result.is_error.unwrap_or(false) => {
                    let text = render_text(&result);
                    return Probe {
                        ok: true,
                        agent: first_line(&text),
                        detail: text,
                    };
                }
                Ok(result) => {
                    let text = render_text(&result);
                    if Instant::now() >= deadline {
                        return Probe {
                            ok: false,
                            agent: None,
                            detail: text,
                        };
                    }
                }
                Err(error) => {
                    if Instant::now() >= deadline {
                        return Probe {
                            ok: false,
                            agent: None,
                            detail: error,
                        };
                    }
                }
            }
            tokio::time::sleep(PROBE_INTERVAL).await;
        }
    }
}

#[async_trait]
impl ModuleHandler for EchoTeamModule {
    fn contributions(&self) -> Vec<Contribution> {
        let mut contributions: Vec<Contribution> = echoteam_mcp::tools::all()
            .into_iter()
            .map(|tool| Contribution::Custom {
                kind: "echo-agent.tool".to_string(),
                name: tool.name.to_string(),
                payload: json!({
                    "name": tool.name,
                    "description": tool.description.clone().unwrap_or_default(),
                    "parameters": tool.input_schema.as_ref().clone(),
                    // category = "module"：宿主据此把工具归到"模块提供"一类，
                    // 与内置工具分开显示；package 用于包级启停。
                    "category": "module",
                    "package": MODULE_ID,
                }),
            })
            .collect();

        // 提示词 → 文本块贡献。正文在 `invoke` 里现取，装配时才读到最新一版。
        for (order, prompt) in echoteam_mcp::prompts::TEMPLATES.iter().enumerate() {
            contributions.push(Contribution::Text(TextBlockContribution {
                key: text_key(prompt.name),
                label: prompt.description.to_string(),
                order: 1000 + order as i32,
            }));
        }

        // 面板命令域：设置读写 + 连接状态。
        contributions.push(Contribution::Command(CommandContribution {
            name: SETTINGS_METHOD.to_string(),
            description: "Team 连接设置（get / set / status）".to_string(),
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
            return self.invoke_prompt(prompt).await;
        }
        self.invoke_tool(name, &req.payload).await
    }
}

impl EchoTeamModule {
    /// 工具调用：参数原样交给 MCP，结果取文本块内容。
    async fn invoke_tool(&self, name: &str, payload: &Value) -> InvokeOutcome {
        let Some(session) = self.host.session().await else {
            // 没配置 / 没连上：明确说原因，不要把"配置问题"伪装成"调用失败"。
            let reason = self
                .host
                .settings()
                .await
                .missing()
                .unwrap_or("MCP 会话尚未建立")
                .to_string();
            return InvokeOutcome::Error {
                code: "not_configured".to_string(),
                message: reason,
            };
        };

        let arguments = match payload {
            Value::Object(map) if !map.is_empty() => Some(map.clone()),
            _ => None,
        };
        match session.call_tool(name, arguments).await {
            Ok(result) => {
                let text = render_text(&result);
                if result.is_error.unwrap_or(false) {
                    InvokeOutcome::Error {
                        code: "tool_error".to_string(),
                        message: text,
                    }
                } else {
                    InvokeOutcome::ok(text)
                }
            }
            Err(error) => InvokeOutcome::Error {
                code: "mcp_failed".to_string(),
                message: error,
            },
        }
    }

    /// 提示词正文：装配时现取，改一次模板不必重装模块。
    async fn invoke_prompt(&self, name: &str) -> InvokeOutcome {
        let Some(session) = self.host.session().await else {
            // 提示词是"锦上添花"：没连上时给空文本，不要让整个提示词装配失败。
            return InvokeOutcome::ok(String::new());
        };
        match session.get_prompt(name).await {
            Ok(result) => InvokeOutcome::ok(prompt_text(&result)),
            Err(error) => {
                tracing::warn!(%name, %error, "提示词取用失败");
                InvokeOutcome::ok(String::new())
            }
        }
    }
}

/// 文本块键。
pub fn text_key(prompt_name: &str) -> String {
    format!("{TEXT_KEY_PREFIX}{prompt_name}")
}

/// 取文本的第一行（`whoami` 的第一行就是身份）。
fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// 令牌遮罩：保留前 6 位与后 4 位，中间用省略号。
fn mask_token(token: &str) -> String {
    let token = token.trim();
    if token.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 12 {
        return "•".repeat(chars.len());
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

/// MCP 工具结果 → 纯文本（Core 的工具结果是一段文本）。
fn render_text(result: &rmcp::model::CallToolResult) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in &result.content {
        if let Some(text) = block.as_text() {
            parts.push(text.text.clone());
        }
    }
    if parts.is_empty() {
        // 结构化结果没有文本块时退化成 JSON，总比空字符串有用
        match &result.structured_content {
            Some(value) => return value.to_string(),
            None => return String::new(),
        }
    }
    parts.join("\n")
}

/// MCP 提示词结果 → 纯文本。
fn prompt_text(result: &rmcp::model::GetPromptResult) -> String {
    result
        .messages
        .iter()
        .filter_map(|message| message.content.as_text().map(|text| text.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 把 JSON 参数��成 MCP 期望的 `JsonObject`（`set` 之外的地方用不到，留着给测试）。
#[allow(dead_code)]
fn as_object(value: &Value) -> Option<JsonObject> {
    match value {
        Value::Object(map) => Some(map.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 工具名唯一且都带说明() {
        let tools = echoteam_mcp::tools::all();
        let mut seen = std::collections::BTreeSet::new();
        for tool in &tools {
            assert!(seen.insert(tool.name.to_string()), "重名：{}", tool.name);
            assert!(
                tool.description.as_ref().is_some_and(|d| !d.trim().is_empty()),
                "{} 缺说明",
                tool.name
            );
        }
    }

    #[test]
    fn 令牌遮罩不泄漏原文() {
        assert_eq!(mask_token(""), "");
        assert_eq!(mask_token("short"), "•••••");
        let masked = mask_token("atk_1234567890abcdef");
        assert!(masked.starts_with("atk_12"));
        assert!(masked.ends_with("cdef"));
        assert!(!masked.contains("7890"), "遮罩里不该出现中段：{masked}");
    }

    #[test]
    fn 文本块键带模块前缀() {
        assert_eq!(
            text_key("reply_etiquette"),
            "echo-agent.echo-team:prompt:reply_etiquette"
        );
    }
}

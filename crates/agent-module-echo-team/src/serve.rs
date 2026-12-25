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

use std::sync::Mutex;
use std::time::Duration;

use echo_module_sdk::echo_module_api::{
    CommandContribution, Contribution, ModuleManifestClaim, TextBlockContribution,
};
use echo_module_sdk::{
    async_trait, HostCallError, HostClient, InvokeOutcome, InvokeRequest, ModuleHandler,
};
use echo_team_mcp::client::{Client, LinkHandle};
use echo_team_mcp::server::TeamServer;
use echo_team_mcp::config::{self, Config};
use echo_team_mcp::status;
use echoteam_domain::protocol::{AgentOutbound, AgentTask, TriggerKind};
use serde_json::{json, Value};

/// 默认档的模块 id（`modules.toml` 的 `id` 应与它一致）。
///
/// 具名档（`ECHOTEAM_PROFILE=<p>`）的模块 id 是 `echo-agent.echo-team.<p>`，
/// 见 [`ModuleIdentity::for_profile`]。
pub const MODULE_ID: &str = "echo-agent.echo-team";

/// 面板命令域的名字（面板经 `InvokeModuleOp` 点名它）。
/// 所有档共用同一个方法名——Core 的 `InvokeModuleOp` 按模块 id 精确路由。
pub const SETTINGS_METHOD: &str = "echo-team.settings";

/// 默认档的提示词文本块键前缀（`<module_id>:prompt:`；具名档换成自己的模块 id）。
pub const TEXT_KEY_PREFIX: &str = "echo-agent.echo-team:prompt:";

/// 面板 UI bundle 的站点相对路径（Panel 静态目录下的位置）。
///
/// 与 Core 的约定一致：`panel-extensions/<扩展 id>/index.js`，扩展 id 就是
/// 模块 id（同一份代码的两个名字在这里必须是同一个字符串）。
pub const PANEL_UI_BUNDLE: &str = "panel-extensions/echo-agent.echo-team/index.js";

/// 面板 UI 的契约版本（Panel 侧 `localSdkVersion()` 比对的就是它）。
pub const PANEL_UI_SDK_VERSION: &str = "1";

// ─────────────────────────── 实例 / hook ───────────────────────────

/// Core 的模块实例名（= 实例贡献的 `Custom.name`，也是 Core 寻址的 instance 名）。
/// 与平台名同值：默认实例，不产生会话的 `@account` 后缀。
pub const INSTANCE_NAME: &str = "echoteam";
/// 平台标识。hook 信封 `<echoteam_message_hook>`、SessionKey.platform、
/// 以及 `IncomingMessage.platform` 都取它。
pub const INSTANCE_PLATFORM: &str = "echoteam";
/// Core 的「模块实例」贡献分类。
pub const INSTANCE_KIND: &str = "echo-agent.instance";
/// Core 的模块实例宿主服务名（`HostCall.service`）。
const CORE_API_SERVICE: &str = "core_api";
/// 实例归属人格的缺省值（没设 `ECHOTEAM_PERSONA` 时用它，保持旧部署不变）。
pub const DEFAULT_PERSONA: &str = "Alice";
/// 实例归属人格的环境变量（每个 `[[module]]` 条目可以指到不同人格）。
pub const PERSONA_ENV: &str = "ECHOTEAM_PERSONA";

/// 模块的「身份」：一个 `[[module]]` 条目 = 一个 EchoTeam Agent 身份。
///
/// 默认档（`ECHOTEAM_PROFILE` 未设置 / 空）与旧部署**一字不差**：
///   `module_id = echo-agent.echo-team`、`instance = echoteam`、
///   persona 缺省 `Alice`、配置在 `echoteam/agent.json`。
///
/// 具名档（`ECHOTEAM_PROFILE=coder-002`）是并存的另一个身份：
///   - `module_id = echo-agent.echo-team.coder-002`（须与 modules.toml 的 `id` 一致）
///   - `instance  = echoteam-coder-002`（Core 用它做会话的 `account` 维度，
///     与控制台 tool 的 `account` 寻址；与默认实例的会话互不串）
///   - `persona`  = `ECHOTEAM_PERSONA`（未设 = `Alice`）
///   - 配置/状态在 `echoteam/profiles/coder-002/{agent,status}.json`（互不覆盖）
///
/// 多个身份 = 多个 `[[module]]` 条目（同一个二进制、不同 env），各起一个进程、
/// 各持一条 WS 连接、各写各的配置与状态——进程级隔离，互不挤占。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleIdentity {
    /// 配置档名（空 = 默认档）。
    pub profile: String,
    /// 模块 id：manifest claim / 文本块键前缀 / 工具包标签都用它。
    pub module_id: String,
    /// Core 模块实例名（实例贡献的 `name`）。
    pub instance: String,
    /// 实例归属人格（`InstanceContribution.persona`）。
    pub persona: String,
}

impl ModuleIdentity {
    /// 按档名构造身份（`persona = None` → 用缺省人格）。
    pub fn for_profile(profile: &str, persona: Option<&str>) -> Self {
        let profile = config::normalize_profile(profile);
        let module_id = if profile.is_empty() {
            MODULE_ID.to_string()
        } else {
            format!("{MODULE_ID}.{profile}")
        };
        let instance = if profile.is_empty() {
            INSTANCE_NAME.to_string()
        } else {
            format!("{INSTANCE_NAME}-{profile}")
        };
        let persona = persona
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_PERSONA)
            .to_string();
        Self {
            profile,
            module_id,
            instance,
            persona,
        }
    }

    /// 读环境变量：`ECHOTEAM_PROFILE` 与 `ECHOTEAM_PERSONA`。
    pub fn from_env() -> Self {
        let profile = config::profile();
        let persona = std::env::var(PERSONA_ENV).ok();
        Self::for_profile(&profile, persona.as_deref())
    }

    /// 面板上显示的模块/实例名（默认档就是 `EchoTeam`）。
    pub fn display_name(&self) -> String {
        if self.profile.is_empty() {
            "EchoTeam".to_string()
        } else {
            format!("EchoTeam（{}）", self.profile)
        }
    }
}

/// 保存后等状态刷新多久。
///
/// `echo-team-mcp` 每秒轮询一次设置文件，写状态又是每 2 秒一次。所以"点保存
/// → 看到连上没有"最快也要一秒多。这里等 2.5 秒：够走完两轮，又不至于让面板
/// 转圈转得让人以为卡死。
const SETTLE_BUDGET: Duration = Duration::from_millis(2500);
/// 轮询状态的间隔。
const SETTLE_INTERVAL: Duration = Duration::from_millis(250);

/// 模块本体。
///
/// **设置仍然无状态**：设置/状态文件照旧每次读盘（它们是和 `echo-team-mcp`
/// 共享的真值）。本轮新增的是**与 Team 的连接**：从 Core 的「MCP 工具」那条
/// 路换成「模块实例 + hook」之后，连接和 `core_api.submit_input` 的调用方必须
/// 在同一进程里（`submit_input` 只认注册了实例贡献的模块进程）。
///
/// *连接* 只此一份（同一个 agent 服务端只保留最后一条连接）；`echo-team-mcp`
/// 的 MCP server 二进制仍在，供第三方宿主用，但不再由 `agent-module-mcp` 拉起。
pub struct EchoTeamModule {
    /// 本进程的 EchoTeam 身份（由 `ECHOTEAM_PROFILE` / `ECHOTEAM_PERSONA` 决定）。
    identity: ModuleIdentity,
    /// 与 Team 的 WebSocket 连接。
    client: Client,
    /// Core 的宿主服务客户端（`on_ready` 交付）。`None` = 还没握手完。
    host: Mutex<Option<HostClient>>,
    /// 连接监督循环的句柄——drop 即关连接，所以必须存着。
    link: Mutex<Option<LinkHandle>>,
}

impl EchoTeamModule {
    pub fn new() -> Self {
        Self::with_identity(ModuleIdentity::from_env())
    }

    /// 指定身份构造（测试用；生产走 [`Self::new`] 的 env 推导）。
    pub fn with_identity(identity: ModuleIdentity) -> Self {
        Self {
            identity,
            client: Client::new(Config::load()),
            host: Mutex::new(None),
            link: Mutex::new(None),
        }
    }

    /// 本进程身份（`contributions` / `invoke` 里的名字都以它为准）。
    pub fn identity(&self) -> &ModuleIdentity {
        &self.identity
    }

    /// 面板命令域：`get` / `set` / `status`。
    async fn invoke_settings(&self, payload: &Value) -> InvokeOutcome {
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("get");
        match action {
            "get" => InvokeOutcome::data(snapshot(&self.identity)),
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

        // 等一下再读状态：模块是轮询发现改动的（不是被通知），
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
                format!("设置已保存，{}", missing_status_reason()),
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
        // 键前缀带模块 id：多个身份（多个模块条目）各自一套键，互不覆盖。
        for (order, template) in echo_team_mcp::prompts::TEMPLATES.iter().enumerate() {
            contributions.push(Contribution::Text(TextBlockContribution {
                key: text_key(&self.identity.module_id, template.name),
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
        // 只有默认档登记——面板扩展按 id `echo-agent.echo-team` 加载一份；
        // 具名档的面板配置由同一张卡片（默认档的模块）代管：卡片按模块 id
        // 找到每个 EchoTeam 模块并调用它自己的 `echo-team.settings`。
        if self.identity.profile.is_empty() {
            contributions.push(Contribution::Custom {
                kind: "panel_ui".to_string(),
                name: MODULE_ID.to_string(),
                payload: json!({
                    "name": "EchoTeam",
                    "bundle": PANEL_UI_BUNDLE,
                    "sdk_version": PANEL_UI_SDK_VERSION,
                }),
            });
        }

        // 模块实例：Core 的 hook 入口（`core_api.submit_input`）只认注册了
        // 实例贡献的模块进程。不给这条贡献，模块再能连 Team 也起不了 turn。
        contributions.push(instance_contribution(&self.identity));

        contributions
    }

    async fn on_ready(&self, host: HostClient) {
        if let Ok(mut slot) = self.host.lock() {
            *slot = Some(host.clone());
        }
        // 连接：启动后台监督循环（连不上会退避重连，不阻塞握手）。
        if let Ok(mut slot) = self.link.lock() {
            *slot = Some(self.client.spawn());
        }
        // 面板改了设置（agent.json）→ 自己发现并重连
        echo_team_mcp::runtime::watch_config(self.client.clone());
        // 状态心跳（面板卡片读它）——以前是 echo-team-mcp 写的，现在归本进程
        echo_team_mcp::runtime::publish_status(self.client.clone());
        // 入站泵：Team 的 AgentTask → core_api.submit_input → AgentMessageHook
        spawn_inbound_pump(self.client.clone(), host, self.identity.instance.clone());
    }

    fn manifest_claim(&self) -> Option<ModuleManifestClaim> {
        Some(
            ModuleManifestClaim::new(self.identity.module_id.as_str(), "tool")
                .with_name(self.identity.display_name())
                .with_package(self.identity.module_id.as_str()),
        )
    }

    async fn invoke(&self, req: InvokeRequest) -> InvokeOutcome {
        let name = req.contribution.as_str();
        if name == SETTINGS_METHOD {
            return self.invoke_settings(&req.payload).await;
        }
        let prompt_prefix = format!("{}:prompt:", self.identity.module_id);
        if let Some(prompt) = name.strip_prefix(&prompt_prefix) {
            // 提示词正文：同一个常量源，取不到就给空串（装配不该因此失败）
            return InvokeOutcome::ok(
                echo_team_mcp::prompts::body(prompt).unwrap_or_default(),
            );
        }
        // 实例 op：Core 以 `<instance>:<op>` 寻址（`custom` 是统一入口，
        // 工具调用和生命周期 op 都从这里进来）。
        if let Some(op) = instance_op(&self.identity, name) {
            return self.invoke_instance(op, &req.payload).await;
        }
        InvokeOutcome::Error {
            code: "unknown_contribution".to_string(),
            message: format!("no such contribution: {name}"),
        }
    }
}

/// `<instance>:<op>` 里的 `<op>`；不是本实例的贡献就返回 `None`。
fn instance_op<'a>(identity: &ModuleIdentity, contribution: &'a str) -> Option<&'a str> {
    contribution
        .strip_prefix(&identity.instance)
        .and_then(|rest| rest.strip_prefix(':'))
}

/// 模块实例贡献：Core 侧据此把本模块注册成一个「平台实例」——
/// 有了它才有 inbound 队列、才能 `core_api.submit_input` 起 turn。
///
/// `tools` 来自 `echo_team_mcp::tools::instance_decls`（与 MCP 同一份 schema）。
/// `package` 用模块 id `echo-agent.echo-team`：persona 的 `enabled_modules`
/// 白名单里有它（Alice / EchoCode / base 都写了这条），换成
/// `echo-agent.instance.echoteam` 反而没人列 → 会被模块门控摘掉工具。
fn instance_contribution(identity: &ModuleIdentity) -> Contribution {
    Contribution::Custom {
        kind: INSTANCE_KIND.to_string(),
        name: identity.instance.clone(),
        payload: json!({
            "name": identity.instance,
            // 平台标识**保持 echoteam 不变**：hook 信封 `<echoteam_message_hook>`、
            // 提示词与 SessionKey.platform 都按它；实例名不同时 Core 会用
            // `account` 维度把会话分开（`…@echoteam-<profile>`），不必换平台。
            "platform": INSTANCE_PLATFORM,
            "display_name": identity.display_name(),
            // 归属人格：Core 在 `[instances.<platform>.instances]` 里找不到
            // 这个实例名时按它归属（`InstanceContribution.persona`）。
            // 不写的话会落到「平台默认人格」——那不是我们要的。
            "persona": identity.persona,
            "tools": echo_team_mcp::tools::instance_decls(&identity.module_id),
        }),
    }
}

impl EchoTeamModule {
    /// 实例 op：`start` / `stop` 是 Core 的生命周期调用（连接常驻，回 ok 即可），
    /// `custom` 是统一入口——工具调用（`method` = 工具名）与将来的管理面方法
    /// 都从这里进。
    async fn invoke_instance(&self, op: &str, payload: &Value) -> InvokeOutcome {
        match op {
            "start" | "stop" => InvokeOutcome::data(json!({"ok": true})),
            "custom" => {
                let method = payload
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !echo_team_mcp::tools::instance_tool_allowed(method) {
                    return InvokeOutcome::Error {
                        code: "unknown_tool".to_string(),
                        message: format!("未知工具「{method}」"),
                    };
                }
                let args = payload.get("payload").and_then(Value::as_object).cloned();
                let server = TeamServer::new(self.client.clone());
                match server.invoke_tool(method, &args).await {
                    Ok(text) => InvokeOutcome::data(Value::String(text)),
                    Err(message) => InvokeOutcome::Error {
                        code: "tool_failed".to_string(),
                        message,
                    },
                }
            }
            other => InvokeOutcome::Error {
                code: "unknown_op".to_string(),
                message: format!("未知实例 op「{other}」"),
            },
        }
    }
}

// ─────────────────────────── 入站泵（hook） ───────────────────────────

/// 盯住 Team 的下行事件：收到 `Task` 就 `core_api.submit_input` 起一轮 turn。
///
/// 这就是 QQ 那条 `AgentMessageHook` 路径在 EchoTeam 上的等价物：Core 的
/// `core_api.submit_input` → 每实例串行 worker → `AgentMessageHook`。
/// 没有这一棒，`@alice` 只会被服务端派成一个"任务"，永远没人接。
fn spawn_inbound_pump(client: Client, host: HostClient, instance: String) {
    tokio::spawn(async move {
        loop {
            let event = match client.next_event(Duration::from_secs(1)).await {
                Ok(Some(event)) => event,
                Ok(None) => continue,
                Err(error) => {
                    // 事件通道关闭只发生在进程退出时；睡一下别空转。
                    tracing::debug!(%error, "事件通道已关闭");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
            };
            if let AgentOutbound::Task { task } = event {
                submit_task(&client, &host, &task, &instance).await;
            }
        }
    });
}

/// 把一个 `AgentTask` 通过 `core_api.submit_input` 交给 Core。
///
/// 反压（有界队列满）时小步退避重试：和 QQ 的 HostBridge 同一套做法。
/// 重试耗尽只记日志——任务丢了总比把泵卡死强（下一轮触发还会来）。
async fn submit_task(client: &Client, host: &HostClient, task: &AgentTask, instance: &str) {
    let wire = task_to_wire(client, host, task, instance).await;
    let payload = json!({ "message": wire });
    let mut backoff = Duration::from_millis(100);
    for attempt in 0..3 {
        match host.call(CORE_API_SERVICE, "submit_input", payload.clone()).await {
            Ok(_) => {
                tracing::info!(
                    task = %task.task_id,
                    channel = %task.channel.id,
                    "任务已交给 Core（submit_input）"
                );
                return;
            }
            Err(HostCallError::Service { code, .. })
                if code == "backpressure" && attempt < 2 =>
            {
                tokio::time::sleep(backoff).await;
                backoff *= 2;
            }
            Err(error) => {
                tracing::warn!(task = %task.task_id, %error, "submit_input 失败，任务丢弃");
                return;
            }
        }
    }
    tracing::warn!(task = %task.task_id, "submit_input 队列一直满，任务丢弃");
}

/// `AgentTask` → Core 的 `IncomingMessage` 线格式（`submit_input` 的 `message`）。
///
/// - `channel` 一律按 group 形态：Team 的频道（含单聊频道）都有自己的 id，
///   `scope_id` 要能落到频道上；只给 dm 形态会让所有单聊挤进同一个空 scope_id。
/// - `content` 用服务端给的 `task.instruction`（已含"谁在哪儿 @ 了你"、触发消息
///   正文与附件清单）。
/// - `images` / `files` 来自触发消息里的附件块：图片下载后进 Core 媒体库
///   （`/media/<id>` 引用，视觉模型能看），文件落盘给绝对路径（模型可读）。
///   下载失败只在对应 `files` 条目里带 `error`，不拦整条消息。
/// - `metadata` 带 task_id / channel_id / message_id / turn_index：
///   模型按传输技能里说的，用它们拼 `team_send_message` 的参数。
async fn task_to_wire(
    client: &Client,
    host: &HostClient,
    task: &AgentTask,
    instance: &str,
) -> Value {
    let trigger = &task.trigger;
    let sender_id = trigger.message.sender_id.clone();
    // 把 sender_id 换成一个可读的名字（换不到就留空，不影响别的字段）。
    let members = client
        .request_members(Some(task.channel.id.clone()))
        .await
        .unwrap_or_default();
    let sender_name = members
        .iter()
        .find(|m| m.id == sender_id)
        .map(|m| m.display_name.clone())
        .unwrap_or_default();
    let trigger_kind = match trigger.kind {
        TriggerKind::Mention => "mention",
        TriggerKind::Dm => "dm",
        TriggerKind::Proactive => "proactive",
        TriggerKind::Manual => "manual",
    };
    // 入站附件：图片进 Core 媒体库（`images`），所有附件落盘进 `files`。
    let config = client.config().await;
    let (images, files) = match crate::media::http_origin(&config.url) {
        Some(origin) => {
            crate::media::prepare_attachments(host, &origin, &config.token, &trigger.message.blocks)
                .await
        }
        None => (Vec::new(), Vec::new()),
    };
    json!({
        // 本进程的实例名（默认 `echoteam`；具名档 `echoteam-<profile>`）：
        // Core 的 `submit_input` 按它路由到该实例的入站队列与归属人格。
        "instance": instance,
        "platform": INSTANCE_PLATFORM,
        "user_id": sender_id,
        "user_name": sender_name,
        "channel": {"type": "group", "group_id": task.channel.id},
        "group_name": task.channel.name,
        "content": task.instruction,
        "timestamp": trigger.message.created_at / 1000,
        "at_me": trigger.kind == TriggerKind::Mention,
        "images": images,
        "files": files,
        "metadata": {
            "task_id": task.task_id,
            "channel_id": task.channel.id,
            "channel_name": task.channel.name,
            "message_id": trigger.message.id,
            "message_seq": trigger.message.seq,
            "turn_index": task.turn_index,
            "trigger_kind": trigger_kind,
            "history_len": task.history.len(),
            "thread_len": task.thread.len(),
        },
    })
}

// ─────────────────────────── 快照 ───────────────────────────

/// 设置 + 连接状态的快照（不回传明文令牌）。
///
/// 带上 `profile` / `module_id` / `instance` / `persona`：面板卡片按模块 id
/// 找到每个身份后，靠这几个字段展示「这是哪个档、归哪个人格」。
fn snapshot(identity: &ModuleIdentity) -> Value {
    let config = Config::load();
    let mut view = status_view();
    if let Some(object) = view.as_object_mut() {
        object.insert("profile".to_string(), json!(identity.profile));
        object.insert("module_id".to_string(), json!(identity.module_id));
        object.insert("instance".to_string(), json!(identity.instance));
        object.insert("persona".to_string(), json!(identity.persona));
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

/// 连接状态视图（来自模块写的心跳文件）。
fn status_view() -> Value {
    let config = Config::load();
    fresh_status_view(&config.url).unwrap_or_else(|| {
        json!({
            "connected": false,
            "detail": missing_status_reason(),
            "agent": Value::Null,
        })
    })
}

/// 读一份**新鲜且属于当前地址**的状态。
///
/// 地址不匹配时要当作"还没连上"：用户刚把地址从 A 改成 B，模块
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
fn missing_status_reason() -> String {
    format!(
        "暂未收到当前地址的连接状态，请检查 EchoTeam 模块日志。状态文件：{}",
        status::path().display()
    )
}

/// 文本块键：`<module_id>:prompt:<name>`（默认档 module id = `echo-agent.echo-team`）。
pub fn text_key(module_id: &str, prompt_name: &str) -> String {
    format!("{module_id}:prompt:{prompt_name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_identity() -> ModuleIdentity {
        ModuleIdentity::for_profile("", None)
    }

    fn named_identity() -> ModuleIdentity {
        ModuleIdentity::for_profile("coder-002", Some("Coder-002"))
    }

    #[test]
    fn 文本块键带模块前缀() {
        assert_eq!(
            text_key("echo-agent.echo-team", "reply_etiquette"),
            "echo-agent.echo-team:prompt:reply_etiquette"
        );
        assert_eq!(
            text_key("echo-agent.echo-team.coder-002", "reply_etiquette"),
            "echo-agent.echo-team.coder-002:prompt:reply_etiquette"
        );
    }

    #[test]
    fn 默认档的身份与旧部署一字不差() {
        let identity = default_identity();
        assert_eq!(identity.profile, "");
        assert_eq!(identity.module_id, "echo-agent.echo-team");
        assert_eq!(identity.instance, "echoteam");
        assert_eq!(identity.persona, "Alice");
        assert_eq!(identity.display_name(), "EchoTeam");
    }

    #[test]
    fn 具名档的身份派生自档名且互不覆盖() {
        let identity = named_identity();
        assert_eq!(identity.module_id, "echo-agent.echo-team.coder-002");
        assert_eq!(identity.instance, "echoteam-coder-002");
        assert_eq!(identity.persona, "Coder-002");
        assert_eq!(identity.display_name(), "EchoTeam（coder-002）");
        // 没写 persona：缺省仍是 Alice（不会出现空人格）
        assert_eq!(ModuleIdentity::for_profile("coder-002", None).persona, "Alice");
        // 档名先规整（空格/大写归一）
        let odd = ModuleIdentity::for_profile(" Coder 002 ", Some(""));
        assert_eq!(odd.profile, "coder-002");
        assert_eq!(odd.persona, "Alice");
        // 与默认档完全不同名
        assert_ne!(identity.module_id, default_identity().module_id);
        assert_ne!(identity.instance, default_identity().instance);
    }

    #[test]
    fn 贡献清单里没有工具_工具归_mcp() {
        let contributions = EchoTeamModule::with_identity(default_identity()).contributions();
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
        let contributions = EchoTeamModule::with_identity(default_identity()).contributions();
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
    fn 具名档只贡献自己的提示词_不重复登记面板_ui() {
        let contributions = EchoTeamModule::with_identity(named_identity()).contributions();
        let panels = contributions
            .iter()
            .filter(|c| matches!(c, Contribution::Custom { kind, .. } if kind == "panel_ui"))
            .count();
        assert_eq!(panels, 0, "面板扩展只由默认档登记一份");
        let keys: Vec<String> = contributions
            .iter()
            .filter_map(|c| match c {
                Contribution::Text(block) => Some(block.key.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(keys.len(), echo_team_mcp::prompts::TEMPLATES.len());
        assert!(
            keys.iter()
                .all(|key| key.starts_with("echo-agent.echo-team.coder-002:prompt:")),
            "{keys:?}"
        );
    }

    #[test]
    fn 实例贡献带六个工具且平台名是_echoteam() {
        match instance_contribution(&default_identity()) {
            Contribution::Custom { kind, name, payload } => {
                assert_eq!(kind, INSTANCE_KIND);
                assert_eq!(name, INSTANCE_NAME);
                assert_eq!(payload["name"], INSTANCE_NAME);
                assert_eq!(payload["platform"], INSTANCE_PLATFORM);
                let tools = payload["tools"].as_array().expect("tools array");
                assert_eq!(tools.len(), 6, "实例工具 6 个（wait_events 不进实例侧）");
                assert!(
                    tools.iter().any(|t| t["name"] == "team_send_message"),
                    "必须有发消息工具"
                );
                assert!(
                    tools.iter().any(|t| t["name"] == "team_send_file"),
                    "必须有发图片 / 文件工具"
                );
            }
            other => panic!("实例贡献必须是 Custom：{other:?}"),
        }
    }

    #[test]
    fn 具名档的实例贡献用自己的实例名人格与工具包() {
        match instance_contribution(&named_identity()) {
            Contribution::Custom { kind, name, payload } => {
                assert_eq!(kind, INSTANCE_KIND);
                assert_eq!(name, "echoteam-coder-002");
                assert_eq!(payload["name"], "echoteam-coder-002");
                // 平台仍是 echoteam（hook 信封、会话 platform 不变；隔离靠 account 维度）
                assert_eq!(payload["platform"], INSTANCE_PLATFORM);
                assert_eq!(payload["persona"], "Coder-002");
                assert_eq!(payload["display_name"], "EchoTeam（coder-002）");
                let tools = payload["tools"].as_array().expect("tools array");
                assert_eq!(tools.len(), 6);
                assert!(
                    tools
                        .iter()
                        .all(|t| t["package"] == "echo-agent.echo-team.coder-002"),
                    "工具包标签跟着具名模块 id：{tools:?}"
                );
            }
            other => panic!("实例贡献必须是 Custom：{other:?}"),
        }
    }

    #[test]
    fn 实例_op_只认本实例前缀() {
        let identity = default_identity();
        assert_eq!(instance_op(&identity, "echoteam:custom"), Some("custom"));
        assert_eq!(instance_op(&identity, "echoteam:start"), Some("start"));
        assert_eq!(instance_op(&identity, "echo-team.settings"), None);
        assert_eq!(instance_op(&identity, "echo-agent.echo-team:prompt:x"), None);

        let named = named_identity();
        assert_eq!(
            instance_op(&named, "echoteam-coder-002:custom"),
            Some("custom")
        );
        assert_eq!(instance_op(&named, "echoteam:custom"), None);
        assert_eq!(instance_op(&identity, "echoteam-coder-002:custom"), None);
    }

    #[test]
    fn manifest_claim_用本进程模块_id_与包名() {
        let identity = named_identity();
        let module = EchoTeamModule::with_identity(identity.clone());
        let claim = module.manifest_claim().expect("manifest claim");
        assert_eq!(claim.id, "echo-agent.echo-team.coder-002");
        assert_eq!(claim.kind, "tool");
        assert_eq!(claim.name, "EchoTeam（coder-002）");
        assert_eq!(claim.package.as_deref(), Some("echo-agent.echo-team.coder-002"));
    }

    #[test]
    fn 地址不匹配的旧状态视为未知() {
        // 构造一个"状态属于别的地址"的场景无法直接注入（函数读文件），
        // 但这条语义靠 `fresh_status_view` 的 `status.url != url` 保证：
        // 这里用空地址验证"读不到新鲜状态时返回 None"。
        assert!(fresh_status_view("ws://definitely-not-configured/ws/agent").is_none());
    }
}

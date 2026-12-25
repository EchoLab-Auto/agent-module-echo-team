//! MCP 服务端实现：`list_tools` 返回静态表，`call_tool` 分发到 Team 客户端。
//!
//! # 错误分两层
//!
//! - **协议错误**（`Err(McpError)`）只用于"这个请求根本没法路由"：未知工具名。
//! - **工具错误**（`Ok(CallToolResult::error(...))`）用于其余全部失败：没连上、
//!   超时、不是频道成员。原因只有一个——MCP 客户端会把协议错误渲染成
//!   「Tool result missing due to internal error」，模型看见的是这句废话，
//!   而不是「你不在这个频道里」。排查信息必须走工具错误这一层。

use std::time::Duration;

use echoteam_domain::model::{Block, Channel, ChannelKind, Member, Message, Presence};
use echoteam_domain::protocol::{AgentOutbound, TriggerKind};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, Implementation, JsonObject, ListPromptsResult,
    ListToolsResult, PromptsCapability, ServerCapabilities, ServerConfig, ToolsCapability,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer};

use crate::client::{Client, LinkState};
use crate::prompts;
use crate::tools;

/// `team_read_messages` 的缺省条数。
const DEFAULT_LIMIT: usize = 30;

pub struct TeamServer {
    client: Client,
}

impl TeamServer {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

impl ServerHandler for TeamServer {
    fn get_info(&self) -> ServerConfig {
        // `ServerCapabilities` 是 non_exhaustive：只能用 Default + 字段赋值
        let mut capabilities = ServerCapabilities::default();
        capabilities.tools = Some(ToolsCapability::default());
        // 提示词与工具同源：都是「服务端知道、客户端不该硬编码」的知识
        capabilities.prompts = Some(PromptsCapability::default());
        let mut info = ServerConfig::new(capabilities);
        let mut implementation = Implementation::default();
        implementation.name = crate::SERVER_NAME.to_string();
        implementation.version = crate::SERVER_VERSION.to_string();
        info.server_info = implementation;
        info.instructions = Some(
            "EchoTeam 的频道读写工具。第一次用先调 team_whoami 确认身份与可见频道；\
             收到任务后按 task.history 给的上下文作答，用 team_send_message 回复。"
                .to_string(),
        );
        info
    }

    async fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        // 静态返回，不碰网络：等连接就绪再答会让 5 秒的宿主握手超时（见 tools.rs）
        Ok(ListToolsResult {
            tools: tools::all(),
            ..Default::default()
        })
    }

    async fn list_prompts(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult {
            prompts: prompts::list(),
            ..Default::default()
        })
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        prompts::get(&request.name)
            .map(GetPromptResponse::from)
            .ok_or_else(|| {
                McpError::invalid_params(format!("没有名为「{}」的提示词", request.name), None)
            })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.as_ref();
        let args = request.arguments;

        if !TeamServer::tool_exists(name) {
            // 唯一走协议错误的路径：名字都不认识，没法路由
            return Err(McpError::invalid_params(
                format!("未知工具「{name}」；可用：team_whoami / team_list_channels / team_list_members / team_read_messages / team_send_message / team_send_file / team_wait_events"),
                None,
            ));
        }

        let outcome = self.invoke_tool(name, &args).await;
        let result = match outcome {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

// ─────────────────────────── 工具调用的唯一实现 ───────────────────────────

impl TeamServer {
    /// 这个工具名认不认识。
    pub fn tool_exists(name: &str) -> bool {
        matches!(
            name,
            "team_whoami"
                | "team_list_channels"
                | "team_list_members"
                | "team_read_messages"
                | "team_send_message"
                | "team_send_file"
                | "team_wait_events"
        )
    }

    /// 执行一个工具。
    ///
    /// **唯一实现**：MCP 的 `call_tool`（第三方宿主）与 Core 的实例工具入口
    /// （`invoke_custom`，见 `agent-module-echo-team`）都走这里。写两份的话，
    /// 漂移的表现是"同一个工具，MCP 宿主说能用、Core 里报错"——而两边看不出
    /// 差异在哪。
    ///
    /// 错误一律是工具级 `Err(String)`（不是协议错误）：模型看见的是原因本身。
    pub async fn invoke_tool(
        &self,
        name: &str,
        args: &Option<JsonObject>,
    ) -> Result<String, String> {
        match name {
            "team_whoami" => self.whoami().await,
            "team_list_channels" => self.list_channels().await,
            "team_list_members" => self.list_members(args).await,
            "team_read_messages" => self.read_messages(args).await,
            "team_send_message" => self.send_message(args).await,
            "team_send_file" => self.send_file(args).await,
            "team_wait_events" => self.wait_events(args).await,
            other => Err(format!("未知工具「{other}」")),
        }
    }
}

// ─────────────────────────── 各工具 ───────────────────────────

impl TeamServer {
    async fn whoami(&self) -> Result<String, String> {
        match self.client.state().await {
            LinkState::Ready(ready) => {
                let mut out = format!(
                    "我是 {}（@{}，id={}）\n服务端版本 {}\n可见频道 {} 个：\n",
                    ready.me.display_name,
                    ready.me.username,
                    ready.me.id,
                    ready.server_version,
                    ready.channels.len()
                );
                if ready.channels.is_empty() {
                    out.push_str("（还没有加入任何频道）\n");
                }
                for channel in &ready.channels {
                    out.push_str(&format!("- {}\n", channel_line(channel)));
                }
                Ok(out)
            }
            LinkState::Connecting => Err(format!(
                "还没连上 Team 服务端（{}）。进程会自动重连，稍后再试。",
                self.client.config().await.url
            )),
            LinkState::Down(reason) => {
                // "没配置"和"连不上"是两件事：前者用户要去填表，后者要检查网络
                // 或服务端。混成一句话会让人对着一个填好的表单怀疑人生。
                let config = self.client.config().await;
                if config.missing().is_some() {
                    Err(format!(
                        "还没配置 EchoTeam：{reason}。\n\
                         在面板侧边栏的 EchoTeam 卡片里填（或写进 {}）。",
                        crate::config::settings_path().display()
                    ))
                } else {
                    Err(format!(
                        "与 Team 服务端的连接已断开：{reason}。进程会自动重连，稍后再试。"
                    ))
                }
            }
        }
    }

    async fn list_channels(&self) -> Result<String, String> {
        let ready = self.client.ready().await?;
        if ready.channels.is_empty() {
            return Ok("当前没有可见频道。".to_string());
        }
        let mut out = format!("{} 个频道：\n", ready.channels.len());
        for channel in &ready.channels {
            out.push_str(&format!("- {}\n", channel_line(channel)));
        }
        Ok(out)
    }

    async fn list_members(&self, args: &Option<JsonObject>) -> Result<String, String> {
        let channel_id = arg_text(args, "channel_id");
        let members = self.client.request_members(channel_id.clone()).await?;
        if members.is_empty() {
            return Ok("没有成员。".to_string());
        }
        let scope = match &channel_id {
            Some(id) => format!("频道 {id} 的成员"),
            None => "工作区全部成员".to_string(),
        };
        let mut out = format!("{scope}（{} 人）：\n", members.len());
        for member in &members {
            let kind = if member.is_agent() { "Agent" } else { "人" };
            let presence = match member.presence {
                Presence::Online => "在线",
                Presence::Away => "离开",
                Presence::Busy => "忙",
                Presence::Offline => "离线",
            };
            out.push_str(&format!(
                "- {} @{}（id={}）{} · {} · {}\n",
                member.display_name,
                member.username,
                member.id,
                kind,
                presence,
                role_label(member)
            ));
        }
        out.push_str("\n要 @ 某人，直接在消息正文里写 `@username`（服务端按 username 解析）。");
        Ok(out)
    }

    async fn read_messages(&self, args: &Option<JsonObject>) -> Result<String, String> {
        let channel_id = arg_text(args, "channel_id")
            .ok_or_else(|| "缺少参数 channel_id（用 team_list_channels 查）".to_string())?;
        let limit = arg_u64(args, "limit")
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, 500);
        let before_seq = arg_u64(args, "before_seq");

        let page = self
            .client
            .request_history(&channel_id, limit, before_seq)
            .await?;

        // 额外查一次成员，把 sender_id 换成人能读的名字。
        // 换不到就退回 id——多一次往返换可读性，值得。
        let members = self
            .client
            .request_members(Some(channel_id.clone()))
            .await
            .unwrap_or_default();

        if page.messages.is_empty() {
            return Ok(format!("频道 {channel_id} 里没有消息。"));
        }

        let mut out = format!(
            "频道 {channel_id} 的消息 {} 条{}：\n",
            page.messages.len(),
            if page.has_more { "（更早还有）" } else { "（已到最早）" }
        );
        for message in &page.messages {
            out.push_str(&format!(
                "\n[seq {}] {} (id={})\n{}\n",
                message.seq,
                name_of(&members, &message.sender_id),
                message.id,
                message_body(message)
            ));
        }
        if page.has_more {
            let oldest = page.messages.first().map(|m| m.seq).unwrap_or(0);
            out.push_str(&format!(
                "\n想看更早的，用 before_seq={oldest} 再调一次 team_read_messages。"
            ));
        }
        Ok(out)
    }

    async fn send_message(&self, args: &Option<JsonObject>) -> Result<String, String> {
        let channel_id = arg_text(args, "channel_id")
            .ok_or_else(|| "缺少参数 channel_id".to_string())?;
        let text = arg_text(args, "text").ok_or_else(|| "缺少参数 text".to_string())?;
        if text.trim().is_empty() {
            return Err("消息正文是空的".to_string());
        }
        let reply_to = arg_text(args, "reply_to");

        self.client
            .send_message(&channel_id, &text, reply_to.clone())
            .await?;

        // 诚实措辞：服务端不对成功回执，所以只能说"已交给连接"
        Ok(format!(
            "已把消息交给连接（频道 {channel_id}{}）。服务端不返回成功回执，\
             所以这不等于「已落库」；如果失败，之后 team_wait_events 里会出现一条 error 事件。",
            match &reply_to {
                Some(id) => format!("，回复 {id}"),
                None => String::new(),
            }
        ))
    }

    /// 发图片 / 文件：先把本机文件上传到 Team（`POST /api/attachments`），
    /// 再发一条带 `Block::Attachment` 的消息（可选附带正文与 reply_to）。
    async fn send_file(&self, args: &Option<JsonObject>) -> Result<String, String> {
        let channel_id = arg_text(args, "channel_id")
            .ok_or_else(|| "缺少参数 channel_id".to_string())?;
        let path = arg_text(args, "path").ok_or_else(|| "缺少参数 path".to_string())?;
        if path.starts_with("node://") {
            return Err(
                "team_send_file 只能发本机文件；node:// 是别的节点上的路径，先在那边落盘再发"
                    .to_string(),
            );
        }
        let reply_to = arg_text(args, "reply_to");
        let name = arg_text(args, "name");
        let text = arg_text(args, "text");

        let config = self.client.config().await;
        if let Some(reason) = config.missing() {
            return Err(format!("还没配置 EchoTeam：{reason}，没法上传附件。"));
        }
        let origin = crate::upload::http_origin(&config.url)
            .ok_or_else(|| format!("Team 服务端地址不合法：{}", config.url))?;
        let uploaded =
            crate::upload::upload_path(&origin, &config.token, &channel_id, &path, name.as_deref())
                .await?;

        let mut blocks: Vec<Block> = Vec::new();
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            blocks.push(Block::Text { text });
        }
        blocks.push(Block::Attachment {
            name: uploaded.name.clone(),
            url: uploaded.url.clone(),
            mime: uploaded.mime.clone(),
            size: uploaded.size,
        });
        self.client
            .send_blocks(&channel_id, blocks, reply_to.clone())
            .await?;

        let kind = if uploaded.mime.starts_with("image/") {
            "图片"
        } else {
            "文件"
        };
        Ok(format!(
            "已上传{kind}「{}」（{}，{}）并交给连接（频道 {channel_id}{}）。\
             与发文本一样，服务端不返回发消息的成功回执，所以这不等于「已落库」；\
             如果失败，之后 team_wait_events 里会出现一条 error 事件。",
            uploaded.name,
            uploaded.mime,
            size_text(uploaded.size),
            match &reply_to {
                Some(id) => format!("，回复 {id}"),
                None => String::new(),
            }
        ))
    }

    async fn wait_events(&self, args: &Option<JsonObject>) -> Result<String, String> {
        let config = self.client.config().await;
        let requested = arg_u64(args, "timeout_secs").unwrap_or(config.default_wait_secs);
        let timeout = requested.clamp(1, config.max_wait_secs);

        match self.client.next_event(Duration::from_secs(timeout)).await? {
            None => Ok(format!(
                "{timeout} 秒内没有新事件。这不是错误——没人找你的时候就是这样，\
                 可以再等一次，或者先做别的事。"
            )),
            Some(event) => {
                // 多查一次成员，把消息里的 sender_id 换成人名：
                // 模型看到一串 `agt_…` 判断不出"这是我自己说的还是别人说的"。
                let channel_id = match &event {
                    AgentOutbound::Task { task } => Some(task.channel.id.clone()),
                    AgentOutbound::Message { message } => Some(message.channel_id.clone()),
                    _ => None,
                };
                let names = match channel_id {
                    Some(id) => self
                        .client
                        .request_members(Some(id))
                        .await
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                Ok(render_event(event, &names))
            }
        }
    }
}

// ─────────────────────────── 渲染 ───────────────────────────

fn channel_line(channel: &Channel) -> String {
    let kind = match channel.kind {
        ChannelKind::Public => "公开",
        ChannelKind::Private => "私有",
        ChannelKind::Dm => "单聊",
    };
    let topic = if channel.topic.trim().is_empty() {
        String::new()
    } else {
        format!(" · {}", channel.topic)
    };
    format!(
        "{}（{}）{} · {} 人 · 消息水位 {}{}",
        channel.name,
        channel.id,
        kind,
        channel.member_ids.len(),
        channel.last_seq,
        topic
    )
}

/// 消息正文 + 附件清单（`team_read_messages` 与 `team_wait_events` 的输出共用）。
///
/// 附件块本身没有正文：不列出来，模型就完全看不到"这条消息带了图 / 文件"。
fn message_body(message: &Message) -> String {
    let text = message.plain_text();
    let attachments = attachment_lines(message);
    if attachments.is_empty() {
        text
    } else if text.trim().is_empty() {
        format!("附件：\n{attachments}")
    } else {
        format!("{text}\n附件：\n{attachments}")
    }
}

/// 消息里的附件清单（名称 / MIME / 大小 / URL），与给 Core 的指令里的口径一致。
fn attachment_lines(message: &Message) -> String {
    let mut lines: Vec<String> = Vec::new();
    for block in &message.blocks {
        if let Block::Attachment {
            name,
            url,
            mime,
            size,
        } = block
        {
            let kind = if mime.starts_with("image/") { "图片" } else { "文件" };
            lines.push(format!("- {kind} {name}（{mime}，{}）：{url}", size_text(*size)));
        }
    }
    lines.join("\n")
}

/// 附件大小的可读形式（与服务端 `attachments_summary` 同一口径）。
fn size_text(size: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let bytes = size as f64;
    if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes / KB)
    } else {
        format!("{size} B")
    }
}

/// `sender_id` → `@username`；查不到就退回 id（不能因此少一行信息）。
fn name_of(names: &[Member], id: &str) -> String {
    names
        .iter()
        .find(|member| member.id == id)
        .map(|member| format!("@{}", member.username))
        .unwrap_or_else(|| id.to_string())
}

fn role_label(member: &Member) -> String {
    use echoteam_domain::model::Role;
    match member.role {
        Role::Owner => "所有者".to_string(),
        Role::Admin => "管理员".to_string(),
        Role::Member => "成员".to_string(),
        Role::Guest => "访客".to_string(),
    }
}

/// 把一条下行帧渲染成模型可读的事件说明。
fn render_event(event: AgentOutbound, names: &[Member]) -> String {
    match event {
        AgentOutbound::Task { task } => {
            let trigger = match task.trigger.kind {
                TriggerKind::Mention => "在消息里 @ 了我",
                TriggerKind::Dm => "单聊找我",
                TriggerKind::Proactive => "我订阅的频道有新消息",
                TriggerKind::Manual => "有人从界面手动唤起我",
            };
            let mut out = format!(
                "收到任务 {}\n频道：{}（{}）\n触发：{}（消息 id={}）\n这是本频道第 {} 轮\n指令：{}\n",
                task.task_id,
                task.channel.name,
                task.channel.id,
                trigger,
                task.trigger.message.id,
                task.turn_index,
                task.instruction
            );
            if !task.thread.is_empty() {
                out.push_str(&format!("\n线程上下文 {} 条。\n", task.thread.len()));
            }
            out.push_str(&format!("\n历史 {} 条（升序）：\n", task.history.len()));
            for message in &task.history {
                out.push_str(&format!(
                    "\n[seq {}] {}（id={}）\n{}\n",
                    message.seq,
                    name_of(names, &message.sender_id),
                    message.id,
                    message_body(message)
                ));
            }
            out.push_str(
                "\n回复用 team_send_message（渠道 id 用上面的频道 id，reply_to 填触发消息 id）；\n要发图片或文件用 team_send_file（channel_id / path，可选 text / reply_to）。",
            );
            out
        }
        AgentOutbound::Message { message } => format!(
            "频道有一条新消息（我在旁听，不一定要回）\n频道：{}\n[seq {}] {}\n{}\n",
            message.channel_id,
            message.seq,
            name_of(names, &message.sender_id),
            message_body(&message)
        ),
        AgentOutbound::Cancel { task_id } => format!(
            "任务 {task_id} 被取消了。别再继续这个任务。"
        ),
        AgentOutbound::ApprovalDecision {
            call_id,
            approved,
            note,
            ..
        } => format!(
            "审批结果：{call_id} 被{}\n{}",
            if approved { "批准" } else { "拒绝" },
            note.unwrap_or_default()
        ),
        AgentOutbound::Error { code, message } => {
            format!("服务端返回错误（{code}）：{message}")
        }
        // 其余帧（Registered / History / Members / Ping）在上游已被消化，
        // 不应该出现在事件队列里；真到了就说明有分支漏了，如实报出来。
        other => format!("收到一条非事件帧（可能是实现问题）：{other:?}"),
    }
}

// ─────────────────────────── 参数 ───────────────────────────

fn arg_text(args: &Option<JsonObject>, key: &str) -> Option<String> {
    args.as_ref()?
        .get(key)?
        .as_str()
        .map(str::to_string)
        .filter(|v| !v.is_empty())
}

fn arg_u64(args: &Option<JsonObject>, key: &str) -> Option<u64> {
    args.as_ref()?.get(key)?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_body_appends_attachment_list() {
        let mut message = Message::new_text("chn_1", "usr_1", 5, "看看这个");
        message.blocks.push(Block::Attachment {
            name: "photo.png".into(),
            url: "/api/attachments/att_1/photo.png".into(),
            mime: "image/png".into(),
            size: 2048,
        });
        let body = message_body(&message);
        assert!(body.starts_with("看看这个\n附件：\n"), "{body}");
        assert!(
            body.contains("- 图片 photo.png（image/png，2.0 KB）：/api/attachments/att_1/photo.png"),
            "{body}"
        );

        // 只有附件、没有正文：附件清单仍然要出现
        let mut only = Message::new_text("chn_1", "usr_1", 6, "");
        only.blocks = vec![Block::Attachment {
            name: "报告.pdf".into(),
            url: "/api/attachments/att_2/report.pdf".into(),
            mime: "application/pdf".into(),
            size: 3 * 1024 * 1024,
        }];
        let body = message_body(&only);
        assert!(body.starts_with("附件：\n"), "{body}");
        assert!(body.contains("- 文件 报告.pdf（application/pdf，3.0 MB）"), "{body}");

        // 没有附件：就是纯文本，不出现「附件：」
        let plain = Message::new_text("chn_1", "usr_1", 7, "hi");
        assert_eq!(message_body(&plain), "hi");
    }

    #[tokio::test]
    async fn send_file_validates_arguments_before_touching_the_network() {
        let server = TeamServer::new(Client::new(crate::config::Config::default()));

        let missing = server.invoke_tool("team_send_file", &None).await.unwrap_err();
        assert!(missing.contains("channel_id"), "{missing}");

        let node = serde_json::json!({"channel_id": "chn_1", "path": "node://peer/tmp/a.png"})
            .as_object()
            .cloned();
        let node_err = server.invoke_tool("team_send_file", &node).await.unwrap_err();
        assert!(node_err.contains("本机"), "{node_err}");

        // 默认配置没有令牌：说清楚「还没配置」，而不是发一个注定 401 的请求
        let unconfigured = serde_json::json!({"channel_id": "chn_1", "path": "/tmp/a.png"})
            .as_object()
            .cloned();
        let config_err = server
            .invoke_tool("team_send_file", &unconfigured)
            .await
            .unwrap_err();
        assert!(config_err.contains("还没配置"), "{config_err}");
    }
}

//! 工具清单。
//!
//! # 为什么工具表是静态的、且不碰网络
//!
//! 宿主的模块握手总超时是 5 秒（框架 `agent-module-host` 里写死）。如果
//! `tools/list` 需要"等 Team 连上并拉到频道列表"才能回答，那么服务端没起、
//! 或网络卡顿的 5 秒里整个模块就会被判超时——连带所有工具消失，包括本来
//! 可以用于诊断的 `team_whoami`。
//!
//! 所以这里只声明**能做什么**；"现在能不能做"由调用时的连接状态回答。
//! 这与 `agent-module-mcp` 的取舍一致（它也是为了绕开同一个 5 秒上限才做
//! 工具表缓存）。

use std::sync::Arc;

use rmcp::model::{JsonObject, Tool};
use serde_json::json;

/// 七个工具：读身份、读目录、读消息、发消息、发文件/图片、等事件。
pub fn all() -> Vec<Tool> {
    vec![
        Tool::new(
            "team_whoami",
            "我是谁：返回当前 Agent 账号在 EchoTeam 里的身份（id / 用户名 / 显示名）、\
             所属工作区、以及它能看到哪些频道。连不上时会说明连接状态，\
             是排查「工具都在但都不动」的第一个该调的工具。",
            schema(json!({ "type": "object", "properties": {}, "additionalProperties": false })),
        ),
        Tool::new(
            "team_list_channels",
            "列出当前 Agent 账号可见的频道（id / 名称 / 类型 / 成员数 / 最后活跃时间）。\
             拿到的 id 用于 team_read_messages 和 team_send_message。",
            schema(json!({ "type": "object", "properties": {}, "additionalProperties": false })),
        ),
        Tool::new(
            "team_list_members",
            "列出成员（id / 用户名 / 显示名 / 是人还是 Agent / 在线状态 / 角色）。\
             `channel_id` 省略时列整个工作区的成员。想知道「该 @ 谁」时用它。",
            schema(json!({
                "type": "object",
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "只看这个频道的成员；省略则列工作区全部成员"
                    }
                },
                "additionalProperties": false
            })),
        ),
        Tool::new(
            "team_read_messages",
            "读频道里的历史消息（升序返回，纯文本；带图片/文件的消息会附上附件清单）。\
             默认取最新 30 条；想看更早的，把返回里的 next_before_seq 作为 before_seq 再调一次。",
            schema(json!({
                "type": "object",
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "频道 id（用 team_list_channels 查）"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "取多少条，1..=500，默认 30",
                        "minimum": 1,
                        "maximum": 500
                    },
                    "before_seq": {
                        "type": "integer",
                        "description": "取 seq 更早的一页；省略 = 最新若干条",
                        "minimum": 0
                    }
                },
                "required": ["channel_id"],
                "additionalProperties": false
            })),
        ),
        Tool::new(
            "team_send_message",
            "以当前 Agent 账号的身份往频道里发一条文本消息。\
             服务端不会对成功回执（只在失败时回错误），所以返回成功只代表\
             「已交给连接」，不代表「已落库」。要回复某条消息，把它的 id 放进 reply_to。",
            schema(json!({
                "type": "object",
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "目标频道 id"
                    },
                    "text": {
                        "type": "string",
                        "description": "消息正文（纯文本）"
                    },
                    "reply_to": {
                        "type": "string",
                        "description": "可选：要回复的那条消息 id"
                    }
                },
                "required": ["channel_id", "text"],
                "additionalProperties": false
            })),
        ),
        Tool::new(
            "team_send_file",
            "以当前 Agent 账号的身份往频道里发一个图片或文件：先把本机文件上传到 Team，\
             再发一条带附件的消息。可选的 text 作为随附件一起发的正文（可以 @ 人），\
             reply_to 指定回复哪条消息。图片（image/*）在客户端里显示为缩略图，\
             其他文件显示为可下载的文件卡片。服务端不返回发消息的成功回执，\
             返回成功只代表「已上传并交给连接」。",
            schema(json!({
                "type": "object",
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "目标频道 id"
                    },
                    "path": {
                        "type": "string",
                        "description": "要发送的本机文件路径（建议用绝对路径；相对路径按进程当前目录解析）"
                    },
                    "name": {
                        "type": "string",
                        "description": "可选：在频道里显示的文件名（缺省用源文件名）"
                    },
                    "text": {
                        "type": "string",
                        "description": "可选：随附件一起发的正文（纯文本，可 @某人）"
                    },
                    "reply_to": {
                        "type": "string",
                        "description": "可选：要回复的消息 id"
                    }
                },
                "required": ["channel_id", "path"],
                "additionalProperties": false
            })),
        ),
        Tool::new(
            "team_wait_events",
            "等待 Team 里发生的事（有人 @ 我、单聊消息、我订阅的频道有新消息、\
             任务被取消、审批结果）。最多等 timeout_secs 秒；没等到返回空，\
             这不是错误。返回的 kind = \"task\" 时，task.channel / task.trigger / \
             task.history 就是这一轮该处理的上下文。",
            schema(json!({
                "type": "object",
                "properties": {
                    "timeout_secs": {
                        "type": "integer",
                        "description": "最多等多久，1..=120，默认 30",
                        "minimum": 1,
                        "maximum": 120
                    }
                },
                "additionalProperties": false
            })),
        ),
    ]
}

/// 实例工具声明（`echo_defs::capability::ToolDecl` 的 JSON 形状）——给 Core 的
/// `echo-agent.instance` 贡献用。
///
/// 与 MCP 的 [`all`] **同源**：同一份 name / description / schema，不另写一份
/// （两份定义迟早漂移，而漂移的表现是"同一个工具，MCP 宿主说能用、Core 里报错"）。
///
/// # 为什么少一个工具
///
/// `team_wait_events` **不在**实例工具里。Core 的实例路径是 **hook 驱动**：
/// 收到 `AgentOutbound::Task` 就 `core_api.submit_input` 起一轮 turn，事件队列
/// 由模块自己的泵消费。再把 `team_wait_events` 给模型，它会从这里的分发口径
/// 里"抢"队列里的 Task 去当文本读——两条消费路径互为竞态（同一事件只能被一个
/// 消费者拿到）。MCP（第三方宿主）那条路没有 hook，等待工具照旧。
pub fn instance_decls(package: &str) -> Vec<serde_json::Value> {
    all()
        .into_iter()
        .filter(|tool| instance_tool_allowed(tool.name.as_ref()))
        .map(|tool| {
            let name = tool.name.to_string();
            json!({
                "name": name,
                "description": tool.description.as_deref().unwrap_or(""),
                "parameters": tool.input_schema.as_ref(),
                "category": "module",
                "package": package,
                // 成功调用即产生频道里一条可见消息——发文本与发附件两个工具
                "visible_reply": name == "team_send_message" || name == "team_send_file",
            })
        })
        .collect()
}

/// hook 泵独占事件队列；独立 MCP 才能主动等待事件。
pub fn instance_tool_allowed(name: &str) -> bool {
    name != "team_wait_events" && crate::server::TeamServer::tool_exists(name)
}

/// `json!` 的对象 → rmcp 要的 `Arc<JsonObject>`。
///
/// `json!` 在编译期就决定了形状是对象，所以这里的回退分支只是为了让返回类型
/// 成立，运行期不会走到。
fn schema(value: serde_json::Value) -> Arc<JsonObject> {
    Arc::new(value.as_object().cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_decls_exclude_wait_events_and_mark_visible_reply() {
        let decls = instance_decls("echo-agent.echo-team");
        assert_eq!(decls.len(), 6, "实例工具 6 个（wait_events 不进实例侧）");
        assert!(decls.iter().all(|d| d["name"] != "team_wait_events"));
        let send = decls
            .iter()
            .find(|d| d["name"] == "team_send_message")
            .expect("send tool");
        assert_eq!(send["visible_reply"], true);
        assert_eq!(send["package"], "echo-agent.echo-team");
        assert!(send["parameters"]["properties"]["channel_id"].is_object());
        let send_file = decls
            .iter()
            .find(|d| d["name"] == "team_send_file")
            .expect("send_file tool");
        assert_eq!(send_file["visible_reply"], true);
        assert!(send_file["parameters"]["properties"]["path"].is_object());
        let whoami = decls
            .iter()
            .find(|d| d["name"] == "team_whoami")
            .expect("whoami tool");
        assert_eq!(whoami["visible_reply"], false);
    }
}

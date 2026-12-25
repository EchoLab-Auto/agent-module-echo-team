//! EchoTeam 的 MCP server（工具 + 提示词）。
//!
//! # 它在整条链里的位置
//!
//! ```text
//! agent-module-mcp（Core 内置的 MCP client）──stdio──> 本 crate ──ws──> Team
//!                                                    （echo-team-mcp）
//! ```
//!
//! 本 crate 是**唯一的转换器**：把 Team 的 Agent API 变成 MCP 的工具与提示词。
//! 谁来连它都一样——Core 的 MCP client、Claude Desktop、Cursor。
//!
//! # 分工
//!
//! - [`config`]：设置文件 + 环境变量（面板卡片写的就是它读的那份）
//! - [`client`]：连 Team 的 `/ws/agent`、重连、查询配对、配置热改
//! - [`tools`]：七个工具定义（MCP `Tool`）
//! - [`prompts`]：四个提示词模板（MCP `Prompt`）
//! - [`upload`]：发图片 / 文件——把本机文件上传到 Team（HTTP）
//! - [`server`]：把上面三样装成 `ServerHandler`
//! - [`status`]：连接状态文件（面板卡片读它）
//! - [`runtime`]：配置热重载与状态发布两个后台任务
//!
//! 日志一律走 stderr：stdout 是 MCP 的帧通道。

pub mod client;
pub mod config;
pub mod prompts;
pub mod runtime;
pub mod server;
pub mod status;
pub mod tools;
pub mod upload;

pub use client::{Client, LinkHandle, LinkState};
pub use config::Config;
pub use server::TeamServer as McpServer;

/// 本 crate 在 MCP `serverInfo` 里报的名字。
pub const SERVER_NAME: &str = "echo-team-mcp";
/// 版本（跟随 workspace）。
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

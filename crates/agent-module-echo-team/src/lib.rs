//! EchoTeam 模块（`echo-agent.echo-team`）的实现库。
//!
//! # 它是什么，不是什么
//!
//! | 是 | 不是 |
//! |---|---|
//! | 面板侧边栏卡片：改地址 / 改令牌 / 看状态 | MCP client（那是 Core 内置 `agent-module-mcp` 的事） |
//! | 设置文件的写入口 | 工具的定义者（那是 `echo-team-mcp` 的事） |
//! | 提示词正文的搬运工 | Team 连接的所有者（`echo-team-mcp` 拥有它） |
//!
//! # 三个进程各管一段
//!
//! ```text
//! agent-module-mcp（Core 内置的 MCP client）
//!     │ spawn 子进程 + stdio，把工具接进工具表
//!     ▼
//! echo-team-mcp ──────ws──────> Team /ws/agent
//!     │ ① 读 agent.json（每秒看 mtime）
//!     │ ② 写 status.json（每 2 秒心跳）
//!     ▼
//! agent-module-echo-team（本 crate）
//!     │ ① 写 agent.json（面板改了设置）
//!     │ ② 读 status.json（面板显示连没连上）
//!     │ ③ 把 echo-team-mcp 里的提示词模板交给 Core
//!     ▼
//! Panel 侧边栏卡片
//! ```
//!
//! **为什么不自己连 Team**：服务端同一个 agent 只保留最后一条连接。本模块
//! 要是也连一条，两个客户端会互相踢——那是比"看不到状态"严重得多的问题。
//!
//! # 提示词为什么要经过本模块
//!
//! 因为 Core 的 `agent-module-mcp` 目前只转发 MCP 的工具，不转发 `prompts`
//! （见它 `client.rs` 里那句"prompts 规范允许没有工具"的注释）。所以提示词
//! 要进模型视野，只能由模块声明成 Text 贡献。
//!
//! 正文来源仍然是 `echo_team_mcp::prompts::TEMPLATES`——**同一个常量**，
//! 不存在"给 Claude 用的那份和 Core 看到的不一样"。

pub mod media;
pub mod serve;

pub use echo_team_mcp::config::{mask_token, settings_path, status_path, Config};
pub use serve::{
    text_key, EchoTeamModule, ModuleIdentity, DEFAULT_PERSONA, MODULE_ID, PANEL_UI_BUNDLE,
    PERSONA_ENV, SETTINGS_METHOD, TEXT_KEY_PREFIX,
};
pub use echo_team_mcp::status::Status;

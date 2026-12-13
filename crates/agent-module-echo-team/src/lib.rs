//! EchoTeam 频道模块（`echo-agent.echo-team`）的实现库。
//!
//! 二进制入口在 `src/main.rs`，只做"读设置 + 起协议循环"；可测的部分都在这里。
//!
//! # 三个模块的分工
//!
//! | 文件 | 责任 |
//! |---|---|
//! | [`config`] | 设置的真值（`~/.config/echoteam/agent.json`，0600）与环境变量覆盖 |
//! | [`mcp_host`] | 进程内跑一遍 MCP，拿到工具与提示词，并在设置变化时整代重建 |
//! | [`serve`] | 模块协议：把工具/提示词/面板声明交出去，把调用转给 MCP |
//!
//! # 为什么"MCP 在进程内"
//!
//! 因为 **MCP 是能力的来源**：有哪些工具、提示词怎么写，这些都该由 MCP 那边
//! 定义，而不是在本模块里再抄一份。同一份 `echoteam-mcp` crate 既能编成独立
//! 二进制给 Claude Desktop 之类的宿主用，也能被本模块内嵌——两边永远一致。
//!
//! 而 **面板 UI 是纯 MCP 给不了的**：它需要"被 Core 挂载的模块"这个身份。
//! 所以本 crate 的位置是：MCP 之上加一层宿主适配 + 一张配置卡片。

pub mod config;
pub mod mcp_host;
pub mod serve;

pub use config::Settings;
pub use mcp_host::{McpHost, Session};
pub use serve::{EchoTeamModule, MODULE_ID, PANEL_UI_BUNDLE, SETTINGS_METHOD, TEXT_KEY_PREFIX};

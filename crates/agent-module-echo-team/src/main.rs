//! `agent-module-echo-team` —— EchoTeam 模块的独立产物入口。
//!
//! 宿主经 `modules.toml` 的 `kind = "stdio"` 条目拉起它：
//!
//! ```toml
//! [[module]]
//! id = "echo-agent.echo-team"
//! kind = "stdio"
//! name = "EchoTeam"
//! command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
//! enabled = true
//! ```
//!
//! **配置不写在 `modules.toml` 里**：服务端地址与 Agent 令牌在
//! `~/.config/echoteam/agent.json`（0600），由面板侧边栏卡片编辑。
//!
//! # 它和 MCP 的关系
//!
//! 工具由 [`echo-team-mcp`] 定义，经 Core 内置的 `agent-module-mcp` 接进工具表
//! ——本模块不碰那条链，也不自己连 Team（同一个 agent 只允许一条连接）。
//!
//! 本模块负责两件 MCP 给不了的事：
//!
//! 1. **面板卡片**：它需要"被 Core 挂载的模块"这个身份；
//! 2. **提示词进 Core**：`agent-module-mcp` 只转发工具，不转发 MCP 的 `prompts`。
//!
//! # 日志
//!
//! stdout 是模块协议的帧通道，日志一律走 stderr。

use agent_module_echo_team::serve::{EchoTeamModule, ModuleIdentity};
use echo_module_sdk::serve_stdio;
use echo_team_mcp::config;

#[tokio::main]
async fn main() {
    // stdout 归协议帧独占，日志混进去就是帧损坏
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let settings = config::Config::load();
    let identity = ModuleIdentity::from_env();
    tracing::info!(
        url = %settings.url,
        configured = settings.is_ready(),
        path = %config::settings_path().display(),
        profile = %identity.profile,
        module_id = %identity.module_id,
        instance = %identity.instance,
        persona = %identity.persona,
        "agent-module-echo-team 启动"
    );

    if let Err(error) = serve_stdio(EchoTeamModule::new()).await {
        tracing::error!(%error, "模块异常退出");
        std::process::exit(1);
    }
}

//! 后台任务：**配置热重载**与**状态发布**。
//!
//! # 为什么不重启进程
//!
//! 本进程的父进程是 Core 的 `agent-module-mcp`。重启它等于重启 Core 的整个
//! MCP 层——为了换一个令牌把别人的工具也一起断掉，明显不成比例。所以：
//!
//! ```text
//! agent.json 变了 ──> 轮询发现 ──> Client::reconfigure ──> 断开重连
//! ```
//!
//! 轮询而不是 inotify：`notify` 是个额外依赖，而 1 秒一次的 `stat` 代价可以
//! 忽略。用户点完「保存并连接」到真的连上，多等半秒没人会察觉。
//!
//! # 为什么还要写状态文件
//!
//! 面板卡片要显示"连上没有"，但它不能自己连 Team（服务端同一个 agent 只保留
//! 最后一条连接，两个客户端会互相踢），也没有别的入口问本进程。所以本进程把
//! 状态写成一个单向的小文件，面板读它（见 [`crate::status`]）。

use std::time::{Duration, SystemTime};

use crate::client::{Client, LinkState};
use crate::config::{self, Config};
use crate::status::{self, Status};

/// 轮询设置文件的间隔。
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// 写状态文件的间隔（面板读的时候按 [`status::STALE_AFTER_MS`] 判活）。
const STATUS_INTERVAL: Duration = Duration::from_secs(2);

/// 盯着设置文件，变了就把新配置交给 `client`。永不返回（跟着进程退出）。
pub fn watch_config(client: Client) {
    tokio::spawn(async move {
        let mut seen = config::fingerprint();
        let mut ticker = tokio::time::interval(WATCH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let current = config::fingerprint();
            if current == seen {
                continue;
            }
            seen = current;

            let next = Config::load();
            tracing::info!(
                url = %next.url,
                configured = next.is_ready(),
                "设置文件变化，重载"
            );
            if !client.reconfigure(next).await {
                tracing::debug!("连接字段没变，只更新了非连接设置");
            }
        }
    });
}

/// 定期把连接状态写进状态文件。永不返回。
pub fn publish_status(client: Client) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(STATUS_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let snapshot = snapshot(&client).await;
            if let Err(error) = status::write(&snapshot) {
                // 写不进去不该打断服务：面板顶多少一个状态显示
                tracing::debug!(%error, "状态文件写入失败");
            }
        }
    });
}

/// 从客户端当前状态拼一份 [`Status`]。
async fn snapshot(client: &Client) -> Status {
    let config = client.config().await;
    let (connected, agent, detail) = match client.state().await {
        LinkState::Ready(ready) => (
            true,
            Some(format!("{}（@{}）", ready.me.display_name, ready.me.username)),
            format!(
                "已连接 {}，可见 {} 个频道",
                ready.server_version,
                ready.channels.len()
            ),
        ),
        LinkState::Connecting => (false, None, "正在连接…".to_string()),
        LinkState::Down(reason) => (false, None, reason),
    };
    Status {
        pid: std::process::id(),
        url: config.url,
        connected,
        agent,
        detail,
        updated_at_ms: status::now_ms(),
    }
}

/// 状态文件的"上次改动"指纹（测试与排障用）。
pub fn status_fingerprint() -> Option<(SystemTime, u64)> {
    std::fs::metadata(status::path())
        .ok()
        .and_then(|meta| Some((meta.modified().ok()?, meta.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 状态指纹在文件不存在时也不炸() {
        // 只是确保不 panic：环境里可能有也可能没有这个文件
        let _ = status_fingerprint();
    }
}

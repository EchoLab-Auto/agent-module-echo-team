//! 连接状态：本进程**写**，面板卡片**读**。
//!
//! # 为什么要有这么一个文件
//!
//! 面板要显示"连上没有"，但它不能自己去连 Team（那会变成第二个 WS 客户端，
//! 服务端同一个 agent 只保留最后一条连接，两边互相踢）。而面板也不能直接问
//! 本进程——它是被 `agent-module-mcp` 拉起的子进程，除了 MCP 的 stdio 之外
//! 没有别的入口。
//!
//! 所以走一个单向的小文件：
//!
//! ```text
//! echo-team-mcp ──写 status.json（每 2s 心跳）──> 面板卡片读
//! ```
//!
//! # 陈旧判定
//!
//! 进程挂了就不会再写。读的一方拿 `updated_at_ms` 与当前时间比：超过
//! [`STALE_AFTER_MS`] 就当"没在运行"，而不是拿着最后一条"已连接"骗人。
//! 这条很关键——否则服务器崩了、MCP 进程也没了，面板还会一直显示绿色。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 超过这个时长没更新，就认为写它的进程已经不在了。
///
/// 心跳是 2s 一次，给 5 倍余量（10s）：宿主负载高时偶尔漏一拍不该被判死。
pub const STALE_AFTER_MS: i64 = 10_000;

/// 一份连接状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    /// 写它的进程 pid（排查"是不是起了两个"）。
    pub pid: u32,
    /// 当时用的服务端地址。
    pub url: String,
    /// 是否**真的注册成功**（收到 `Registered`，不是"连接建立"）。
    pub connected: bool,
    /// 身份摘要（`Echo（@echo）`），连上时才有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 给人看的一句话（断开原因 / 正在连接）。
    pub detail: String,
    /// 写入时刻（毫秒时间戳）。
    pub updated_at_ms: i64,
}

impl Status {
    /// 这份状态还算不算数。
    pub fn is_fresh(&self, now_ms: i64) -> bool {
        now_ms.saturating_sub(self.updated_at_ms) <= STALE_AFTER_MS
    }
}

/// 当前毫秒时间戳。
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 原子写一份状态（先写临时文件再 rename）。
///
/// rename 在同一个文件系统上是原子的：读的一方要么看到上一版，要么看到这一版，
/// 不会读到半个 JSON。面板每秒轮询一次，撞上写一半的概率不低，必须防。
pub fn write(status: &Status) -> std::io::Result<()> {
    let path = crate::config::status_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_string_pretty(status)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, raw.as_bytes())?;
    restrict(&temp)?;
    std::fs::rename(&temp, &path)
}

/// 读一份状态；文件不存在 / 解析失败都返回 `None`。
pub fn read() -> Option<Status> {
    let raw = std::fs::read_to_string(crate::config::status_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

/// 读一份**仍然新鲜**的状态。陈旧（进程已死）时返回 `None`。
pub fn read_fresh() -> Option<Status> {
    let status = read()?;
    status.is_fresh(now_ms()).then_some(status)
}

/// 删掉状态文件（进程正常退出时调；异常退出靠 [`STALE_AFTER_MS`] 兜底）。
pub fn clear() {
    let _ = std::fs::remove_file(crate::config::status_path());
}

/// 状态文件路径（给面板显示"在哪"用）。
pub fn path() -> PathBuf {
    crate::config::status_path()
}

#[cfg(unix)]
fn restrict(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict(_path: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 新鲜度按心跳窗口判定() {
        let status = Status {
            pid: 1,
            url: "ws://x".into(),
            connected: true,
            agent: None,
            detail: String::new(),
            updated_at_ms: 1_000_000,
        };
        assert!(status.is_fresh(1_000_000));
        assert!(status.is_fresh(1_000_000 + STALE_AFTER_MS - 1));
        assert!(!status.is_fresh(1_000_000 + STALE_AFTER_MS + 1));
    }

    #[test]
    fn 时钟倒退时不panic() {
        let status = Status {
            pid: 1,
            url: String::new(),
            connected: false,
            agent: None,
            detail: String::new(),
            updated_at_ms: 2_000_000,
        };
        // now 比写入时刻还早（系统时钟被调整）：sat_sub 归零 → 当作新鲜
        assert!(status.is_fresh(1_000_000));
    }
}

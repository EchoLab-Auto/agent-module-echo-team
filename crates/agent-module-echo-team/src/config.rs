//! 模块自己的设置：服务端地址、Agent 令牌、各类超时。
//!
//! # 为什么不是 `modules.toml`
//!
//! 三个理由，按重要性排：
//!
//! 1. **凭证**。`[module.config]` 会进模块清单接口与日志排查面（框架
//!    `modules.example.toml` 自己写着这条），令牌放那里等于主动泄漏。
//! 2. **变更频率**。`modules.toml` 是部署方手写的文件，改完要重启 Core；
//!    而"换个 Team 地址"是用户想在面板里点两下就完成的事。
//! 3. **真值唯一**。如果 `modules.toml` 里也写一份，就是两处真值——面板改的
//!    和文件里写的迟早打架，而且没人说得清哪个生效。
//!
//! 所以：`modules.toml` 只留"跑不跑、跑哪个命令"，其余全在
//! `~/.config/echoteam/agent.json`（0600）。
//!
//! # 环境变量仍然认
//!
//! 容器/CI 里没有家目录可写，也常有"把凭证注入环境"的惯例。优先级：
//!
//! ```text
//! 环境变量 > 设置文件 > 内置缺省
//! ```
//!
//! 但**保存**永远只写设置文件——环境变量是只读输入，不能反过来覆盖它。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 缺省 Agent 网关（Team 服务端缺省监听 8788）。
pub const DEFAULT_URL: &str = "ws://127.0.0.1:8788/ws/agent";
/// 设置文件的相对路径（`$XDG_CONFIG_HOME` 下）。
const SETTINGS_SUBPATH: &str = "echoteam/agent.json";

/// 一份设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Agent 网关地址（`ws://host:port/ws/agent`）。
    pub url: String,
    /// Agent 令牌（`atk_…`）。
    pub token: String,
    /// 单次查询（翻历史 / 列成员）的等待上限。
    pub query_timeout_secs: u64,
    /// `team_wait_events` 的缺省等待秒数。
    pub wait_secs: u64,
    /// `team_wait_events` 允许的最长等待秒数。
    pub max_wait_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            url: DEFAULT_URL.to_string(),
            token: String::new(),
            query_timeout_secs: 20,
            wait_secs: 30,
            max_wait_secs: 120,
        }
    }
}

impl Settings {
    /// 从环境变量覆盖（只认非空值）。
    pub fn with_env(mut self) -> Self {
        if let Ok(url) = std::env::var("ECHOTEAM_URL") {
            if !url.trim().is_empty() {
                self.url = url.trim().to_string();
            }
        }
        if let Ok(token) = std::env::var("ECHOTEAM_AGENT_TOKEN") {
            if !token.trim().is_empty() {
                self.token = token.trim().to_string();
            }
        }
        self.query_timeout_secs = env_u64("ECHOTEAM_QUERY_TIMEOUT_SECS", self.query_timeout_secs);
        self.wait_secs = env_u64("ECHOTEAM_WAIT_SECS", self.wait_secs);
        self.max_wait_secs = env_u64("ECHOTEAM_MAX_WAIT_SECS", self.max_wait_secs);
        self
    }

    /// 是否已经能连（有地址且有令牌）。
    pub fn is_ready(&self) -> bool {
        !self.url.trim().is_empty() && !self.token.trim().is_empty()
    }

    /// 缺令牌时给一句人能读懂的话（面板与工具错误共用）。
    pub fn missing(&self) -> Option<&'static str> {
        if self.url.trim().is_empty() {
            return Some("还没填 Team 服务端地址");
        }
        if self.token.trim().is_empty() {
            return Some("还没填 Agent 令牌");
        }
        None
    }

    /// 转成 MCP 侧那套运行参数。
    pub fn link_config(&self) -> echoteam_mcp::LinkConfig {
        echoteam_mcp::LinkConfig {
            url: self.url.clone(),
            token: self.token.clone(),
            query_timeout_secs: self.query_timeout_secs,
            default_wait_secs: self.wait_secs,
            max_wait_secs: self.max_wait_secs,
        }
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

/// 设置文件路径：`$XDG_CONFIG_HOME/echoteam/agent.json`，回退 `~/.config/…`。
pub fn path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(SETTINGS_SUBPATH)
}

/// 读设置：文件缺失/损坏都退回缺省（然后被环境变量覆盖）。
///
/// **损坏时不报错**：模块是被宿主拉起的，配置读不出来就起不来会让"改坏一个
/// JSON 导致整个模块消失"，排查成本极高。退回缺省后 `whoami` 会明确说
/// "还没填地址"，指向真正的问题。
pub fn load() -> Settings {
    let mut settings = match std::fs::read_to_string(path()) {
        Ok(raw) => match serde_json::from_str::<Settings>(&raw) {
            Ok(settings) => settings,
            Err(error) => {
                tracing::warn!(
                    path = %path().display(),
                    %error,
                    "设置文件无法解析，已退回缺省值"
                );
                Settings::default()
            }
        },
        Err(_) => Settings::default(),
    };
    // 令牌的兜底：早期版本的部署把令牌写在 `~/.config/echoteam/agent-token`。
    // 保留这条链路，避免升级后"工具都在但连不上"。
    if settings.token.trim().is_empty() {
        if let Some(token) = read_legacy_token() {
            settings.token = token;
        }
    }
    settings.with_env()
}

fn read_legacy_token() -> Option<String> {
    let file = path().with_file_name("agent-token");
    let text = std::fs::read_to_string(file).ok()?;
    let token = text.trim().to_string();
    (!token.is_empty()).then_some(token)
}

/// 写设置（原子写 + 0600）。
///
/// 为什么先写临时文件再 rename：面板保存时模块可能正被宿主重启，半个 JSON
/// 落盘会让下次启动读不出配置。rename 在同一文件系统上是原子的。
pub fn save(settings: &Settings) -> anyhow::Result<()> {
    let path = path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_string_pretty(settings)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, raw.as_bytes())?;
    restrict(&temp)?;
    std::fs::rename(&temp, &path)?;
    Ok(())
}

/// 只给自己读写（内含凭证，不能给同机其他用户看）。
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
    fn 缺令牌时给得出原因() {
        let mut settings = Settings::default();
        assert_eq!(settings.missing(), Some("还没填 Agent 令牌"));
        settings.token = "atk_x".to_string();
        assert!(settings.missing().is_none());
        assert!(settings.is_ready());
    }

    #[test]
    fn 缺省值不会把_url_写空() {
        let raw = serde_json::to_string(&Settings::default()).unwrap();
        let back: Settings = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.url, DEFAULT_URL);
    }

    #[test]
    fn 缺字段的旧文件也能读() {
        // 只有 url 的极简文件：其余字段走 serde(default)
        let back: Settings = serde_json::from_str(r#"{"url":"ws://x/ws/agent"}"#).unwrap();
        assert_eq!(back.url, "ws://x/ws/agent");
        assert_eq!(back.query_timeout_secs, 20);
    }
}

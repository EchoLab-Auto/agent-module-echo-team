//! 运行参数：**设置文件 + 环境变量**，不从 `modules.toml` 读。
//!
//! # 为什么令牌不进模块配置
//!
//! 框架侧 `modules.example.toml` 里明确写了这条：模块配置会进模块清单接口
//! 与日志排查面，凭证放那里等于主动泄漏。
//!
//! # 设置文件是"用户可编辑"的那一份
//!
//! ```text
//! ~/.config/echoteam/agent.json      （0600）
//! ```
//!
//! 由面板侧边栏卡片（`agent-module-echo-team`）写入，本进程**只读**。两个进程
//! 通过这个文件协作，谁也不直接指挥谁：
//!
//! ```text
//! 面板卡片 ──> agent-module-echo-team ──写──> agent.json
//!                                              │ 读 + mtime 轮询
//! echo-team-mcp <───────────────────────────────┘
//! ```
//!
//! # 优先级
//!
//! ```text
//! 环境变量 > 设置文件 > 内置缺省
//! ```
//!
//! 环境变量在最前是为了容器 / CI：那里没有家目录可写，也常有"把凭证注入环境"
//! 的惯例。但**写**永远只写设置文件——环境变量是只读输入。
//!
//! # 缺令牌不是致命错误
//!
//! 早先这里是硬错误（没有令牌就不启动）。改成软处理：MCP 的工具表是静态的，
//! 没有令牌照样能列出六个工具；调用时回一句「还没填令牌」。这样用户第一次装
//! 模块、还没来得及配置时，工具不会凭空消失——它们还能用来**看到**那句提示。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// 服务端地址的缺省值。
///
/// Team 服务端缺省监听 `0.0.0.0:8788`（见 `deploy/echoteam.config.example.json`）。
/// 早先 SDK 文档里的 `8787` 是旧值，写死 8787 会让新部署默认连错端口。
pub const DEFAULT_URL: &str = "ws://127.0.0.1:8788/ws/agent";

/// 设置文件的相对路径（`$XDG_CONFIG_HOME` 下）。
const SETTINGS_SUBPATH: &str = "echoteam/agent.json";
/// 早期版本的令牌文件（保留兼容：升级后不该"工具都在但连不上"）。
const LEGACY_TOKEN_SUBPATH: &str = "echoteam/agent-token";
/// 连接状态文件��相对路径（本进程写，模块读）。
const STATUS_SUBPATH: &str = "echoteam/status.json";

/// 一份设置。与 `agent-module-echo-team` 的面板卡片读写的是**同一个结构**。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Agent 网关地址（`ws://host:port/ws/agent`）。
    pub url: String,
    /// Agent 令牌（`atk_…`）。
    pub token: String,
    /// 单次 `QueryHistory` 的等待上限。
    pub query_timeout_secs: u64,
    /// `team_wait_events` 的缺省等待秒数。
    pub default_wait_secs: u64,
    /// `team_wait_events` 允许的最长等待秒数。
    pub max_wait_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            url: DEFAULT_URL.to_string(),
            token: String::new(),
            query_timeout_secs: 20,
            default_wait_secs: 30,
            max_wait_secs: 120,
        }
    }
}

impl Config {
    /// 读设置：**不报错**（见模块文档最后一段）。
    ///
    /// 文件缺失 / 损坏 / 权限不对，一律退回缺省值再叠环境变量。真实的配置问题
    /// 由工具调用时的「还没填令牌」暴露出来——那比启动失败更容易定位，因为
    /// 用户能看到工具本身。
    pub fn load() -> Self {
        let mut config = match std::fs::read_to_string(settings_path()) {
            Ok(raw) => match serde_json::from_str::<Config>(&raw) {
                Ok(config) => config,
                Err(error) => {
                    tracing::warn!(
                        path = %settings_path().display(),
                        %error,
                        "设置文件无法解析，已退回缺省值"
                    );
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        };
        if config.token.trim().is_empty() {
            if let Some(token) = read_legacy_token() {
                config.token = token;
            }
        }
        config.with_env()
    }

    /// 环境变量覆盖（只认非空值）。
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
        self.default_wait_secs = env_u64("ECHOTEAM_WAIT_SECS", self.default_wait_secs);
        self.max_wait_secs = env_u64("ECHOTEAM_MAX_WAIT_SECS", self.max_wait_secs);
        self
    }

    /// 能不能连（有地址且有令牌）。
    pub fn is_ready(&self) -> bool {
        !self.url.trim().is_empty() && !self.token.trim().is_empty()
    }

    /// 缺什么，给人看的一句话。
    pub fn missing(&self) -> Option<&'static str> {
        if self.url.trim().is_empty() {
            return Some("还没填 Team 服务端地址");
        }
        if self.token.trim().is_empty() {
            return Some("还没填 Agent 令牌");
        }
        None
    }

    /// 连接层面的关键字段是否变了（变了就要重连，没变就别折腾）。
    pub fn link_changed(&self, other: &Config) -> bool {
        self.url != other.url
            || self.token != other.token
            || self.query_timeout_secs != other.query_timeout_secs
    }
}

/// 把设置**写**回文件（原子写 + 0600）。
///
/// 只有面板卡片那条路会调它（`agent-module-echo-team` 的 `set` 动作）。本
/// crate 自己从不写——它只是读，然后靠 mtime 轮询发现变化。
///
/// 先写临时文件再 rename：rename 在同一文件系统上是原子的，读的一方要么看到
/// 上一版、要么看到这一版，不会读到半个 JSON。
pub fn save(config: &Config) -> std::io::Result<()> {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_string_pretty(config)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, raw.as_bytes())?;
    restrict(&temp)?;
    std::fs::rename(&temp, &path)
}

/// 只给自己读写（内含凭证）。
#[cfg(unix)]
fn restrict(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// 令牌遮罩：保留前 6 位与后 4 位。
///
/// 面板从不接收明文令牌——把凭证再吐回浏览器等于把它写进 DevTools 历史。
/// 但用户需要能判断"这是不是那个令牌"，所以留首尾。
pub fn mask_token(token: &str) -> String {
    let token = token.trim();
    if token.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 12 {
        return "•".repeat(chars.len());
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

/// `$XDG_CONFIG_HOME`，回退 `~/.config`。
fn config_root() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 设置文件：`$XDG_CONFIG_HOME/echoteam/agent.json`。
pub fn settings_path() -> PathBuf {
    config_root().join(SETTINGS_SUBPATH)
}

/// 状态文件：本进程写、面板卡片读（见 [`crate::status`]）。
pub fn status_path() -> PathBuf {
    config_root().join(STATUS_SUBPATH)
}

fn read_legacy_token() -> Option<String> {
    let text = std::fs::read_to_string(config_root().join(LEGACY_TOKEN_SUBPATH)).ok()?;
    let token = text.trim().to_string();
    (!token.is_empty()).then_some(token)
}

/// 设置文件的"变了没有"指纹：`(mtime, 字节数)`。
///
/// 为什么用 mtime + size 而不是内容哈希：轮询每秒一次，读整个文件只为算哈希
/// 是浪费；而"改地址/改令牌"这类操作必然改变其中至少一项。两次改动落在同一
/// 毫秒且长度相同这种极端情况，代价只是晚一个轮询周期才发现。
pub fn fingerprint() -> Option<(SystemTime, u64)> {
    fingerprint_of(&settings_path())
}

fn fingerprint_of(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缺省值不会把_url_写空() {
        let raw = serde_json::to_string(&Config::default()).unwrap();
        let back: Config = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.url, DEFAULT_URL);
    }

    #[test]
    fn 缺字段的旧文件也能读() {
        let back: Config = serde_json::from_str(r#"{"url":"ws://x/ws/agent"}"#).unwrap();
        assert_eq!(back.url, "ws://x/ws/agent");
        assert_eq!(back.query_timeout_secs, 20);
    }

    #[test]
    fn 缺令牌时给得出原因() {
        let mut config = Config::default();
        assert_eq!(config.missing(), Some("还没填 Agent 令牌"));
        config.token = "atk_x".into();
        assert!(config.missing().is_none());
        assert!(config.is_ready());
    }

    #[test]
    fn 令牌遮罩不泄漏原文() {
        assert_eq!(mask_token(""), "");
        assert_eq!(mask_token("short"), "•••••");
        let masked = mask_token("atk_1234567890abcdef");
        assert!(masked.starts_with("atk_12"));
        assert!(masked.ends_with("cdef"));
        assert!(!masked.contains("7890"), "遮罩里不该出现中段：{masked}");
    }

    #[test]
    fn 只有令牌变化也算链路变化() {
        let a = Config {
            token: "atk_a".into(),
            ..Config::default()
        };
        let b = Config {
            token: "atk_b".into(),
            ..Config::default()
        };
        assert!(a.link_changed(&b));
        // 只改等待时长不影响连接，不该触发重连
        let c = Config {
            max_wait_secs: 999,
            ..a.clone()
        };
        assert!(!a.link_changed(&c));
    }
}

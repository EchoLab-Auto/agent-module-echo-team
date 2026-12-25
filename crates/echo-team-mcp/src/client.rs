//! 与 Team 服务端的长连（`/ws/agent`）。
//!
//! # 三条设计约束
//!
//! **一、进程不能因为服务端没起就退出。**
//! 模块是宿主拉起来的子进程，退出会被当成崩溃并按 backoff 重启。所以连接放在
//! 后台监督任务里，工具调用在未连接时返回一句「正在连接」，而不是让整个进程死。
//!
//! **二、未连接时出站队列必须是 `None`，不能让帧滞留。**
//! 如果启动就建好队列，工具调用会把帧塞进去，等连上时这些帧早已过期（尤其是
//! `SendMessage`——用户以为发出去了，其实是十秒前的事）。所以 `out` 与连接同生灭。
//!
//! **三、配置可以热改。**
//! 面板卡片改完地址/令牌，本进程要自己发现并重连——它的父进程是
//! `agent-module-mcp`，重启它等于重启 Core 的 MCP 层，代价太大。所以配置放在
//! `RwLock` 里，改动经 `watch` 广播，当前会话主动断开、监督循环立刻重连。
//!
//! **四、`QueryHistory` 是并发安全的。**
//! 帧协议本身没有 RPC 语义，靠 `request_id` 配对；登记等待者必须**先于**发帧，
//! 否则响应够快时会先到、发现没人等、然后被丢掉。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use echoteam_domain::model::{Block, Channel, Member, Message};
use echoteam_domain::protocol::{AgentInbound, AgentOutbound};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot, watch, Mutex, RwLock};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::config::Config;

type Ws = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type WsSink = futures_util::stream::SplitSink<Ws, WsMessage>;

/// 事件队列容量。满了丢新（旁听消息积压不影响正确性，只是少看到几条）。
const EVENT_QUEUE: usize = 64;

/// 连接状态（对外只读快照）。
#[derive(Debug, Clone)]
pub enum LinkState {
    /// 正在连 / 连上但还没收到 `Registered`。
    Connecting,
    /// 已注册，可以收发。
    Ready(Ready),
    /// 断开，附原因。
    Down(String),
}

/// 注册后拿到的身份与可见频道。
#[derive(Debug, Clone)]
pub struct Ready {
    pub me: Member,
    pub channels: Vec<Channel>,
    pub server_version: String,
}

/// 一页历史。
#[derive(Debug, Clone)]
pub struct HistoryPage {
    pub messages: Vec<Message>,
    pub has_more: bool,
}

/// 共享状态。
struct Inner {
    /// 当前生效的配置（可热改，见模块文档第三条）。
    config: RwLock<Config>,
    state: RwLock<LinkState>,
    /// 与连接同生灭的出站队列（见模块文档第二条）。
    out: RwLock<Option<mpsc::UnboundedSender<AgentInbound>>>,
    /// 等待中的历史查询：`request_id -> 回传通道`。
    pending: Mutex<HashMap<String, oneshot::Sender<AgentOutbound>>>,
    events_tx: mpsc::Sender<AgentOutbound>,
    events_rx: Mutex<mpsc::Receiver<AgentOutbound>>,
    /// `request_id` 序号。
    seq: AtomicU64,
    /// 已请求停止（`LinkHandle::shutdown` 或句柄 drop 时置位）。
    closed: AtomicBool,
    /// 唤醒正在退避 / 等帧的监督循环（终止）。
    shutdown: tokio::sync::Notify,
    /// 配置版本号。变了 = 重连，用的是 `watch` 而不是 `Notify`——`Notify` 只在
    /// 恰好有人等的时候生效，两次改动挨得紧会丢掉一次。`watch` 记住版本，
    /// 后来者照样看得到"变过了"。
    reconnect: watch::Sender<u64>,
}

/// 监督循环的停止句柄。drop = 关连接。
///
/// 为什么要单独一个类型而不是靠 `Client` 的 drop：`Client` 是 `Arc` 语义的
/// 克隆体，随便哪个克隆 drop 都不该把连接关掉；而循环自己又持有 `Arc<Inner>`，
/// 所以"最后一个句柄消失"这件事只能有一个明确的载体。
pub struct LinkHandle {
    inner: Arc<Inner>,
}

impl LinkHandle {
    /// 主动停下（幂等）。
    pub fn shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.shutdown.notify_waiters();
    }
}

impl Drop for LinkHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 连到 Team 的客户端。克隆无意义，`spawn` 一次即可。
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    pub fn new(config: Config) -> Self {
        let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
        let (reconnect, _) = watch::channel(0u64);
        let initial_state = match config.missing() {
            // 没配置就别假装"正在连接"——那会让人以为在等网络
            Some(reason) => LinkState::Down(reason.to_string()),
            None => LinkState::Connecting,
        };
        Self {
            inner: Arc::new(Inner {
                config: RwLock::new(config),
                state: RwLock::new(initial_state),
                out: RwLock::new(None),
                pending: Mutex::new(HashMap::new()),
                events_tx,
                events_rx: Mutex::new(events_rx),
                seq: AtomicU64::new(0),
                closed: AtomicBool::new(false),
                shutdown: tokio::sync::Notify::new(),
                reconnect,
            }),
        }
    }

    /// 换一份配置并触发重连（幂等；连接字段没变就什么都不做）。
    ///
    /// 返回 `true` = 确实触发了重连。
    pub async fn reconfigure(&self, config: Config) -> bool {
        let changed = {
            let current = self.inner.config.read().await;
            current.link_changed(&config)
        };
        // 非连接字段（等待时长）也写回去：工具下一次读到的就是新值
        *self.inner.config.write().await = config;
        if !changed {
            return false;
        }
        tracing::info!("配置已变更，重连 Team");
        // bump 版本：当前会话与退避中的监督循环都会看到
        self.inner.reconnect.send_modify(|version| *version += 1);
        true
    }

    /// 当前配置的一份快照。
    pub async fn config(&self) -> Config {
        self.inner.config.read().await.clone()
    }

    /// 启动后台监督循环（连上、收发、断了重连），立刻返回。
    ///
    /// 返回的 [`LinkHandle`] 负责停止它。**必须持有**：drop 掉句柄就等于关掉
    /// 连接，而循环自己持有 `Arc<Inner>`，所以"最后一个句柄消失"这件事只能有
    /// 一个明确载体。
    pub fn spawn(&self) -> LinkHandle {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let mut events = inner.reconnect.subscribe();
            let mut backoff = Duration::from_secs(1);
            loop {
                if inner.closed.load(Ordering::SeqCst) {
                    break;
                }

                let config = inner.config.read().await.clone();
                if let Some(reason) = config.missing() {
                    // 没配置：不进连接循环，等配置变化（别空转刷日志）
                    *inner.state.write().await = LinkState::Down(reason.to_string());
                    tokio::select! {
                        _ = inner.shutdown.notified() => break,
                        _ = events.changed() => continue,
                    }
                }

                // 标记"这一版已经看过了"：否则下面 session 里的 changed() 会
                // 因为上一次改动而立刻返回，连接白建一次。
                events.borrow_and_update();
                match session(&inner, &config, &mut events).await {
                    Ok(()) => tracing::info!("连接已关闭，准备重连"),
                    Err(error) => tracing::warn!(%error, "连接失败，{}s 后重连", backoff.as_secs()),
                }

                // 配置刚变过就立刻重连，不要等退避
                if events.has_changed().unwrap_or(false) {
                    events.borrow_and_update();
                    backoff = Duration::from_millis(100);
                }
                tokio::select! {
                    _ = inner.shutdown.notified() => break,
                    _ = events.changed() => backoff = Duration::from_millis(100),
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
            tracing::debug!("监督循环已退出");
        });
        LinkHandle {
            inner: self.inner.clone(),
        }
    }

    pub async fn state(&self) -> LinkState {
        self.inner.state.read().await.clone()
    }

    /// 取就绪身份；未就绪时给一句人话（直接交给模型看）。
    pub async fn ready(&self) -> Result<Ready, String> {
        match self.state().await {
            LinkState::Ready(ready) => Ok(ready),
            LinkState::Connecting => Err(format!(
                "正在连接 Team 服务端（{}），请稍后重试",
                self.inner.config.read().await.url
            )),
            LinkState::Down(reason) => Err(format!(
                "与 Team 服务端的连接已断开（{reason}），正在自动重连，请稍后重试"
            )),
        }
    }

    /// 查成员目录（`channel_id = None` 时是整个工作区）。
    pub async fn request_members(
        &self,
        channel_id: Option<String>,
    ) -> Result<Vec<Member>, String> {
        let request_id = format!("mq-{}", self.inner.seq.fetch_add(1, Ordering::Relaxed));
        let frame = AgentInbound::QueryMembers {
            request_id: request_id.clone(),
            channel_id,
        };
        match self.request(frame, request_id).await? {
            AgentOutbound::Members { members, .. } => Ok(members),
            _ => Err("收到了非预期的响应帧".to_string()),
        }
    }

    /// 查一页频道历史。
    pub async fn request_history(
        &self,
        channel_id: &str,
        limit: usize,
        before_seq: Option<u64>,
    ) -> Result<HistoryPage, String> {
        let request_id = format!("hq-{}", self.inner.seq.fetch_add(1, Ordering::Relaxed));
        let frame = AgentInbound::QueryHistory {
            request_id: request_id.clone(),
            channel_id: channel_id.to_string(),
            limit,
            before_seq,
        };
        match self.request(frame, request_id).await? {
            AgentOutbound::History {
                messages, has_more, ..
            } => Ok(HistoryPage { messages, has_more }),
            _ => Err("收到了非预期的响应帧".to_string()),
        }
    }

    /// 发一个带 `request_id` 的查询，等对应的响应。
    ///
    /// 登记等待者必须**先于**发帧（见模块文档第三条）。
    async fn request(
        &self,
        frame: AgentInbound,
        request_id: String,
    ) -> Result<AgentOutbound, String> {
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .await
            .insert(request_id.clone(), tx);

        if let Err(error) = self.send(frame).await {
            self.inner.pending.lock().await.remove(&request_id);
            return Err(error);
        }

        let budget = Duration::from_secs(self.inner.config.read().await.query_timeout_secs);
        match tokio::time::timeout(budget, rx).await {
            Ok(Ok(frame)) => Ok(frame),
            // oneshot 被丢弃 = 连接断了（收尾时清空 pending）
            Ok(Err(_)) => Err("连接已断开，查询未完成".to_string()),
            Err(_) => {
                self.inner.pending.lock().await.remove(&request_id);
                Err(format!(
                    "查询超时（{}s），服务端未响应",
                    budget.as_secs()
                ))
            }
        }
    }


    /// 发一条消息。
    ///
    /// **没有回执**：服务端对 `SendMessage` 成功时不回帧，只在失败时回 `Error`。
    /// 所以这里只能保证"帧已交给连接"，不能保证"已落库"——不要对调用方假装
    /// 有更强的保证。
    pub async fn send_message(
        &self,
        channel_id: &str,
        text: &str,
        reply_to: Option<String>,
    ) -> Result<(), String> {
        self.send_blocks(
            channel_id,
            vec![Block::Text {
                text: text.to_string(),
            }],
            reply_to,
        )
        .await
    }

    /// 发任意 blocks（正文、附件……）。`send_message` 是只有正文的特例，
    /// `team_send_file` 用它带 `Block::Attachment`。
    pub async fn send_blocks(
        &self,
        channel_id: &str,
        blocks: Vec<Block>,
        reply_to: Option<String>,
    ) -> Result<(), String> {
        self.send(AgentInbound::SendMessage {
            channel_id: channel_id.to_string(),
            blocks,
            reply_to,
        })
        .await
    }

    /// 取一条事件（`Task` / `Message` / `Cancel` / `ApprovalDecision` / `Error`）。
    ///
    /// `Ok(None)` = 等到超时也没事件。这是 `team_wait_events` 的正常返回，
    /// 不是错误：模型据此决定继续等还是先做别的。
    pub async fn next_event(
        &self,
        timeout: Duration,
    ) -> Result<Option<AgentOutbound>, String> {
        let mut rx = self.inner.events_rx.lock().await;
        match tokio::time::timeout(timeout, rx.recv()).await {
            Ok(Some(frame)) => Ok(Some(frame)),
            Ok(None) => Err("事件通道已关闭（进程内异常）".to_string()),
            Err(_) => Ok(None),
        }
    }

    async fn send(&self, frame: AgentInbound) -> Result<(), String> {
        let guard = self.inner.out.read().await;
        match guard.as_ref() {
            Some(tx) => tx.send(frame).map_err(|_| "连接已断开".to_string()),
            None => Err(self.ready().await.err().unwrap_or_else(|| {
                "连接尚未就绪".to_string()
            })),
        }
    }
}

// ─────────────────────────── 监督循环 ───────────────────────────

async fn session(
    inner: &Arc<Inner>,
    config: &Config,
    events: &mut watch::Receiver<u64>,
) -> anyhow::Result<()> {
    *inner.state.write().await = LinkState::Connecting;
    tracing::info!(url = %config.url, "连接 Agent 网关");
    let (ws, _) = match tokio_tungstenite::connect_async(config.url.as_str()).await {
        Ok(pair) => pair,
        Err(error) => {
            // 连不上也要落状态：否则 `whoami` 会一直说"正在连接"，
            // 用户看不出是自己填错了还是服务端没起。
            *inner.state.write().await =
                LinkState::Down(format!("连不上 {}：{error}", config.url));
            return Err(error.into());
        }
    };
    let (mut sink, mut stream) = ws.split();

    // 首帧注册直接写 sink，不经队列：队列里的帧必须排在注册之后，
    // 而这时候队列还没建（下面才建）。
    write_frame(
        &mut sink,
        &AgentInbound::Register {
            token: config.token.clone(),
            capabilities: None,
            tools: None,
        },
    )
    .await?;

    let (tx, mut rx) = mpsc::unbounded_channel();
    *inner.out.write().await = Some(tx);

    let result = loop {
        tokio::select! {
            frame = rx.recv() => match frame {
                Some(frame) => {
                    if let Err(error) = write_frame(&mut sink, &frame).await {
                        break Err(error);
                    }
                }
                None => break Ok(()),
            },
            _ = inner.shutdown.notified() => break Ok(()),
            // 配置变了：主动断开，让监督循环用新地址/新令牌重连
            _ = events.changed() => {
                tracing::info!("配置变化，断开当前连接");
                break Ok(());
            }
            incoming = stream.next() => match incoming {
                Some(Ok(WsMessage::Text(text))) => handle_down(inner, text.as_str()).await,
                Some(Ok(WsMessage::Ping(payload))) => {
                    let _ = sink.send(WsMessage::Pong(payload)).await;
                }
                Some(Ok(WsMessage::Close(_))) | None => break Ok(()),
                Some(Ok(_)) => {}
                Some(Err(error)) => break Err(anyhow::anyhow!("读取失败: {error}")),
            },
        }
    };

    // 收尾顺序：先断出站（新的工具调用立刻拿到「正在连接」），
    // 再清 pending（让所有在等的查询立刻失败，而不是等满超时）。
    *inner.out.write().await = None;
    inner.pending.lock().await.clear();
    let reason = match &result {
        Ok(()) => "连接被关闭".to_string(),
        Err(error) => error.to_string(),
    };
    *inner.state.write().await = LinkState::Down(reason);
    result
}

async fn write_frame(sink: &mut WsSink, frame: &AgentInbound) -> anyhow::Result<()> {
    let json = serde_json::to_string(frame)?;
    sink.send(WsMessage::Text(json)).await?;
    Ok(())
}

async fn handle_down(inner: &Arc<Inner>, text: &str) {
    let Ok(frame) = serde_json::from_str::<AgentOutbound>(text) else {
        tracing::warn!("无法解析的下行帧，已忽略");
        return;
    };

    // 查询响应先处理：它要交给具体的等待者，不进事件队列
    let request_id = match &frame {
        AgentOutbound::History { request_id, .. } => Some(request_id.clone()),
        AgentOutbound::Members { request_id, .. } => Some(request_id.clone()),
        _ => None,
    };
    if let Some(request_id) = request_id {
        let waiter = inner.pending.lock().await.remove(&request_id);
        match waiter {
            Some(tx) => {
                let _ = tx.send(frame);
            }
            // 超时后才到的响应：丢掉是正确行为，但记一条便于排查慢查询
            None => tracing::warn!(%request_id, "查询响应找不到等待者（可能已超时）"),
        }
        return;
    }

    match frame {
        // 已在上面的分支里处理过，这里只为穷尽匹配
        AgentOutbound::History { .. } | AgentOutbound::Members { .. } => {}
        AgentOutbound::Registered {
            me,
            channels,
            server,
        } => {
            tracing::info!(
                agent = %me.display_name,
                channels = channels.len(),
                "已注册"
            );
            *inner.state.write().await = LinkState::Ready(Ready {
                me,
                channels,
                server_version: server.version,
            });
        }
        AgentOutbound::Ping => {
            // 心跳必须立刻回：等下次工具调用再回等于没回，
            // 服务端会认为这条连接已经死了。
            let sender = inner.out.read().await.clone();
            if let Some(tx) = sender {
                let _ = tx.send(AgentInbound::Pong);
            }
        }
        other => {
            // Task / Message / Cancel / ApprovalDecision / Error 都交给事件队列。
            // 满了只丢新的：旁听消息少看几条不影响正确性，而阻塞读会让
            // 整个连接卡住。
            if inner.events_tx.try_send(other).is_err() {
                tracing::warn!("事件队列已满，丢弃一条");
            }
        }
    }
}

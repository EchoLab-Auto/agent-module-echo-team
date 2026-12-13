# [框架] 事件订阅链路三处断点：帧有、订阅声明有、SDK 丢弃、宿主不发

**受影响的仓**：`echo-fabric-arch`（+ `EchoAgentCore` 侧无消费方）
**发现版本**：框架 `0.19.3` / Core `0.3.8`
**标签建议**：`bug` `protocol` `design`

## 结论先说

模块协议的**线格式和数据形状全都写好了**，但这条链路在三个地方断开，结果是：

> 一个 stdio 模块可以声明"我想订阅 X 事件"，然后永远收不到。

这比"协议没设计"更糟——从文档和类型定义上看不出问题，得一路追到实现才发现它是空的。

## 三处断点

### 一、线格式：存在 ✅

```rust
// echo-module-api/src/protocol.rs:34
/// 宿主 → 模块事件通知（仅已订阅的事件会送达）。
Event(EventNotification),
```

订阅声明的形状也定义了：

```rust
// echo-module-api/src/contribution.rs:138
pub struct EventContribution {
    #[serde(default)]
    pub subscribe: Vec<String>,
}
```

`Contribution::Events(EventContribution)` 是五个贡献变体之一，能力矩阵里标着"✅ 订阅"。

### 二、模块侧：帧被显式丢弃 ❌

```rust
// echo-module-sdk/src/serve.rs:384
HostToModule::Event(_) => {
    // 未订阅的事件：忽略（SDK 暂不提供事件钩子）。
}
```

`ModuleHandler` 上也确实没有对应方法——只有 `contributions` / `invoke` / `on_ready` / `on_cancel` / `on_drain`：

```rust
// echo-module-sdk/src/lib.rs:102,140,148
fn contributions(&self) -> Vec<Contribution>;
async fn invoke(&self, req: InvokeRequest) -> InvokeOutcome;
fn on_ready(&self, _host: HostClient) {}
```

**即使宿主发了，模块也拿不到。**

### 三、宿主侧：从不发 ❌

在 `echo-module-host` 里搜 `EventNotification` / `send_event` / `emit_event`：**零命中**。没有向已连接模块投递事件的 API。

Core 侧（`source/modules/core/src/`）同样零命中。

所以三处都断：**没有发送 API、传输被丢弃、处理器没有钩子**。

## 真实影响

`agent-module-echo-team` 需要"有人 @ 我这个 agent"这类**外部系统推来的**事件。因为收不到推送，它只能把接收做成**长轮询**：

```
team_wait_events(timeout_secs=60)
```

模型自己调这个工具，工具挂住最多 60 秒，有事件就返回。没人调 = 收不到。

这带来四个可观测的后果：

1. **响应延迟取决于模型想不想调**。人类 @ 了 agent，agent 可能几分钟后才发现。
2. **白等**。没人找它的时候，一次调用就是几十秒空转。
3. **工具表里多一个"专门用来等"的工具**，模型得先理解"我得主动去问"这件事，而这件事是框架缺陷的产物，不是业务语义。
4. **想真推送，只能升格成「实例模块」**（`Custom { kind: "echo-agent.instance" }`）——那是给聊天平台适配器准备的**重形态**（生命周期、收发、目录、管理动作、平台能力位……）。为了收一条事件背上整套，代价完全不成比例。

顺带一提：**MCP 规范里没有 push 通道**（它是"模型问、服务端答"）。所以"能收推送"恰恰是**模块协议相对 MCP 的独有优势**——一个已经设计好、却没有实现的优势。

## 建议

按依赖顺序做三件事，缺一不可：

**① SDK：加事件钩子**

```rust
#[async_trait]
impl ModuleHandler for MyModule {
    fn contributions(&self) -> Vec<Contribution> {
        vec![Contribution::Events(EventContribution {
            subscribe: vec!["echo-agent.channel.message".into()],
        })]
    }
    // 新增
    async fn on_event(&self, event: EventNotification) {}
}
```

`serve.rs:384` 那个分支改成转发给它。**这一处最简单，但也最没用——单独做它等于把帧从"丢弃"改成"交给一个永远收不到东西的回调"。**

**② 宿主：加投递 API**

`echo-module-host` 要能对某个 handle 发 `HostToModule::Event`，并且只发给 `subscribe` 里声明过的名字。

需要定的事：
- 未订阅就发 → 丢弃 + 日志，还是报错？（建议丢弃 + `debug` 日志，订阅是性能优化不是安全边界）
- 投递失败（模块没在跑 / 通道满）→ 语义是什么？（建议返回 bool，与 `hub.send_to_agent` 的既有风格一致）
- 背压：事件积压时丢新还是阻塞？（建议丢新 + 计数，阻塞会把宿主拖死）

**③ Core：产生事件**

谁产生、事件名怎么命名空间化（`echo-agent.*` vs 模块自己的域）、哪些事件该暴露给模块——这是真需要设计讨论的部分。

一个保守起点：只暴露**已经在走 Panel 帧的那批事件**（`ModuleEvent` 通道已有的），给它们稳定的名字。这样实现成本低，且能立刻验证链路通。

## 验收

一个 stdio 模块订阅了 `X`，宿主发一次 `X`：

1. 模块的 `on_event` 被调用，payload 与宿主发出的一致；
2. 没订阅 `Y` 的模块收不到 `X`；
3. 模块正在 `invoke` 长任务时不阻塞事件投递（并发处理）；
4. 模块崩溃/重连后，订阅声明随 `Register` 重放，不需要额外握手。

## 关联

- issue #1（socket 传输）：两条一起做，"外部系统驱动"类模块才能真正低成本存在
- `agent-module-echo-team` 的 `team_wait_events` 可以直接删掉，改为 `on_event` 驱动

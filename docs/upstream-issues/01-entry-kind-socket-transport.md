# [框架] EntryKind 缺少「独立进程 + socket」形态：一个进程只能说一种 stdio 协议

**受影响的仓**：`echo-fabric-arch`
**发现版本**：框架 `0.19.3` / Core `0.3.8`
**标签建议**：`enhancement` `transport` `design`

## 现象

模块的四种打包形态（`echo-module-loader/src/model.rs:10`）里，凡是**独立进程**，通信通道都只能是 stdin/stdout：

```rust
pub enum EntryKind {
    Builtin,   // 编进宿主
    Stdio,     // 独立进程，走 stdin/stdout  ← 唯一的外部进程形态
    Dylib,     // .so 插进宿主进程，走 socketpair
    Wasm,      // 实验
}
```

而 stdio 是**独占**的。于是：

> 一个进程同时只能对宿主说一种协议。

## 为什么这是个问题

模块协议设计上明确要求"帧只走 stdout，日志走 stderr"（`echo-module-sdk` 文档、各模块的 `main.rs` 都有这一条）。而业界另一套模块协议（MCP）的 stdio 传输是同样的约定。

两者的线格式还不一样：模块协议是 **4 字节小端长度前缀 + JSON**，MCP 是 **纯 JSON-RPC 按行**。写进同一个 stdout 就互相污染。

结果：一个想同时做「EchoAgent 模块」和「MCP server」的进程必须二选一。而这两件事的收益是完全正交的——

| 能力 | 只有模块协议 | 只有 MCP | 想要两者 |
|---|---|---|---|
| 进工具表 | ✅ | ✅（需 `agent-module-mcp` 中转） | 需要 |
| Panel UI 扩展 | ✅ | ❌ | **需要** |
| 人格级工具门控 | ✅ | ❌ | **需要** |
| 接第三方宿主（Claude Desktop 等） | ❌ | ✅ | 可能需要 |
| 收到宿主主动推的事件 | 见 issue #3（链路断） | ❌（MCP 规范无 push） | 需要 |

真实案例：`agent-module-echo-team`（EchoTeam 频道读写）。它在 MCP 形态下工作正常，但**加不了 Panel 配置卡片**——因为 Panel 只认识"被 Core 挂载的模块"，而这个进程是被 `agent-module-mcp` 拉起的普通子进程，Core 根本不知道它存在。

## 关键事实：管道已经铺好了

`echo-module-host/src/dylib.rs` 里已经有一套完整的 UnixStream 传输：

```
│    socketpair(AF_UNIX, SOCK_STREAM│SOCK_CLOEXEC) → (host_fd, module_fd)
│    host_fd → tokio::net::UnixStream → 帧编解码（与 stdio 逐位一致）
```

也就是说：**帧编解码、连接生命周期、读写任务拆分，全都已经写过了**，只是绑定在 `Dylib` 这个形态上（fd 由 fork 继承）。

而模块 SDK 侧本来就是传输无关的：

```rust
// echo-module-sdk/src/serve.rs:169
pub async fn serve_io<R, W>(handler: impl ModuleHandler, reader: R, writer: W)
where R: AsyncRead + Unpin, W: AsyncWrite + Unpin + Send + 'static
```

一个模块只要拿到任何 `AsyncRead + AsyncWrite` 就能跑协议，代码零改动。

## 建议

给 `EntryKind` 加一个形态（名字待定，`unix` / `socket`）：

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "socket"
command = "/path/to/agent-module-echo-team"
# 两种就绪约定，选一个：
socket = "/run/user/1000/echo-modules/echo-team.sock"   # 模块自己 listen，宿主连
# 或
socket = { inherit = false }                           # 宿主建 socket 并通过环境变量/fd 交给模块
```

模块侧用 `serve_io(handler, UnixStream::connect(path).split())`——**SDK 不需要改**。

### 必须处理的点

1. **启动顺序**：宿主是"先拉起再连"还是"连已有进程"。前者需要就绪重试 + 超时（复用现有 `HANDSHAKE_TIMEOUT` 语义），后者支持"模块先起、宿主后起"，但要做 socket 清理（stale socket 检测）。
2. **权限**：socket 文件落在 `$XDG_RUNTIME_DIR`，0600，天然比 stdio 更可控（能做 ACL）。
3. **Windows**：走 named pipe 或跳过该形态（`Dylib` 本来也只在 unix）。

### 收益

- 上面那张表的「想要两者」列变成可能：stdio 留给 MCP，socket 留给模块协议。
- 顺带解决另一个隐性问题：`stdio` 形态下模块无法在运行期向宿主"要东西"以外的任何交互（都压在一条双向流上），多一条通道就多一种隔离手段。

### 成本估算

帧层 0、连接层约 0（照抄 `dylib.rs` 的 `UnixStream` 分支）、新增的是**就绪判定 + 清理策略**。这是整条里唯一真正的工作量。

## 备选方案（如果不改框架）

拆成两个进程：一个 MCP server 负责连外部系统，一个极小的 Core 模块只负责 Panel UI 和配置读写，两者共享一个配置文件。

代价：每增加一个需要 UI 的外部模块，都要再拆一次。等于把"两档模块"固化成事实标准。

## 关联

- issue #2（握手超时硬编码）：socket 形态下工具表可以异步补，但握手预算仍然是设计约束
- issue #3（事件订阅链路断）：即使有了 socket，模块仍然收不到推送

---
prodoc: true
id: architecture
title: "架构：一条连接、两条接入路线"
x: 348
y: 48
link: ["settings-store | 设置与状态文件"]
---

# 架构：一条连接、两条接入路线

> **定位**：本文写这个仓库的两个 crate 在当前部署里的位置——Core 走「模块实例 + hook」，第三方宿主走「独立 MCP server」，以及为什么同一个 Agent 身份只能选一条。实现细节见 [MCP server](./mcp-server.md) 与 [Core 模块](./module.md)；两个文件的分工见 [设置与状态文件](./settings-store.md)。

## 两条接入路线

```text
Core 路线（实例 + hook）
  Core ──spawn stdio──> agent-module-echo-team ──ws──> Team /ws/agent
    │                     │  on_ready：连 Team / 看设置 / 写心跳
    │                     │  贡献：Text×4、Command×1、panel_ui×1、
    │                     │        echo-agent.instance（echoteam，6 个工具）
    │                     │
    │  ◀── submit_input ── 入站泵 ◀── AgentOutbound::Task ── Team
    │        └─> 每实例串行 worker ── AgentMessageHook ──> 一轮 turn

第三方 MCP 宿主路线
  Claude Desktop / Cursor ──stdio(MCP)──> echo-team-mcp ──ws──> Team /ws/agent
```

| 组件 | 拥有什么 | 不拥有什么 |
|---|---|---|
| `agent-module-echo-team`（Core 路线） | Team 连接、`echoteam` 实例与 6 个实例工具、4 个提示词文本块、面板命令域、状态心跳 | 独立 MCP 协议 |
| `echo-team-mcp` | 独立 MCP server：7 个工具、4 个提示词、连接与状态心跳 | Core 的实例 / hook |
| `panel-ui` 卡片 | 人看到的表单与状态 | 任何真值（经命令域读写） |

## 为什么同一个身份只走一条连接

服务端对同一个 agent id **只保留最后一条连接**：新连接建立时旧连接被顶掉。两个客户端都连，就会周期性地互踢——用户看到"消息时好时坏、回复重复或丢失"，日志里两条连接却都正常。所以「同一个 Agent 身份只选一种接入方式」是硬约束。

Core 路线还有一条约束把连接钉在模块里：`core_api.submit_input` 只认**注册了实例贡献的模块进程**。要让 Team 的 `Task` 变成一轮 turn，收任务和持有连接必须在同一个进程。所以旧版「`agent-module-mcp` 拉起 `echo-team-mcp`、模块通过两个文件协作」的双进程分工已废弃；升级时要把 `echo-agent.mcp` 下同身份的 `servers` 条目删掉。

## 能力定义仍然一份

工具与提示词定义留在 `echo-team-mcp` crate，两条路共用：

- **工具**：`tools::all()` 是 7 个工具的唯一定义；`tools::instance_decls()` 从同一份 schema 派生实例用的 6 个（去掉 `team_wait_events`）。MCP 的 `call_tool` 与实例入口共用 `TeamServer::invoke_tool` 这一份实现。
- **提示词**：`prompts::TEMPLATES` 是 4 个模板的唯一定义。Core 的 Text 贡献正文取自同一个常量（`prompts::body`），不是另一份副本。
- **面板卡片**：需要「被 Core 挂载的模块」这个身份，纯 MCP 给不了——这是模块仍存在的理由。

## 实例 hook 怎么起 turn

```text
Team ──AgentOutbound::Task──> spawn_inbound_pump
    ──task_to_wire（IncomingMessage）──> core_api.submit_input
    ──> Core 每实例串行 worker ──> AgentMessageHook ──> 一轮 turn
    ──> 模型按 hook_transport 提示用 team_send_message 回复
```

- `submit_input` 反压时小步退避重试 3 次；重试耗尽只记日志（任务丢了总比泵卡死强）。
- 实例 op 由 Core 以 `<instance>:<op>` 寻址：`echoteam:start` / `echoteam:stop` 回 ok，`echoteam:custom` 是工具调用的统一入口。
- 实例工具里**没有 `team_wait_events`**：事件队列归入站泵消费，再给模型一个等待工具就是两条消费路径互抢。它只留给没有 hook 的独立 MCP。

## 边界

- **一条连接 = 一个 Agent 账号**：Core 路线多身份 = 多条 `[[module]]` 条目（同一个二进制、不同 `ECHOTEAM_PROFILE` / `ECHOTEAM_PERSONA`，各起一个进程、各一档配置、各归一个人格）；第三方宿主配多条 `servers`，各自指向一个 `echo-team-mcp`。
- **不做流式**：`team_send_message` 一次发完整消息。要流式得走 `echoteam-agent-sdk` 那条路。
- **不碰加密频道**：服务端没有频道密钥，查询直接返回错误。
- **推送**：Core 路线由 Team 的 Task 推动；独立 MCP 没有 push 通道，收消息靠 `team_wait_events` 长轮询。

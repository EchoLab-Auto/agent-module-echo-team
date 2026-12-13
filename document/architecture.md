---
prodoc: true
id: architecture
title: "架构：能力与界面分开"
x: 348
y: 48
link: ["settings-store | 设置与状态文件"]
---

# 架构：能力与界面分开

> **定位**：本文写这个仓库里两个 crate 为什么这样切、它们各自拥有什么、以及"模块不自己连 Team"这条硬约束的来由。具体实现细节在 [MCP server](./mcp-server.md) 与 [Core 模块](./module.md)；两个文件的分工见 [设置与状态文件](./settings-store.md)。

## 三个角色

```text
agent-module-mcp（Core 内置的 MCP client）
    │ spawn 子进程 + stdio，把工具接进工具表
    ▼
echo-team-mcp ──────────ws──────────> Team /ws/agent
    │ ① 读 agent.json（每秒看 mtime）
    │ ② 写 status.json（每 2 秒心跳）
    ▼
agent-module-echo-team ──> Panel 侧边栏卡片
    │ ① 写 agent.json（面板改了设置）
    │ ② 读 status.json（显示连没连上）
    │ ③ 把提示词模板交给 Core
```

三个进程都是 Core 拉起的子进程，但**互不知道对方存在**。它们只共享两个文件——所以任何一个重启都不影响另一个。

| 角色 | 拥有什么 | 不拥有什么 |
|---|---|---|
| `echo-team-mcp` | Team 连接、工具定义、提示词正文、状态心跳 | 界面、配置的写入口 |
| `agent-module-echo-team` | 面板卡片、设置写入口、提示词文本块 | Team 连接、工具定义 |
| Panel 卡片 | 人看到的表单与状态 | 任何真值（只读写上述两个文件） |

## 为什么能力与界面分开

如果合成一个模块，会撞上两个具体问题：

**一、要么两套工具定义，要么一个模块里塞一个 MCP client。** 工具本该由 MCP 定义——那是它存在的意义：同一份定义给 Core 用也给第三方宿主（Claude Desktop / Cursor）用。模块再声明一份就是两套，同名会去重、不同名会让模型看到重复能力，而两份迟早不同步。反过来让模块自己当 MCP client，则等于 Core 里有两个 client（`agent-module-mcp` 已经是一个）。

**二、面板卡片是纯 MCP 给不了的。** 它需要"被 Core 挂载的模块"这个身份：Panel 只加载在 Core 里登记过的扩展。一个 MCP 子进程不管多能干，Panel 都不知道它存在。

所以切法是硬的：**能力归 MCP，界面归模块**。两边通过文件协作，单向依赖，没有隐式的双向调用。

## 为什么模块不自己连 Team

这条是硬约束，不是偏好。

服务端对同一个 agent id **只保留最后一条连接**：新连接建立时旧连接被顶掉。如果模块也连一条，两个客户端会周期性地互踢——用户看到的是"消息时好时坏、回复重复或丢失"，而日志里两条连接都在正常工作。

那比"看不到状态"严重得多。所以连接只有 `echo-team-mcp` 一条，模块通过状态文件观察它，而不是自己连一条去测。

## 提示词为什么要绕一道

Core 的 `agent-module-mcp` 目前只转发 MCP 的**工具**，不转发 `prompts`。所以提示词进不了 Core 的提示词装配。

要让模型的每轮上下文里带上 Team 的发言规矩，只能由模块声明成 Text 贡献。但正文取自 `echo_team_mcp::prompts::TEMPLATES`——**同一个常量**，不是另一份副本。所以：

```text
第三方宿主  ──prompts/list + prompts/get──>  echo-team-mcp
Core       ──Text 贡献（正文取自同一常量）──>  agent-module-echo-team
```

两条路的正文永远一致。这也是"提示词该放在 MCP 里"这个判断仍然成立的原因——绕的是运输，不是定义。

## 边界

- **不做多身份**：一条连接 = 一个 Agent 账号。两个身份就配两个 `servers` 条目，各自指向一个 `echo-team-mcp` 进程。
- **不做流式**：`team_send_message` 一次发完整消息。要流式得走 `echoteam-agent-sdk` 那条路。
- **不碰加密频道**：服务端没有频道密钥，查询直接返回错误。
- **不做推送**：MCP 规范没有 push 通道，收消息靠 `team_wait_events` 长轮询。真推送需要 Core 的模块事件链路（订阅声明有了、传输也定义了，但 SDK 丢弃、宿主不发——见仓库提交记录里那份上游问题清单）。

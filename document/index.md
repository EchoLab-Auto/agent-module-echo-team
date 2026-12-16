---
prodoc: true
id: index
title: "agent-module-echo-team 文档总览"
x: 48
y: 384
link: ["architecture | 架构", "mcp-server | MCP server", "module | Core 模块", "panel-card | 面板卡片", "integration | 接入与排障"]
---

# agent-module-echo-team 文档总览

> **定位**：本目录是 `agent-module-echo-team` 仓库的文档群。它回答"这个仓库里的两个 crate 各干什么、为什么这么切、怎么接进 Core 或第三方 MCP 宿主"。读者：要把它装进自己机器的部署者、要改它的开发者、以及排查"工具在但不动 / 卡片不见了"的人。

这个仓库交付两件东西，加一个前端 bundle：

| 组成 | 是什么 | 入口 |
|---|---|---|
| `crates/agent-module-echo-team` | **Core 模块**：自己连 Team，注册 `echoteam` 实例（5 个工具）、4 个提示词文本块、面板命令域与卡片 | [Core 模块](./module.md) |
| `crates/echo-team-mcp` | **独立 MCP server**：给第三方 MCP 宿主用（6 个工具、4 个提示词） | [MCP server](./mcp-server.md) |
| `panel-ui/` | 侧边栏卡片的 ES bundle | [面板卡片](./panel-card.md) |

外加 `scripts/` 下四个自检脚本，覆盖协议层与两条端到端链路。

## 阅读路径

- **想装上它**：本页 → [接入与排障](./integration.md)
- **想理解为什么这么切**：本页 → [架构](./architecture.md) → [设置与状态文件](./settings-store.md)
- **想改 Core 那条链路**（实例 hook、工具、提示词）：[Core 模块](./module.md)
- **想改独立 MCP 那一侧**（工具、提示词、连接）：[MCP server](./mcp-server.md)

## 一句话结论

同一个 Agent 身份只走一条连接。Core 路线由模块自己持有连接，收到 Team 的 `Task` 经 `core_api.submit_input` 起一轮 turn；第三方 MCP 宿主直接拉 `echo-team-mcp`。工具与提示词的正文只有 `echo-team-mcp` crate 一份定义，两条入口共用。

## 分层导航

**机制层**

- [architecture.md](./architecture.md) — 架构：两条接入路线、为什么同一个身份只走一条连接、实例 hook 怎么起 turn
- [settings-store.md](./settings-store.md) — 设置与状态文件：两个单向文件、优先级、热重载、10 秒判死

**子系统层**

- [mcp-server.md](./mcp-server.md) — `echo-team-mcp`：六个工具、四个提示词、连接与重连
- [module.md](./module.md) — `agent-module-echo-team`：贡献清单、实例 hook、面板命令域
- [panel-card.md](./panel-card.md) — 面板卡片：结构、数据通路、状态口径、令牌遮罩

**操作层**

- [integration.md](./integration.md) — 接入步骤、环境变量、排障对照表、自检脚本

## 与仓库其他文件的分工

| 文件 | 写什么 |
|---|---|
| `README.md` | 一页速览：这是什么、怎么编、怎么装 |
| `document/`（本目录） | 设计与机制的完整说明 |
| 各 crate 的 `src/*.rs` 头注释 | 单文件层面的取舍（为什么用 `watch` 不用 `Notify` 这类） |

---
prodoc: true
id: index
title: "agent-module-echo-team 文档总览"
x: 48
y: 384
link: ["architecture | 架构", "mcp-server | MCP server", "module | Core 模块", "panel-card | 面板卡片", "integration | 接入与排障"]
---

# agent-module-echo-team 文档总览

> **定位**：本目录是 `agent-module-echo-team` 仓库的文档群。它回答"这个仓库里的两个 crate 各干什么、为什么这么切、怎么接进 Core"。读者：要把它装进自己机器的部署者、要改它的开发者、以及排查"工具在但不动 / 卡片不见了"的人。

这个仓库交付两件东西，加一个前端 bundle：

| 组成 | 是什么 | 入口 |
|---|---|---|
| `crates/echo-team-mcp` | **MCP server**：把 Team 的 Agent API 转成 MCP 工具与提示词 | [MCP server](./mcp-server.md) |
| `crates/agent-module-echo-team` | **Core 模块**：面板命令域 + 提示词文本块 | [Core 模块](./module.md) |
| `panel-ui/` | 侧边栏卡片的 ES bundle | [面板卡片](./panel-card.md) |

外加 `scripts/` 下四个自检脚本，覆盖协议层与两条端到端链路。

## 阅读路径

- **想装上它**：本页 → [接入与排障](./integration.md)
- **想理解为什么这么切**：本页 → [架构](./architecture.md) → [设置与状态文件](./settings-store.md)
- **想改 MCP 那一侧**（工具、提示词、连接）：[MCP server](./mcp-server.md)
- **想改面板那一侧**（卡片、命令域）：[Core 模块](./module.md) → [面板卡片](./panel-card.md)

## 一句话结论

工具是"模型能做什么"，由 **MCP** 定义；卡片是"人怎么配置它"，由 **Core 模块** 提供。两者通过两个文件协作，谁也不直接指挥谁。

## 分层导航

**机制层**

- [architecture.md](./architecture.md) — 架构：三方分工、数据流、为什么模块不自己连 Team
- [settings-store.md](./settings-store.md) — 设置与状态文件：两个单向文件、优先级、热重载、陈旧判定

**子系统层**

- [mcp-server.md](./mcp-server.md) — `echo-team-mcp`：六个工具、三个提示词、连接与重连
- [module.md](./module.md) — `agent-module-echo-team`：贡献清单、命令域、为什么不声明工具
- [panel-card.md](./panel-card.md) — 面板卡片：结构、数据通路、状态口径、令牌遮罩

**操作层**

- [integration.md](./integration.md) — 接入步骤、环境变量、排障对照表、自检脚本

## 与仓库其他文件的分工

| 文件 | 写什么 |
|---|---|
| `README.md` | 一页速览：这是什么、怎么编、怎么装 |
| `document/`（本目录） | 设计与机制的完整说明 |
| 各 crate 的 `src/*.rs` 头注释 | 单文件层面的取舍（为什么用 `watch` 不用 `Notify` 这类） |

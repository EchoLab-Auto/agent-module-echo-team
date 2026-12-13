# 上游问题清单

`agent-module-echo-team` 开发过程中遇到的、属于上游（框架 / Core）的问题。按"改完之后这个模块能少哪些妥协"排序。

| # | 标题 | 仓 | 类型 | 成本 | 值不值得做 |
|---|---|---|---|---|---|
| 01 | [EntryKind 缺 socket 形态](01-entry-kind-socket-transport.md) | 框架 | 设计 | 中 | **高**：一个进程能同时说两种协议 |
| 03 | [事件订阅链路三处断点](03-module-event-subscription-broken.md) | 框架 + Core | Bug | 中 | **高**：模块协议相对 MCP 的独有优势，现在是空的 |
| 04 | [配置只读 + 凭证无处安放](04-module-config-readonly-and-secrets.md) | Core | 设计 | 中～高 | **高**：阻塞所有"需要配置的模块" |
| 02 | [握手超时硬编码 5s](02-handshake-timeout-hardcoded.md) | 框架 | 设计 | 低～中 | 中：能消掉一类"自建缓存"的重复劳动 |
| 05 | [`panel_ui` 缺公开契约](05-panel-ui-contract.md) | Core | 可维护性 | **低** | 中：主要是提 pub + 写文档 |

## 它们之间的关系

```
01 socket 传输 ────┐
                   ├──> 让「一个外部进程既是 Core 模块又是 MCP server」成立
03 事件订阅 ───────┘

04 配置 + 凭证 ────────> 让「模块拥有自己的配置」成立（Panel 卡片的前提）
05 panel_ui 契约 ──────> 同一类问题：宿主自定义贡献都该有公开契约
```

02 相对独立，但和 01 一起做能顺带解决"连不上后端"的超时语义。

## 这些问题对本模块意味着什么

做完 01 + 03 + 04 之后，`agent-module-echo-team` 可以：

- 删掉 `team_wait_events`（改用 `on_event` 推送）
- 工具表从"静态写死"变回"连上后动态获取"
- 加 Panel 配置卡片，改完热生效，不用重启 Core
- 同时保留 MCP 形态给第三方宿主用

现在它做的那些妥协——静态工具表、长轮询、自己定 token 文件路径、没有 UI——**每一条都能对应到上面某个 issue**，没有一条是业务本身要求的。

## 关于创建方式

这些文件是离线的 issue 草稿。本机没有 `gh` CLI、没有 GitHub token，只有 SSH key（SSH 不能建 issue）。

要真正提交，两条路：

1. 手动复制到对应仓的 New Issue 页面；
2. 给本机配一个带 `repo` 权限的 token 或 `gh auth login`，我批量提交。

标题已经写在每个文件的第一行 `# ` 处，可直接用作 issue 标题。

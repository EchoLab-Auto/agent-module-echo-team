//! EchoTeam 模块的 Panel UI 扩展入口。
//!
//! # 边界
//!
//! 面板壳只提供四件事：**扩展注册表**、**事件钩子**、**命令发送**、**插槽
//! 上下文**。它不知道"EchoTeam"是什么，也没有任何 Team 相关的字段或类型。
//! 本文件把 Team 接到那四个点上：
//!
//! | 面板能力 | 这里怎么用 |
//! |---|---|
//! | `railCardSlots` | **必须先登记**：布局数组是渲染的唯一真源（见下） |
//! | `railCards` | 侧边栏卡片：编辑服务端地址与 Agent 令牌 |
//! | `hooks.acceptEvent` | 拦下本模块的命令回执，自己投影 |
//! | `hooks.setup` | 人格/连接变化时重读设置 |
//!
//! # 为什么 `railCardSlots` 与 `railCards` 都要写
//!
//! 面板的边栏布局（`localStorage: echo-panel-rail-layout`）是渲染的**唯一真源**：
//! `railCardsFor` 只渲染**已在该数组里**的 id，门控再怎么满足都没用。新扩张的
//! 卡片靠 `rail-layout.ts` 的 `syncExtensionSlots` 补位，而它只读
//! `railCardSlots`（`panelRailCardIds()`），**不看** `railCards()`。
//!
//! 所以只写 `railCards()` 的后果是：这张卡永远进不了布局、永远不渲染，
//! 而且完全没有报错——面板看起来一切正常，只是少一张卡。这是踩过的坑。
//!
//! 两者的分工：`railCardSlots` 声明"我有哪些稳定的卡片 id"（布局要知道），
//! `railCards` 每次重算"这张卡此刻长什么样"（标题、计数、组件）。

import { watch } from 'vue';
import { definePanelExtension, registerPanelExtension, state } from '@echo-agent/panel';

import TeamConnectionCard from './components/TeamConnectionCard.vue';
import { MODULE_ID, consumeInvokeResult, loadAllSettings } from './echo-team-store';

/** 卡片 id（与 `railCardSlots` / `railCards` 里必须一致）。 */
const CARD_ID = 'echo-team-connection';

registerPanelExtension(
  definePanelExtension({
    id: MODULE_ID,

    // ① 先登记槽位：布局靠它把卡片补进列的数组（见模块文档）
    railCardSlots: [CARD_ID],

    hooks: {
      /** 本模块的命令回执自己消费（返回 false = 不进壳的通用 reducer）。 */
      acceptEvent(event) {
        const frame = event as Record<string, unknown>;
        const result = frame.ModuleInvokeResult as
          | { module?: string; method?: string; ok?: boolean; data?: unknown; error?: string }
          | undefined;
        if (result && consumeInvokeResult(result)) return false;
        return true;
      },
      /** 连接恢复 / 切换人格时重读一次设置：可能是另一台 Team。 */
      setup(context) {
        watch(
          () => [state.connected, context.core.value, context.teamId.value] as const,
          () => {
            if (state.connected) loadAllSettings();
          },
          { immediate: true },
        );
      },
    },

    // ② 再给定义：无条件显示。
    //
    // 装上但还没配令牌时，这张卡片正是用户唯一需要看到的东西——按"配置好没好"
    // 门控等于没有任何入口去填地址。
    //
    // 不显示计数徽标：工具归 `agent-module-mcp` 管，模块不知道它挂了几个。拿一个
    // 猜出来的数字装点门面，不如只让状态行说清楚"连没连上"。
    railCards() {
      return [
        {
          id: CARD_ID,
          title: 'EchoTeam',
          minHeight: 240,
          component: TeamConnectionCard,
        },
      ];
    },
  }),
);

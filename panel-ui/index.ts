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
//! | `railCards` | 侧边栏卡片：编辑服务端地址与 Agent 令牌 |
//! | `hooks.acceptEvent` | 拦下本模块的命令回执，自己投影 |
//! | `hooks.setup` | 人格/连接变化时重读设置 |
//!
//! # 为什么只做一张卡片
//!
//! 这个模块在面板上要解决的**只有一件事**：让"连哪台 Team、用哪个身份"能在
//! 界面里改掉。工具、提示词、频道内容都在各自的界面里，塞进这张卡片只会
//! 让它变成一个什么都装的小房子。

import { watch } from 'vue';
import {
  definePanelExtension,
  registerPanelExtension,
  state,
} from '@echo-agent/panel';

import TeamConnectionCard from './components/TeamConnectionCard.vue';
import {
  MODULE_ID,
  consumeInvokeResult,
  loadSettings,
  settings,
} from './echo-team-store';

registerPanelExtension(
  definePanelExtension({
    id: MODULE_ID,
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
            if (state.connected) loadSettings();
          },
          { immediate: true },
        );
      },
    },
    railCards() {
      // 无条件显示：模块装上但还没配令牌时，这张卡片正是用户需要看到的东西
      // （否则用户没有任何入口去填地址）。
      //
      // `count` 不用工具数：工具归 `agent-module-mcp` 管，模块不知道它挂了几个。
      // 拿一个猜出来的数字显示，不如只标"连上了没有"。
      const view = settings.value;
      return [
        {
          id: 'echo-team-connection',
          title: 'EchoTeam',
          count: view?.connected ? undefined : view ? 1 : undefined,
          countTitle: '待配置',
          minHeight: 240,
          component: TeamConnectionCard,
        },
      ];
    },
  }),
);

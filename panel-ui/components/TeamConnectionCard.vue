<!--
  侧边栏卡片：EchoTeam 连接设置。

  ## 为什么这不是一个"关于"页

  面板里能改的东西应该是**用户真的会改**的东西。Team 地址与令牌正是这一类：
  换一台服务器、换一个 bot 身份，都不该要求用户去翻 `~/.config` 下的 JSON
  再重启 Core。

  ## 多身份（一个档 = 一个 EchoTeam 账号）

  每个 EchoTeam 身份在 Core 里是一条 `[[module]]` 条目（模块 id 默认档
  `echo-agent.echo-team`，具名档 `echo-agent.echo-team.<profile>`）。卡片从
  `state.modules` 找出全部 EchoTeam 模块，顶部的档选择条在它们之间切换；
  每档的地址/令牌互相独立（各自的 `agent.json`），改一个不会顶掉另一个。

  ## 视觉上的取舍

  只用最朴素的原生标签 + 局部样式，不引 `ui-frame` 的组件：
  面板已经在全局提供样式，卡片再引一套组件库会让"谁覆盖谁"取决于加载顺序，
  而这种耦合会随 ui-frame 的版本升级突然断掉。
-->
<template>
  <div class="team-card">
    <!-- 多身份时的档选择条：单身份不显示（不占地方） -->
    <div v-if="moduleIds.length > 1" class="team-card__tabs" role="tablist" aria-label="EchoTeam 身份">
      <button
        v-for="id in moduleIds"
        :key="id"
        type="button"
        role="tab"
        class="team-card__tab"
        :class="{ 'team-card__tab--active': id === selected }"
        :aria-selected="id === selected"
        @click="selected = id"
      >
        {{ tabLabel(id) }}
      </button>
    </div>

    <label class="team-card__field">
      <span class="team-card__label">
        服务端地址
        <em v-if="identityHint" class="team-card__hint">{{ identityHint }}</em>
      </span>
      <input
        v-model="url"
        class="team-card__input"
        type="text"
        spellcheck="false"
        placeholder="ws://127.0.0.1:8788/ws/agent"
        @keydown.enter="save"
      />
    </label>

    <label class="team-card__field">
      <span class="team-card__label">
        Agent 令牌
        <em v-if="current?.has_token" class="team-card__hint">{{ current.token_hint }}</em>
      </span>
      <input
        v-model="token"
        class="team-card__input"
        type="password"
        spellcheck="false"
        :placeholder="current?.has_token ? '已配置，留空表示不修改' : 'atk_…'"
        @keydown.enter="save"
      />
    </label>

    <div class="team-card__actions">
      <button
        class="team-card__button"
        type="button"
        :disabled="isBusy || !url.trim() || selected === ''"
        @click="save"
      >
        {{ isBusy ? '连接中…' : '保存并连接' }}
      </button>
      <button
        class="team-card__button team-card__button--ghost"
        type="button"
        :disabled="isBusy || selected === ''"
        @click="refresh"
      >
        刷新状态
      </button>
    </div>

    <p v-if="statusLine" class="team-card__status" :class="statusTone">{{ statusLine }}</p>
    <p v-else-if="hint" class="team-card__status team-card__status--muted">{{ hint }}</p>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue';
import { state } from '@echo-agent/panel';

import {
  busyByModule,
  echoTeamModuleIds,
  lastActionByModule,
  loadSettings,
  refreshStatus,
  saveSettings,
  settingsByModule,
} from '../echo-team-store';

const url = ref('');
const token = ref('');

/**
 * 已挂载的 EchoTeam 模块（响应式）：面板收到 `ModulesList` 后自动更新。
 * 默认档（`echo-agent.echo-team`）排最前，其余按 id 字典序。
 */
const moduleIds = computed(() => {
  // 读一下 state 让 computed 依赖到模块表变化（echoTeamModuleIds 内部也读它）。
  void (state as unknown as { modules?: unknown[] }).modules;
  return echoTeamModuleIds();
});

/** 当前选中的模块 id（= 一个 EchoTeam 身份）。 */
const selected = ref('');

watch(
  moduleIds,
  (ids) => {
    if (ids.length > 0 && !ids.includes(selected.value)) selected.value = ids[0]!;
  },
  { immediate: true },
);

/** 切到某一档时拉一次它的设置（顺便清空上一档的令牌输入）。 */
watch(
  selected,
  (id) => {
    token.value = '';
    if (id !== '') loadSettings(id);
  },
  { immediate: true },
);

const current = computed(() => settingsByModule.value[selected.value] ?? null);
const lastAction = computed(() => lastActionByModule.value[selected.value] ?? null);
const isBusy = computed(() => busyByModule.value[selected.value] === true);

/** 选中档的归属信息（人格 / 实例名）：多身份时一眼分清这是谁。 */
const identityHint = computed(() => {
  const value = current.value;
  if (!value) return '';
  const parts: string[] = [];
  if (value.persona) parts.push(`人格 ${value.persona}`);
  if (value.instance && value.instance !== 'echoteam') parts.push(`实例 ${value.instance}`);
  return parts.join(' · ');
});

/** 档标签：优先用设置里的档名，其次模块 id 的后缀。 */
function tabLabel(moduleId: string): string {
  const settings = settingsByModule.value[moduleId];
  if (settings?.profile) return settings.profile;
  if (moduleId === 'echo-agent.echo-team') return '默认';
  return moduleId.slice('echo-agent.echo-team.'.length);
}

// 设置到达时填进输入框。令牌永远留空：模块只回遮罩，明文不该再出现在页面里。
watch(
  [current, selected],
  ([value]) => {
    url.value = value ? value.url : '';
  },
  { immediate: true },
);

onMounted(() => {
  for (const id of moduleIds.value) loadSettings(id);
});

/**
 * 状态行优先显示动作结果（它更新鲜），否则回落到快照里的连接状态。
 *
 * `connected` 来自模块写的心跳，是"真的注册成功"，不是
 * "面板觉得应该连上了"。
 */
const statusLine = computed(() => {
  if (lastAction.value?.message) return lastAction.value.message;
  const value = current.value;
  if (!value) return '';
  if (!value.has_token) return '还没配置令牌';
  if (value.connected) return `已连接 · ${value.agent ?? ''}`.trim();
  return value.detail || '已配置，但还没连上';
});

const statusTone = computed(() => {
  if (lastAction.value?.message) {
    return lastAction.value.connected === false
      ? 'team-card__status--error'
      : 'team-card__status--ok';
  }
  if (current.value?.connected) return 'team-card__status--ok';
  return 'team-card__status--muted';
});

/** 两个文件在哪——排查时最常需要的信息。 */
const hint = computed(() => {
  const value = current.value;
  if (!value) return '';
  return `设置 ${value.path} · 状态 ${value.status_path}`;
});

function save(): void {
  if (selected.value === '' || !url.value.trim()) return;
  // 令牌留空 = 不改（模块侧也是这么理解的，两边必须一致）
  saveSettings(selected.value, { url: url.value.trim(), token: token.value.trim() });
  token.value = '';
}

function refresh(): void {
  if (selected.value === '') return;
  refreshStatus(selected.value);
  loadSettings(selected.value);
}
</script>

<style scoped>
.team-card {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 4px 2px;
  font-size: 12px;
}

.team-card__tabs {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.team-card__tab {
  padding: 4px 10px;
  border-radius: 999px;
  border: 1px solid var(--et-border, rgba(128, 128, 128, 0.3));
  background: transparent;
  color: var(--et-text-muted, #8a8f98);
  font-size: 11px;
  font-family: inherit;
  cursor: pointer;
}

.team-card__tab--active {
  color: var(--et-accent, #6b8afd);
  border-color: var(--et-accent, #6b8afd);
}

.team-card__field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.team-card__label {
  color: var(--et-text-muted, #8a8f98);
  font-size: 11px;
  letter-spacing: 0.02em;
}

.team-card__hint {
  margin-left: 6px;
  font-style: normal;
  opacity: 0.7;
}

.team-card__input {
  width: 100%;
  padding: 6px 8px;
  border-radius: 6px;
  border: 1px solid var(--et-border, rgba(128, 128, 128, 0.3));
  background: var(--et-surface-sunken, rgba(0, 0, 0, 0.12));
  color: inherit;
  font-size: 12px;
  font-family: inherit;
}

.team-card__input:focus {
  outline: none;
  border-color: var(--et-accent, #6b8afd);
}

.team-card__actions {
  display: flex;
  gap: 8px;
  margin-top: 2px;
}

.team-card__button {
  flex: 1;
  padding: 6px 10px;
  border-radius: 6px;
  border: 1px solid transparent;
  background: var(--et-accent, #6b8afd);
  color: #fff;
  font-size: 12px;
  cursor: pointer;
}

.team-card__button:disabled {
  opacity: 0.5;
  cursor: default;
}

.team-card__button--ghost {
  flex: 0 0 auto;
  background: transparent;
  border-color: var(--et-border, rgba(128, 128, 128, 0.3));
  color: inherit;
}

.team-card__status {
  margin: 0;
  line-height: 1.5;
  word-break: break-word;
}

.team-card__status--ok {
  color: var(--et-success, #3fa46a);
}

.team-card__status--error {
  color: var(--et-danger, #d1534b);
}

.team-card__status--muted {
  color: var(--et-text-muted, #8a8f98);
}
</style>

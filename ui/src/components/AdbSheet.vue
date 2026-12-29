<script setup lang="ts">
import { computed } from 'vue';
import { MiuixBottomSheet, MiuixButton, MiuixCard, MiuixDivider } from 'miuix-vue';
import { adbSourceLabel, formatClock, type AdbStatus } from '../types';

const props = defineProps<{
  open: boolean;
  status: AdbStatus;
  repairing: boolean;
}>();

const emit = defineEmits<{
  (e: 'update:open', val: boolean): void;
  (e: 'repair'): void;
}>();

const modelOpen = computed({
  get: () => props.open,
  set: (v: boolean) => emit('update:open', v),
});

const reversedLogs = computed(() => [...props.status.logs].reverse());
</script>

<template>
  <MiuixBottomSheet v-model="modelOpen" title="ADB 引擎诊断">
    <div style="display: flex; flex-direction: column; gap: 12px; padding-bottom: 12px">
      <div style="display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px">
        <div
          style="
            padding: 11px 10px;
            border-radius: 14px;
            background: var(--w-recessed);
            display: flex;
            flex-direction: column;
            gap: 3px;
          "
        >
          <span class="w-kv-k">版本</span>
          <span class="w-kv-v mono">{{ status.client_version?.split('-')[0] ?? '未知' }}</span>
        </div>
        <div
          style="
            padding: 11px 10px;
            border-radius: 14px;
            background: var(--w-recessed);
            display: flex;
            flex-direction: column;
            gap: 3px;
          "
        >
          <span class="w-kv-k">监听端口</span>
          <span class="w-kv-v mono">:{{ status.server_port }}</span>
        </div>
        <div
          style="
            padding: 11px 10px;
            border-radius: 14px;
            background: var(--w-recessed);
            display: flex;
            flex-direction: column;
            gap: 3px;
          "
        >
          <span class="w-kv-k">引擎来源</span>
          <span class="w-kv-v">{{ adbSourceLabel(status.source) }}</span>
        </div>
      </div>

      <div class="w-cta-full">
        <MiuixButton type="primary" :disabled="repairing" @click="emit('repair')">
          {{ repairing ? '正在自检并重启 ADB 服务…' : '自检并修复 ADB 服务' }}
        </MiuixButton>
      </div>

      <MiuixCard class="w-card">
        <div v-if="reversedLogs.length === 0" class="w-card-pad" style="color: var(--w-ink-3); font-size: 12.5px">
          暂无诊断日志
        </div>
        <template v-else>
          <div
            v-for="(entry, i) in reversedLogs"
            :key="entry.id"
          >
            <div style="padding: 12px 14px; display: flex; flex-direction: column; gap: 4px">
              <div style="display: flex; align-items: center; justify-content: space-between; gap: 8px">
                <span
                  class="w-pill"
                  :class="
                    entry.level === 'fixed'
                      ? 'ok'
                      : entry.level === 'warn'
                        ? 'warn'
                        : 'accent'
                  "
                >
                  {{ entry.level.toUpperCase() }}
                </span>
                <span class="mono" style="font-size: 11px; color: var(--w-ink-3)">
                  {{ formatClock(entry.timestamp_secs) }}
                </span>
              </div>
              <div style="font-size: 13px; font-weight: 600; color: var(--w-ink-1)">
                {{ entry.title }}
              </div>
              <div
                v-if="entry.detail"
                class="mono"
                style="font-size: 11.5px; color: var(--w-ink-2); line-height: 1.45; word-break: break-all"
              >
                {{ entry.detail }}
              </div>
            </div>
            <MiuixDivider v-if="i < reversedLogs.length - 1" />
          </div>
        </template>
      </MiuixCard>
    </div>
  </MiuixBottomSheet>
</template>

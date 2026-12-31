<script setup lang="ts">
import { computed, ref } from 'vue';
import {
  MiuixCard,
  MiuixDivider,
  MiuixIconButton,
  MiuixSearchBar,
  MiuixTabRow,
  folmeSpringByResponse,
} from 'miuix-vue';
import { AnimatePresence, Motion } from 'motion-v';
import {
  Ban,
  CheckCircle2,
  Eraser,
  Play,
  RefreshCw,
  Square,
  Trash2,
} from 'lucide-vue-next';
import {
  deviceDisplayName,
  type AppAction,
  type DeviceInfo,
  type InstalledApp,
} from '../types';

const props = defineProps<{
  device: DeviceInfo | null;
  apps: InstalledApp[];
  loading: boolean;
  busyPkg: string | null;
}>();

const emit = defineEmits<{
  (e: 'refresh'): void;
  (e: 'action', pkgName: string, action: AppAction): void;
}>();

const query = ref('');
const searchExpanded = ref(false);
const filterIndex = ref(0);
const expandedPkg = ref<string | null>(props.apps[0]?.package_name ?? null);
const confirmState = ref<{ pkg: string; action: 'clearData' | 'uninstall' } | null>(null);

const spring = folmeSpringByResponse(0.92, 0.24);

const counts = computed(() => {
  let user = 0;
  let disabled = 0;
  for (const a of props.apps) {
    if (!a.is_system) user++;
    if (a.is_disabled) disabled++;
  }
  return { user, all: props.apps.length, disabled };
});

const tabLabels = computed(() => [
  `用户 ${counts.value.user}`,
  `全部 ${counts.value.all}`,
  `已停用 ${counts.value.disabled}`,
]);

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase();
  return props.apps.filter((a) => {
    if (filterIndex.value === 0 && a.is_system) return false;
    if (filterIndex.value === 2 && !a.is_disabled) return false;
    if (!q) return true;
    return (
      a.package_name.toLowerCase().includes(q) ||
      (a.label && a.label.toLowerCase().includes(q))
    );
  });
});

function toggleExpand(pkg: string) {
  confirmState.value = null;
  expandedPkg.value = expandedPkg.value === pkg ? null : pkg;
}

function triggerDanger(pkg: string, action: 'clearData' | 'uninstall') {
  if (confirmState.value?.pkg === pkg && confirmState.value.action === action) {
    confirmState.value = null;
    emit('action', pkg, action);
  } else {
    confirmState.value = { pkg, action };
  }
}

function titleOf(app: InstalledApp): string {
  return app.label || app.package_name.split('.').pop() || app.package_name;
}
</script>

<template>
  <div class="w-scroll">
    <div class="w-page-head">
      <h1 class="w-page-title">应用管理</h1>
      <div style="display: flex; align-items: center; gap: 6px">
        <span class="w-page-sub mono">{{ device ? deviceDisplayName(device) : '未连接' }}</span>
        <MiuixIconButton @click="emit('refresh')">
          <RefreshCw :size="16" :class="{ spin: loading }" />
        </MiuixIconButton>
      </div>
    </div>

    <MiuixSearchBar
      v-model="query"
      v-model:expanded="searchExpanded"
      label="搜索应用名称或包名"
      cancel-text="取消"
    />

    <MiuixTabRow v-model="filterIndex" :tabs="tabLabels" contour />

    <MiuixCard v-if="filtered.length === 0" class="w-card">
      <div class="w-card-pad" style="text-align: center; padding: 36px 16px; color: var(--w-ink-2); font-size: 13.5px">
        {{ loading ? '正在读取设备应用列表…' : '暂无匹配应用' }}
      </div>
    </MiuixCard>

    <MiuixCard v-else class="w-card">
      <div v-for="(app, idx) in filtered" :key="app.package_name" class="w-app-item">
        <button type="button" class="w-app-row" @click="toggleExpand(app.package_name)">
          <div class="w-app-avatar">
            <img v-if="app.icon_data_url" :src="app.icon_data_url" :alt="titleOf(app)" />
            <div
              v-else
              style="
                width: 100%;
                height: 100%;
                display: flex;
                align-items: center;
                justify-content: center;
                font-weight: 700;
                color: var(--w-ink-2);
              "
            >
              {{ titleOf(app).slice(0, 1).toUpperCase() }}
            </div>
          </div>

          <div style="flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px">
            <div style="display: flex; align-items: center; gap: 6px">
              <span
                style="
                  font-size: 14.5px;
                  font-weight: 600;
                  color: var(--w-ink-1);
                  white-space: nowrap;
                  overflow: hidden;
                  text-overflow: ellipsis;
                "
              >
                {{ titleOf(app) }}
              </span>
              <span v-if="app.is_disabled" class="w-pill warn">已停用</span>
              <span v-if="app.is_system" class="w-pill neutral">系统</span>
            </div>
            <span
              class="mono"
              style="
                font-size: 11.5px;
                color: var(--w-ink-3);
                white-space: nowrap;
                overflow: hidden;
                text-overflow: ellipsis;
              "
            >
              {{ app.package_name }}
            </span>
          </div>

          <span class="mono" style="font-size: 11.5px; color: var(--w-ink-3); flex-shrink: 0">
            {{
              app.version_name
                ? `v${app.version_name}`
                : app.version_code
                  ? `#${app.version_code}`
                  : ''
            }}
          </span>
        </button>

        <AnimatePresence :initial="false">
          <Motion
            v-if="expandedPkg === app.package_name"
            :initial="{ opacity: 0, height: 0 }"
            :animate="{ opacity: 1, height: 'auto' }"
            :exit="{ opacity: 0, height: 0 }"
            :transition="spring"
            style="overflow: hidden"
          >
            <div class="w-app-actions">
              <button
                type="button"
                class="w-app-act primary"
                :disabled="busyPkg === app.package_name"
                @click="emit('action', app.package_name, 'launch')"
              >
                <Play :size="14" />
                <span>启动</span>
              </button>
              <button
                type="button"
                class="w-app-act"
                :disabled="busyPkg === app.package_name"
                @click="emit('action', app.package_name, 'forceStop')"
              >
                <Square :size="14" />
                <span>强停</span>
              </button>
              <button
                type="button"
                class="w-app-act"
                :disabled="busyPkg === app.package_name"
                @click="emit('action', app.package_name, app.is_disabled ? 'enable' : 'disable')"
              >
                <CheckCircle2 v-if="app.is_disabled" :size="14" />
                <Ban v-else :size="14" />
                <span>{{ app.is_disabled ? '启用' : '停用' }}</span>
              </button>
              <button
                type="button"
                class="w-app-act danger"
                :class="{
                  confirming:
                    confirmState?.pkg === app.package_name &&
                    confirmState.action === 'clearData',
                }"
                :disabled="busyPkg === app.package_name"
                @click="triggerDanger(app.package_name, 'clearData')"
              >
                <Eraser :size="14" />
                <span>
                  {{
                    confirmState?.pkg === app.package_name &&
                    confirmState.action === 'clearData'
                      ? '确认清除'
                      : '清数据'
                  }}
                </span>
              </button>
              <button
                type="button"
                class="w-app-act danger"
                :class="{
                  confirming:
                    confirmState?.pkg === app.package_name &&
                    confirmState.action === 'uninstall',
                }"
                :disabled="busyPkg === app.package_name"
                @click="triggerDanger(app.package_name, 'uninstall')"
              >
                <Trash2 :size="14" />
                <span>
                  {{
                    confirmState?.pkg === app.package_name &&
                    confirmState.action === 'uninstall'
                      ? '确认卸载'
                      : '卸载'
                  }}
                </span>
              </button>
            </div>
          </Motion>
        </AnimatePresence>

        <MiuixDivider v-if="idx < filtered.length - 1" />
      </div>
    </MiuixCard>
  </div>
</template>

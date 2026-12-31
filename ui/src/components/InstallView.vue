<script setup lang="ts">
import { computed, ref } from 'vue';
import {
  MiuixButton,
  MiuixCard,
  MiuixIconButton,
  MiuixProgressIndicator,
  MiuixTabRow,
  folmeSpringByResponse,
} from 'miuix-vue';
import { AnimatePresence, Motion } from 'motion-v';
import {
  AlertTriangle,
  ArrowUpFromLine,
  Check,
  CheckCircle2,
  ChevronDown,
  FolderOpen,
  Layers,
  Package,
  Play,
  Plus,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  Sparkles,
  Tablet,
  Usb,
  X,
  XCircle,
} from 'lucide-vue-next';
import {
  bitnessLabel,
  deviceDisplayName,
  deviceStateLabel,
  formatBytes,
  formatDurationMs,
  type ApkDto,
  type AppSettings,
  type CompatEvalDto,
  type DeviceInfo,
  type InstallProgress,
  type InstallResult,
  type InstallStage,
} from '../types';

const props = defineProps<{
  devices: DeviceInfo[];
  selectedDeviceId: string | null;
  refreshingDevices: boolean;
  packages: ApkDto[];
  activePkgIndex: number;
  compat: CompatEvalDto | null;
  installing: boolean;
  progress: InstallProgress | null;
  result: InstallResult | null;
  settings: AppSettings;
  isDragging: boolean;
}>();

const emit = defineEmits<{
  (e: 'selectDevice', id: string): void;
  (e: 'refreshDevices'): void;
  (e: 'selectPkg', idx: number): void;
  (e: 'pickFiles'): void;
  (e: 'removePkg', idx: number): void;
  (e: 'startInstall'): void;
  (e: 'cancelInstall'): void;
  (e: 'launchInstalled', pkgName: string): void;
  (e: 'resetResult'): void;
  (e: 'updateSetting', key: keyof AppSettings, val: boolean): void;
}>();

const deviceExpanded = ref(false);
const splitsOpen = ref(false);

const spring = folmeSpringByResponse(0.92, 0.25);
const fastExit = { duration: 0.11, ease: 'easeOut' as const };

const currentDevice = computed(
  () => props.devices.find((d) => d.id === props.selectedDeviceId) ?? props.devices[0] ?? null,
);

const deviceTabNames = computed(() => props.devices.map((d) => deviceDisplayName(d)));
const deviceTabIndex = computed({
  get: () => {
    const idx = props.devices.findIndex((d) => d.id === currentDevice.value?.id);
    return idx >= 0 ? idx : 0;
  },
  set: (idx: number) => {
    const target = props.devices[idx];
    if (target) emit('selectDevice', target.id);
  },
});

const activePkg = computed(() => props.packages[props.activePkgIndex] ?? null);
const pkgTitle = computed(() => {
  const p = activePkg.value;
  if (!p) return '';
  return p.app_label || p.package_name || p.file_name;
});

const isTablet = computed(
  () => currentDevice.value?.model?.toLowerCase().includes('pad') ?? false,
);
const isOnline = computed(() => currentDevice.value?.state === 'device');

const canInstall = computed(
  () =>
    Boolean(activePkg.value) &&
    Boolean(currentDevice.value) &&
    isOnline.value &&
    (props.compat ? props.compat.report.installable : true) &&
    !props.installing,
);

const compatLevel = computed(() => props.compat?.report.level ?? 'ok');

const STAGES: { key: InstallStage; label: string }[] = [
  { key: 'preparing', label: '准备' },
  { key: 'pushing', label: '推送' },
  { key: 'installing', label: '安装' },
  { key: 'success', label: '完成' },
];

const currentStageIdx = computed(() => {
  switch (props.progress?.stage) {
    case 'preparing':
      return 0;
    case 'pushing':
      return 1;
    case 'installing':
    case 'cleaning':
      return 2;
    case 'success':
      return 3;
    default:
      return 0;
  }
});

function isSplitPicked(entryName: string, fallback: boolean): boolean {
  if (props.compat && props.compat.selected_split_names.length > 0) {
    return props.compat.selected_split_names.includes(entryName);
  }
  return fallback;
}
</script>

<template>
  <div class="w-scroll">
    <!-- Multi-device MiuixTabRow switcher -->
    <MiuixTabRow
      v-if="devices.length > 1"
      v-model="deviceTabIndex"
      :tabs="deviceTabNames"
      contour
    />

    <!-- Device Telemetry Card -->
    <MiuixCard class="w-card">
      <div class="w-card-pad">
        <div v-if="currentDevice" class="w-device-row">
          <div class="w-device-left">
            <div class="w-device-avatar" :class="{ muted: !isOnline }">
              <Tablet v-if="isTablet" :size="19" />
              <Smartphone v-else :size="19" />
            </div>
            <div class="w-device-info">
              <div class="w-device-name-line">
                <span class="w-device-name">{{ deviceDisplayName(currentDevice) }}</span>
                <span class="w-pill" :class="isOnline ? 'accent' : 'warn'">
                  {{ deviceStateLabel(currentDevice.state) }}
                </span>
                <span v-if="currentDevice.has_root" class="w-pill neutral">
                  <ShieldCheck :size="10" />
                  ROOT
                </span>
              </div>
              <div class="w-device-spec mono">
                {{
                  currentDevice.android_release
                    ? `Android ${currentDevice.android_release} · API ${currentDevice.sdk_int ?? '?'}`
                    : currentDevice.serial
                }}{{ currentDevice.abi ? ` · ${currentDevice.abi}` : '' }}
              </div>
            </div>
          </div>

          <div style="display: flex; align-items: center; gap: 2px; flex-shrink: 0">
            <MiuixIconButton @click="emit('refreshDevices')">
              <RefreshCw :size="16" :class="{ spin: refreshingDevices }" />
            </MiuixIconButton>
            <MiuixIconButton @click="deviceExpanded = !deviceExpanded">
              <ChevronDown
                :size="17"
                :style="{
                  transform: deviceExpanded ? 'rotate(180deg)' : 'rotate(0deg)',
                  transition: 'transform 220ms cubic-bezier(0.16, 1, 0.3, 1)',
                }"
              />
            </MiuixIconButton>
          </div>
        </div>

        <div v-else class="w-device-row">
          <div class="w-device-left">
            <div class="w-device-avatar muted">
              <Usb :size="19" />
            </div>
            <div class="w-device-info">
              <div class="w-device-name-line">
                <span class="w-device-name">等待连接设备</span>
                <span class="w-pill neutral">未连接</span>
              </div>
              <div class="w-device-spec">通过 USB 连接手机并开启「USB 调试」</div>
            </div>
          </div>
          <MiuixIconButton @click="emit('refreshDevices')">
            <RefreshCw :size="16" :class="{ spin: refreshingDevices }" />
          </MiuixIconButton>
        </div>

        <AnimatePresence>
          <Motion
            v-if="currentDevice && deviceExpanded"
            :initial="{ opacity: 0, height: 0 }"
            :animate="{ opacity: 1, height: 'auto' }"
            :exit="{ opacity: 0, height: 0 }"
            :transition="spring"
            style="overflow: hidden"
          >
            <div class="w-specs-grid">
              <div class="w-kv">
                <span class="w-kv-k">支持架构</span>
                <span class="w-kv-v mono">
                  {{ bitnessLabel(currentDevice.bitness) }} · {{ currentDevice.abi_list.join(', ') || '未知' }}
                </span>
              </div>
              <div class="w-kv">
                <span class="w-kv-k">可用存储</span>
                <span class="w-kv-v mono">
                  {{
                    currentDevice.storage_free_bytes != null
                      ? formatBytes(currentDevice.storage_free_bytes)
                      : '未知'
                  }}
                </span>
              </div>
              <div class="w-kv">
                <span class="w-kv-k">屏幕密度 / 区域</span>
                <span class="w-kv-v mono">
                  {{ currentDevice.density_dpi ? `${currentDevice.density_dpi} dpi` : '未知' }} · {{ currentDevice.locale ?? 'zh-CN' }}
                </span>
              </div>
              <div class="w-kv">
                <span class="w-kv-k">设备序列号</span>
                <span class="w-kv-v mono">{{ currentDevice.serial }}</span>
              </div>
            </div>
          </Motion>
        </AnimatePresence>
      </div>
    </MiuixCard>

    <!-- Empty Dropzone OR Package Workspace -->
    <AnimatePresence mode="wait" :initial="false">
      <Motion
        v-if="!activePkg"
        key="dropzone"
        :initial="{ opacity: 0, y: 12 }"
        :animate="{ opacity: 1, y: 0 }"
        :exit="{ opacity: 0, y: -10, transition: fastExit }"
        :transition="spring"
        style="display: flex; flex-direction: column; gap: 12px; flex: 1"
      >
        <MiuixCard class="w-card" press-feedback="sink" @click="emit('pickFiles')">
          <div class="w-dropzone" :class="{ dragging: isDragging }">
            <div class="w-drop-ring" />
            <div class="w-drop-icon">
              <ArrowUpFromLine v-if="isDragging" :size="28" />
              <Package v-else :size="28" />
            </div>
            <h1 class="w-drop-title">
              {{ isDragging ? '松手立即解析安装包' : '拖入安装包，即刻安装' }}
            </h1>
            <p class="w-drop-sub">
              自动检测 ABI 架构与系统兼容性，智能匹配多包分片并高速直推安装
            </p>
            <div @click.stop>
              <MiuixButton type="primary" @click="emit('pickFiles')">
                <span style="display: inline-flex; align-items: center; gap: 8px; padding: 0 8px">
                  <FolderOpen :size="16" />
                  选择本地安装包
                </span>
              </MiuixButton>
            </div>
            <div class="w-format-row">
              <span class="w-format-tag">APK</span>
              <span class="w-format-tag">APKS</span>
              <span class="w-format-tag">XAPK</span>
              <span class="w-format-tag">APKM</span>
            </div>
          </div>
        </MiuixCard>

        <div class="w-quick-row">
          <button
            type="button"
            class="w-quick-btn"
            :class="{ active: settings.replace }"
            @click="emit('updateSetting', 'replace', !settings.replace)"
          >
            覆盖安装
          </button>
          <button
            type="button"
            class="w-quick-btn"
            :class="{ active: settings.grant_all }"
            @click="emit('updateSetting', 'grant_all', !settings.grant_all)"
          >
            自动授权
          </button>
          <button
            type="button"
            class="w-quick-btn"
            :class="{ active: settings.launch_after_install }"
            @click="emit('updateSetting', 'launch_after_install', !settings.launch_after_install)"
          >
            装后启动
          </button>
        </div>
      </Motion>

      <Motion
        v-else
        key="loaded"
        :initial="{ opacity: 0, y: 12 }"
        :animate="{ opacity: 1, y: 0 }"
        :exit="{ opacity: 0, y: -10, transition: fastExit }"
        :transition="spring"
        style="display: flex; flex-direction: column; gap: 12px"
      >
        <!-- Batch Queue Strip -->
        <div v-if="packages.length > 1" class="w-queue-rail">
          <button
            v-for="(pkg, idx) in packages"
            :key="pkg.file_path"
            type="button"
            class="w-queue-item"
            :class="{ active: idx === activePkgIndex }"
            @click="
              emit('selectPkg', idx);
              splitsOpen = false;
            "
          >
            <img v-if="pkg.icon_data_url" :src="pkg.icon_data_url" alt="" />
            <Package v-else :size="14" />
            <span>{{ pkg.app_label || pkg.file_name }}</span>
          </button>
          <button
            type="button"
            class="w-round-btn"
            style="width: 34px; height: 34px; flex-shrink: 0"
            title="添加更多安装包"
            @click="emit('pickFiles')"
          >
            <Plus :size="16" />
          </button>
        </div>

        <!-- Hero Package Identity Card -->
        <MiuixCard class="w-card">
          <div class="w-card-pad">
            <div class="w-pkg-head">
              <div class="w-pkg-icon">
                <img v-if="activePkg.icon_data_url" :src="activePkg.icon_data_url" :alt="pkgTitle" />
                <div
                  v-else
                  style="
                    width: 100%;
                    height: 100%;
                    display: flex;
                    align-items: center;
                    justify-content: center;
                    background: var(--w-accent-soft);
                    color: var(--w-accent-text);
                    font-size: 22px;
                    font-weight: 700;
                  "
                >
                  {{ pkgTitle.slice(0, 1).toUpperCase() }}
                </div>
              </div>

              <div class="w-pkg-title-col">
                <div style="display: flex; align-items: center; gap: 7px">
                  <span class="w-pkg-name">{{ pkgTitle }}</span>
                  <span class="w-pill neutral mono">{{ activePkg.bundle_kind.toUpperCase() }}</span>
                </div>
                <span class="w-pkg-id mono">{{ activePkg.package_name ?? activePkg.file_name }}</span>
              </div>

              <div v-if="!installing" style="display: flex; align-items: center; gap: 2px; align-self: flex-start">
                <MiuixIconButton @click="emit('pickFiles')">
                  <FolderOpen :size="16" />
                </MiuixIconButton>
                <MiuixIconButton @click="emit('removePkg', activePkgIndex)">
                  <X :size="16" />
                </MiuixIconButton>
              </div>
            </div>

            <div class="w-metrics-bar">
              <div class="w-metric">
                <span class="w-metric-v mono">
                  {{ activePkg.version_name ? `v${activePkg.version_name}` : '未知' }}
                </span>
                <span class="w-metric-k">版本</span>
              </div>
              <div class="w-metric">
                <span class="w-metric-v mono">{{ formatBytes(activePkg.file_size) }}</span>
                <span class="w-metric-k">体积</span>
              </div>
              <div class="w-metric">
                <span class="w-metric-v mono">
                  {{ activePkg.target_sdk ? `API ${activePkg.target_sdk}` : '—' }}
                </span>
                <span class="w-metric-k">目标 SDK</span>
              </div>
              <div class="w-metric">
                <span class="w-metric-v mono">
                  {{ activePkg.native_abis[0]?.replace('arm64-v8a', 'arm64') ?? '通用' }}
                </span>
                <span class="w-metric-k">架构</span>
              </div>
            </div>

            <div v-if="activePkg.bundle && activePkg.bundle.splits.length > 0">
              <button type="button" class="w-split-trigger" @click="splitsOpen = !splitsOpen">
                <span style="display: inline-flex; align-items: center; gap: 8px">
                  <Layers :size="15" style="color: var(--w-accent-text)" />
                  <span>
                    智能分包 · 已精选
                    <strong class="mono" style="color: var(--w-ink-1)">
                      {{
                        compat?.selected_splits ??
                        activePkg.bundle.splits.filter((s) => s.selected).length
                      }}/{{ activePkg.bundle.splits.length }}
                    </strong>
                    项
                  </span>
                </span>
                <ChevronDown
                  :size="15"
                  :style="{
                    transform: splitsOpen ? 'rotate(180deg)' : 'rotate(0deg)',
                    transition: 'transform 220ms ease',
                  }"
                />
              </button>

              <AnimatePresence>
                <Motion
                  v-if="splitsOpen"
                  :initial="{ opacity: 0, height: 0 }"
                  :animate="{ opacity: 1, height: 'auto' }"
                  :exit="{ opacity: 0, height: 0 }"
                  :transition="spring"
                  style="overflow: hidden"
                >
                  <div class="w-split-list">
                    <div
                      v-for="s in activePkg.bundle.splits"
                      :key="s.entry_name"
                      class="w-split-item"
                      :class="{ skipped: !isSplitPicked(s.entry_name, s.selected) }"
                    >
                      <span class="mono" style="color: var(--w-ink-1)">{{ s.entry_name }}</span>
                      <span class="mono" style="color: var(--w-ink-3)">{{ formatBytes(s.raw_size) }}</span>
                    </div>
                  </div>
                </Motion>
              </AnimatePresence>
            </div>
          </div>
        </MiuixCard>

        <!-- Installing / Result / Compatibility + Action -->
        <AnimatePresence mode="wait" :initial="false">
          <Motion
            v-if="installing && progress"
            key="installing"
            :initial="{ opacity: 0, y: 10 }"
            :animate="{ opacity: 1, y: 0 }"
            :exit="{ opacity: 0, y: -10, transition: fastExit }"
            :transition="spring"
          >
            <MiuixCard class="w-card">
              <div class="w-card-pad">
                <div class="w-stepper">
                  <div
                    v-for="(st, i) in STAGES"
                    :key="st.key"
                    class="w-step"
                    :class="{
                      done: i < currentStageIdx,
                      active: i === currentStageIdx,
                    }"
                  >
                    <div class="w-step-dot">
                      <Check v-if="i < currentStageIdx" :size="12" :stroke-width="2.8" />
                      <span v-else>{{ i + 1 }}</span>
                    </div>
                    <span class="w-step-label">{{ st.label }}</span>
                  </div>
                </div>

                <div
                  style="
                    display: flex;
                    align-items: baseline;
                    justify-content: space-between;
                    margin-bottom: 10px;
                  "
                >
                  <span style="font-size: 13.5px; font-weight: 600; color: var(--w-ink-1)">
                    {{ progress.message }}
                  </span>
                  <span
                    class="mono"
                    style="font-size: 22px; font-weight: 700; color: var(--w-accent-text); letter-spacing: -0.03em"
                  >
                    {{ progress.percent }}%
                  </span>
                </div>

                <MiuixProgressIndicator
                  type="linear"
                  :progress="progress.indeterminate ? null : progress.percent / 100"
                  :size="7"
                />

                <div
                  style="
                    margin-top: 12px;
                    display: flex;
                    align-items: center;
                    justify-content: space-between;
                    font-size: 12px;
                    color: var(--w-ink-2);
                  "
                >
                  <span class="mono">
                    {{
                      progress.bytes_sent != null &&
                      progress.bytes_total != null &&
                      progress.bytes_total > 0
                        ? `${formatBytes(progress.bytes_sent)} / ${formatBytes(progress.bytes_total)}`
                        : '高速管道写入中…'
                    }}
                  </span>
                  <button
                    type="button"
                    style="
                      border: none;
                      background: none;
                      color: var(--w-danger-text);
                      font-size: 12.5px;
                      font-weight: 600;
                      cursor: pointer;
                    "
                    @click="emit('cancelInstall')"
                  >
                    取消安装
                  </button>
                </div>
              </div>
            </MiuixCard>
          </Motion>

          <Motion
            v-else-if="result"
            key="result"
            :initial="{ opacity: 0, scale: 0.96 }"
            :animate="{ opacity: 1, scale: 1 }"
            :exit="{ opacity: 0, scale: 0.96, transition: fastExit }"
            :transition="spring"
          >
            <MiuixCard class="w-card">
              <div
                class="w-card-pad"
                style="
                  display: flex;
                  flex-direction: column;
                  align-items: center;
                  text-align: center;
                  gap: 10px;
                "
              >
                <div
                  class="w-compat-badge"
                  :class="result.ok ? 'ok' : 'error'"
                  style="width: 48px; height: 48px; border-radius: 16px"
                >
                  <CheckCircle2 v-if="result.ok" :size="26" />
                  <XCircle v-else :size="26" />
                </div>
                <div style="font-size: 17px; font-weight: 700; color: var(--w-ink-1)">
                  {{ result.ok ? '安装完成' : result.error_title ?? '安装未完成' }}
                </div>
                <div style="font-size: 12.5px; color: var(--w-ink-2); line-height: 1.5">
                  {{
                    result.ok
                      ? `已成功部署至 ${currentDevice ? deviceDisplayName(currentDevice) : '目标设备'} · 耗时 ${formatDurationMs(result.duration_ms)}`
                      : result.error_detail ?? '请检查设备连接状态或 ADB 日志'
                  }}
                </div>
                <div style="width: 100%; display: grid; grid-template-columns: 1fr 1fr; gap: 10px; margin-top: 6px">
                  <MiuixButton
                    v-if="result.ok && (result.package_name || activePkg.package_name)"
                    type="primary"
                    @click="emit('launchInstalled', (result.package_name ?? activePkg.package_name)!)"
                  >
                    <span style="display: inline-flex; align-items: center; gap: 6px">
                      <Play :size="14" />
                      立即启动
                    </span>
                  </MiuixButton>
                  <MiuixButton v-else type="primary" @click="emit('startInstall')">
                    重新尝试
                  </MiuixButton>
                  <MiuixButton type="default" @click="emit('resetResult')">返回详情</MiuixButton>
                </div>
              </div>
            </MiuixCard>
          </Motion>

          <Motion
            v-else
            key="compat"
            :initial="{ opacity: 0, y: 10 }"
            :animate="{ opacity: 1, y: 0 }"
            :exit="{ opacity: 0, y: -8, transition: fastExit }"
            :transition="spring"
            style="display: flex; flex-direction: column; gap: 12px"
          >
            <MiuixCard v-if="compat" class="w-card">
              <div class="w-card-pad">
                <div class="w-compat-head">
                  <div style="display: flex; align-items: center; gap: 10px">
                    <div
                      class="w-compat-badge"
                      :class="
                        compatLevel === 'ok' || compatLevel === 'info'
                          ? 'ok'
                          : compatLevel === 'warning'
                            ? 'warn'
                            : 'error'
                      "
                    >
                      <Sparkles v-if="compatLevel === 'ok'" :size="16" />
                      <AlertTriangle v-else-if="compatLevel === 'warning'" :size="16" />
                      <ShieldAlert v-else-if="compatLevel === 'error'" :size="16" />
                      <CheckCircle2 v-else :size="16" />
                    </div>
                    <span style="font-size: 14.5px; font-weight: 650; color: var(--w-ink-1)">
                      {{ compat.report.headline }}
                    </span>
                  </div>
                  <span v-if="compat.report.matched_abi" class="w-pill accent mono">
                    {{ compat.report.matched_abi }}
                  </span>
                </div>

                <div class="w-compat-list">
                  <div
                    v-for="issue in compat.report.issues.slice(0, 3)"
                    :key="issue.code + issue.title"
                    class="w-compat-row"
                  >
                    <span class="w-compat-dot" :class="issue.level" />
                    <div>
                      <div class="w-compat-title">{{ issue.title }}</div>
                      <div class="w-compat-detail">{{ issue.detail }}</div>
                    </div>
                  </div>
                </div>
              </div>
            </MiuixCard>

            <button
              v-if="compat && !compat.report.installable"
              type="button"
              class="w-cta-blocked"
              disabled
            >
              <ShieldAlert :size="16" />
              <span>当前设备不兼容此安装包</span>
            </button>
            <div v-else class="w-cta-full">
              <MiuixButton type="primary" :disabled="!canInstall" @click="emit('startInstall')">
                {{
                  currentDevice
                    ? `安装到 ${deviceDisplayName(currentDevice)}`
                    : '请先连接设备'
                }}
              </MiuixButton>
            </div>
          </Motion>
        </AnimatePresence>
      </Motion>
    </AnimatePresence>
  </div>
</template>

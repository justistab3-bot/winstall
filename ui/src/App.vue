<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import {
  MiuixNavigationBar,
  MiuixSnackbarHost,
  folmeSpringByResponse,
  setTheme,
  showSnackbar,
  type MiuixNavigationItem,
} from 'miuix-vue';
import { AnimatePresence, Motion } from 'motion-v';
import {
  Download,
  LayoutGrid,
  Minus,
  Moon,
  SlidersHorizontal,
  Sun,
  X,
} from 'lucide-vue-next';
import logoUrl from './assets/logo.png';
import {
  backend,
  DEFAULT_SETTINGS,
  DEMO_ADB_STATUS,
  DEMO_DEVICES,
  DEMO_INSTALLED_APPS,
  DEMO_PACKAGES,
  getDemoScene,
  isTauriRuntime,
} from './bridge';
import AdbSheet from './components/AdbSheet.vue';
import AppsView from './components/AppsView.vue';
import InstallView from './components/InstallView.vue';
import SettingsView from './components/SettingsView.vue';
import {
  settingsToOptions,
  type AdbStatus,
  type ApkDto,
  type AppAction,
  type AppSettings,
  type CompatEvalDto,
  type DeviceInfo,
  type InstallProgress,
  type InstallResult,
  type InstalledApp,
} from './types';

const demoScene = getDemoScene();
const isDarkDemo =
  demoScene === 'dark-install' || demoScene === 'installing' || demoScene === 'logs';

const version = ref('2.1.2');
const settings = ref<AppSettings>({
  ...DEFAULT_SETTINGS,
  theme: isDarkDemo ? 'dark' : 'light',
});
const INITIAL_ADB_STATUS: AdbStatus = {
  available: false,
  adb_path: null,
  source: null,
  client_version: null,
  server_version: null,
  server_port: 5037,
  port_conflict: false,
  version_conflict: false,
  busy: true,
  last_error: null,
  logs: [],
};

const adbStatus = ref<AdbStatus>(isTauriRuntime() ? INITIAL_ADB_STATUS : DEMO_ADB_STATUS);
const devices = ref<DeviceInfo[]>(isTauriRuntime() ? [] : DEMO_DEVICES);
const selectedDeviceId = ref<string | null>(
  isTauriRuntime()
    ? null
    : demoScene === 'compat-blocked'
      ? DEMO_DEVICES[1].id
      : DEMO_DEVICES[0].id,
);

const navIndex = ref(
  demoScene === 'apps' ? 1 : demoScene === 'settings' ? 2 : 0,
);
const prevNavIndex = ref(navIndex.value);

const packages = ref<ApkDto[]>(
  isTauriRuntime() || demoScene === 'empty' ? [] : DEMO_PACKAGES,
);
const activePkgIndex = ref(0);
const compat = ref<CompatEvalDto | null>(null);

const installing = ref(demoScene === 'installing');
const progress = ref<InstallProgress | null>(
  demoScene === 'installing'
    ? {
        task_id: 'demo-run',
        stage: 'pushing',
        percent: 68,
        indeterminate: false,
        message: '正在高速推送 arm64-v8a 原生分包…',
        raw: null,
        bytes_sent: 218_758_119,
        bytes_total: 321_703_116,
      }
    : null,
);
const installResult = ref<InstallResult | null>(
  demoScene === 'success'
    ? {
        task_id: 'demo-done',
        ok: true,
        stage: 'success',
        error_title: null,
        error_detail: null,
        raw_output: 'Success',
        package_name: 'com.tencent.mm',
        duration_ms: 4280,
      }
    : null,
);

const apps = ref<InstalledApp[]>(isTauriRuntime() ? [] : DEMO_INSTALLED_APPS);
const appsLoading = ref(false);
const busyPkg = ref<string | null>(null);

const refreshingDevices = ref(false);
const repairingAdb = ref(false);
const adbSheetOpen = ref(demoScene === 'logs');
const isDragging = ref(false);

const navItems: MiuixNavigationItem[] = [
  { label: '安装' },
  { label: '应用' },
  { label: '设置' },
];

const tabDirection = computed(() => (navIndex.value >= prevNavIndex.value ? 1 : -1));
const pageSpring = folmeSpringByResponse(0.95, 0.22);
const pageExitTransition = { duration: 0.11, ease: 'easeOut' as const };

const currentDevice = computed(
  () => devices.value.find((d) => d.id === selectedDeviceId.value) ?? devices.value[0] ?? null,
);
const activePkg = computed(() => packages.value[activePkgIndex.value] ?? null);

const adbDotState = computed(() => {
  if (adbStatus.value.busy) return 'warn';
  if (
    adbStatus.value.available &&
    !adbStatus.value.port_conflict &&
    !adbStatus.value.version_conflict
  ) {
    return 'ok';
  }
  return adbStatus.value.available ? 'warn' : 'danger';
});

const adbChipLabel = computed(() => {
  if (adbStatus.value.busy) return adbStatus.value.available ? '修复中' : '检测 ADB…';
  if (!adbStatus.value.available) return '未找到 ADB';
  if (adbStatus.value.port_conflict || adbStatus.value.version_conflict) return 'ADB 异常';
  return 'ADB 就绪';
});

watch(
  () => settings.value.theme,
  (mode) => {
    setTheme(mode);
  },
  { immediate: true },
);

watch(navIndex, (_next, prev) => {
  prevNavIndex.value = prev;
  if (_next === 1 && selectedDeviceId.value && isTauriRuntime()) {
    refreshApps();
  }
});

watch(
  [activePkg, selectedDeviceId, devices],
  async () => {
    if (!activePkg.value) {
      compat.value = null;
      return;
    }
    compat.value = await backend.evaluateCompat(
      activePkg.value.file_path,
      selectedDeviceId.value,
    );
  },
  { immediate: true },
);

function notify(message: string) {
  showSnackbar({ message });
}

async function loadPaths(paths: string[]) {
  if (paths.length === 0) return;
  const parsed = await backend.parsePackages(paths);
  if (parsed.length === 0) {
    notify('未找到有效的 APK / APKS / XAPK / APKM 文件');
    return;
  }
  installResult.value = null;
  if (!settings.value.batch_install) {
    packages.value = [parsed[0]];
    activePkgIndex.value = 0;
    return;
  }
  const existing = new Set(packages.value.map((p) => p.file_path));
  const added = parsed.filter((p) => !existing.has(p.file_path));
  const startIdx = packages.value.length;
  packages.value = [...packages.value, ...added];
  if (added.length > 0) activePkgIndex.value = startIdx;
}

function updateSetting(key: keyof AppSettings, val: boolean | string) {
  const next = { ...settings.value, [key]: val } as AppSettings;
  settings.value = next;
  backend.saveSettings(next);
}

function toggleTheme() {
  updateSetting('theme', settings.value.theme === 'dark' ? 'light' : 'dark');
}

async function refreshDevices() {
  refreshingDevices.value = true;
  try {
    const next = await backend.refreshDevices();
    devices.value = next;
    notify(`已刷新 · 发现 ${next.length} 台设备`);
  } finally {
    refreshingDevices.value = false;
  }
}

async function repairAdb() {
  repairingAdb.value = true;
  try {
    const st = await backend.repairAdb();
    adbStatus.value = st;
    notify(st.available ? 'ADB 引擎已恢复就绪' : 'ADB 修复失败，请查看诊断日志');
  } finally {
    repairingAdb.value = false;
  }
}

async function pickFiles() {
  const paths = await backend.pickPackageFiles();
  await loadPaths(paths);
}

function removePkg(idx: number) {
  const next = packages.value.filter((_, i) => i !== idx);
  packages.value = next;
  activePkgIndex.value = Math.min(activePkgIndex.value, Math.max(0, next.length - 1));
  installResult.value = null;
}

async function startInstall() {
  if (!activePkg.value || !selectedDeviceId.value) return;
  installing.value = true;
  installResult.value = null;
  progress.value = {
    task_id: 'init',
    stage: 'preparing',
    percent: 8,
    indeterminate: false,
    message: '正在准备安装会话…',
    raw: null,
    bytes_sent: 0,
    bytes_total: activePkg.value.file_size,
  };
  try {
    const res = await backend.startInstall(
      activePkg.value.file_path,
      selectedDeviceId.value,
      settingsToOptions(settings.value),
      (p) => {
        progress.value = p;
      },
    );
    installResult.value = res;
    if (res.ok) {
      notify(`${activePkg.value.app_label ?? activePkg.value.file_name} 安装成功`);
    }
  } catch (e) {
    installResult.value = {
      task_id: 'err',
      ok: false,
      stage: 'failed',
      error_title: '安装调用失败',
      error_detail: String(e),
      raw_output: null,
      package_name: activePkg.value.package_name,
      duration_ms: 0,
    };
  } finally {
    installing.value = false;
  }
}

async function cancelInstall() {
  await backend.cancelInstall();
  installing.value = false;
  progress.value = null;
  notify('已取消安装任务');
}

async function launchInstalled(pkgName: string) {
  if (!selectedDeviceId.value) return;
  const ok = await backend.launchApp(selectedDeviceId.value, pkgName);
  notify(ok ? '已在设备上启动应用' : '未找到可启动的主入口');
}

async function refreshApps() {
  if (!selectedDeviceId.value) return;
  appsLoading.value = true;
  try {
    apps.value = await backend.listInstalledApps(selectedDeviceId.value);
  } catch (e) {
    notify(`读取应用失败：${String(e)}`);
  } finally {
    appsLoading.value = false;
  }
}

async function runAppAction(pkgName: string, action: AppAction) {
  if (!selectedDeviceId.value) return;
  busyPkg.value = pkgName;
  try {
    const res = await backend.runAppAction(selectedDeviceId.value, pkgName, action);
    notify(res.message);
    if (res.ok) {
      if (action === 'uninstall') {
        apps.value = apps.value.filter((a) => a.package_name !== pkgName);
      } else if (action === 'disable' || action === 'enable') {
        apps.value = apps.value.map((a) =>
          a.package_name === pkgName ? { ...a, is_disabled: action === 'disable' } : a,
        );
      }
    }
  } finally {
    busyPkg.value = null;
  }
}

const unlisteners: (() => void)[] = [];

onMounted(async () => {
  let receivedLiveDevices = false;
  let receivedLiveStatus = false;

  unlisteners.push(
    await backend.onDevicesChanged((next) => {
      receivedLiveDevices = true;
      devices.value = next;
      if (!next.some((d) => d.id === selectedDeviceId.value)) {
        selectedDeviceId.value = next[0]?.id ?? null;
      }
    }),
  );
  unlisteners.push(
    await backend.onAdbStatusChanged((st) => {
      receivedLiveStatus = true;
      adbStatus.value = st;
    }),
  );
  unlisteners.push(
    await backend.onInstallProgress((prog) => {
      progress.value = prog;
    }),
  );
  unlisteners.push(
    await backend.onNativeFileDrop(
      (hovering) => {
        isDragging.value = hovering;
      },
      (paths) => {
        navIndex.value = 0;
        loadPaths(paths);
      },
    ),
  );

  const init = await backend.getInitialState();
  version.value = init.version;
  settings.value = init.settings;
  if (!receivedLiveStatus) {
    adbStatus.value = init.adb_status;
  }
  if (!receivedLiveDevices) {
    devices.value = init.devices;
    if (init.devices.length > 0 && demoScene !== 'compat-blocked') {
      selectedDeviceId.value = selectedDeviceId.value ?? init.devices[0].id;
    }
  }
  if (init.initial_paths.length > 0) {
    await loadPaths(init.initial_paths);
  }
});

onUnmounted(() => {
  unlisteners.forEach((fn) => fn());
});
</script>

<template>
  <div
    class="w-shell"
    @dragover.prevent="isDragging = true"
    @dragleave="isDragging = false"
    @drop.prevent="isDragging = false"
  >
    <!-- Frameless Top Bar -->
    <header class="w-topbar" data-tauri-drag-region>
      <div class="w-brand" data-tauri-drag-region>
        <div class="w-brand-icon" aria-hidden="true">
          <img :src="logoUrl" alt="Winstall" class="w-brand-img" />
        </div>
        <div data-tauri-drag-region>
          <span class="w-brand-title">Winstall</span>
          <span class="w-brand-ver mono">v{{ version }}</span>
        </div>
      </div>

      <div class="w-topbar-actions">
        <button type="button" class="w-adb-chip" @click="adbSheetOpen = true">
          <span class="w-dot" :class="adbDotState" />
          <span>{{ adbChipLabel }}</span>
        </button>

        <button
          type="button"
          class="w-round-btn"
          :title="settings.theme === 'dark' ? '切换浅色外观' : '切换深色外观'"
          @click="toggleTheme"
        >
          <Sun v-if="settings.theme === 'dark'" :size="15" />
          <Moon v-else :size="15" />
        </button>

        <template v-if="isTauriRuntime()">
          <button
            type="button"
            class="w-round-btn"
            aria-label="最小化"
            @click="backend.minimizeWindow()"
          >
            <Minus :size="14" />
          </button>
          <button
            type="button"
            class="w-round-btn close"
            aria-label="关闭"
            @click="backend.closeWindow()"
          >
            <X :size="14" />
          </button>
        </template>
      </div>
    </header>

    <!-- Main View Switcher with Folme Spring Transitions -->
    <main class="w-main">
      <AnimatePresence mode="wait" :initial="false">
        <Motion
          :key="navIndex"
          :initial="{ opacity: 0, x: tabDirection * 14 }"
          :animate="{ opacity: 1, x: 0 }"
          :exit="{ opacity: 0, x: tabDirection * -14, transition: pageExitTransition }"
          :transition="pageSpring"
          style="display: flex; flex-direction: column; flex: 1; min-height: 0"
        >
          <InstallView
            v-if="navIndex === 0"
            :devices="devices"
            :selected-device-id="selectedDeviceId"
            :refreshing-devices="refreshingDevices"
            :packages="packages"
            :active-pkg-index="activePkgIndex"
            :compat="compat"
            :installing="installing"
            :progress="progress"
            :result="installResult"
            :settings="settings"
            :is-dragging="isDragging"
            @select-device="(id) => (selectedDeviceId = id)"
            @refresh-devices="refreshDevices"
            @select-pkg="
              (i) => {
                activePkgIndex = i;
                installResult = null;
              }
            "
            @pick-files="pickFiles"
            @remove-pkg="removePkg"
            @start-install="startInstall"
            @cancel-install="cancelInstall"
            @launch-installed="launchInstalled"
            @reset-result="installResult = null"
            @update-setting="(k, v) => updateSetting(k, v)"
          />

          <AppsView
            v-else-if="navIndex === 1"
            :device="currentDevice"
            :apps="apps"
            :loading="appsLoading"
            :busy-pkg="busyPkg"
            @refresh="refreshApps"
            @action="runAppAction"
          />

          <SettingsView
            v-else
            :settings="settings"
            :adb-status="adbStatus"
            :repairing="repairingAdb"
            @update="updateSetting"
            @repair-adb="repairAdb"
            @open-adb-sheet="adbSheetOpen = true"
          />
        </Motion>
      </AnimatePresence>
    </main>

    <!-- Official MiuixNavigationBar -->
    <div class="w-nav-wrap">
      <MiuixNavigationBar v-model="navIndex" :items="navItems" show-divider>
        <template #icon="{ index, selected }">
          <Download v-if="index === 0" :size="20" :stroke-width="selected ? 2.25 : 1.85" />
          <LayoutGrid v-else-if="index === 1" :size="20" :stroke-width="selected ? 2.25 : 1.85" />
          <SlidersHorizontal v-else :size="20" :stroke-width="selected ? 2.25 : 1.85" />
        </template>
      </MiuixNavigationBar>
    </div>

    <!-- Official MiuixBottomSheet for ADB Diagnostics -->
    <AdbSheet
      v-model:open="adbSheetOpen"
      :status="adbStatus"
      :repairing="repairingAdb"
      @repair="repairAdb"
    />

    <!-- Official MiuixSnackbarHost -->
    <MiuixSnackbarHost />
  </div>
</template>

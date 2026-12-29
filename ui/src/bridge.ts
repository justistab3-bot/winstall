import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open as openFileDialog } from '@tauri-apps/plugin-dialog';

import type {
  AdbStatus,
  ApkDto,
  AppAction,
  AppActionResult,
  AppSettings,
  CompatEvalDto,
  DeviceInfo,
  InitialStateDto,
  InstallOptions,
  InstallProgress,
  InstallResult,
  InstalledApp,
} from './types';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export type DemoScene =
  | 'ready'
  | 'dark-install'
  | 'empty'
  | 'compat-blocked'
  | 'installing'
  | 'success'
  | 'apps'
  | 'settings'
  | 'logs';

export function getDemoScene(): DemoScene | null {
  if (typeof window === 'undefined') return null;
  const params = new URLSearchParams(window.location.search);
  const raw = params.get('demo');
  if (!raw) return isTauriRuntime() ? null : 'ready';
  const valid: DemoScene[] = [
    'ready',
    'dark-install',
    'empty',
    'compat-blocked',
    'installing',
    'success',
    'apps',
    'settings',
    'logs',
  ];
  return valid.includes(raw as DemoScene) ? (raw as DemoScene) : 'ready';
}

/* -------------------- High-Craft Demo SVG Icons (for browser preview) -------------------- */

function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

export const DEMO_ICONS = {
  wechat: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#22D46B"/>
        <stop offset="100%" stop-color="#07B354"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="url(#g)"/>
    <ellipse cx="49" cy="53" rx="26" ry="21" fill="#ffffff"/>
    <path d="M35 69 L28 79 L44 73 Z" fill="#ffffff"/>
    <circle cx="40" cy="49" r="3.4" fill="#07B354"/>
    <circle cx="57" cy="49" r="3.4" fill="#07B354"/>
    <ellipse cx="75" cy="70" rx="21" ry="17" fill="#E8FFF1"/>
    <path d="M87 83 L94 91 L80 86 Z" fill="#E8FFF1"/>
    <circle cx="68" cy="67" r="2.8" fill="#07B354"/>
    <circle cx="82" cy="67" r="2.8" fill="#07B354"/>
  </svg>`),
  bilibili: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#FF78A5"/>
        <stop offset="100%" stop-color="#FB4E83"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="url(#bg)"/>
    <path d="M39 27 L50 38 M81 27 L70 38" stroke="#fff" stroke-width="6" stroke-linecap="round"/>
    <rect x="24" y="38" width="72" height="54" rx="16" fill="#fff"/>
    <rect x="33" y="47" width="54" height="36" rx="10" fill="#FB4E83" fill-opacity="0.12"/>
    <path d="M44 59 L44 68 M76 59 L76 68" stroke="#FB4E83" stroke-width="6.5" stroke-linecap="round"/>
    <path d="M54 74 Q60 79 66 74" stroke="#FB4E83" stroke-width="4.2" fill="none" stroke-linecap="round"/>
  </svg>`),
  clash: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="cg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#38BDF8"/>
        <stop offset="100%" stop-color="#2563EB"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="url(#cg)"/>
    <polygon points="60,22 94,42 94,78 60,98 26,78 26,42" fill="#ffffff" fill-opacity="0.16" stroke="#ffffff" stroke-width="4"/>
    <path d="M44 60 L60 40 L76 60 L60 80 Z" fill="#ffffff"/>
    <circle cx="60" cy="60" r="6" fill="#2563EB"/>
  </svg>`),
  spotify: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="sg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#1ED760"/>
        <stop offset="100%" stop-color="#169C46"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="#121417"/>
    <circle cx="60" cy="60" r="38" fill="url(#sg)"/>
    <path d="M41 49 Q60 42 80 51" stroke="#121417" stroke-width="6.5" stroke-linecap="round" fill="none"/>
    <path d="M44 61 Q60 56 76 63" stroke="#121417" stroke-width="5.5" stroke-linecap="round" fill="none"/>
    <path d="M48 73 Q60 69 72 74" stroke="#121417" stroke-width="4.8" stroke-linecap="round" fill="none"/>
  </svg>`),
  telegram: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="tg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#38BDF8"/>
        <stop offset="100%" stop-color="#0284C7"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="url(#tg)"/>
    <path d="M88 34 L29 57 C25 58.6 25.1 62.6 28.8 63.7 L44 68.5 L77 47 L52 72.5 L51 86 L61 76.5 L75.5 87 C78.5 89 82.4 87.3 83.2 83.8 L92 39 C92.7 35.3 90.8 32.9 88 34 Z" fill="#ffffff"/>
  </svg>`),
  netease: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="ng" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#F43F5E"/>
        <stop offset="100%" stop-color="#BE123C"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="url(#ng)"/>
    <circle cx="56" cy="70" r="14" fill="none" stroke="#fff" stroke-width="6"/>
    <path d="M70 70 V34 L88 40" stroke="#fff" stroke-width="6.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>
    <circle cx="56" cy="70" r="4" fill="#fff"/>
  </svg>`),
  magisk: svgDataUrl(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
    <defs>
      <linearGradient id="mg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#14B8A6"/>
        <stop offset="100%" stop-color="#0F766E"/>
      </linearGradient>
    </defs>
    <rect width="120" height="120" rx="28" fill="url(#mg)"/>
    <path d="M28 52 C38 38 52 40 60 48 C68 40 82 38 92 52 C88 74 72 84 60 80 C48 84 32 74 28 52 Z" fill="#ffffff"/>
    <ellipse cx="46" cy="58" rx="6" ry="4.5" fill="#0F766E"/>
    <ellipse cx="74" cy="58" rx="6" ry="4.5" fill="#0F766E"/>
  </svg>`),
};

const nowSecs = Math.floor(Date.now() / 1000);

export const DEMO_DEVICES: DeviceInfo[] = [
  {
    id: '23116PN5BC',
    serial: '23116PN5BC',
    serial_missing: false,
    state: 'device',
    model: 'Xiaomi 14',
    product: 'houji',
    device: 'houji',
    transport_id: '1',
    enriched: true,
    enrich_error: null,
    android_release: '14',
    sdk_int: 34,
    abi: 'arm64-v8a',
    abi_list: ['arm64-v8a', 'armeabi-v7a', 'armeabi'],
    abi_list_32: ['armeabi-v7a', 'armeabi'],
    abi_list_64: ['arm64-v8a'],
    bitness: 'both',
    manufacturer: 'Xiaomi',
    brand: 'Xiaomi',
    is_emulator: false,
    density_dpi: 480,
    locale: 'zh-CN',
    storage_free_bytes: 68_934_221_824,
    has_root: true,
  },
  {
    id: 'K99-PAD-02',
    serial: 'K99-PAD-02',
    serial_missing: false,
    state: 'device',
    model: 'K99 Pad (32-bit)',
    product: 'k99',
    device: 'k99',
    transport_id: '2',
    enriched: true,
    enrich_error: null,
    android_release: '9',
    sdk_int: 28,
    abi: 'armeabi-v7a',
    abi_list: ['armeabi-v7a', 'armeabi'],
    abi_list_32: ['armeabi-v7a', 'armeabi'],
    abi_list_64: [],
    bitness: 'bit32',
    manufacturer: 'Generic',
    brand: 'K99',
    is_emulator: false,
    density_dpi: 320,
    locale: 'zh-CN',
    storage_free_bytes: 4_831_838_208,
    has_root: false,
  },
];

export const DEMO_PACKAGES: ApkDto[] = [
  {
    file_path: 'C:\\Downloads\\WeChat_8.0.79.apks',
    file_name: 'WeChat_8.0.79.apks',
    file_size: 321_703_116,
    package_name: 'com.tencent.mm',
    version_name: '8.0.79',
    version_code: 2920,
    min_sdk: 24,
    target_sdk: 34,
    compile_sdk: 34,
    app_label: '微信',
    icon_data_url: DEMO_ICONS.wechat,
    native_abis: ['arm64-v8a'],
    has_native_libs: true,
    debuggable: false,
    test_only: false,
    is_split: true,
    permissions: ['android.permission.INTERNET', 'android.permission.CAMERA'],
    launchable_activity: 'com.tencent.mm.ui.LauncherUI',
    parse_error: null,
    bundle_kind: 'apks',
    bundle: {
      kind: 'apks',
      splits: [
        { entry_name: 'base-master.apk', size: 178_257_920, raw_size: 185_597_952, kind: 'base', config: null, abi: null, selected: true },
        { entry_name: 'base-arm64_v8a.apk', size: 96_468_992, raw_size: 102_760_448, kind: 'abi', config: 'arm64_v8a', abi: 'arm64-v8a', selected: true },
        { entry_name: 'base-xxhdpi.apk', size: 18_874_368, raw_size: 19_922_944, kind: 'density', config: 'xxhdpi', abi: null, selected: true },
        { entry_name: 'base-zh.apk', size: 6_291_456, raw_size: 6_606_028, kind: 'language', config: 'zh', abi: null, selected: true },
        { entry_name: 'feature-voip.apk', size: 7_340_032, raw_size: 7_549_747, kind: 'other', config: 'voip', abi: null, selected: true },
        { entry_name: 'base-hdpi.apk', size: 8_388_608, raw_size: 8_912_896, kind: 'density', config: 'hdpi', abi: null, selected: false },
        { entry_name: 'base-en.apk', size: 5_242_880, raw_size: 5_452_595, kind: 'language', config: 'en', abi: null, selected: false },
      ],
      obb_files: [],
      warning: null,
      error: null,
    },
  },
  {
    file_path: 'C:\\Downloads\\Bilibili_8.42.0_arm64.apk',
    file_name: 'Bilibili_8.42.0_arm64.apk',
    file_size: 148_897_792,
    package_name: 'tv.danmaku.bili',
    version_name: '8.42.0',
    version_code: 8420300,
    min_sdk: 26,
    target_sdk: 34,
    compile_sdk: 34,
    app_label: '哔哩哔哩',
    icon_data_url: DEMO_ICONS.bilibili,
    native_abis: ['arm64-v8a'],
    has_native_libs: true,
    debuggable: false,
    test_only: false,
    is_split: false,
    permissions: ['android.permission.INTERNET'],
    launchable_activity: 'tv.danmaku.bili.MainActivityV2',
    parse_error: null,
    bundle_kind: 'apk',
    bundle: null,
  },
  {
    file_path: 'C:\\Downloads\\ClashMeta_2.11.6.apk',
    file_name: 'ClashMeta_2.11.6.apk',
    file_size: 29_360_128,
    package_name: 'com.github.metacubex.clash.meta',
    version_name: '2.11.6',
    version_code: 21106,
    min_sdk: 24,
    target_sdk: 34,
    compile_sdk: 34,
    app_label: 'Clash Meta',
    icon_data_url: DEMO_ICONS.clash,
    native_abis: ['arm64-v8a', 'armeabi-v7a'],
    has_native_libs: true,
    debuggable: false,
    test_only: false,
    is_split: false,
    permissions: [],
    launchable_activity: null,
    parse_error: null,
    bundle_kind: 'apk',
    bundle: null,
  },
];

export const DEMO_INSTALLED_APPS: InstalledApp[] = [
  {
    package_name: 'com.tencent.mm',
    apk_path: '/data/app/com.tencent.mm/base.apk',
    is_system: false,
    is_disabled: false,
    version_code: 2920,
    version_name: '8.0.79',
    uid: 10248,
    label: '微信',
    icon_data_url: DEMO_ICONS.wechat,
  },
  {
    package_name: 'tv.danmaku.bili',
    apk_path: '/data/app/tv.danmaku.bili/base.apk',
    is_system: false,
    is_disabled: false,
    version_code: 8420300,
    version_name: '8.42.0',
    uid: 10256,
    label: '哔哩哔哩',
    icon_data_url: DEMO_ICONS.bilibili,
  },
  {
    package_name: 'com.github.metacubex.clash.meta',
    apk_path: '/data/app/clash.meta/base.apk',
    is_system: false,
    is_disabled: false,
    version_code: 21106,
    version_name: '2.11.6',
    uid: 10261,
    label: 'Clash Meta',
    icon_data_url: DEMO_ICONS.clash,
  },
  {
    package_name: 'com.spotify.music',
    apk_path: '/data/app/com.spotify.music/base.apk',
    is_system: false,
    is_disabled: false,
    version_code: 1210482,
    version_name: '9.0.14',
    uid: 10275,
    label: 'Spotify',
    icon_data_url: DEMO_ICONS.spotify,
  },
  {
    package_name: 'org.telegram.messenger',
    apk_path: '/data/app/org.telegram.messenger/base.apk',
    is_system: false,
    is_disabled: false,
    version_code: 56219,
    version_name: '11.8.2',
    uid: 10282,
    label: 'Telegram',
    icon_data_url: DEMO_ICONS.telegram,
  },
  {
    package_name: 'com.netease.cloudmusic',
    apk_path: '/data/app/com.netease.cloudmusic/base.apk',
    is_system: false,
    is_disabled: true,
    version_code: 9001050,
    version_name: '9.1.50',
    uid: 10290,
    label: '网易云音乐',
    icon_data_url: DEMO_ICONS.netease,
  },
  {
    package_name: 'com.topjohnwu.magisk',
    apk_path: '/data/app/com.topjohnwu.magisk/base.apk',
    is_system: false,
    is_disabled: false,
    version_code: 28100,
    version_name: '28.1',
    uid: 10301,
    label: 'Magisk',
    icon_data_url: DEMO_ICONS.magisk,
  },
];

export const DEMO_ADB_STATUS: AdbStatus = {
  available: true,
  adb_path: 'C:\\platform-tools\\adb.exe',
  source: 'bundled',
  client_version: '37.0.1-15733141',
  server_version: '41',
  server_port: 5037,
  port_conflict: false,
  version_conflict: false,
  busy: false,
  last_error: null,
  logs: [
    {
      id: 1,
      timestamp_secs: nowSecs - 48,
      level: 'info',
      title: '已定位内置 platform-tools (v37.0.1)',
      detail: 'C:\\platform-tools\\adb.exe',
    },
    {
      id: 2,
      timestamp_secs: nowSecs - 44,
      level: 'fixed',
      title: '检测到 5037 端口旧版本守护进程，已平滑重启',
      detail: 'ADB Server v41 握手完成，设备监听流已建立',
    },
    {
      id: 3,
      timestamp_secs: nowSecs - 12,
      level: 'info',
      title: '设备 Xiaomi 14 (23116PN5BC) 已上线并完成属性富化',
      detail: 'Android 14 · API 34 · arm64-v8a · 480 dpi · Root 可用',
    },
  ],
};

export const DEFAULT_SETTINGS: AppSettings = {
  theme: 'light',
  adb_path_override: '',
  replace: true,
  grant_all: true,
  allow_downgrade: false,
  allow_test: false,
  launch_after_install: false,
  auto_cleanup: true,
  batch_install: true,
  root_install: false,
  root_force_uninstall: false,
};

export function demoEvaluateCompat(apk: ApkDto, device: DeviceInfo | null): CompatEvalDto {
  if (!device) {
    return {
      report: {
        installable: false,
        level: 'warning',
        headline: '请先连接 Android 设备',
        issues: [
          {
            level: 'warning',
            code: 'NO_DEVICE',
            title: '未检测到可用设备',
            detail: '请通过 USB 连接手机并开启「USB 调试」。',
          },
        ],
        matched_abi: null,
      },
      selected_splits: 0,
      total_splits: apk.bundle?.splits.length ?? 0,
      selected_split_names: [],
    };
  }

  const is32Only = device.bitness === 'bit32';
  const supportsArm64 = device.abi_list.includes('arm64-v8a');
  const apkOnlyArm64 =
    apk.native_abis.length > 0 && apk.native_abis.every((a) => a === 'arm64-v8a');

  if (is32Only && apkOnlyArm64) {
    return {
      report: {
        installable: false,
        level: 'error',
        headline: 'CPU 架构不兼容，无法安装',
        issues: [
          {
            level: 'error',
            code: 'ABI_INCOMPATIBLE',
            title: '64 位应用无法运行于纯 32 位设备',
            detail: `安装包仅提供 arm64-v8a 原生库，而 ${device.model ?? device.serial} 仅支持 ${device.abi_list.join(' / ')}。`,
          },
          {
            level: 'info',
            code: 'SDK_OK',
            title: '系统版本满足要求',
            detail: `要求 Android 7.0 (API ${apk.min_sdk ?? 24})+，当前为 Android ${device.android_release} (API ${device.sdk_int})。`,
          },
        ],
        matched_abi: null,
      },
      selected_splits: 0,
      total_splits: apk.bundle?.splits.length ?? 0,
      selected_split_names: [],
    };
  }

  const totalSplits = apk.bundle?.splits.length ?? 0;
  const selectedSplits = apk.bundle?.splits.filter((s) => s.selected) ?? [];
  const issues = [
    {
      level: 'ok' as const,
      code: 'SDK_OK',
      title: '系统版本完全兼容',
      detail: `要求 API ${apk.min_sdk ?? 24}+，当前设备为 Android ${device.android_release} (API ${device.sdk_int})。`,
    },
  ];

  if (totalSplits > 0) {
    issues.push({
      level: 'ok' as const,
      code: 'SPLIT_MATCHED',
      title: `已智能匹配 ${selectedSplits.length} / ${totalSplits} 个分包`,
      detail: '自动保留 base、arm64-v8a、xxhdpi 与中文语言包，跳过 2 个冗余分包。',
    });
  } else if (supportsArm64) {
    issues.push({
      level: 'ok' as const,
      code: 'ABI_OK',
      title: '原生库架构精准匹配',
      detail: `命中设备首选架构 arm64-v8a，剩余空间充足。`,
    });
  }

  return {
    report: {
      installable: true,
      level: 'ok',
      headline: '兼容性检查通过',
      issues,
      matched_abi: supportsArm64 ? 'arm64-v8a' : device.abi,
    },
    selected_splits: selectedSplits.length,
    total_splits: totalSplits,
    selected_split_names: selectedSplits.map((s) => s.entry_name),
  };
}

/* -------------------- Unified Backend Bridge API -------------------- */

export const backend = {
  async getInitialState(): Promise<InitialStateDto> {
    if (!isTauriRuntime()) {
      const scene = getDemoScene();
      const isDarkScene =
        scene === 'dark-install' || scene === 'installing' || scene === 'logs';
      const settings: AppSettings = {
        ...DEFAULT_SETTINGS,
        theme: isDarkScene ? 'dark' : 'light',
      };
      return {
        version: '2.1.0',
        settings,
        adb_status: DEMO_ADB_STATUS,
        devices: DEMO_DEVICES,
        initial_paths: [],
      };
    }
    return invoke<InitialStateDto>('get_initial_state');
  },

  async refreshDevices(): Promise<DeviceInfo[]> {
    if (!isTauriRuntime()) {
      await new Promise((r) => setTimeout(r, 380));
      return DEMO_DEVICES;
    }
    return invoke<DeviceInfo[]>('refresh_devices');
  },

  async repairAdb(): Promise<AdbStatus> {
    if (!isTauriRuntime()) {
      await new Promise((r) => setTimeout(r, 650));
      return {
        ...DEMO_ADB_STATUS,
        logs: [
          ...DEMO_ADB_STATUS.logs,
          {
            id: Date.now(),
            timestamp_secs: Math.floor(Date.now() / 1000),
            level: 'fixed',
            title: 'ADB 服务已完成自检与健康重启',
            detail: '端口 5037 无冲突，设备连接稳定',
          },
        ],
      };
    }
    return invoke<AdbStatus>('repair_adb');
  },

  async saveSettings(settings: AppSettings): Promise<AppSettings> {
    if (!isTauriRuntime()) return settings;
    return invoke<AppSettings>('save_settings', { settings });
  },

  async pickPackageFiles(): Promise<string[]> {
    if (!isTauriRuntime()) {
      return DEMO_PACKAGES.map((p) => p.file_path);
    }
    const selected = await openFileDialog({
      multiple: true,
      title: '选择 Android 安装包',
      filters: [
        {
          name: 'Android 安装包',
          extensions: ['apk', 'apks', 'xapk', 'apkm'],
        },
      ],
    });
    if (!selected) return [];
    return Array.isArray(selected) ? selected : [selected];
  },

  async parsePackages(paths: string[]): Promise<ApkDto[]> {
    if (!isTauriRuntime()) {
      return DEMO_PACKAGES.filter((p) => paths.includes(p.file_path));
    }
    return invoke<ApkDto[]>('parse_packages', { paths });
  },

  async evaluateCompat(path: string, deviceId: string | null): Promise<CompatEvalDto> {
    if (!isTauriRuntime()) {
      const apk = DEMO_PACKAGES.find((p) => p.file_path === path) ?? DEMO_PACKAGES[0];
      const dev = DEMO_DEVICES.find((d) => d.id === deviceId) ?? null;
      return demoEvaluateCompat(apk, dev);
    }
    return invoke<CompatEvalDto>('evaluate_package_compat', { path, deviceId });
  },

  async startInstall(
    path: string,
    deviceId: string,
    options: InstallOptions,
    onDemoProgress?: (p: InstallProgress) => void,
  ): Promise<InstallResult> {
    if (!isTauriRuntime()) {
      const apk = DEMO_PACKAGES.find((p) => p.file_path === path) ?? DEMO_PACKAGES[0];
      const total = apk.file_size;
      const steps: InstallProgress[] = [
        {
          task_id: 'demo-1',
          stage: 'preparing',
          percent: 12,
          indeterminate: false,
          message: '正在解包与校验分包清单…',
          raw: null,
          bytes_sent: 0,
          bytes_total: total,
        },
        {
          task_id: 'demo-1',
          stage: 'pushing',
          percent: 42,
          indeterminate: false,
          message: '正在高速推送分包到设备…',
          raw: null,
          bytes_sent: Math.round(total * 0.42),
          bytes_total: total,
        },
        {
          task_id: 'demo-1',
          stage: 'pushing',
          percent: 76,
          indeterminate: false,
          message: '正在推送 native 原生库分包…',
          raw: null,
          bytes_sent: Math.round(total * 0.76),
          bytes_total: total,
        },
        {
          task_id: 'demo-1',
          stage: 'installing',
          percent: 92,
          indeterminate: true,
          message: '正在提交 PackageInstaller 会话…',
          raw: null,
          bytes_sent: total,
          bytes_total: total,
        },
      ];
      for (const s of steps) {
        onDemoProgress?.(s);
        await new Promise((r) => setTimeout(r, 550));
      }
      return {
        task_id: 'demo-1',
        ok: true,
        stage: 'success',
        error_title: null,
        error_detail: null,
        raw_output: 'Success',
        package_name: apk.package_name,
        duration_ms: 4280,
      };
    }
    return invoke<InstallResult>('start_install', { path, deviceId, options });
  },

  async cancelInstall(): Promise<void> {
    if (!isTauriRuntime()) return;
    await invoke('cancel_install');
  },

  async launchApp(deviceId: string, packageName: string): Promise<boolean> {
    if (!isTauriRuntime()) return true;
    return invoke<boolean>('launch_app', { deviceId, packageName });
  },

  async listInstalledApps(deviceId: string): Promise<InstalledApp[]> {
    if (!isTauriRuntime()) {
      await new Promise((r) => setTimeout(r, 220));
      return DEMO_INSTALLED_APPS;
    }
    return invoke<InstalledApp[]>('list_installed_apps', { deviceId });
  },

  async resolveAppDetail(
    deviceId: string,
    apkPath: string,
  ): Promise<{ label: string | null; icon_data_url: string | null }> {
    if (!isTauriRuntime()) {
      return { label: null, icon_data_url: null };
    }
    return invoke('resolve_app_detail', { deviceId, apkPath });
  },

  async runAppAction(
    deviceId: string,
    packageName: string,
    action: AppAction,
  ): Promise<AppActionResult> {
    if (!isTauriRuntime()) {
      await new Promise((r) => setTimeout(r, 260));
      const labels: Record<AppAction, string> = {
        launch: '已启动应用',
        forceStop: '已强制停止进程',
        disable: '已停用应用',
        enable: '已重新启用应用',
        clearData: '已清除应用数据与缓存',
        uninstall: '已卸载应用',
      };
      return { package_name: packageName, action, ok: true, message: labels[action] };
    }
    return invoke<AppActionResult>('run_app_action', { deviceId, packageName, action });
  },

  async onDevicesChanged(cb: (devices: DeviceInfo[]) => void): Promise<UnlistenFn> {
    if (!isTauriRuntime()) return () => {};
    return listen<DeviceInfo[]>('adb-devices', (ev) => cb(ev.payload));
  },

  async onAdbStatusChanged(cb: (status: AdbStatus) => void): Promise<UnlistenFn> {
    if (!isTauriRuntime()) return () => {};
    return listen<AdbStatus>('adb-status', (ev) => cb(ev.payload));
  },

  async onInstallProgress(cb: (progress: InstallProgress) => void): Promise<UnlistenFn> {
    if (!isTauriRuntime()) return () => {};
    return listen<InstallProgress>('install-progress', (ev) => cb(ev.payload));
  },

  async onNativeFileDrop(
    onHover: (hovering: boolean) => void,
    onDrop: (paths: string[]) => void,
  ): Promise<UnlistenFn> {
    if (!isTauriRuntime()) return () => {};
    const win = getCurrentWindow();
    return win.onDragDropEvent((event) => {
      if (event.payload.type === 'enter' || event.payload.type === 'over') {
        onHover(true);
      } else if (event.payload.type === 'leave') {
        onHover(false);
      } else if (event.payload.type === 'drop') {
        onHover(false);
        onDrop(event.payload.paths);
      }
    });
  },

  async minimizeWindow(): Promise<void> {
    if (!isTauriRuntime()) return;
    await getCurrentWindow().minimize();
  },

  async closeWindow(): Promise<void> {
    if (!isTauriRuntime()) return;
    await getCurrentWindow().close();
  },
};

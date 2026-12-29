export type ArchBitness = 'bit32' | 'bit64' | 'both' | 'unknown';

export type DeviceState =
  | 'device'
  | 'unauthorized'
  | 'offline'
  | 'bootloader'
  | 'recovery'
  | 'sideload'
  | 'connecting'
  | 'unknown';

export interface DeviceInfo {
  id: string;
  serial: string;
  serial_missing: boolean;
  state: DeviceState;
  model: string | null;
  product: string | null;
  device: string | null;
  transport_id: string | null;
  enriched: boolean;
  enrich_error: string | null;
  android_release: string | null;
  sdk_int: number | null;
  abi: string | null;
  abi_list: string[];
  abi_list_32: string[];
  abi_list_64: string[];
  bitness: ArchBitness;
  manufacturer: string | null;
  brand: string | null;
  is_emulator: boolean;
  density_dpi: number | null;
  locale: string | null;
  storage_free_bytes: number | null;
  has_root: boolean | null;
}

export type BundleKind = 'apk' | 'apks' | 'xapk' | 'apkm';
export type SplitKind = 'base' | 'abi' | 'density' | 'language' | 'texture' | 'other';

export interface SplitApk {
  entry_name: string;
  size: number;
  raw_size: number;
  kind: SplitKind;
  config: string | null;
  abi: string | null;
  selected: boolean;
}

export interface ObbEntry {
  entry_name: string;
  raw_size: number;
}

export interface BundleInfo {
  kind: BundleKind;
  splits: SplitApk[];
  obb_files: ObbEntry[];
  warning: string | null;
  error: string | null;
}

export interface ApkDto {
  file_path: string;
  file_name: string;
  file_size: number;
  package_name: string | null;
  version_name: string | null;
  version_code: number | null;
  min_sdk: number | null;
  target_sdk: number | null;
  compile_sdk: number | null;
  app_label: string | null;
  icon_data_url: string | null;
  native_abis: string[];
  has_native_libs: boolean;
  debuggable: boolean;
  test_only: boolean;
  is_split: boolean;
  permissions: string[];
  launchable_activity: string | null;
  parse_error: string | null;
  bundle_kind: BundleKind;
  bundle: BundleInfo | null;
}

export type CompatLevel = 'ok' | 'info' | 'warning' | 'error';

export interface CompatIssue {
  level: CompatLevel;
  code: string;
  title: string;
  detail: string;
}

export interface CompatReport {
  installable: boolean;
  level: CompatLevel;
  headline: string;
  issues: CompatIssue[];
  matched_abi: string | null;
}

export interface CompatEvalDto {
  report: CompatReport;
  selected_splits: number;
  total_splits: number;
  selected_split_names: string[];
}

export type InstallStage =
  | 'idle'
  | 'preparing'
  | 'pushing'
  | 'installing'
  | 'cleaning'
  | 'success'
  | 'failed';

export interface InstallProgress {
  task_id: string;
  stage: InstallStage;
  percent: number;
  indeterminate: boolean;
  message: string;
  raw: string | null;
  bytes_sent: number | null;
  bytes_total: number | null;
}

export interface InstallResult {
  task_id: string;
  ok: boolean;
  stage: InstallStage;
  error_title: string | null;
  error_detail: string | null;
  raw_output: string | null;
  package_name: string | null;
  duration_ms: number;
}

export interface InstallOptions {
  replace: boolean;
  grant_all: boolean;
  allow_downgrade: boolean;
  allow_test: boolean;
  launch_after_install: boolean;
  auto_cleanup: boolean;
  root_install: boolean;
  root_force_uninstall: boolean;
}

export type AppAction =
  | 'launch'
  | 'forceStop'
  | 'disable'
  | 'enable'
  | 'clearData'
  | 'uninstall';

export interface InstalledApp {
  package_name: string;
  apk_path: string | null;
  is_system: boolean;
  is_disabled: boolean;
  version_code: number | null;
  uid: number | null;
  label: string | null;
  icon_data_url?: string | null;
  /** Optional demo-only version string */
  version_name?: string | null;
}

export interface AppActionResult {
  package_name: string;
  action: AppAction;
  ok: boolean;
  message: string;
}

export type AdbSource = 'bundled' | 'sdk' | 'path' | 'appdata' | 'custom';
export type AdbLogLevel = 'info' | 'fixed' | 'warn';

export interface AdbLogEntry {
  id: number;
  timestamp_secs: number;
  level: AdbLogLevel;
  title: string;
  detail: string | null;
}

export interface AdbStatus {
  available: boolean;
  adb_path: string | null;
  source: AdbSource | null;
  client_version: string | null;
  server_version: string | null;
  server_port: number;
  port_conflict: boolean;
  version_conflict: boolean;
  busy: boolean;
  last_error: string | null;
  logs: AdbLogEntry[];
}

export type ThemeMode = 'dark' | 'light';

export interface AppSettings {
  theme: ThemeMode;
  adb_path_override: string;
  replace: boolean;
  grant_all: boolean;
  allow_downgrade: boolean;
  allow_test: boolean;
  launch_after_install: boolean;
  auto_cleanup: boolean;
  batch_install: boolean;
  root_install: boolean;
  root_force_uninstall: boolean;
}

export interface InitialStateDto {
  version: string;
  settings: AppSettings;
  adb_status: AdbStatus;
  devices: DeviceInfo[];
  initial_paths: string[];
}

export type NavTab = 'install' | 'apps' | 'settings';

export function formatBytes(bytes: number): string {
  const KB = 1024;
  const MB = 1024 * 1024;
  const GB = 1024 * 1024 * 1024;
  if (bytes >= GB) return `${(bytes / GB).toFixed(1)} GB`;
  if (bytes >= MB) return `${(bytes / MB).toFixed(1)} MB`;
  if (bytes >= KB) return `${Math.round(bytes / KB)} KB`;
  return `${bytes} B`;
}

export function formatDurationMs(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} 秒`;
  const m = Math.floor(ms / 60_000);
  const s = Math.round((ms % 60_000) / 1000);
  return `${m} 分 ${s} 秒`;
}

export function formatClock(secs: number): string {
  const d = new Date(secs * 1000);
  return d.toTimeString().slice(0, 8);
}

export function deviceDisplayName(d: DeviceInfo): string {
  if (d.model && d.model.trim().length > 0) return d.model;
  return d.serial_missing ? '未知设备' : d.serial;
}

export function deviceStateLabel(state: DeviceState): string {
  const map: Record<DeviceState, string> = {
    device: '已连接',
    unauthorized: '未授权',
    offline: '离线',
    connecting: '握手中',
    recovery: 'Recovery',
    sideload: 'Sideload',
    bootloader: 'Bootloader',
    unknown: '未知',
  };
  return map[state] ?? '未知';
}

export function bitnessLabel(b: ArchBitness): string {
  const map: Record<ArchBitness, string> = {
    bit32: '32 位',
    bit64: '64 位',
    both: '32/64 位',
    unknown: '未知架构',
  };
  return map[b];
}

export function adbSourceLabel(s: AdbSource | null): string {
  if (!s) return '未检测';
  const map: Record<AdbSource, string> = {
    bundled: '内置 platform-tools',
    sdk: 'Android SDK',
    path: '系统 PATH',
    appdata: '应用数据目录',
    custom: '自定义路径',
  };
  return map[s];
}

export function settingsToOptions(s: AppSettings): InstallOptions {
  return {
    replace: s.replace,
    grant_all: s.grant_all,
    allow_downgrade: s.allow_downgrade,
    allow_test: s.allow_test,
    launch_after_install: s.launch_after_install,
    auto_cleanup: s.auto_cleanup,
    root_install: s.root_install,
    root_force_uninstall: s.root_install && s.root_force_uninstall,
  };
}

<script setup lang="ts">
import { ref, watch } from 'vue';
import {
  MiuixArrowPreference,
  MiuixButton,
  MiuixCard,
  MiuixDivider,
  MiuixInput,
  MiuixSmallTitle,
  MiuixSwitchPreference,
  folmeSpringByResponse,
} from 'miuix-vue';
import { AnimatePresence, Motion } from 'motion-v';
import { adbSourceLabel, type AdbStatus, type AppSettings } from '../types';

const props = defineProps<{
  settings: AppSettings;
  adbStatus: AdbStatus;
  repairing: boolean;
}>();

const emit = defineEmits<{
  (e: 'update', key: keyof AppSettings, val: boolean | string): void;
  (e: 'repairAdb'): void;
  (e: 'openAdbSheet'): void;
}>();

const pathDraft = ref(props.settings.adb_path_override);
watch(
  () => props.settings.adb_path_override,
  (v) => {
    pathDraft.value = v;
  },
);

const spring = folmeSpringByResponse(0.92, 0.24);

function toggleRoot(val: boolean) {
  emit('update', 'root_install', val);
  if (!val && props.settings.root_force_uninstall) {
    emit('update', 'root_force_uninstall', false);
  }
}
</script>

<template>
  <div class="w-scroll">
    <div class="w-page-head">
      <h1 class="w-page-title">偏好设置</h1>
    </div>

    <MiuixSmallTitle text="安装策略" />
    <MiuixCard class="w-card">
      <MiuixSwitchPreference
        :model-value="settings.replace"
        title="覆盖安装 (-r)"
        summary="保留原应用数据直接升级覆盖"
        @update:model-value="(v) => emit('update', 'replace', v)"
      />
      <MiuixDivider />
      <MiuixSwitchPreference
        :model-value="settings.grant_all"
        title="自动授予运行时权限 (-g)"
        summary="安装完成后自动放行声明权限"
        @update:model-value="(v) => emit('update', 'grant_all', v)"
      />
      <MiuixDivider />
      <MiuixSwitchPreference
        :model-value="settings.allow_downgrade"
        title="允许版本降级 (-d)"
        summary="允许使用旧版本号覆盖新版本"
        @update:model-value="(v) => emit('update', 'allow_downgrade', v)"
      />
      <MiuixDivider />
      <MiuixSwitchPreference
        :model-value="settings.allow_test"
        title="允许测试包 (-t)"
        summary="支持安装 testOnly 标记的调试构建"
        @update:model-value="(v) => emit('update', 'allow_test', v)"
      />
      <MiuixDivider />
      <MiuixSwitchPreference
        :model-value="settings.launch_after_install"
        title="安装完成后自动启动"
        summary="部署成功后自动拉起主入口页面"
        @update:model-value="(v) => emit('update', 'launch_after_install', v)"
      />
      <MiuixDivider />
      <MiuixSwitchPreference
        :model-value="settings.auto_cleanup"
        title="自动清理设备临时文件"
        summary="安装完成后立即清理 /data/local/tmp 缓存"
        @update:model-value="(v) => emit('update', 'auto_cleanup', v)"
      />
      <MiuixDivider />
      <MiuixSwitchPreference
        :model-value="settings.batch_install"
        title="多包队列连续安装"
        summary="一次拖入多个安装包时自动排队处理"
        @update:model-value="(v) => emit('update', 'batch_install', v)"
      />
    </MiuixCard>

    <MiuixSmallTitle text="Root 高级模式" />
    <MiuixCard class="w-card">
      <MiuixSwitchPreference
        :model-value="settings.root_install"
        title="Root 静默安装"
        summary="通过 su 绕过系统安装拦截（需设备已授权 Root）"
        @update:model-value="toggleRoot"
      />
      <AnimatePresence>
        <Motion
          v-if="settings.root_install"
          :initial="{ opacity: 0, height: 0 }"
          :animate="{ opacity: 1, height: 'auto' }"
          :exit="{ opacity: 0, height: 0 }"
          :transition="spring"
          style="overflow: hidden"
        >
          <MiuixDivider />
          <MiuixSwitchPreference
            :model-value="settings.root_force_uninstall"
            title="签名冲突时强制卸载重装"
            summary="仅在签名不一致时卸载旧版并重建会话（会清除旧数据）"
            @update:model-value="(v) => emit('update', 'root_force_uninstall', v)"
          />
        </Motion>
      </AnimatePresence>
    </MiuixCard>

    <MiuixSmallTitle text="ADB 引擎" />
    <MiuixCard class="w-card">
      <MiuixArrowPreference
        :title="
          adbStatus.available
            ? `ADB ${adbStatus.client_version?.split('-')[0] ?? '已就绪'}`
            : '未检测到 ADB'
        "
        :summary="`${adbSourceLabel(adbStatus.source)} · 端口 :${adbStatus.server_port} · ${adbStatus.logs.length} 条日志`"
        @click="emit('openAdbSheet')"
      />
      <MiuixDivider />
      <div class="w-card-pad" style="display: flex; flex-direction: column; gap: 10px">
        <MiuixInput
          v-model="pathDraft"
          label="自定义 adb 路径（留空自动探测）"
          single-line
        />
        <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 8px">
          <MiuixButton
            type="default"
            @click="emit('update', 'adb_path_override', pathDraft.trim())"
          >
            应用路径
          </MiuixButton>
          <MiuixButton type="primary" :disabled="repairing" @click="emit('repairAdb')">
            {{ repairing ? '修复中…' : '一键修复 ADB' }}
          </MiuixButton>
        </div>
      </div>
    </MiuixCard>
  </div>
</template>

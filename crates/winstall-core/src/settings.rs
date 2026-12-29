//! 原子写入的本地设置持久化。

use std::fs;
use std::path::PathBuf;

use crate::types::AppSettings;

pub struct SettingsStore {
    file: PathBuf,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsStore {
    pub fn new() -> Self {
        let base = dirs::config_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(std::env::temp_dir);
        Self {
            file: base.join("winstall").join("settings.json"),
        }
    }

    pub fn with_path(file: PathBuf) -> Self {
        Self { file }
    }

    pub fn load(&self) -> AppSettings {
        let Ok(raw) = fs::read_to_string(&self.file) else {
            return AppSettings::default();
        };
        serde_json::from_str::<AppSettings>(&raw).unwrap_or_default()
    }

    /// 原子落盘：写临时文件再 rename，避免异常退出导致配置损坏
    pub fn save(&self, settings: &AppSettings) {
        if let Some(parent) = self.file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(json) = serde_json::to_string_pretty(settings) else {
            return;
        };
        let tmp = self.file.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            if fs::rename(&tmp, &self.file).is_err() {
                let _ = fs::copy(&tmp, &self.file);
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

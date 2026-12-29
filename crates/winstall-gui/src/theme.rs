//! 极速原生桌面界面主题系统（「Precision Utility」风格）。
//!
//! 刻意放弃沉重的动态取色与动画帧开销：
//! - 零运行时配色计算，编译期常量色板；
//! - 高对比度清晰层次（深色曜石绿 / 浅色冷灰青），状态色语义鲜明；
//! - 自动加载系统 CJK 字体（Windows 微软雅黑/思源黑体、Linux Noto/WenQuanYi、macOS PingFang），确保中文清晰锐利。

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Style, Visuals};
use winstall_core::ThemeMode;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub err: Color32,
    pub err_soft: Color32,
    pub info: Color32,
    pub info_soft: Color32,
}

pub const DARK: Palette = Palette {
    bg: Color32::from_rgb(13, 15, 19),
    surface: Color32::from_rgb(20, 23, 30),
    surface_alt: Color32::from_rgb(27, 31, 40),
    surface_hover: Color32::from_rgb(34, 40, 52),
    border: Color32::from_rgb(43, 50, 64),
    border_strong: Color32::from_rgb(64, 74, 94),
    text: Color32::from_rgb(235, 240, 248),
    text_muted: Color32::from_rgb(144, 156, 176),
    accent: Color32::from_rgb(16, 185, 129),       // Emerald 500
    accent_soft: Color32::from_rgb(16, 56, 45),
    accent_text: Color32::from_rgb(6, 20, 16),
    ok: Color32::from_rgb(52, 211, 153),
    ok_soft: Color32::from_rgb(16, 46, 38),
    warn: Color32::from_rgb(251, 191, 36),
    warn_soft: Color32::from_rgb(56, 42, 16),
    err: Color32::from_rgb(248, 113, 113),
    err_soft: Color32::from_rgb(62, 24, 28),
    info: Color32::from_rgb(96, 165, 250),
    info_soft: Color32::from_rgb(20, 38, 66),
};

pub const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(245, 247, 250),
    surface: Color32::from_rgb(255, 255, 255),
    surface_alt: Color32::from_rgb(238, 242, 247),
    surface_hover: Color32::from_rgb(228, 234, 242),
    border: Color32::from_rgb(214, 221, 232),
    border_strong: Color32::from_rgb(180, 192, 210),
    text: Color32::from_rgb(18, 24, 38),
    text_muted: Color32::from_rgb(92, 104, 124),
    accent: Color32::from_rgb(5, 150, 105),        // Emerald 600
    accent_soft: Color32::from_rgb(214, 246, 234),
    accent_text: Color32::from_rgb(255, 255, 255),
    ok: Color32::from_rgb(16, 138, 92),
    ok_soft: Color32::from_rgb(220, 248, 236),
    warn: Color32::from_rgb(180, 110, 0),
    warn_soft: Color32::from_rgb(254, 243, 212),
    err: Color32::from_rgb(205, 42, 42),
    err_soft: Color32::from_rgb(254, 226, 226),
    info: Color32::from_rgb(29, 106, 216),
    info_soft: Color32::from_rgb(224, 238, 255),
};

pub fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => DARK,
        ThemeMode::Light => LIGHT,
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let p = palette(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.faint_bg_color = p.surface_alt;
    visuals.extreme_bg_color = p.surface_alt;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.selection.bg_fill = p.accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent_text);

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_alt;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.surface_alt;
    visuals.widgets.inactive.weak_bg_fill = p.surface_alt;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    let mut style = Style {
        visuals,
        ..Default::default()
    };
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.animation_time = 0.06; // 极短响应，一切为了速度
    ctx.set_style(style);
}

/// 加载系统 CJK 字体（不把十几 MB 字体打进二进制，保持单文件极致小巧且中文清晰）
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let candidates: &[(&str, u32)] = &[
        // Windows
        ("C:\\Windows\\Fonts\\msyh.ttc", 0),
        ("C:\\Windows\\Fonts\\msyh.ttf", 0),
        ("C:\\Windows\\Fonts\\simhei.ttf", 0),
        ("C:\\Windows\\Fonts\\Deng.ttf", 0),
        // Linux（NotoSansCJK-Regular.ttc 中 index 2 为简体中文 SC）
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/truetype/noto/NotoSansSC-Regular.otf", 0),
        ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
        ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
        ("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf", 0),
        // macOS
        ("/System/Library/Fonts/PingFang.ttc", 0),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0),
    ];

    for &(path, index) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut data = FontData::from_owned(bytes);
            data.index = index;
            fonts.font_data.insert("system_cjk".to_owned(), data.into());
            if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
                list.insert(0, "system_cjk".to_owned());
            }
            if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
                list.push("system_cjk".to_owned());
            }
            break;
        }
    }

    ctx.set_fonts(fonts);
}

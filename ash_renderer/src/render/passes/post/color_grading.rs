//! 显示域校色（11.9）：白平衡 → 对比 → 饱和 → Lift/Gamma/Gain，施加在 tonemap
//! 曲线之后、写 LDR 之前（`present_tonemap.wgsl` 的 `fs_main` 尾部）。
//!
//! 分工：
//! - **本文件**：设置资源 [`ColorGradingSettings`]、参数 UBO（`ColorGradingParams`，
//!   96B）、描述符集（tonemap 的 **set4**，group4 b0）、目标资源族
//!   [`ColorGradingTargets`]、纯函数参考实现（CPU 侧与 shader 同式，供测试与自动
//!   白平衡复用）、调色预设表。
//! - [`crate::render::passes::post::tod_grade`]：仰角关键帧（色温/EV/对比/饱和）与
//!   确定性插值。
//! - `driver/view/grade.rs`：帧侧系统（仰角 → [`TodGradeState`]、CbCr → 自动白平衡
//!   增益）。
//! - `shaders/common/color_grading.wgsl`：GPU 侧同一套式子。
//!
//! **口径**（与计划 §2/§6-D1/D6 一致）：
//! - 校色输入是 tonemap 写进 LDR 的**线性显示值**（0…1，硬件写 UNORM 时夹取）；
//!   白平衡/对比/饱和/LGG 的次序固定，本文件的 `grade_display` 是 shader 的逐行镜像。
//! - EV 不在这里：EV 乘在 `tonemap_input_color` 的曝光倍数上（线性 HDR 域、曲线前），
//!   见 `tonemap_shared.wgsl`。本 UBO 只携带 `ev_log2` 供 shader 取用。
//! - 中性（`enabled=false` 或全中性参数）时 CPU 把 `active` 置 0，shader 整段旁路，
//!   保证与立案基线**逐位一致**（守计划判定线 1）。
//!
//! 坑：`ColorGradingSettings.enabled` 是总开关；`tod.enabled` 只决定四元组来自关键帧
//! 还是手调字段。两者独立——默认 `enabled=false`，所以默认画面与没有本模块时相同。

use ash::vk;
use bevy::math::ops;

use crate::common::error::Result;
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    merged_pool_sizes, stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc,
};
use crate::render::core::device::buffer::{BufferRole, FrameRings};
use crate::render::core::device::context::Context;
use crate::render::passes::post::tod_grade::{TodGradeSettings, TodGradeState};
use crate::render::MAX_FRAMES_IN_FLIGHT;

/// 参数 UBO 字节长（8×f32 头 + 4×vec4f，std140 对齐）。
pub const COLOR_GRADING_PARAMS_SIZE: u32 = 96;

/// 亮度权重（Rec.709，与 shader 的 `LUMA_W` 同值）。
pub const LUMA_W: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// 参考白点（D65/6500K）：色温偏移的相对基准。
pub const REFERENCE_WHITE_KELVIN: f32 = 6500.0;

const FRAGMENT: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

/// tonemap 的 set4：只带校色参数 UBO。
pub(crate) static COLOR_GRADING_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "color_grading",
    &[BindingDesc::new(
        0,
        DescKind::UniformBuffer,
        stages(&[FRAGMENT]),
    )],
);

/// 自动白平衡（11.9.2）：温和、有界、慢速，默认开（2026-12-09 用户要求）。
#[derive(Debug, Clone)]
pub struct AutoWhiteBalanceSettings {
    /// 开关（默认开；开启时也要求 `ColorGradingSettings.enabled`）。
    pub enabled: bool,
    /// 强度（0…1，默认 1.0）：1 = 按 CbCr 均值把偏色完整拉回 0，0.5 只走半程。
    pub strength: f32,
    /// 单通道增益偏离 1 的硬限幅（默认 0.30，即最多 ±30%）。
    pub limit: f32,
    /// 时域速率（1/s，默认 0.8）：越大跟随越快。
    pub rate: f32,
    /// 氛围门控起点仰角（度，默认 15）：低于它不做校正，避免抹平黄金时刻暖色。
    pub mood_gate_low_deg: f32,
    /// 氛围门控满额仰角（度，默认 45）。
    pub mood_gate_high_deg: f32,
}

impl Default for AutoWhiteBalanceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 1.0,
            limit: 0.30,
            rate: 0.8,
            mood_gate_low_deg: 15.0,
            mood_gate_high_deg: 45.0,
        }
    }
}

/// 校色设置（BRP `color_grading_set` 写、面板调、帧循环读）。
///
/// 字段与计划 §3 11.9.1 一一对应；`temperature_k` 是**色温偏移**（正 = 更暖，
/// 相当于目标白点 `6500 - temperature_k`），与 Lightroom 的温度滑杆同向。
#[derive(Debug, Clone, bevy::prelude::Resource)]
pub struct ColorGradingSettings {
    /// 总开关（默认开；关时 CPU 把参数置为中性，画面逐位不变）。
    pub enabled: bool,
    /// 强度（0…1，默认 1）：`0` 等于关，`1` 全额校色。
    pub strength: f32,
    /// 色温偏移（K，正暖负冷；默认 0）。
    pub temperature_k: f32,
    /// 绿-品红偏移（−1…1，正 = 品红；默认 0）。
    pub tint: f32,
    /// 对比（默认 1）。
    pub contrast: f32,
    /// 对比支点（默认 0.5）。
    pub contrast_pivot: f32,
    /// 饱和（默认 1）。
    pub saturation: f32,
    /// 手动模式下的曝光偏移 EV（TOD 关时生效；默认 0）。
    pub ev_offset: f32,
    /// Lift（默认 0）。
    pub lift: [f32; 3],
    /// Gamma（默认 1）。
    pub gamma: [f32; 3],
    /// Gain（默认 1）。
    pub gain: [f32; 3],
    /// 自动白平衡（11.9.2）。
    pub auto_wb: AutoWhiteBalanceSettings,
    /// 仰角预配置关键帧（11.9.3）。
    pub tod: TodGradeSettings,
}

impl Default for ColorGradingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 1.0,
            temperature_k: 0.0,
            tint: 0.0,
            contrast: 1.0,
            contrast_pivot: 0.5,
            saturation: 1.0,
            ev_offset: 0.0,
            lift: [0.0; 3],
            gamma: [1.0; 3],
            gain: [1.0; 3],
            auto_wb: AutoWhiteBalanceSettings::default(),
            tod: TodGradeSettings::default(),
        }
    }
}

impl ColorGradingSettings {
    /// 面板手调接管：用户拖动色温/对比/饱和/EV 任一项时关闭 TOD，
    /// 让手调立即生效；返回是否真的从 TOD 切回手调。
    pub fn take_manual_control(&mut self) -> bool {
        if self.tod.enabled {
            self.tod.enabled = false;
            true
        } else {
            false
        }
    }

    /// 校色参数是否全中性（含 EV 与自动白平衡增益）：中性时 shader 整段旁路。
    #[must_use]
    pub fn is_neutral(&self, effective: &EffectiveGrading, auto_wb_gain: [f32; 3]) -> bool {
        let auto_wb_neutral = auto_wb_gain.iter().all(|&g| (g - 1.0).abs() < 1e-5);
        self.strength <= 0.0
            || (effective.ev_abs() < 1e-6
                && effective.temperature_k.abs() < 1e-3
                && self.tint.abs() < 1e-6
                && (effective.contrast - 1.0).abs() < 1e-6
                && (effective.saturation - 1.0).abs() < 1e-6
                && self.lift == [0.0; 3]
                && self.gamma == [1.0; 3]
                && self.gain == [1.0; 3]
                && auto_wb_neutral)
    }
}

/// 本帧真正生效的四元组（TOD 或手调解析后的结果）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectiveGrading {
    /// 色温偏移 K（正暖）。
    pub temperature_k: f32,
    /// 曝光偏移 EV（乘在曝光倍数上）。
    pub ev: f32,
    /// 对比。
    pub contrast: f32,
    /// 饱和。
    pub saturation: f32,
}

impl EffectiveGrading {
    /// EV 的绝对值（中性判据用）。
    #[must_use]
    pub fn ev_abs(self) -> f32 {
        self.ev.abs()
    }
}

/// 解析本帧四元组：TOD 开时取关键帧插值，否则取手调字段。
#[must_use]
pub fn resolve_effective(settings: &ColorGradingSettings, tod: &TodGradeState) -> EffectiveGrading {
    if settings.tod.enabled {
        // 关键帧表存的是「场景光色温」绝对值 K；校色侧的 `temperature_k` 是相对
        // 6500K 的偏移（正 = 暖）。若直接喂绝对值，27° 会得到 −6025 的偏移，
        // 画面会整片偏红（2026-12-09 实测发现的真实 bug）。这里换算成偏置：
        // K 越低 → 偏置越大（越暖）。
        EffectiveGrading {
            temperature_k: REFERENCE_WHITE_KELVIN - tod.output.temperature_k,
            ev: tod.output.ev,
            contrast: tod.output.contrast,
            saturation: tod.output.saturation,
        }
    } else {
        EffectiveGrading {
            temperature_k: settings.temperature_k,
            ev: settings.ev_offset,
            contrast: settings.contrast,
            saturation: settings.saturation,
        }
    }
}

/// UBO 的 CPU 镜像（96B）。`pack` 是本文件唯一的写入路径。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorGradingParamsData {
    /// 有效开关（`enabled && strength > 0 && 非中性`）。
    pub active: f32,
    /// 强度（0…1）。
    pub strength: f32,
    /// 对比。
    pub contrast: f32,
    /// 对比支点。
    pub pivot: f32,
    /// 饱和。
    pub saturation: f32,
    /// 曝光偏移 EV（曲线前乘 2^EV）。
    pub ev_log2: f32,
    /// LGG 是否非中性（1 = 施加；0 = 旁路，保证逐位一致）。
    pub lgg_active: f32,
    /// 垫（保持 vec4f 16 字节对齐）。
    pub pad: f32,
    /// Lift。
    pub lift: [f32; 4],
    /// Gamma。
    pub gamma: [f32; 4],
    /// Gain。
    pub gain: [f32; 4],
    /// 白平衡通道增益（已含自动白平衡，亮度归一）。
    pub wb_gain: [f32; 4],
}

impl Default for ColorGradingParamsData {
    fn default() -> Self {
        Self {
            active: 0.0,
            strength: 0.0,
            contrast: 1.0,
            pivot: 0.5,
            saturation: 1.0,
            ev_log2: 0.0,
            lgg_active: 0.0,
            pad: 0.0,
            lift: [0.0; 4],
            gamma: [1.0; 4],
            gain: [1.0; 4],
            wb_gain: [1.0; 4],
        }
    }
}

/// 打包装箱：字段序即 WGSL 结构体序（`shaders/common/color_grading.wgsl`）。
#[must_use]
pub fn pack_color_grading_params(
    p: &ColorGradingParamsData,
) -> [u8; COLOR_GRADING_PARAMS_SIZE as usize] {
    let mut out = [0u8; COLOR_GRADING_PARAMS_SIZE as usize];
    let floats = [
        p.active,
        p.strength,
        p.contrast,
        p.pivot,
        p.saturation,
        p.ev_log2,
        p.lgg_active,
        p.pad,
    ];
    for (i, v) in floats.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (group, vec) in [p.lift, p.gamma, p.gain, p.wb_gain].iter().enumerate() {
        let base = 32 + group * 16;
        for (i, v) in vec.iter().enumerate() {
            out[base + i * 4..base + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// 由设置解析出本帧 UBO 内容（含自动白平衡增益的合成）。
///
/// `auto_wb_gain` 是帧侧系统算出的逐通道增益（未开时传 `[1.0; 3]`）。
#[must_use]
pub fn build_params(
    settings: &ColorGradingSettings,
    effective: &EffectiveGrading,
    auto_wb_gain: [f32; 3],
) -> ColorGradingParamsData {
    let mut wb = wb_gain_from_temperature(effective.temperature_k, settings.tint);
    for i in 0..3 {
        wb[i] *= auto_wb_gain[i];
    }
    normalize_luma(&mut wb);
    let lgg_active =
        settings.lift != [0.0; 3] || settings.gamma != [1.0; 3] || settings.gain != [1.0; 3];
    let neutral = settings.is_neutral(effective, auto_wb_gain);
    let active = if settings.enabled && !neutral {
        1.0
    } else {
        0.0
    };
    ColorGradingParamsData {
        active,
        strength: settings.strength.clamp(0.0, 1.0),
        contrast: effective.contrast,
        pivot: settings.contrast_pivot,
        saturation: effective.saturation,
        ev_log2: effective.ev,
        lgg_active: if lgg_active { 1.0 } else { 0.0 },
        pad: 0.0,
        lift: [settings.lift[0], settings.lift[1], settings.lift[2], 0.0],
        gamma: [settings.gamma[0], settings.gamma[1], settings.gamma[2], 1.0],
        gain: [settings.gain[0], settings.gain[1], settings.gain[2], 1.0],
        wb_gain: [wb[0], wb[1], wb[2], 1.0],
    }
}

/// 亮度归一：让 `dot(gains, LUMA_W) == 1`，即白平衡只改色不改亮。
fn normalize_luma(gains: &mut [f32; 3]) {
    let y = gains[0] * LUMA_W[0] + gains[1] * LUMA_W[1] + gains[2] * LUMA_W[2];
    if y > 1e-6 && y.is_finite() {
        for g in gains.iter_mut() {
            *g /= y;
        }
    }
}

/// 色温偏移 + 色调 → 线性 sRGB 通道增益（已亮度归一）。
///
/// 模型：`target = clamp(6500 - temperature_k)`，取 Planckian 轨迹的线性 sRGB 白点，
/// 再除参考白点（6500K）。`tint` 正 = 品红（R/B 抬、G 压）。
#[must_use]
pub fn wb_gain_from_temperature(temperature_k: f32, tint: f32) -> [f32; 3] {
    let target = (REFERENCE_WHITE_KELVIN - temperature_k).clamp(2000.0, 15000.0);
    let white = blackbody_linear_srgb(target);
    let reference = blackbody_linear_srgb(REFERENCE_WHITE_KELVIN);
    let mut gains = [
        white[0] / reference[0].max(1e-6),
        white[1] / reference[1].max(1e-6),
        white[2] / reference[2].max(1e-6),
    ];
    // 色调：正 = 品红（压 G、抬 R/B）
    let t = tint.clamp(-1.0, 1.0);
    gains[0] *= ops::exp2(0.25 * t);
    gains[1] *= ops::exp2(-0.5 * t);
    gains[2] *= ops::exp2(0.25 * t);
    normalize_luma(&mut gains);
    gains
}

/// Planckian 轨迹（Kim et al. 2002）→ 线性 sRGB，返回未归一的 RGB。
fn blackbody_linear_srgb(kelvin: f32) -> [f32; 3] {
    let t = kelvin.clamp(1667.0, 25000.0);
    let x = if t <= 4000.0 {
        (-266_123_900.0 / (t * t * t)) - (0.234_358_9e6 / (t * t)) + (877.695_6 / t) + 0.179_91
    } else {
        (-3_025_846_900.0 / (t * t * t)) + (2_107_037.9 / (t * t)) + (222.634_7 / t) + 0.240_39
    };
    let y = if t <= 2222.0 {
        -1.106_381_4 * (x * x * x) - 1.348_110_2 * (x * x) + 2.185_558_3 * x - 0.202_196_8
    } else if t <= 4000.0 {
        -0.954_947_6 * (x * x * x) - 1.374_185_9 * (x * x) + 2.091_37 * x - 0.167_488_7
    } else {
        3.081_758 * (x * x * x) - 5.873_387 * (x * x) + 3.751_13 * x - 0.370_014_8
    };
    let y = y.max(1e-4);
    let big_y = 1.0;
    let big_x = x / y * big_y;
    let big_z = (1.0 - x - y) / y * big_y;
    // XYZ → linear sRGB（与 shader 的 XYZ_TO_SRGB 同向：行主序乘法）
    [
        3.240_454_2 * big_x - 1.537_138_5 * big_y - 0.498_531_4 * big_z,
        -0.969_266 * big_x + 1.876_010_8 * big_y + 0.041_556_0 * big_z,
        0.055_643_4 * big_x - 0.204_025_9 * big_y + 1.057_225_2 * big_z,
    ]
}

/// 显示域校色的 CPU 参考实现（shader `apply_color_grading` 的逐行镜像，仅测试对照）。
///
/// 域与 shader 一致：先把线性显示值编码到 sRGB（IEC 61966-2-1 分段），在显示域做
/// 白平衡 → 对比（绕 pivot=0.5 中灰）→ 饱和 → Lift/Gamma/Gain，最后解码回线性。
/// `active == 0` 时原样返回（与 shader 旁路一致）。
#[cfg(test)]
#[must_use]
pub fn grade_display(px: [f32; 3], p: &ColorGradingParamsData) -> [f32; 3] {
    if p.active <= 0.5 {
        return px;
    }
    let mut c = [
        srgb_encode(px[0].clamp(0.0, 1.0)),
        srgb_encode(px[1].clamp(0.0, 1.0)),
        srgb_encode(px[2].clamp(0.0, 1.0)),
    ];
    // 白平衡
    for (v, g) in c.iter_mut().zip(p.wb_gain) {
        *v *= g;
    }
    // 对比（显示域绕 pivot）
    if (p.contrast - 1.0).abs() > 1e-6 {
        for v in c.iter_mut() {
            *v = (*v - p.pivot) * p.contrast + p.pivot;
        }
    }
    // 饱和（显示域绕亮度）
    if (p.saturation - 1.0).abs() > 1e-6 {
        let y = c[0] * LUMA_W[0] + c[1] * LUMA_W[1] + c[2] * LUMA_W[2];
        for v in c.iter_mut() {
            *v = y + (*v - y) * p.saturation;
        }
    }
    // Lift / Gamma / Gain
    if p.lgg_active > 0.5 {
        for (((v, &gamma), &gain), &lift) in c
            .iter_mut()
            .zip(p.gamma.iter())
            .zip(p.gain.iter())
            .zip(p.lift.iter())
        {
            *v = ops::powf((*v * gain + lift).max(0.0), 1.0 / gamma.max(1e-4));
        }
    }
    for v in c.iter_mut() {
        *v = v.clamp(0.0, 1.0);
    }
    let graded = [srgb_decode(c[0]), srgb_decode(c[1]), srgb_decode(c[2])];
    // 强度混合（1 = 全额；混合目标为原始线性输入）
    let s = p.strength.clamp(0.0, 1.0);
    if s >= 1.0 {
        return graded;
    }
    [
        (px[0] + (graded[0] - px[0]) * s).clamp(0.0, 1.0),
        (px[1] + (graded[1] - px[1]) * s).clamp(0.0, 1.0),
        (px[2] + (graded[2] - px[2]) * s).clamp(0.0, 1.0),
    ]
}

/// IEC 61966-2-1 sRGB 编码（线性 → 显示），与 shader `grading_srgb_encode` 同式。
#[cfg(test)]
fn srgb_encode(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * ops::powf(linear, 1.0 / 2.4) - 0.055
    }
}

/// IEC 61966-2-1 sRGB 解码（显示 → 线性），与 shader `grading_srgb_decode` 同式。
#[cfg(test)]
fn srgb_decode(encoded: f32) -> f32 {
    if encoded <= 0.040_45 {
        encoded / 12.92
    } else {
        ops::powf((encoded + 0.055) / 1.055, 2.4)
    }
}

/// 曝光倍数叠加 EV（tonemap 前的线性域）：`scale * 2^EV`（仅测试对照）。
#[cfg(test)]
#[must_use]
pub fn apply_ev(exposure_scale: f32, ev: f32) -> f32 {
    exposure_scale * ops::exp(ev * std::f32::consts::LN_2)
}

// ---------------------------------------------------------------------------
// 调色预设（3–5 个，BRP `color_grading_preset` 与面板共用）
// ---------------------------------------------------------------------------

/// 一个命名调色预设：只覆盖手调字段并打开总开关（TOD 关，避免两套驱动打架）。
#[derive(Debug, Clone, Copy)]
pub struct GradingPreset {
    /// 预设名（BRP 用 kebab-case）。
    pub name: &'static str,
    /// 中文显示名。
    pub label: &'static str,
    /// 色温偏移 K。
    pub temperature_k: f32,
    /// 色调。
    pub tint: f32,
    /// 对比。
    pub contrast: f32,
    /// 饱和。
    pub saturation: f32,
    /// Lift。
    pub lift: [f32; 3],
    /// Gamma。
    pub gamma: [f32; 3],
    /// Gain。
    pub gain: [f32; 3],
}

/// 内置预设表（选中即写 `ColorGradingSettings`；顺序稳定，BRP 按 name 查找）。
pub const PRESETS: &[GradingPreset] = &[
    GradingPreset {
        name: "neutral",
        label: "中性（关）",
        temperature_k: 0.0,
        tint: 0.0,
        contrast: 1.0,
        saturation: 1.0,
        lift: [0.0; 3],
        gamma: [1.0; 3],
        gain: [1.0; 3],
    },
    GradingPreset {
        name: "filmic",
        label: "胶片",
        temperature_k: 150.0,
        tint: 0.02,
        contrast: 1.12,
        saturation: 1.05,
        lift: [0.012, 0.010, 0.008],
        gamma: [1.02, 1.0, 0.98],
        gain: [1.02, 1.0, 0.98],
    },
    GradingPreset {
        name: "warm-sunset",
        label: "暖阳",
        temperature_k: 600.0,
        tint: 0.03,
        contrast: 1.10,
        saturation: 1.20,
        lift: [0.006, 0.004, 0.002],
        gamma: [1.0; 3],
        gain: [1.04, 1.0, 0.94],
    },
    GradingPreset {
        name: "cool-city",
        label: "冷峻",
        temperature_k: -500.0,
        tint: -0.04,
        contrast: 1.16,
        saturation: 0.94,
        lift: [0.0, 0.004, 0.010],
        gamma: [1.0; 3],
        gain: [0.96, 1.0, 1.06],
    },
    GradingPreset {
        name: "punch",
        label: "高反差",
        temperature_k: 0.0,
        tint: 0.0,
        contrast: 1.22,
        saturation: 1.30,
        lift: [0.0; 3],
        gamma: [1.0; 3],
        gain: [1.0; 3],
    },
];

/// 按名字取预设。
#[cfg(test)]
#[must_use]
pub fn find_preset(name: &str) -> Option<&'static GradingPreset> {
    PRESETS.iter().find(|p| p.name == name)
}

impl GradingPreset {
    /// 把预设写进设置：打开总开关、关 TOD（手调预设）、中性参数外的字段全部覆盖。
    pub fn apply(self, settings: &mut ColorGradingSettings) {
        let neutral = self.name == "neutral";
        settings.enabled = !neutral;
        settings.strength = 1.0;
        settings.tod.enabled = false;
        settings.temperature_k = self.temperature_k;
        settings.tint = self.tint;
        settings.contrast = self.contrast;
        settings.saturation = self.saturation;
        settings.contrast_pivot = 0.5;
        settings.ev_offset = 0.0;
        settings.lift = self.lift;
        settings.gamma = self.gamma;
        settings.gain = self.gain;
    }
}

// ---------------------------------------------------------------------------
// 自动白平衡：CbCr 测光 → 有界慢速增益
// ---------------------------------------------------------------------------

/// 自动白平衡的时域状态（资源；预设切换要 `reset`，防止旧增益"延迟泄漏"）。
#[derive(Debug, Clone, Copy, bevy::prelude::Resource)]
pub struct AutoWbState {
    /// 当前平滑后的逐通道增益（相对 1）。
    pub gain: [f32; 3],
    /// 是否已有第一帧估计（首帧直接对齐，避免从 1 慢慢爬）。
    pub primed: bool,
    /// 最近一次测光的 CbCr 均值与权重（BRP 读数用）。
    pub mean_cb: f32,
    /// 最近一次测光的 Cr 均值。
    pub mean_cr: f32,
}

impl Default for AutoWbState {
    fn default() -> Self {
        Self {
            gain: [1.0; 3],
            primed: false,
            mean_cb: 0.0,
            mean_cr: 0.0,
        }
    }
}

impl AutoWbState {
    /// 复位（切预设/关自动时调用）：下次估计从 1 重新对齐，不残留旧增益。
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// 从 CbCr 直方图（64×64，行 = Cr、列 = Cb，均映射到 0…1）估均值。
///
/// 返回 `(mean_cb, mean_cr, samples)`；样本为 0 时返回 `None`。
#[must_use]
pub fn estimate_cbcr(bins: &[u32]) -> Option<(f32, f32, u64)> {
    if bins.len() < 64 * 64 {
        return None;
    }
    let mut sum_cb = 0.0f64;
    let mut sum_cr = 0.0f64;
    let mut n = 0u64;
    for iy in 0..64 {
        let cr = (iy as f32 + 0.5) / 64.0 - 0.5;
        for ix in 0..64 {
            let count = bins[iy * 64 + ix] as u64;
            if count == 0 {
                continue;
            }
            let cb = (ix as f32 + 0.5) / 64.0 - 0.5;
            sum_cb += f64::from(cb) * count as f64;
            sum_cr += f64::from(cr) * count as f64;
            n += count;
        }
    }
    if n == 0 {
        return None;
    }
    Some(((sum_cb / n as f64) as f32, (sum_cr / n as f64) as f32, n))
}

/// 氛围门控（0…1）：低仰角/夜色不做校正，保住 TOD 的暖冷。
#[must_use]
pub fn mood_gate(elevation_deg: f32, s: &AutoWhiteBalanceSettings) -> f32 {
    let lo = s.mood_gate_low_deg;
    let hi = s.mood_gate_high_deg.max(lo + 1e-3);
    let t = ((elevation_deg - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 由测光均值求目标增益（未平滑、已限幅、已亮度归一）。
#[must_use]
pub fn target_wb_gain(
    mean_cb: f32,
    mean_cr: f32,
    s: &AutoWhiteBalanceSettings,
    gate: f32,
) -> [f32; 3] {
    let k = s.strength.clamp(0.0, 1.0) * gate.clamp(0.0, 1.0);
    // 先按 CbCr 定义求"把该均值拉回 0"的一阶精确增益：
    // shader 里 Cb=(B-Y)/1.8556、Cr=(R-Y)/1.5748，故 B≈Y+1.8556·Cb、R≈Y+1.5748·Cr，
    // 目标增益 = 1/(1+系数·均值)；再按 strength/门控 在 1 与该目标之间插值。
    let target_r = 1.0 / (1.0 + 1.5748 * mean_cr);
    let target_b = 1.0 / (1.0 + 1.8556 * mean_cb);
    let mut gain = [1.0 + (target_r - 1.0) * k, 1.0, 1.0 + (target_b - 1.0) * k];
    for g in gain.iter_mut() {
        *g = g.clamp(1.0 - s.limit, 1.0 + s.limit);
    }
    normalize_luma(&mut gain);
    gain
}

/// 时域平滑：`dt` 秒、速率 `rate`（1/s）向目标靠近；`primed` 为假时直接对齐。
#[must_use]
pub fn smooth_gain(state: &mut AutoWbState, target: [f32; 3], rate: f32, dt: f32) -> [f32; 3] {
    if !state.primed {
        state.gain = target;
        state.primed = true;
        return state.gain;
    }
    let a = 1.0 - ops::exp(-rate.max(0.0) * dt.max(0.0));
    for (g, t) in state.gain.iter_mut().zip(target) {
        *g += (t - *g) * a;
    }
    normalize_luma(&mut state.gain);
    state.gain
}

// ---------------------------------------------------------------------------
// GPU 资源族
// ---------------------------------------------------------------------------

/// 校色资源族：参数 UBO ×帧槽 + 描述符集 ×帧槽 + 布局/池。
#[derive(bevy::prelude::Resource)]
pub struct ColorGradingTargets {
    device: ash::Device,
    params: FrameRings,
    sets: Vec<vk::DescriptorSet>,
    layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
}

impl ColorGradingTargets {
    /// 建 UBO 环与 set（无外部视图依赖，构造内写满）。
    ///
    /// # Errors
    /// 描述符布局/池/集或 buffer 创建失败。
    pub fn new(ctx: &Context) -> Result<Self> {
        let slots = MAX_FRAMES_IN_FLIGHT;
        let mut this = Self {
            device: ctx.device.clone(),
            params: FrameRings::new(
                &ctx.device,
                ctx.memory_contract(),
                u64::from(COLOR_GRADING_PARAMS_SIZE),
                BufferRole::FrameUniform,
            )?,
            sets: Vec::with_capacity(slots),
            layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
        };
        this.layout = COLOR_GRADING_SET_DESC.create(&ctx.device)?;
        let pool_sizes = merged_pool_sizes(&[(&COLOR_GRADING_SET_DESC, slots as u32)]);
        this.pool = unsafe {
            ctx.device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(slots as u32)
                    .pool_sizes(&pool_sizes),
                None,
            )?
        };
        this.sets = unsafe {
            ctx.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(this.pool)
                    .set_layouts(&std::iter::repeat_n(this.layout, slots).collect::<Vec<_>>()),
            )?
        };
        for slot in 0..slots {
            let mut writer = DescriptorWriter::new(&COLOR_GRADING_SET_DESC, this.sets[slot]);
            writer.buffer(0, this.params.raw(slot), 0, vk::WHOLE_SIZE);
            writer.submit(&ctx.device)?;
        }
        Ok(this)
    }

    /// 写某帧槽的参数（每帧一次，进 `PostInput::write_slot_ubos`）。
    ///
    /// # Errors
    /// 映射写失败。
    pub fn write(
        &mut self,
        slot: usize,
        bytes: &[u8; COLOR_GRADING_PARAMS_SIZE as usize],
    ) -> Result<()> {
        self.params.slot_mut(slot).write(0, bytes)
    }

    /// tonemap 的 set4 句柄。
    #[must_use]
    pub fn set(&self, slot: usize) -> DescSet {
        DescSet::new(&COLOR_GRADING_SET_DESC, self.sets[slot % self.sets.len()])
    }

    /// 登记进 `SetLayouts` 用。
    #[must_use]
    pub fn layout(&self) -> SetLayout {
        SetLayout::new(&COLOR_GRADING_SET_DESC, self.layout)
    }
}

impl Drop for ColorGradingTargets {
    fn drop(&mut self) {
        // # Safety: 销毁顺序由 Drop 保证一遍；句柄为空时跳过。
        unsafe {
            if self.pool != vk::DescriptorPool::null() {
                self.device.destroy_descriptor_pool(self.pool, None);
            }
            if self.layout != vk::DescriptorSetLayout::null() {
                self.device.destroy_descriptor_set_layout(self.layout, None);
            }
        }
    }
}

impl std::fmt::Debug for ColorGradingTargets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColorGradingTargets")
            .field("slots", &self.sets.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> ColorGradingParamsData {
        ColorGradingParamsData {
            strength: 1.0,
            ..ColorGradingParamsData::default()
        }
    }

    #[test]
    fn defaults_enable_all_three() {
        let s = ColorGradingSettings::default();
        assert!(s.enabled, "校色默认开");
        assert!(s.tod.enabled, "TOD 默认开");
        assert!(s.auto_wb.enabled, "自动白平衡默认开");
    }

    #[test]
    fn manual_neutral_is_bypassed() {
        let s = ColorGradingSettings {
            tod: TodGradeSettings {
                enabled: false,
                ..ColorGradingSettings::default().tod
            },
            ..ColorGradingSettings::default()
        };
        let e = resolve_effective(&s, &TodGradeState::default());
        assert!(s.is_neutral(&e, [1.0; 3]), "手动参数全中性且无 AutoWB 偏置");
        let p = build_params(&s, &e, [1.0; 3]);
        assert_eq!(p.active, 0.0, "全中性：shader 必须整段旁路");
        assert_eq!(grade_display([0.1, 0.5, 0.9], &p), [0.1, 0.5, 0.9]);
    }

    #[test]
    fn manual_neutral_with_auto_wb_gain_is_not_bypassed() {
        let mut s = ColorGradingSettings {
            enabled: true,
            tod: TodGradeSettings {
                enabled: false,
                ..ColorGradingSettings::default().tod
            },
            ..ColorGradingSettings::default()
        };
        let e = resolve_effective(&s, &TodGradeState::default());
        let auto_wb = [1.15, 1.0, 0.85];
        assert!(
            !s.is_neutral(&e, auto_wb),
            "手动归零但 AutoWB 有非单位增益时不得判中性旁路"
        );
        let p = build_params(&s, &e, auto_wb);
        assert_eq!(p.active, 1.0, "AutoWB 增益必须激活校色阶段");
        let out = grade_display([0.5, 0.5, 0.5], &p);
        assert!(out[0] > out[2], "暖向 AutoWB 增益应使灰阶 R > B：{out:?}");

        s.strength = 0.0;
        assert!(s.is_neutral(&e, auto_wb), "strength=0 仍须整体旁路");
    }

    #[test]
    fn enabled_neutral_still_bypassed_bitwise() {
        let s = ColorGradingSettings {
            enabled: true,
            tod: TodGradeSettings {
                enabled: false,
                ..ColorGradingSettings::default().tod
            },
            ..ColorGradingSettings::default()
        };
        let e = resolve_effective(&s, &TodGradeState::default());
        let p = build_params(&s, &e, [1.0; 3]);
        assert_eq!(p.active, 0.0, "开但全中性：仍须逐位旁路");
        assert_eq!(
            grade_display([0.123_456, 0.5, 0.987_65], &p),
            [0.123_456, 0.5, 0.987_65]
        );
    }

    #[test]
    fn pack_layout_is_96_bytes_and_field_order() {
        let p = ColorGradingParamsData {
            active: 1.0,
            strength: 0.75,
            contrast: 1.1,
            pivot: 0.45,
            saturation: 1.2,
            ev_log2: 0.3,
            lgg_active: 1.0,
            pad: 0.0,
            lift: [0.01, 0.02, 0.03, 0.0],
            gamma: [1.1, 1.2, 1.3, 1.0],
            gain: [0.9, 1.0, 1.1, 1.0],
            wb_gain: [1.02, 1.0, 0.98, 1.0],
        };
        let bytes = pack_color_grading_params(&p);
        assert_eq!(bytes.len(), 96);
        let f = |i: usize| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(f(0), 1.0);
        assert_eq!(f(5), 0.3);
        assert_eq!(f(8), 0.01, "lift.r 在 32B 处");
        assert_eq!(f(12), 1.1, "gamma.r 在 48B 处");
        assert_eq!(f(16), 0.9, "gain.r 在 64B 处");
        assert_eq!(f(20), 1.02, "wb.r 在 80B 处");
    }

    #[test]
    fn ev_scale_identity_and_monotonic() {
        assert_eq!(apply_ev(1.0, 0.0), 1.0, "EV=0 必须逐位恒等");
        for ev in [-2.0, -0.3, 0.1, 1.5] {
            assert!(apply_ev(1.0, ev) > 0.0);
        }
        assert!(apply_ev(1.0, 0.5) > apply_ev(1.0, 0.4));
    }

    #[test]
    fn white_balance_direction_and_luminance() {
        let warm = wb_gain_from_temperature(600.0, 0.0);
        assert!(warm[0] > warm[2], "+K 应偏暖（R>B）：{warm:?}");
        let cool = wb_gain_from_temperature(-800.0, 0.0);
        assert!(cool[2] > cool[0], "-K 应偏冷（B>R）：{cool:?}");
        for g in [warm, cool, wb_gain_from_temperature(0.0, 0.0)] {
            let y = g[0] * LUMA_W[0] + g[1] * LUMA_W[1] + g[2] * LUMA_W[2];
            assert!((y - 1.0).abs() < 1e-4, "白平衡必须亮度归一：{g:?} → {y}");
        }
        let zero = wb_gain_from_temperature(0.0, 0.0);
        for i in 0..3 {
            assert!((zero[i] - 1.0).abs() < 2e-3, "0K 偏移应接近恒等：{zero:?}");
        }
    }

    #[test]
    fn tint_direction() {
        let magenta = wb_gain_from_temperature(0.0, 0.5);
        let green = wb_gain_from_temperature(0.0, -0.5);
        assert!(magenta[1] < green[1], "正 tint 压 G（品红）");
    }

    #[test]
    fn contrast_direction_at_pivot() {
        let mut p = params();
        p.active = 1.0;
        p.contrast = 1.5;
        p.pivot = 0.5;
        // 输入是线性显示值：0.1/0.9 为显示域暗/亮，0.214 为显示中灰 0.5
        let darks = grade_display([0.1, 0.1, 0.1], &p)[0];
        let lights = grade_display([0.9, 0.9, 0.9], &p)[0];
        let mid_linear = srgb_decode(0.5);
        let mid = grade_display([mid_linear; 3], &p)[0];
        assert!(darks < 0.1, "提对比暗部更暗：{darks}");
        assert!(lights > 0.9, "提对比亮部更亮：{lights}");
        let mid_out = srgb_encode(mid);
        assert!(
            (mid_out - 0.5).abs() < 1e-4,
            "pivot 点不动（显示域）：{mid_out}"
        );
    }

    #[test]
    fn saturation_preserves_luma_and_greys() {
        let mut p = params();
        p.active = 1.0;
        p.saturation = 2.0;
        let c = grade_display([0.6, 0.4, 0.2], &p);
        let before = 0.6 * LUMA_W[0] + 0.4 * LUMA_W[1] + 0.2 * LUMA_W[2];
        let after = (c[0] * LUMA_W[0] + c[1] * LUMA_W[1] + c[2] * LUMA_W[2]).min(1.0);
        assert!(
            (after - before).abs() < 0.2,
            "饱和绕亮度，亮度应大致保持：{before} vs {after}"
        );
        let grey = grade_display([0.5, 0.5, 0.5], &p);
        for v in grey {
            assert!(
                (v - 0.5).abs() < 2e-6,
                "灰不变（sRGB 往返误差内）：{grey:?}"
            );
        }
    }

    #[test]
    fn lift_gamma_gain_identity_and_effect() {
        let mut p = params();
        p.active = 1.0;
        let neutral = grade_display([0.2, 0.4, 0.6], &p);
        for (v, want) in neutral.iter().zip([0.2, 0.4, 0.6]) {
            assert!(
                (v - want).abs() < 2e-6,
                "全中性（sRGB 往返误差内）：{neutral:?}"
            );
        }
        p.lgg_active = 1.0;
        p.gain = [1.2, 1.2, 1.2, 1.0];
        assert!(grade_display([0.2, 0.4, 0.6], &p)[0] > 0.2, "gain 提亮");
        p.gain = [1.0; 4];
        p.lift = [0.1, 0.1, 0.1, 0.0];
        assert!(grade_display([0.0, 0.0, 0.0], &p)[0] > 0.0, "lift 抬黑");
    }

    #[test]
    fn presets_are_finite_and_distinct() {
        assert!(PRESETS.len() >= 3 && PRESETS.len() <= 5, "3–5 个预设");
        for p in PRESETS {
            assert!(find_preset(p.name).is_some());
            for v in [p.temperature_k, p.tint, p.contrast, p.saturation] {
                assert!(v.is_finite(), "{} 参数非有限", p.name);
            }
        }
        let mut a = ColorGradingSettings::default();
        find_preset("warm-sunset").unwrap().apply(&mut a);
        assert!(a.enabled && (a.temperature_k - 600.0).abs() < 1e-6 && !a.tod.enabled);
        find_preset("neutral").unwrap().apply(&mut a);
        assert!(!a.enabled, "neutral 预设必须关掉总开关");
    }

    #[test]
    fn cbcr_estimate_and_target_bounds() {
        // 单 bin：Cb 在 +0.2 附近、Cr 在 -0.1 附近
        let mut bins = vec![0u32; 64 * 64];
        let ix = ((0.7) * 64.0) as usize; // cb = 0.2
        let iy = ((0.4) * 64.0) as usize; // cr = -0.1
        bins[iy * 64 + ix] = 100;
        let (cb, cr, n) = estimate_cbcr(&bins).expect("有样本");
        assert_eq!(n, 100);
        assert!((cb - 0.2).abs() < 0.02, "cb≈0.2：{cb}");
        assert!((cr + 0.1).abs() < 0.02, "cr≈-0.1：{cr}");
        assert!(
            estimate_cbcr(&vec![0u32; 64 * 64]).is_none(),
            "零样本 → None"
        );

        let s = AutoWhiteBalanceSettings::default();
        let g = target_wb_gain(0.2, 0.0, &s, 1.0);
        assert!(g[2] < 1.0, "B 偏多 → 压 B：{g:?}");
        for v in g {
            assert!((v - 1.0).abs() <= s.limit + 1e-6, "限幅生效：{v}");
        }
        // 门控：低仰角不校正
        assert_eq!(mood_gate(5.0, &s), 0.0);
        assert!(mood_gate(60.0, &s) > 0.9);
    }

    #[test]
    fn wb_gain_follows_cbcr_definition() {
        let s = AutoWhiteBalanceSettings {
            strength: 1.0,
            limit: 0.30,
            ..AutoWhiteBalanceSettings::default()
        };
        let g = target_wb_gain(0.05, -0.1, &s, 1.0);
        // G 恒为 1，归一化后它变成一个整体缩放因子；用 g/f 还原未归一化的 R/B 目标。
        let f = g[1];
        let want_b = 1.0 / (1.0 + 1.8556 * 0.05);
        let want_r = 1.0 / (1.0 - 1.5748 * 0.1);
        assert!((g[2] / f - want_b).abs() < 1e-3, "B 按 Cb 定义：{g:?}");
        assert!((g[0] / f - want_r).abs() < 1e-3, "R 按 Cr 定义：{g:?}");
    }

    #[test]
    fn smooth_gain_primed_and_bounded() {
        let mut st = AutoWbState::default();
        let first = smooth_gain(&mut st, [1.05, 1.0, 0.95], 0.8, 0.016);
        assert_eq!(first, [1.05, 1.0, 0.95], "首帧直接对齐");
        let next = smooth_gain(&mut st, [1.0, 1.0, 1.0], 0.8, 0.016);
        assert!(next[0] < 1.05 && next[0] > 1.0, "慢速回中：{next:?}");
        st.reset();
        assert!(!st.primed && st.gain == [1.0; 3], "复位后不残留");
    }

    #[test]
    fn tod_override_switches_driver() {
        let mut s = ColorGradingSettings {
            temperature_k: -100.0,
            ev_offset: -0.2,
            ..ColorGradingSettings::default()
        };
        s.tod.enabled = true;
        let mut tod = TodGradeState::default();
        tod.output.temperature_k = 700.0;
        tod.output.ev = 0.25;
        let e = resolve_effective(&s, &tod);
        assert_eq!(
            e.temperature_k,
            REFERENCE_WHITE_KELVIN - 700.0,
            "TOD 开：关键帧绝对色温换算为校色偏置"
        );
        assert_eq!(e.ev, 0.25);
        s.tod.enabled = false;
        let e = resolve_effective(&s, &tod);
        assert_eq!(e.temperature_k, -100.0, "TOD 关：取手调");
        assert_eq!(e.ev, -0.2);
    }
    #[test]
    fn tod_drives_all_four_axes_through_build_params() {
        let mut s = ColorGradingSettings {
            contrast: 0.8,
            saturation: 1.6,
            temperature_k: 900.0,
            ev_offset: 0.6,
            ..ColorGradingSettings::default()
        };
        s.tod.enabled = true;
        let mut tod = TodGradeState::default();
        tod.output.temperature_k = REFERENCE_WHITE_KELVIN;
        tod.output.ev = 0.12;
        tod.output.contrast = 1.25;
        tod.output.saturation = 0.72;
        let e = resolve_effective(&s, &tod);
        let p = build_params(&s, &e, [1.0; 3]);
        assert_eq!(p.contrast, 1.25, "TOD 对比必须接管 UBO");
        assert_eq!(p.saturation, 0.72, "TOD 饱和必须接管 UBO");
        assert_eq!(p.ev_log2, 0.12);
        assert!((p.wb_gain[0] - 1.0).abs() < 1e-4, "6500K 换算偏置为 0");
        assert!(!s.is_neutral(&e, [1.0; 3]), "TOD 的对比/饱和非中性时必须判非中性");
    }
    #[test]
    fn manual_touch_takes_control_from_tod() {
        let mut s = ColorGradingSettings {
            tod: TodGradeSettings {
                enabled: false,
                ..TodGradeSettings::default()
            },
            ..ColorGradingSettings::default()
        };
        assert!(!s.take_manual_control(), "TOD 本来就关时无切换");
        s.tod.enabled = true;
        assert!(s.take_manual_control());
        assert!(!s.tod.enabled, "手调一旦介入，TOD 必须退出");
    }
}

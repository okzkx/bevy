//! 选中物体边缘轮廓高亮配置、帧统计与单个图元绘制描述（纯 CPU 数据）。

use std::ops::RangeInclusive;

use bevy::prelude::Resource;

/// 描边宽度合法范围（物理像素）。
pub const OUTLINE_WIDTH_RANGE: RangeInclusive<f32> = 1.0..=6.0;
/// 被遮挡轮廓透明度合法范围。
pub const OUTLINE_OCCLUDED_ALPHA_RANGE: RangeInclusive<f32> = 0.0..=1.0;

/// 选中物体外轮廓设置（调试面板与 BRP `outline_get`/`outline_set` 同源读写）。
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct OutlineSettings {
    /// 选中描边总开关（默认开；无选中物体时整段跳过零开销、零显存懒分配）。
    pub enabled: bool,
    /// 外轮廓线宽（像素，默认 2.5）。
    pub width_px: f32,
    /// 外轮廓颜色（sRGB 0..1，默认高辨识度亮橙色）。
    pub color_srgb: [f32; 3],
    /// 被前方几何挡住部分的透视轮廓透明度（0 = 隐藏被挡部分，默认 0.38）。
    pub occluded_alpha: f32,
}

impl Default for OutlineSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            width_px: 2.5,
            color_srgb: [1.0, 0.55, 0.12],
            occluded_alpha: 0.38,
        }
    }
}

impl OutlineSettings {
    pub fn clamp_all(&mut self) {
        self.width_px = if self.width_px.is_finite() {
            self.width_px
                .clamp(*OUTLINE_WIDTH_RANGE.start(), *OUTLINE_WIDTH_RANGE.end())
        } else {
            2.5
        };
        self.occluded_alpha = if self.occluded_alpha.is_finite() {
            self.occluded_alpha.clamp(
                *OUTLINE_OCCLUDED_ALPHA_RANGE.start(),
                *OUTLINE_OCCLUDED_ALPHA_RANGE.end(),
            )
        } else {
            0.38
        };
        for c in &mut self.color_srgb {
            *c = if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.5 };
        }
    }
}

/// 选中描边每帧只读统计（供面板与 BRP 观测验收）。
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutlineStats {
    /// 本帧描边通道是否实际执行（无选中物体或总开关关时恒为 `false`）。
    pub active: bool,
    /// 本帧合画进剪影掩码的已驻留图元数（选父节点时等于整棵子树可渲染图元总数）。
    pub drawn_primitives: u32,
    /// 单通道剪影掩码图当前实占显存字节数（首次选中前恒为 0）。
    pub mask_gpu_bytes: u64,
}

/// 写进剪影掩码的单个已驻留图元绘制引脚（直接复用 `MeshPool` 与 `InstanceTable`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutlinePrimitiveDraw {
    pub first_index: u32,
    pub index_count: u32,
    pub vertex_base: u32,
    pub instance_slot: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_settings_clamp_handles_out_of_range_and_nan() {
        let mut s = OutlineSettings {
            enabled: true,
            width_px: 20.0,
            color_srgb: [-0.5, f32::NAN, 2.0],
            occluded_alpha: -1.0,
        };
        s.clamp_all();
        assert_eq!(s.width_px, 6.0);
        assert_eq!(s.occluded_alpha, 0.0);
        assert_eq!(s.color_srgb, [0.0, 0.5, 1.0]);
    }
}

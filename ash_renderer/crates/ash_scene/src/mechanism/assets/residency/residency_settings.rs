//! 驻留管理器设置与共享纯策略函数（可绘锚档位解析、GPU 缺口模式枚举）。

use bevy::prelude::Resource;

use ash_render_core::MAX_LOD_LEVELS;

/// 可绘锚档位（纯函数）：`floor_anchor` 开且保底档（最粗变体）在账 →
/// 保底档位号（MAX-1）；否则 0（基准档）。DrawList 可绘判定 / flush 锚腿 /
/// tick 需求集三处共用同一档位选择——锚解析不漂移；组尾档缺席（登记不
/// 完整）与非组行锚退回基准。
#[must_use]
pub fn anchor_level(floor_anchor: bool, floor_present: bool) -> u32 {
    if floor_anchor && floor_present {
        MAX_LOD_LEVELS - 1
    } else {
        0
    }
}

/// 驻留管理器设置（BRP `residency_set` 写，`residency_tick` 只读）。
#[derive(Resource)]
pub struct ResidencySettings {
    /// 管理器开关（false = 全常驻，不筛选上传盘点）。
    pub enabled: bool,
    /// mesh 驻留预算（字节；0 = 不设限）。
    pub budget_mesh_bytes: u64,
    /// 请求半径（世界单位）：引用行最近距离 ≤ 此值的身份必须驻留（尽力）。
    pub request_radius: f32,
    /// 淘汰冷却（帧）：刚淘汰的身份在冷却期内不被重请求（防预算边界 thrash）。
    pub eject_cooldown_frames: u32,
    /// 贴图驻留预算（字节；0 = 不设限）。
    pub budget_image_bytes: u64,
    /// 细粒度开关：true = LOD 档逐档驻留/淘汰（GPU 表内回退被真实驱动）；
    /// false = 整资产粒度（档位全驻留）。
    pub fine_grained: bool,
    /// 低保真保底锚：true = 可绘锚使用最粗变体，基准档按需；并启用逐档驻留。
    pub floor_anchor: bool,
    /// GPU 缺口请求模式：Off = CPU 预测独走；GpuOnly = CPU 期望档预测请求
    /// 让位（锚/缺口仍供需求）；Merged = 双源合并。
    pub gap_mode: GapMode,
}

/// GPU 缺口请求模式——见 [`ResidencySettings::gap_mode`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GapMode {
    /// 只按 CPU 预测请求。
    #[default]
    Off,
    /// GPU 缺口独走：CPU 期望档预测请求关闭，缺口 + 锚供需求。
    GpuOnly,
    /// 双源合并：CPU 预测与 GPU 缺口都进请求集。
    Merged,
}

impl GapMode {
    /// BRP/读数面的形态名。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::GpuOnly => "gpu_only",
            Self::Merged => "merged",
        }
    }

    /// BRP 参数解析（字符串形态）。
    ///
    /// # Errors
    /// 未知形态名。
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "gpu_only" => Ok(Self::GpuOnly),
            "merged" => Ok(Self::Merged),
            other => Err(format!("未知 gap_mode {other}（off/gpu_only/merged）")),
        }
    }
}

impl Default for ResidencySettings {
    fn default() -> Self {
        Self {
            enabled: false, // 默认关：不改变既有全常驻语义（BRP/场景脚本显式开启）
            budget_mesh_bytes: 0,
            request_radius: 40.0,
            eject_cooldown_frames: 60,
            budget_image_bytes: 0,
            fine_grained: false,
            floor_anchor: false,
            gap_mode: GapMode::Off,
        }
    }
}

/// 淘汰排序（纯函数）：视锥外（`in_frustum == false`）优先，同状态按距离由远到近。
pub(super) fn sort_eviction_candidates<T>(candidates: &mut [(T, bool, f32, u64)]) {
    candidates.sort_by(|a, b| a.1.cmp(&b.1).then(b.2.total_cmp(&a.2)));
}

#[cfg(test)]
mod tests {
    use super::{anchor_level, sort_eviction_candidates, GapMode, MAX_LOD_LEVELS};

    /// 可绘锚档位（三处共用纯函数）：关闭 = 基准；开启 = 保底档（最粗变体）；
    /// 组尾档缺席（登记不完整）退回基准。
    #[test]
    fn anchor_level_resolution() {
        assert_eq!(anchor_level(false, true), 0, "锚关闭 = 基准档");
        assert_eq!(anchor_level(false, false), 0);
        assert_eq!(
            anchor_level(true, true),
            MAX_LOD_LEVELS - 1,
            "锚开启 = 保底档（最粗变体）"
        );
        assert_eq!(
            anchor_level(true, false),
            0,
            "尾档缺席退回基准（登记不完整）"
        );
    }

    /// GapMode 字符串往返与默认（BRP 通道的解析纪律：未知形态报错不猜）。
    #[test]
    fn gap_mode_parse_roundtrip() {
        assert_eq!(GapMode::default(), GapMode::Off);
        for mode in [GapMode::Off, GapMode::GpuOnly, GapMode::Merged] {
            assert_eq!(GapMode::parse(mode.as_str()), Ok(mode));
        }
        assert!(GapMode::parse("wat").is_err());
    }

    #[test]
    fn eviction_sort_prefers_off_frustum_then_farthest() {
        let mut items = vec![
            ("near_in", true, 5.0_f32, 100),
            ("far_in", true, 50.0, 100),
            ("near_out", false, 8.0, 100),
            ("far_out", false, 80.0, 100),
        ];
        sort_eviction_candidates(&mut items);
        let order: Vec<&str> = items.into_iter().map(|x| x.0).collect();
        assert_eq!(order, vec!["far_out", "near_out", "far_in", "near_in"]);
    }
}

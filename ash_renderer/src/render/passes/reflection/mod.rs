//! 屏幕空间反射（SSR）：合成后 HDR 上的世界空间光线步进，命中失败回退 IBL。
//!
//! - **九段位置**：④.7（⑤ 合成写完 HDR 之后、⑤.5 透明层之前），按 `HDR 拷贝 → 步进 compute → 全分辨率合成` 三步执行。
//! - **输入 / 输出**：读合成后 HDR + G-buffer 采样集 + 帧 UBO + IBL 集；写半分辨率反射图（rgb = 命中色，a = 权重 w）
//!   并增量回写 HDR（`HDR = hdr_copy + w·(hit − ibl_spec)`）。
//! - **关档策略**：`ReflectionSettings::enabled == false` 或非 Lambert 调试模式时三段全跳过（`None`），
//!   零拷贝零屏障，画面与无 SSR 逐字节一致。
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `mod.rs` | 模块名片、`ReflectionSettings` 与门面重出口 |
//! | `reflection_gpu.rs` | `ReflectionStage` / `ReflectionGpu` 运行时自治包（初始化 / resize / `on_submitted`） |
//! | `reflection_port.rs` | 对外窄控制面（设置校验 / 1/16 抽样回读统计） |
//! | `reflection_targets.rs` | 反射图、`hdr_copy`、描述符集与按比例重建 |
//! | `reflection_copy_pipeline.rs` | HDR 拷贝全屏管线 |
//! | `reflection_ssr_pass.rs` | 半分辨率世界空间光线步进 compute 管线与录制束 |
//! | `reflection_composite_pipeline.rs` | 全分辨率反射合成全屏管线 |
//! | `reflection_frame_draw.rs` | 一帧三步反射录制束 |

use bevy::prelude::Resource;

pub mod reflection_composite_pipeline;
pub mod reflection_copy_pipeline;
pub mod reflection_frame_draw;
pub mod reflection_gpu;
pub mod reflection_port;
pub mod reflection_ssr_pass;
pub mod reflection_targets;

pub use self::reflection_gpu::{ReflectionGpu, ReflectionStage};
pub use self::reflection_port::{
    apply_ssr_settings, read_ssr_stats, SsrSetParams, SsrStatsParams,
};

/// 屏幕空间反射设置（BRP `ssr_set` 与 overlay 面板共用同一份）。
#[derive(Resource)]
pub struct ReflectionSettings {
    /// 总开关。默认开（默认画质档位）；关档时画面与没接 SSR 逐字节一致（不拷贝、不步进、不合成）。
    pub enabled: bool,
    /// 步进次数上限。线性步进：`ssr_ms` 超 1.5 ms 预算再评估 Hi-Z。
    pub steps: u32,
    /// 射线最远步进距离（米）。世界空间步进，所以是场景尺度而非像素。
    pub max_distance_m: f32,
    /// 命中厚度（米）：射线点与场景视深之差小于它的算命中（薄物体也不至于穿过去）。
    pub thickness_m: f32,
    /// 粗糙度门控上限：`perceptualRoughness` 超过它的像素不反射（模糊面交给 IBL）。
    pub roughness_cutoff: f32,
    /// 屏幕边缘淡出宽度（uv 比例）：边缘处的命中不可信，按它线性淡出。
    pub edge_fade: f32,
    /// 反射强度：乘进权重 w（`0..=1` 再乘命中色），0 等于关档。
    pub intensity: f32,
    /// 反射图分辨率除数：2 = 半分辨率（默认），1 = 全分辨率（步进成本 ×4，
    /// 覆盖边界从半分辨率 texel 细化到单像素，是消掉边界阶梯最直接的手段）。
    /// 改动会在下一帧触发反射目标重建（时域历史清空，从头累积）。
    pub scale: u32,
    /// 时域累积（SSR 内部历史帧重投影）：每帧抖动步进起点，命中色与权重与上一帧
    /// 重投影混合。首次开启或尺寸重建后历史无效，等价于逐帧计算。
    pub temporal: bool,
    /// 历史权重（0.9 = 上一帧占 90%，约 10 帧收敛）。时域关闭时不生效。
    pub temporal_weight: f32,
}

impl Default for ReflectionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            steps: 96,
            max_distance_m: 24.0,
            thickness_m: 0.35,
            roughness_cutoff: 0.35,
            edge_fade: 0.10,
            intensity: 1.0,
            scale: 2,
            temporal: true,
            temporal_weight: 0.98,
        }
    }
}

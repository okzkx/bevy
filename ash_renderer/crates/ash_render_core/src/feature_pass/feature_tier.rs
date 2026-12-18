//! 独立渲染功能包的托管分层（[`FeatureTier`]）：明确区分“核心常驻特性”与“可拔插扩展”。
//!
//! 基础层（设备底座、常驻表、可见性、G-buffer、主着色合成、透明前向、呈现出口与调试壳）
//! 刻意与工程紧耦合直调、不纳入本枚举。

use crate::core::pipeline::render_pack_lifecycle::RenderPackTier;

/// 走 `RenderFeature` + `RenderPass` 范式的功能包所属层级。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FeatureTier {
    /// 特性层（核心基础渲染）：决定基础写实画质的核心光影与屏幕空间能力（IBL/阴影/GI/SSAO/SSR 等）。
    ///
    /// 托管器将其锁定为核心常驻，拒绝整包卸载或整包关闭；用户只能通过功能自身设置调整算法开关或画质档位，
    /// 停算时必须向 `FrameBlackboard` 交出标准兜底绑定集以维持基础主干管线布局恒定。
    Feature = 0,
    /// 扩展层（松耦合氛围/天气/风格化视觉扩展）：支持单件开关、总开关一键零指令归零与随时卸载。
    Extension = 1,
}

impl FeatureTier {
    /// 是否为核心常驻层（禁止整包关闭与卸载）。
    #[must_use]
    pub const fn is_core_resident(self) -> bool {
        matches!(self, Self::Feature)
    }

    /// 映射到全局三层/四类展示徽章。
    #[must_use]
    pub const fn to_pack_tier(self) -> RenderPackTier {
        match self {
            Self::Feature => RenderPackTier::Feature,
            Self::Extension => RenderPackTier::Extension,
        }
    }

    /// 供调试界面与日志使用的中文名称。
    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Feature => "特性",
            Self::Extension => "扩展",
        }
    }
}

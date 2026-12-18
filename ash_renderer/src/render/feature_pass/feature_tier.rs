//! 独立渲染功能包的托管分层（[`FeatureTier`]）：明确区分“核心常驻皮肤”与“可拔插衣物”。
//!
//! 骨架层（设备底座、常驻表、可见性、G-buffer、主着色合成、透明前向、呈现出口与调试壳）
//! 刻意与工程紧耦合直调、不纳入本枚举。

use crate::render::core::pipeline::render_pack_lifecycle::RenderPackTier;

/// 走 `RenderFeature` + `RenderPass` 范式的功能包所属层级。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FeatureTier {
    /// 皮肤层（核心基础渲染）：决定基础写实画质的核心光影与屏幕空间能力（IBL/阴影/GI/SSAO/SSR 等）。
    ///
    /// 托管器将其锁定为核心常驻，拒绝整包卸载或整包关闭；用户只能通过功能自身设置调整算法开关或画质档位，
    /// 停算时必须向 `FrameBlackboard` 交出标准兜底绑定集以维持骨架管线布局恒定。
    Skin = 0,
    /// 衣物层（松耦合氛围/天气/风格化视觉效果）：支持单件开关、总开关一键零指令归零与随时卸载。
    Clothes = 1,
}

impl FeatureTier {
    /// 是否为核心常驻层（禁止整包关闭与卸载）。
    #[must_use]
    pub const fn is_core_resident(self) -> bool {
        matches!(self, Self::Skin)
    }

    /// 映射到全局三层/四类展示徽章。
    #[must_use]
    pub const fn to_pack_tier(self) -> RenderPackTier {
        match self {
            Self::Skin => RenderPackTier::Skin,
            Self::Clothes => RenderPackTier::Clothes,
        }
    }

    /// 供调试界面与日志使用的中文名称。
    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Skin => "皮肤",
            Self::Clothes => "衣服",
        }
    }
}

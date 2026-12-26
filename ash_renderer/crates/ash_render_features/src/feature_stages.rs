//! 特性层统一两阶段初始化与托管装配（`FeatureStages`）：
//! 阶段 A 建齐 5 个核心特性（IBL / Shadow / GI / SSAO / Reflection）目标并交出全部布局；
//! 阶段 B 严格按帧内数据依赖序（`IBL → Shadow → GI → SSAO → Reflection`）注册入 `RenderFeatureHost`。

use ash::vk;

use ash_render_core::core::binding::set_layout::{SetLayout, SetLayouts};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::device::context::Context;
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::feature_pass::RenderFeatureHost;
use ash_render_core::resident::tables::frame_uniform_table::FrameUniformTable;

use crate::gi::{GiFeature, GiStage};
use crate::ibl::{IblFeature, IblStage};
use crate::reflection::{ReflectionFeature, ReflectionStage};
use crate::shadow::{ShadowFeature, ShadowStage};
use crate::ssao::{SsaoFeature, SsaoStage};

/// 5 个核心特性的阶段 A 临时承载束：在 `SetLayouts` 汇总前持有各自目标与布局句柄。
pub struct FeatureStages {
    ibl: IblStage,
    shadow: ShadowStage,
    gi: GiStage,
    ssao: SsaoStage,
    reflection: ReflectionStage,
}

impl FeatureStages {
    /// 阶段 A：创建 5 个核心特性的目标附件与描述符集布局。
    ///
    /// # Errors
    /// 任一特性阶段 A 目标或布局创建失败（已建部分由 Rust 栈反序自动析构，零泄漏）。
    pub fn new(
        ctx: &Context,
        frame_uniform_table: &FrameUniformTable,
        extent: vk::Extent2D,
    ) -> Result<Self> {
        let ibl = IblStage::new(ctx, frame_uniform_table)?;
        let shadow = ShadowStage::new(ctx, extent)?;
        let gi = GiStage::new(ctx, extent)?;
        let ssao = SsaoStage::new(ctx, extent)?;
        let reflection = ReflectionStage::new(ctx, extent)?;
        Ok(Self {
            ibl,
            shadow,
            gi,
            ssao,
            reflection,
        })
    }

    /// 收集 5 个核心特性在阶段 A 创建的全部 `SetLayout`（供汇总进全局 `SetLayouts`）。
    #[must_use]
    pub fn layouts(&self) -> Vec<SetLayout> {
        let mut list = Vec::new();
        list.push(self.ibl.set_layout());
        list.extend_from_slice(&self.shadow.layouts());
        list.extend_from_slice(&self.gi.layouts());
        list.extend_from_slice(&self.ssao.layouts());
        list.extend_from_slice(&self.reflection.layouts());
        list
    }

    /// 阶段 B：接入全局 `SetLayouts` 完成 5 个核心特性管线构建，并严格按依赖序挂载入 `RenderFeatureHost`。
    ///
    /// 注册序：`IBL → Shadow → GI → SSAO → Reflection`（与帧内读写依赖严格一致）。
    ///
    /// # Errors
    /// 任一特性管线创建或托管器注册失败。
    pub fn mount_all(
        self,
        ctx: &Context,
        set_layouts: &SetLayouts,
        shaders: &ShaderLibrary,
        rt_available: bool,
        feature_host: &mut RenderFeatureHost,
    ) -> Result<()> {
        let ibl_feature = IblFeature::from_stage(self.ibl, ctx, shaders)?;
        feature_host
            .register(Box::new(ibl_feature))
            .map_err(|e| VulkanError::Init(format!("注册特性 IblFeature 失败: {e}")))?;
        let shadow_feature =
            ShadowFeature::from_stage(self.shadow, ctx, set_layouts, shaders, rt_available)?;
        feature_host
            .register(Box::new(shadow_feature))
            .map_err(|e| VulkanError::Init(format!("注册特性 ShadowFeature 失败: {e}")))?;
        let gi_feature = GiFeature::from_stage(self.gi, ctx, set_layouts, shaders, rt_available)?;
        feature_host
            .register(Box::new(gi_feature))
            .map_err(|e| VulkanError::Init(format!("注册特性 GiFeature 失败: {e}")))?;
        let ssao_feature = SsaoFeature::from_stage(self.ssao, ctx, set_layouts, shaders)?;
        feature_host
            .register(Box::new(ssao_feature))
            .map_err(|e| VulkanError::Init(format!("注册特性 SsaoFeature 失败: {e}")))?;
        let reflection_feature =
            ReflectionFeature::from_stage(self.reflection, ctx, set_layouts, shaders)?;
        feature_host
            .register(Box::new(reflection_feature))
            .map_err(|e| VulkanError::Init(format!("注册特性 ReflectionFeature 失败: {e}")))?;
        Ok(())
    }
}

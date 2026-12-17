//! 炫技衣服层的四个标准穿衣挂点（[`EffectSlot`]）：
//! 落在骨架与皮肤主链上四个稳定、自解释的阶段边界之间，新增视觉效果只需声明挂点即可插入。

/// 整帧主链预留的四类松耦合穿衣挂点。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffectSlot {
    /// G-buffer 写入并转只读后、主延迟光照合成前（例：地表湿润积水、朝上积雪等表面修饰）。
    PreLighting,
    /// 延迟光照合成与 SSR 反射后、透明前向之前（例：大气透视、体积雾、夜空星空银河、2D/3D 云层）。
    PostOpaqueAtmosphere,
    /// 透明前向绘制后、后处理 Tonemap 之前（例：太阳光晕、GPU 雨雪粒子、雷暴闪电、雨后彩虹）。
    PostTransparent,
    /// Tonemap 与抗锯齿落到显示域后、调试线与 UI 之前（例：暗视觉滤镜、镜头雨滴、风格化滤镜）。
    PostTonemap,
}

impl EffectSlot {
    /// 按整帧执行先后排列的全部四类挂点。
    pub const ALL: [Self; 4] = [
        Self::PreLighting,
        Self::PostOpaqueAtmosphere,
        Self::PostTransparent,
        Self::PostTonemap,
    ];

    /// 供调试面板与日志使用的中文阶段名称。
    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::PreLighting => "光照前挂点（PreLighting）",
            Self::PostOpaqueAtmosphere => "不透明后大气挂点（PostOpaqueAtmosphere）",
            Self::PostTransparent => "透明后挂点（PostTransparent）",
            Self::PostTonemap => "显示域后挂点（PostTonemap）",
        }
    }

    /// 对应在整帧中的读写边界说明。
    #[must_use]
    pub const fn boundary_hint(self) -> &'static str {
        match self {
            Self::PreLighting => "G-buffer 只读就绪 → 主延迟光照前",
            Self::PostOpaqueAtmosphere => "延迟合成 + SSR 写完 HDR → 透明前向前",
            Self::PostTransparent => "透明前向写完 HDR → Bloom/Tonemap 前",
            Self::PostTonemap => "Tonemap/抗锯齿写完显示域 → 调试线与 UI 前",
        }
    }
}

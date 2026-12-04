use bevy::{asset::AssetId, pbr::StandardMaterial};

/// 组装产物只读视图：draw_frame 在组装维护与奇偶集取走之后创建，供环写入
/// 与诊断读数全程借用——`pending_rows` 由调用方按 `账本行数 − slots.len()`
/// 现算（缓存维护后恒成立）。
pub(crate) struct AssemblyView<'a> {
    /// 可绘行实例槽号列表（Entity 序，与全量走访产物逐行一致）。
    pub slots: &'a [u32],
    /// 可绘行的去重材质身份（材质环全量重写的输入；迭代序不指定）。
    pub materials: &'a [AssetId<StandardMaterial>],
    /// alpha<1 的可绘行数。
    pub alpha_override: usize,
}

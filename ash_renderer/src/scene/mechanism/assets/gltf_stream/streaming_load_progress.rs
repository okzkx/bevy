//! 流式场景进场只读进度资源：供右下角加载弹窗、自动取景相机与 BRP 状态查询共用。

use bevy::math::Vec3;
use bevy::prelude::Resource;

/// 最近一次场景进场的实时流式进度快照。
#[derive(Resource, Default, Clone, Debug)]
#[allow(dead_code)]
pub struct StreamingLoadProgress {
    /// 后台是否仍有未合流完的网格或贴图任务。
    pub active: bool,
    /// 当前进场场景的相对路径。
    pub scene_path: String,
    /// 实际采用的加载模式（`"stream"` / `"legacy"` / `"fallback"`）。
    pub loader_mode: &'static str,
    /// 若流式进场因不支持扩展或骨骼动画自动回退原链路，记录原因说明。
    pub fallback_reason: Option<String>,
    /// 仅读取 JSON 头部并搭建完整场景骨架耗时（毫秒）。
    pub skeleton_ms: f32,
    /// 骨架节点总数。
    pub total_nodes: usize,
    /// 骨架图元实例总数。
    pub total_primitives: usize,
    /// 已解码并写入资产容器的唯一网格数 / 总数。
    pub meshes_ready: usize,
    pub meshes_total: usize,
    /// 网格解码失败数。
    pub meshes_failed: usize,
    /// 已解码并写入资产容器的唯一贴图数 / 总数。
    pub images_ready: usize,
    pub images_total: usize,
    /// 贴图解码失败数。
    pub images_failed: usize,
    /// 首帧由 JSON `POSITION` accessor min/max 推算出的世界包围盒（供自动取景首帧即摆正相机）。
    pub scene_aabb: Option<(Vec3, Vec3)>,
}

impl StreamingLoadProgress {
    /// 标记为原整包模式启动（未走流式分批器）。
    pub fn set_legacy(&mut self, scene_path: String, fallback_reason: Option<String>) {
        *self = Self {
            active: false,
            scene_path,
            loader_mode: if fallback_reason.is_some() {
                "fallback"
            } else {
                "legacy"
            },
            fallback_reason,
            ..Default::default()
        };
    }
}

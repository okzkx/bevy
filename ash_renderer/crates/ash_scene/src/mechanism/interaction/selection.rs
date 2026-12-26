//! 跨层统一选中态与场景点选请求/结果：由 `scene` 持有，供 `overlay`、`remote` 与 `driver`
//! 读写同一数据源，保持六层无环依赖。

use std::ops::RangeInclusive;

use bevy::prelude::*;

/// 点击与拖拽判定阈值的合法范围（逻辑像素）。
pub const CLICK_DRAG_THRESHOLD_RANGE: RangeInclusive<f32> = 1.0..=24.0;
/// 默认点击最大允许拖拽位移（逻辑像素）。
pub const DEFAULT_MAX_CLICK_DRAG_PX: f32 = 4.0;

/// 最近一次选中变更的触发来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SelectionSource {
    #[default]
    None,
    ViewportPick,
    EntityTree,
    Remote,
}

impl SelectionSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ViewportPick => "viewport_pick",
            Self::EntityTree => "entity_tree",
            Self::Remote => "remote",
        }
    }
}

/// 场景拾取命中所走的解析路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PickMethod {
    GpuTlas,
    CpuTransparent,
    CpuFallback,
    LightBadge,
    #[default]
    Miss,
}

impl PickMethod {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GpuTlas => "gpu_tlas",
            Self::CpuTransparent => "cpu_transparent",
            Self::CpuFallback => "cpu_fallback",
            Self::LightBadge => "light_badge",
            Self::Miss => "miss",
        }
    }
}

/// 跨层统一的当前选中状态：同时覆盖普通 Bevy 实体（网格/父节点/方向光/ECS 局部灯）
/// 与无 ECS 实体的纯 BRP 注入局部灯槽号。
#[derive(Resource, Default, Debug, Clone)]
pub struct SelectedEntity {
    entity: Option<Entity>,
    light_slot: Option<u32>,
    generation: u64,
    source: SelectionSource,
    /// 仅由 3D 视口点选推进的序号（用于层级树自动展开滚动定位与可选自动切页）。
    viewport_pick_seq: u64,
}

impl SelectedEntity {
    #[must_use]
    pub fn entity(&self) -> Option<Entity> {
        self.entity
    }

    #[must_use]
    pub fn light_slot(&self) -> Option<u32> {
        self.light_slot
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn source(&self) -> SelectionSource {
        self.source
    }

    #[must_use]
    pub fn viewport_pick_seq(&self) -> u64 {
        self.viewport_pick_seq
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entity.is_none() && self.light_slot.is_none()
    }

    /// 选中一个 Bevy 实体（若是带驻留灯槽的光源实体可一并附带 `light_slot`）。
    pub fn select_entity(
        &mut self,
        entity: Entity,
        light_slot: Option<u32>,
        source: SelectionSource,
    ) {
        let changed = self.entity != Some(entity) || self.light_slot != light_slot;
        self.entity = Some(entity);
        self.light_slot = light_slot;
        self.source = source;
        if source == SelectionSource::ViewportPick {
            self.viewport_pick_seq = self.viewport_pick_seq.wrapping_add(1);
        }
        if changed || source == SelectionSource::ViewportPick {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// 选中一个无 ECS 实体的常驻局部灯槽号（如 BRP `light_spawn` 注入灯）。
    pub fn select_light_slot(&mut self, light_slot: u32, source: SelectionSource) {
        let changed = self.entity.is_some() || self.light_slot != Some(light_slot);
        self.entity = None;
        self.light_slot = Some(light_slot);
        self.source = source;
        if source == SelectionSource::ViewportPick {
            self.viewport_pick_seq = self.viewport_pick_seq.wrapping_add(1);
        }
        if changed || source == SelectionSource::ViewportPick {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// 清空当前选中（仅原本非空时递增代数，保持稳态 UI 零重绘）。
    pub fn clear(&mut self, source: SelectionSource) {
        if self.is_empty() {
            return;
        }
        self.entity = None;
        self.light_slot = None;
        self.source = source;
        self.generation = self.generation.wrapping_add(1);
    }
}

/// 场景点击与联动设置（面板与 BRP 同源读写）。
#[derive(Resource, Debug, Clone, Copy)]
pub struct PickClickSettings {
    /// 左键按下到抬起的最大允许位移（逻辑像素），超出判定为相机拖拽而不触发拾取。
    pub max_click_drag_px: f32,
    /// 在 3D 视口点选物体时是否请求外置编辑器切到实体树页（默认关闭）。
    pub auto_switch_entity_tree: bool,
}

impl Default for PickClickSettings {
    fn default() -> Self {
        Self {
            max_click_drag_px: DEFAULT_MAX_CLICK_DRAG_PX,
            auto_switch_entity_tree: false,
        }
    }
}

impl PickClickSettings {
    /// 夹紧点击阈值至合法范围，非有限值回退默认阈值。
    pub fn clamp_all(&mut self) {
        let base = if self.max_click_drag_px.is_finite() {
            self.max_click_drag_px
        } else {
            DEFAULT_MAX_CLICK_DRAG_PX
        };
        self.max_click_drag_px = base.clamp(
            *CLICK_DRAG_THRESHOLD_RANGE.start(),
            *CLICK_DRAG_THRESHOLD_RANGE.end(),
        );
    }
}

/// 单次场景点选请求（屏幕逻辑坐标 + 视口逻辑尺寸）。
#[derive(Clone, Copy, Debug)]
pub struct ScenePickRequest {
    pub screen_pos_logical: Vec2,
    pub viewport_logical: Vec2,
    pub source: SelectionSource,
    /// 测试/诊断强制跳过硬件 TLAS，直接走 CPU 两阶段兜底。
    pub force_cpu: bool,
}

/// 交互侧排队的待执行点选请求（单槽最新覆盖，帧末尾消费后即清空）。
#[derive(Resource, Default, Debug)]
pub struct PendingScenePick {
    pending: Option<ScenePickRequest>,
}

impl PendingScenePick {
    pub fn set(&mut self, req: ScenePickRequest) {
        self.pending = Some(req);
    }

    pub fn take(&mut self) -> Option<ScenePickRequest> {
        self.pending.take()
    }

    #[cfg(test)]
    #[must_use]
    pub fn peek(&self) -> Option<ScenePickRequest> {
        self.pending
    }
}

/// 单次场景拾取的结构化结论。
#[derive(Clone, Debug, Default)]
pub struct ScenePickOutcome {
    pub hit: bool,
    pub method: PickMethod,
    pub entity: Option<Entity>,
    pub light_slot: Option<u32>,
    pub instance_slot: Option<u32>,
    pub distance: Option<f32>,
    pub world_pos: Option<Vec3>,
    pub screen_pos_logical: Vec2,
    pub viewport_logical: Vec2,
}

/// 最近一次场景拾取的只读记录（BRP `selection_get` 与调试观测用）。
#[derive(Resource, Default, Debug, Clone)]
pub struct LastScenePick {
    pub outcome: Option<ScenePickOutcome>,
    pub pick_count: u64,
}

impl LastScenePick {
    pub fn record(&mut self, outcome: ScenePickOutcome) {
        self.outcome = Some(outcome);
        self.pick_count = self.pick_count.wrapping_add(1);
    }
}

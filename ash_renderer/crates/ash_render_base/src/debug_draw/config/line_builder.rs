//! 3D 调试线框 CPU 几何构造器：顶点镜像（16B）、基础图元（线段/圆环/箭头/菱核/包围盒）
//! 以及方向光、点光源、聚光灯三类解析光源的线框生成函数（纯数学，单测全覆盖）。

use std::f32::consts::TAU;

use bevy::math::{ops, Vec3};

use ash_render_core::resident::tables::light_record::{LightRecord, LIGHT_TYPE_SPOT};

/// 调试线顶点步长 16B（pos 12B + sRGBA8 4B）。
pub const DEBUG_LINE_VERTEX_STRIDE: u32 = 16;

/// 单槽最大顶点数（65,536 顶点 = 32,768 条线段，单槽 1.0 MiB；仅启用时懒分配）。
pub const DEBUG_LINE_VERTEX_CAPACITY: usize = 65_536;

/// 调试线顶点（与 `debug_lines.wgsl` 顶点输入布局一致）。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DebugLineVertex {
    pub pos: [f32; 3],
    /// sRGB 显示色 + alpha（`R8G8B8A8_UNORM` 解包到 shader）。
    pub color: [u8; 4],
}

const _: () = {
    assert!(std::mem::offset_of!(DebugLineVertex, pos) == 0);
    assert!(std::mem::offset_of!(DebugLineVertex, color) == 12);
    assert!(std::mem::size_of::<DebugLineVertex>() == DEBUG_LINE_VERTEX_STRIDE as usize);
};

/// 方向光 Gizmo 描述输入。
#[derive(Clone, Copy, Debug)]
pub struct DirectionalGizmoDesc {
    /// 世界空间锚点。
    pub anchor: Vec3,
    /// 指向太阳的单位向量（光线实际沿 `-dir_to_light` 照射）。
    pub dir_to_light: Vec3,
    /// 线性光色 RGB。
    pub color: [f32; 3],
    /// 整体尺寸（米）。
    pub scale: f32,
    /// 是否加亮突出（如选中时）。
    pub highlighted: bool,
}

/// 轻量世界空间线框构造器：往外部复用的 `Vec<DebugLineVertex>` 追加 `LINE_LIST` 顶点，
/// 到达容量上限后安全截断并置位 `truncated`，永不越界或 panic。
pub struct DebugLineBuilder<'a> {
    vertices: &'a mut Vec<DebugLineVertex>,
    capacity: usize,
    truncated: bool,
}

impl<'a> DebugLineBuilder<'a> {
    pub fn new(vertices: &'a mut Vec<DebugLineVertex>) -> Self {
        Self::with_capacity(vertices, DEBUG_LINE_VERTEX_CAPACITY)
    }

    pub fn with_capacity(vertices: &'a mut Vec<DebugLineVertex>, capacity: usize) -> Self {
        vertices.clear();
        // 保证容量为偶数，避免截断出半条线段。
        let even_cap = capacity & !1;
        Self {
            vertices,
            capacity: even_cap,
            truncated: false,
        }
    }

    #[must_use]
    pub fn vertex_count(&self) -> u32 {
        self.vertices.len() as u32
    }

    #[must_use]
    pub fn segment_count(&self) -> u32 {
        (self.vertices.len() / 2) as u32
    }

    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// 追加一条世界空间线段。
    pub fn push_line(&mut self, a: Vec3, b: Vec3, color: [u8; 4]) {
        if !a.is_finite() || !b.is_finite() {
            return;
        }
        if self.vertices.len() + 2 > self.capacity {
            self.truncated = true;
            return;
        }
        self.vertices.push(DebugLineVertex {
            pos: a.to_array(),
            color,
        });
        self.vertices.push(DebugLineVertex {
            pos: b.to_array(),
            color,
        });
    }

    /// 在由正交单位轴 `(u, v)` 构成的平面内画闭合圆环。
    pub fn push_circle(
        &mut self,
        center: Vec3,
        axis_u: Vec3,
        axis_v: Vec3,
        radius: f32,
        segments: u32,
        color: [u8; 4],
    ) {
        if !radius.is_finite() || radius <= 0.0 || segments < 3 {
            return;
        }
        let mut prev = center + axis_u * radius;
        for i in 1..=segments {
            let angle = TAU * (i as f32) / (segments as f32);
            let (s, c) = ops::sin_cos(angle);
            let next = center + (axis_u * c + axis_v * s) * radius;
            self.push_line(prev, next, color);
            prev = next;
        }
    }

    /// 画一段平面圆弧（`angles = (start, end)` 弧度，沿 `axes.0 * cos + axes.1 * sin`）。
    pub fn push_arc(
        &mut self,
        center: Vec3,
        axes: (Vec3, Vec3),
        radius: f32,
        angles: (f32, f32),
        segments: u32,
        color: [u8; 4],
    ) {
        if !radius.is_finite() || radius <= 0.0 || segments == 0 {
            return;
        }
        let (axis_u, axis_v) = axes;
        let (start_angle, end_angle) = angles;
        let (s0, c0) = ops::sin_cos(start_angle);
        let mut prev = center + (axis_u * c0 + axis_v * s0) * radius;
        for i in 1..=segments {
            let t = (i as f32) / (segments as f32);
            let angle = start_angle + (end_angle - start_angle) * t;
            let (s, c) = ops::sin_cos(angle);
            let next = center + (axis_u * c + axis_v * s) * radius;
            self.push_line(prev, next, color);
            prev = next;
        }
    }

    /// 画带四翼箭头的方向线段（从 `start` 指向 `end`）。
    pub fn push_arrow(&mut self, start: Vec3, end: Vec3, head_len: f32, color: [u8; 4]) {
        let delta = end - start;
        let len = delta.length();
        if !len.is_finite() || len <= 1e-5 {
            return;
        }
        self.push_line(start, end, color);
        let dir = delta / len;
        let (u, v) = orthonormal_basis(dir);
        let h = head_len.min(len * 0.45);
        let r = h * 0.42;
        let base = end - dir * h;
        for tip_offset in [u * r, -u * r, v * r, -v * r] {
            self.push_line(end, base + tip_offset, color);
        }
    }

    /// 画正八面体菱形中心核（12 条棱）。
    pub fn push_diamond(&mut self, center: Vec3, radius: f32, color: [u8; 4]) {
        if !radius.is_finite() || radius <= 0.0 {
            return;
        }
        let px = center + Vec3::X * radius;
        let nx = center - Vec3::X * radius;
        let py = center + Vec3::Y * radius;
        let ny = center - Vec3::Y * radius;
        let pz = center + Vec3::Z * radius;
        let nz = center - Vec3::Z * radius;

        // 赤道菱环
        self.push_line(px, pz, color);
        self.push_line(pz, nx, color);
        self.push_line(nx, nz, color);
        self.push_line(nz, px, color);
        // 上下锥棱
        for eq in [px, pz, nx, nz] {
            self.push_line(py, eq, color);
            self.push_line(ny, eq, color);
        }
    }

    /// 画世界空间轴对齐包围盒（12 条棱）。
    pub fn push_aabb(&mut self, min: Vec3, max: Vec3, color: [u8; 4]) {
        if !min.is_finite() || !max.is_finite() {
            return;
        }
        let c = [
            Vec3::new(min.x, min.y, min.z),
            Vec3::new(max.x, min.y, min.z),
            Vec3::new(max.x, min.y, max.z),
            Vec3::new(min.x, min.y, max.z),
            Vec3::new(min.x, max.y, min.z),
            Vec3::new(max.x, max.y, min.z),
            Vec3::new(max.x, max.y, max.z),
            Vec3::new(min.x, max.y, max.z),
        ];
        const EDGES: [(usize, usize); 12] = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        for (a, b) in EDGES {
            self.push_line(c[a], c[b], color);
        }
    }

    /// 画方向光 3D Gizmo：太阳圆环 + 8 道日芒 + 5 条沿照射方向（`-dir_to_light`）延伸的平行光束箭头。
    pub fn push_directional_light(&mut self, desc: DirectionalGizmoDesc) {
        let dir_to_light = desc.dir_to_light.normalize_or(Vec3::Y);
        let travel = -dir_to_light;
        let scale = desc.scale.clamp(0.4, 16.0);
        let ring_r = scale * 0.34;
        let ray_len = scale * 1.45;
        let head_len = scale * 0.22;
        let (u, v) = orthonormal_basis(travel);

        let core_alpha = if desc.highlighted { 255 } else { 235 };
        let ray_alpha = if desc.highlighted { 245 } else { 205 };
        let core_color = light_tint_srgb(desc.color, [255, 220, 110], core_alpha);
        let ray_color = light_tint_srgb(desc.color, [255, 205, 85], ray_alpha);

        // 太阳圆盘环 + 8 道日芒刻度
        self.push_circle(desc.anchor, u, v, ring_r, 20, core_color);
        for i in 0..8u32 {
            let angle = TAU * (i as f32) / 8.0;
            let (s, c) = ops::sin_cos(angle);
            let radial = u * c + v * s;
            self.push_line(
                desc.anchor + radial * (ring_r * 1.15),
                desc.anchor + radial * (ring_r * 1.55),
                core_color,
            );
        }
        // 中心主箭头 + 环周 4 条平行光束箭头
        self.push_arrow(desc.anchor, desc.anchor + travel * ray_len, head_len, core_color);
        let ring_offsets = [u * ring_r, -u * ring_r, v * ring_r, -v * ring_r];
        for offset in ring_offsets {
            let start = desc.anchor + offset;
            self.push_arrow(start, start + travel * (ray_len * 0.85), head_len * 0.85, ray_color);
        }
    }

    /// 按常驻 `LightRecord` 画点光源或聚光灯 Gizmo。
    pub fn push_local_light(&mut self, record: &LightRecord, show_range: bool, highlighted: bool) {
        let pos = Vec3::new(record.pos_radius[0], record.pos_radius[1], record.pos_radius[2]);
        let radius = record.pos_radius[3];
        let color = [
            record.color_intensity[0],
            record.color_intensity[1],
            record.color_intensity[2],
        ];
        if record.light_type() == LIGHT_TYPE_SPOT {
            let dir = Vec3::new(record.dir[0], record.dir[1], record.dir[2]).normalize_or(Vec3::NEG_Y);
            self.push_spot_light(
                pos,
                dir,
                radius,
                record.cos_inner,
                record.cos_outer,
                color,
                show_range,
                highlighted,
            );
        } else {
            self.push_point_light(pos, radius, color, show_range, highlighted);
        }
    }

    /// 点光源 Gizmo：亮色菱形核 + 6 向短光芒 + 可选三正交衰减球环。
    pub fn push_point_light(
        &mut self,
        pos: Vec3,
        radius: f32,
        color: [f32; 3],
        show_range: bool,
        highlighted: bool,
    ) {
        let core_r = (radius * 0.055).clamp(0.10, 0.32);
        let core_color = light_tint_srgb(color, [255, 228, 130], if highlighted { 255 } else { 245 });
        let ring_color = light_tint_srgb(color, [255, 210, 105], if highlighted { 235 } else { 185 });

        self.push_diamond(pos, core_r, core_color);
        // 6 条轴向短光芒，即使关闭衰减范围也一眼认得出是全向点光。
        let ray_in = core_r * 1.25;
        let ray_out = core_r * 2.05;
        for axis in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z] {
            self.push_line(pos + axis * ray_in, pos + axis * ray_out, core_color);
        }
        if show_range && radius > 0.0 {
            self.push_circle(pos, Vec3::X, Vec3::Y, radius, 32, ring_color);
            self.push_circle(pos, Vec3::X, Vec3::Z, radius, 32, ring_color);
            self.push_circle(pos, Vec3::Y, Vec3::Z, radius, 32, ring_color);
        }
    }

    /// 聚光灯 Gizmo：中心菱形核 + 照射轴线箭头 + 可选外锥/内锥线框与球冠衰减弧。
    #[expect(clippy::too_many_arguments, reason = "聚光几何参数各自独立，拆分结构体反而冗余")]
    pub fn push_spot_light(
        &mut self,
        pos: Vec3,
        dir: Vec3,
        radius: f32,
        cos_inner: f32,
        cos_outer: f32,
        color: [f32; 3],
        show_range: bool,
        highlighted: bool,
    ) {
        let dir = dir.normalize_or(Vec3::NEG_Y);
        let (u, v) = orthonormal_basis(dir);
        let core_r = (radius * 0.05).clamp(0.10, 0.30);
        let core_color = light_tint_srgb(color, [120, 225, 255], if highlighted { 255 } else { 245 });
        let outer_color = light_tint_srgb(color, [105, 210, 255], if highlighted { 235 } else { 195 });
        let inner_color = light_tint_srgb(color, [255, 240, 175], if highlighted { 220 } else { 155 });

        self.push_diamond(pos, core_r, core_color);
        let axis_len = if show_range && radius > 0.0 {
            radius
        } else {
            (core_r * 4.5).max(0.6)
        };
        self.push_arrow(pos, pos + dir * axis_len, (axis_len * 0.14).clamp(0.08, 0.5), core_color);

        if !(show_range && radius > 0.0) {
            return;
        }
        let cos_o = cos_outer.clamp(0.01, 0.9999);
        let outer_angle = ops::acos(cos_o);
        let sin_o = ops::sin(outer_angle);
        let outer_center = pos + dir * (radius * cos_o);
        let outer_ring_r = radius * sin_o;

        // 外锥底圆 + 8 条母线 + 两条正交球冠衰减弧
        self.push_circle(outer_center, u, v, outer_ring_r, 32, outer_color);
        for i in 0..8u32 {
            let angle = TAU * (i as f32) / 8.0;
            let (s, c) = ops::sin_cos(angle);
            let rim = outer_center + (u * c + v * s) * outer_ring_r;
            self.push_line(pos, rim, outer_color);
        }
        self.push_arc(pos, (dir, u), radius, (-outer_angle, outer_angle), 16, outer_color);
        self.push_arc(pos, (dir, v), radius, (-outer_angle, outer_angle), 16, outer_color);

        // 内锥（半角严格小于外锥时绘制）
        let cos_i = cos_inner.clamp(cos_o, 0.9999);
        if cos_i > cos_o + 1e-4 {
            let inner_angle = ops::acos(cos_i);
            let sin_i = ops::sin(inner_angle);
            let inner_center = pos + dir * (radius * cos_i);
            let inner_ring_r = radius * sin_i;
            self.push_circle(inner_center, u, v, inner_ring_r, 24, inner_color);
            for offset in [u * inner_ring_r, -u * inner_ring_r, v * inner_ring_r, -v * inner_ring_r] {
                self.push_line(pos, inner_center + offset, inner_color);
            }
        }
    }

    /// 自发光面光源 Gizmo：发光色细线框包围盒 + 中心灯板菱标与主发射面十字交叉线，
    /// 与解析灯的圆环/光锥形态明显区分。
    pub fn push_emissive_area(
        &mut self,
        wmin: Vec3,
        wmax: Vec3,
        color_linear: [f32; 3],
        highlighted: bool,
    ) {
        if !wmin.is_finite() || !wmax.is_finite() {
            return;
        }
        let center = (wmin + wmax) * 0.5;
        let extents = (wmax - wmin).abs();
        let box_color = light_tint_srgb(
            color_linear,
            [255, 196, 118],
            if highlighted { 245 } else { 175 },
        );
        let core_color = light_tint_srgb(
            color_linear,
            [255, 224, 160],
            if highlighted { 255 } else { 235 },
        );
        self.push_aabb(wmin, wmax, box_color);

        // 中心灯板小菱核 + 沿主发射面（最大两轴）画两条十字刻度，一眼识别为面光源。
        let diag = extents.length();
        let core_r = (diag * 0.085).clamp(0.05, 0.24);
        self.push_diamond(center, core_r, core_color);
        let (a1, a2) = dominant_plane_axes(extents);
        let s1 = (extents.dot(a1) * 0.35).clamp(core_r * 1.1, 1.2);
        let s2 = (extents.dot(a2) * 0.35).clamp(core_r * 1.1, 1.2);
        self.push_line(center - a1 * s1, center + a1 * s1, core_color);
        self.push_line(center - a2 * s2, center + a2 * s2, core_color);
    }
}

/// 选出包围盒尺寸最大的两条正交坐标轴（对应面光源的主发光面）。
fn dominant_plane_axes(extents: Vec3) -> (Vec3, Vec3) {
    if extents.x <= extents.y && extents.x <= extents.z {
        (Vec3::Y, Vec3::Z)
    } else if extents.y <= extents.x && extents.y <= extents.z {
        (Vec3::X, Vec3::Z)
    } else {
        (Vec3::X, Vec3::Y)
    }
}

/// 由方向光实体位置与场景包围盒推算 3D 方向光 Gizmo 锚点与尺度。
/// 若实体本身放在非原点位置则直接尊重其坐标；在原点时放到场景中上空视野友好处。
#[must_use]
pub fn resolve_directional_anchor(
    entity_pos: Vec3,
    scene_aabb: Option<(Vec3, Vec3)>,
) -> (Vec3, f32) {
    let scale = match scene_aabb {
        Some((mn, mx)) => ((mx - mn).length() * 0.045).clamp(0.8, 8.0),
        None => 1.5,
    };
    if entity_pos.is_finite() && entity_pos.length_squared() > 1e-4 {
        return (entity_pos, scale);
    }
    let anchor = match scene_aabb {
        Some((mn, mx)) => {
            let center = (mn + mx) * 0.5;
            let extents = mx - mn;
            Vec3::new(center.x, mn.y + (extents.y * 0.35).clamp(1.8, 12.0), center.z)
        }
        None => Vec3::new(0.0, 2.5, 0.0),
    };
    (anchor, scale)
}

/// 从任意单位方向构建正交基 `(u, v)`，对近 ±Y 轴无奇异点。
#[must_use]
pub fn orthonormal_basis(axis: Vec3) -> (Vec3, Vec3) {
    let n = axis.normalize_or(Vec3::Y);
    let helper = if n.y.abs() < 0.92 { Vec3::Y } else { Vec3::X };
    let u = n.cross(helper).normalize();
    let v = n.cross(u).normalize();
    (u, v)
}

/// 把光源线性 RGB 映射为高辨识度 sRGBA8 线框色：保留真实色相、避免纯黑/过暗看不见。
#[must_use]
pub fn light_tint_srgb(linear_rgb: [f32; 3], fallback_srgb: [u8; 3], alpha: u8) -> [u8; 4] {
    let r = linear_rgb[0].max(0.0);
    let g = linear_rgb[1].max(0.0);
    let b = linear_rgb[2].max(0.0);
    let peak = r.max(g).max(b);
    if !peak.is_finite() || peak < 1e-4 {
        return [fallback_srgb[0], fallback_srgb[1], fallback_srgb[2], alpha];
    }
    // 归一化色相并留一点暖/白提亮，避免深红/深蓝线框淹没在暗背景里。
    let norm = [r / peak, g / peak, b / peak];
    let to_u8 = |c: f32| -> u8 {
        let lifted = (c * 0.85 + 0.15).clamp(0.0, 1.0);
        let srgb = ops::powf(lifted, 1.0 / 2.2);
        (srgb * 255.0).round().clamp(0.0, 255.0) as u8
    };
    [to_u8(norm[0]), to_u8(norm[1]), to_u8(norm[2]), alpha]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_render_core::resident::tables::light_record::SpotLightDesc;

    #[test]
    fn point_and_spot_light_gizmos_emit_expected_even_vertices() {
        let mut verts = Vec::new();
        let mut b = DebugLineBuilder::new(&mut verts);

        let point = LightRecord::point([1.0, 2.0, 3.0], 4.0, [1.0, 0.5, 0.2], 10.0, false);
        b.push_local_light(&point, true, false);
        // 菱核 12 + 6 光芒 + 3×32 圆环 = 114 线段 = 228 顶点
        assert_eq!(b.segment_count(), 114);
        assert_eq!(b.vertex_count(), 228);

        let spot = LightRecord::spot(SpotLightDesc {
            pos: [0.0, 5.0, 0.0],
            radius: 8.0,
            color: [0.2, 0.8, 1.0],
            intensity: 15.0,
            dir: [0.0, -1.0, 0.0],
            inner_angle: 0.25,
            outer_angle: 0.55,
            shadow: false,
        });
        let before = b.segment_count();
        b.push_local_light(&spot, true, false);
        let spot_segs = b.segment_count() - before;
        // 菱核 12 + 轴箭头 5 + 外圆 32 + 8 母线 + 2×16 球冠弧 + 内圆 24 + 4 内母线 = 117
        assert_eq!(spot_segs, 117);
        assert!(!b.truncated());
        assert_eq!(verts.len() % 2, 0);
    }

    #[test]
    fn directional_gizmo_and_capacity_truncation_stay_even_and_safe() {
        let mut verts = Vec::new();
        let mut b = DebugLineBuilder::with_capacity(&mut verts, 19); // 奇数容量应向下对齐 18（9 线段）
        b.push_directional_light(DirectionalGizmoDesc {
            anchor: Vec3::new(0.0, 3.0, 0.0),
            dir_to_light: Vec3::new(0.4, 0.8, 0.3),
            color: [1.0, 0.95, 0.8],
            scale: 2.0,
            highlighted: false,
        });
        assert!(b.truncated());
        assert_eq!(b.vertex_count(), 18);
        assert_eq!(b.segment_count(), 9);
    }

    #[test]
    fn orthonormal_basis_handles_vertical_and_arbitrary_axes() {
        for axis in [Vec3::Y, Vec3::NEG_Y, Vec3::X, Vec3::new(1.0, 2.0, -3.0)] {
            let n = axis.normalize();
            let (u, v) = orthonormal_basis(axis);
            assert!((u.length() - 1.0).abs() < 1e-5);
            assert!((v.length() - 1.0).abs() < 1e-5);
            assert!(n.dot(u).abs() < 1e-5);
            assert!(n.dot(v).abs() < 1e-5);
            assert!(u.dot(v).abs() < 1e-5);
        }
    }

    #[test]
    fn resolve_directional_anchor_respects_custom_pos_and_scene_aabb() {
        let (pos, _) = resolve_directional_anchor(Vec3::new(3.0, 4.0, 5.0), None);
        assert_eq!(pos, Vec3::new(3.0, 4.0, 5.0));

        let (aabb_pos, scale) = resolve_directional_anchor(
            Vec3::ZERO,
            Some((Vec3::new(-15.0, 0.0, -9.0), Vec3::new(15.0, 12.4, 9.0))),
        );
        assert!((aabb_pos.x).abs() < 1e-5);
        assert!((aabb_pos.y - 4.34).abs() < 0.05);
        assert!(scale > 1.0 && scale < 3.0);
    }
}

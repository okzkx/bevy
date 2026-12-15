//! overlay 绘制段：图集 CPU 镜像 → 委托 [`OverlayGpu`] 整传新槽、镶嵌并缓存 [`UiStream`]、
//! 写 UI 顶点环，`paint_overlay` 把 [`EguiFrame`] 变成 [`UiPaint`]。本模块零 Vulkan 句柄依赖。
//!
//! 图集路线：epaint 图集增量是 dirty-rect 局部补丁，故先折进 CPU 镜像再整传至 [`OverlayGpu`]
//!（新槽发布、旧代入 graveyard）；用户贴图（`Managed(n > 0)`）走独立整传与延迟释放接口。
//!
//! 增量顺序契约：
//! 1. `AtlasMirror::fold` 对跨帧积压的 `user_sets` 去重，若同一 id 在未绘制前被 free 则直接抵消
//!    待传记录并保留去重后的 free（防止最小化/跳过帧期间先 set 后 free 永久泄漏槽位）；
//! 2. 绘制段先消化 `user_sets` 与字体图集上传，再组装本帧 `UiStream`，最后执行 `user_frees`
//!    （遵循 egui `TexturesDelta` 契约：本帧 shapes 可能仍引用 `free` 列表中的贴图），并推进
//!    `slot_gen` 使下一帧重建流缓存。

use std::sync::Arc;

use bevy::{ecs::system::SystemParam, prelude::*};

use crate::{
    common::{
        error::{Result, VulkanError},
        error_syntax::{OnceLog, ResultTierExt},
    },
    render::{
        BindlessTextureTable, Context, OverlayGpu, SlotBinding, UiDrawCall, UiPaint, UiVertex,
        Uploader, MAX_FRAMES_IN_FLIGHT,
    },
};

use super::ui::{EguiFrame, EguiLayer, EguiState};

/// 字体图集的 CPU 镜像（Update 侧由 [`super::ui`] 折入，绘制段按代数差整传）。
#[derive(Resource, Default)]
pub struct AtlasMirror {
    image: Option<egui::epaint::ColorImage>,
    generation: u64,
    user_sets: Vec<(egui::TextureId, egui::epaint::ColorImage)>,
    user_frees: Vec<egui::TextureId>,
    warned_orphan: OnceLog,
    warned_user_patch: OnceLog,
}

impl AtlasMirror {
    /// 折入一帧的纹理增量（pass 出口调用，纯 CPU）。
    pub(crate) fn fold(&mut self, delta: &mut egui::TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas {
                let egui::epaint::ImageData::Color(patch) = &d.image;
                if *id != egui::TextureId::Managed(0) {
                    match d.pos {
                        None => {
                            self.user_frees.retain(|f| f != id);
                            if let Some((_, existing)) =
                                self.user_sets.iter_mut().find(|(k, _)| k == id)
                            {
                                *existing = (**patch).clone();
                            } else {
                                self.user_sets.push((*id, (**patch).clone()));
                            }
                        }
                        Some(_) => self
                            .warned_user_patch
                            .log(|| warn!("egui 用户贴图 {id:?} 局部补丁不实现，增量跳过")),
                    }
                    continue;
                }
                match d.pos {
                    None => {
                        self.image = Some((**patch).clone());
                        self.generation += 1;
                    }
                    Some([x0, y0]) => match &mut self.image {
                        Some(mirror) => {
                            blit(mirror, patch, x0, y0);
                            self.generation += 1;
                        }
                        None => self.warned_orphan.log(|| {
                            warn!(
                                "图集局部补丁先于首个整图增量（镜像缺席），本补丁跳过——\
                                 下个整图增量自愈"
                            );
                        }),
                    },
                }
            }
        }
        for id in delta.free.drain() {
            if id == egui::TextureId::Managed(0) {
                continue;
            }
            // 未曾上传过的待传记录直接抵消，同时保留去重后的 free 回收此前帧已上传槽位。
            self.user_sets.retain(|(k, _)| *k != id);
            if !self.user_frees.contains(&id) {
                self.user_frees.push(id);
            }
        }
        delta.clear();
    }

    pub(crate) fn take_user_deltas(
        &mut self,
    ) -> (
        Vec<(egui::TextureId, egui::epaint::ColorImage)>,
        Vec<egui::TextureId>,
    ) {
        (
            std::mem::take(&mut self.user_sets),
            std::mem::take(&mut self.user_frees),
        )
    }

    pub(crate) fn snapshot(&self) -> (Option<&egui::epaint::ColorImage>, u64) {
        (self.image.as_ref(), self.generation)
    }
}

/// dirty-rect 折入：patch 行主序拷进 mirror 的 `(x0, y0)` 起点，越界部分按行交集裁剪。
fn blit(
    mirror: &mut egui::epaint::ColorImage,
    patch: &egui::epaint::ColorImage,
    x0: usize,
    y0: usize,
) {
    let [mw, mh] = mirror.size;
    let [pw, ph] = patch.size;
    if x0 >= mw || y0 >= mh {
        return;
    }
    let copy_w = pw.min(mw.saturating_sub(x0));
    for y in 0..ph {
        let my = y0 + y;
        if my >= mh {
            break;
        }
        let src = &patch.pixels[y * pw..y * pw + copy_w];
        mirror.pixels[my * mw + x0..my * mw + x0 + copy_w].copy_from_slice(src);
    }
}

/// 将 `egui::ColorImage` 零拷贝投影为紧密行主序 RGBA8 字节切片。
fn color_image_rgba8(image: &egui::epaint::ColorImage) -> (&[u8], [u32; 2]) {
    const _: () = assert!(std::mem::size_of::<egui::Color32>() == 4);
    let bytes = unsafe {
        std::slice::from_raw_parts(image.pixels.as_ptr().cast(), image.pixels.len() * 4)
    };
    (bytes, [image.size[0] as u32, image.size[1] as u32])
}

/// `paint_overlay` 的纯 CPU 侧资源束（GPU 侧由 [`OverlayGpu`] 统一承载）。
#[derive(SystemParam)]
pub(crate) struct UiDrawData<'w> {
    pub(crate) egui: Res<'w, EguiState>,
    pub(crate) frame: ResMut<'w, EguiFrame>,
    pub(crate) mirror: ResMut<'w, AtlasMirror>,
}

/// `paint_overlay` 的跨帧状态（`draw_frame` 的 `Local`）：一次性日志去重 + 镶嵌与流缓存。
pub(crate) struct OverlayLogState {
    warned_overflow: OnceLog,
    warned_callback: OnceLog,
    warned_no_atlas: OnceLog,
    warned_user_tex: OnceLog,
    user_uploaded: OnceLog,
    painted_logged: OnceLog,
    panel_meshes: (u64, Vec<egui::epaint::ClippedPrimitive>),
    /// 贴图槽代数（图集或用户贴图上传/释放后 +1，使 `UiStream` 缓存失效）。
    slot_gen: u64,
    /// 最近一次摊平的键：`(panel_generation, slot_gen, screen_px, ppp_bits)`。
    stream_key: Option<(u64, u64, [u32; 2], u32)>,
    /// 缓存流的版本号（每次重建 +1），与各帧槽已写入版本比对以跳过静止帧重复写环。
    stream_rev: u64,
    slot_written_rev: [u64; MAX_FRAMES_IN_FLIGHT],
    cached_stream: UiStream,
    cached_draws: Arc<[UiDrawCall]>,
}

impl Default for OverlayLogState {
    fn default() -> Self {
        Self {
            warned_overflow: OnceLog::default(),
            warned_callback: OnceLog::default(),
            warned_no_atlas: OnceLog::default(),
            warned_user_tex: OnceLog::default(),
            user_uploaded: OnceLog::default(),
            painted_logged: OnceLog::default(),
            panel_meshes: (0, Vec::new()),
            slot_gen: 0,
            stream_key: None,
            stream_rev: 0,
            slot_written_rev: [0; MAX_FRAMES_IN_FLIGHT],
            cached_stream: UiStream::default(),
            cached_draws: Arc::from([]),
        }
    }
}

/// `paint_overlay` 的显式入参束（替代 10 个裸参，消除 `too_many_arguments`）。
pub(crate) struct PaintOverlayCtx<'a> {
    pub(crate) ctx: &'a Context,
    pub(crate) egui: &'a EguiState,
    pub(crate) frame: &'a mut EguiFrame,
    pub(crate) mirror: &'a mut AtlasMirror,
    pub(crate) gpu: &'a mut OverlayGpu,
    pub(crate) tables: &'a mut BindlessTextureTable,
    pub(crate) uploader: &'a mut Uploader,
    pub(crate) slot: usize,
    pub(crate) screen_px: [u32; 2],
    pub(crate) log: &'a mut OverlayLogState,
}

/// overlay 绘制段：用户贴图上传 → 图集整传 → 镶嵌 → 缓存流摊平 → 写顶点环 → 延迟释放旧用户贴图。
pub(crate) fn paint_overlay(args: PaintOverlayCtx<'_>) -> Result<Option<UiPaint>, BevyError> {
    paint_overlay_steps(args).or_fatal("overlay 绘制段失败，渲染链无法继续")
}

fn paint_overlay_steps(args: PaintOverlayCtx<'_>) -> Result<Option<UiPaint>> {
    let PaintOverlayCtx {
        ctx,
        egui,
        frame,
        mirror,
        gpu,
        tables,
        uploader,
        slot,
        screen_px,
        log,
    } = args;

    // —— 0) 用户贴图上传（先于本帧绘制，free 推迟到流组装完成之后）——
    let (user_sets, user_frees) = mirror.take_user_deltas();
    for (id, image) in user_sets {
        let Some(key) = managed_key(id, &mut log.warned_user_tex) else {
            continue;
        };
        let (bytes, extent) = color_image_rgba8(&image);
        let (ticket, slots) = gpu.upload_user_texture(ctx, tables, uploader, key, bytes, extent)?;
        log.slot_gen = log.slot_gen.wrapping_add(1);
        log.user_uploaded.log(|| {
            debug!(
                "用户贴图整传 #{ticket}：{}×{}，纹理槽 {}/{}",
                extent[0], extent[1], slots.texture, slots.sampler
            );
        });
    }

    // —— 1) 字体图集整传（镜像代数领先已传代数时）——
    let (mirror_image, mirror_generation) = mirror.snapshot();
    if gpu.generation() < mirror_generation {
        let image = mirror_image
            .ok_or_else(|| VulkanError::Init("图集镜像代数领先但本体缺席（内部矛盾）".into()))?;
        let (bytes, extent) = color_image_rgba8(image);
        let (ticket, slots) =
            gpu.upload_font_atlas(ctx, tables, uploader, bytes, extent, mirror_generation)?;
        log.slot_gen = log.slot_gen.wrapping_add(1);
        debug!(
            "图集整传 #{ticket}：{}×{}（第 {mirror_generation} 代），纹理槽 {}/{}；\
             旧代入 graveyard（当前 {} 张待排空）",
            extent[0],
            extent[1],
            slots.texture,
            tables.capacity(),
            gpu.graveyard_len(),
        );
    }

    // —— 2) 镶嵌（按代数命中缓存）——
    let ppp = frame.pixels_per_point;
    tessellate_layer(&egui.ctx, &mut frame.panel, &mut log.panel_meshes, ppp);

    // —— 3) 摊平并解析每 clip 纹理槽位（静止帧按键命中缓存，零堆分配）——
    let atlas = gpu.current_slots();
    if atlas.is_none() {
        log.warned_no_atlas
            .log(|| warn!("图集 GPU 代缺席（镜像从未折入整图增量），字体 draw 丢弃"));
    }
    let key = (frame.panel.generation, log.slot_gen, screen_px, ppp.to_bits());
    if log.stream_key != Some(key) {
        log.cached_stream.clear();
        log.cached_stream.append(
            &log.panel_meshes.1,
            StreamResolveCtx {
                ppp,
                screen_px,
                atlas,
                gpu,
            },
            &mut log.warned_callback,
            &mut log.warned_user_tex,
        );
        log.cached_draws = Arc::from(log.cached_stream.draws.as_slice());
        log.stream_key = Some(key);
        log.stream_rev = log.stream_rev.wrapping_add(1).max(1);
    }

    // —— 4) 容量判定 + 写入动态顶点/索引环（每帧槽按 stream_rev 跳过静止重复拷贝）——
    let paint_result = if log.cached_draws.is_empty() {
        None
    } else if log.cached_stream.vertices.len() > gpu.vertex_capacity()
        || log.cached_stream.indices.len() > gpu.index_capacity()
    {
        log.warned_overflow.log(|| {
            warn!(
                "UI 顶点/索引超环容量（顶点 {}/{}、索引 {}/{}），当帧 UI 丢弃（帧循环照常）",
                log.cached_stream.vertices.len(),
                gpu.vertex_capacity(),
                log.cached_stream.indices.len(),
                gpu.index_capacity(),
            );
        });
        None
    } else {
        if log.slot_written_rev[slot] != log.stream_rev {
            gpu.write_stream(
                slot,
                &log.cached_stream.vertices,
                &log.cached_stream.indices,
            )?;
            log.slot_written_rev[slot] = log.stream_rev;
        }
        log.painted_logged.log(|| {
            info!(
                "paint_overlay 统计：draws {}（顶点 {} / 索引 {}），图集槽 {:?}，\
                 screen {:.0}×{:.0}pt",
                log.cached_draws.len(),
                log.cached_stream.vertices.len(),
                log.cached_stream.indices.len(),
                atlas.map(|s| (s.texture, s.sampler)),
                frame.screen_points.x,
                frame.screen_points.y,
            );
        });
        Some(UiPaint {
            screen_pt: [screen_px[0] as f32 / ppp, screen_px[1] as f32 / ppp],
            draws: Arc::clone(&log.cached_draws),
        })
    };

    // —— 5) 本帧流组装完成后再执行 user_frees（遵循 egui TexturesDelta 延迟释放语义）——
    if !user_frees.is_empty() {
        for id in user_frees {
            if let Some(key) = managed_key(id, &mut log.warned_user_tex) {
                gpu.free_user_texture(tables, key);
            }
        }
        // 推进 slot_gen，确保下一帧不再复用可能引用已释放槽位的缓存流。
        log.slot_gen = log.slot_gen.wrapping_add(1);
    }

    Ok(paint_result)
}

fn tessellate_layer(
    ctx: &egui::Context,
    layer: &mut EguiLayer,
    stored: &mut (u64, Vec<egui::epaint::ClippedPrimitive>),
    ppp: f32,
) {
    if layer.generation != stored.0 {
        let meshes = ctx.tessellate(std::mem::take(&mut layer.shapes), ppp);
        *stored = (layer.generation, meshes);
    }
}

struct StreamResolveCtx<'a> {
    ppp: f32,
    screen_px: [u32; 2],
    atlas: Option<SlotBinding>,
    gpu: &'a OverlayGpu,
}

#[derive(Default)]
struct UiStream {
    vertices: Vec<UiVertex>,
    indices: Vec<u32>,
    draws: Vec<UiDrawCall>,
}

impl UiStream {
    fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.draws.clear();
    }

    fn append(
        &mut self,
        meshes: &[egui::epaint::ClippedPrimitive],
        resolve: StreamResolveCtx<'_>,
        warned_callback: &mut OnceLog,
        warned_user_tex: &mut OnceLog,
    ) {
        for clip in meshes {
            let mesh = match &clip.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh,
                egui::epaint::Primitive::Callback(_) => {
                    warned_callback
                        .log(|| warn!("egui 回调图元（PaintCallback）不实现，该 clip 跳过"));
                    continue;
                }
            };
            let slots = match mesh.texture_id {
                egui::TextureId::Managed(0) => resolve.atlas,
                egui::TextureId::Managed(n) => {
                    let slots = resolve.gpu.user_slots(n);
                    if slots.is_none() {
                        warned_user_tex.log(|| warn!("用户贴图槽 {n} 未就绪，该 clip 本帧跳过"));
                    }
                    slots
                }
                egui::TextureId::User(_) => {
                    warned_user_tex.log(|| warn!("egui User 纹理 id 不实现，该 clip 跳过"));
                    None
                }
            };
            let Some(slots) = slots else {
                continue;
            };
            if mesh.indices.is_empty() || mesh.vertices.is_empty() {
                continue;
            }
            self.draws.push(UiDrawCall {
                vertex_base: self.vertices.len() as u32,
                first_index: self.indices.len() as u32,
                index_count: mesh.indices.len() as u32,
                scissor: scissor_pixels(clip.clip_rect, resolve.ppp, resolve.screen_px),
                texture: slots.texture,
                sampler: slots.sampler,
            });
            self.vertices.extend(mesh.vertices.iter().map(|v| UiVertex {
                pos: [v.pos.x, v.pos.y],
                uv: [v.uv.x, v.uv.y],
                color: v.color.to_array(),
            }));
            self.indices.extend_from_slice(&mesh.indices);
        }
    }
}

fn managed_key(id: egui::TextureId, warned_user_tex: &mut OnceLog) -> Option<u64> {
    match id {
        egui::TextureId::Managed(n) => Some(n),
        egui::TextureId::User(_) => {
            warned_user_tex.log(|| warn!("egui User 纹理 id 不实现，增量拒绝"));
            None
        }
    }
}

/// clip 矩形（points，左上原点）→ scissor（物理像素），裁剪到屏幕内。
fn scissor_pixels(clip: egui::Rect, ppp: f32, screen_px: [u32; 2]) -> [u32; 4] {
    let sx = screen_px[0] as f32;
    let sy = screen_px[1] as f32;
    let x = (clip.min.x * ppp).clamp(0.0, sx);
    let y = (clip.min.y * ppp).clamp(0.0, sy);
    let x1 = (clip.max.x * ppp).clamp(x, sx);
    let y1 = (clip.max.y * ppp).clamp(y, sy);
    [x as u32, y as u32, (x1 - x) as u32, (y1 - y) as u32]
}

#[cfg(test)]
mod tests {
    use super::AtlasMirror;

    fn solid_image(color: egui::Color32) -> egui::epaint::ImageDelta {
        egui::epaint::ImageDelta::full(
            egui::epaint::ColorImage::filled([2, 2], color),
            egui::TextureOptions::NEAREST,
        )
    }

    #[test]
    fn fold_deduplicates_user_sets_keeping_latest() {
        let mut mirror = AtlasMirror::default();
        let id = egui::TextureId::Managed(7);
        let mut d1 = egui::TexturesDelta::default();
        d1.set.insert(id, vec![solid_image(egui::Color32::RED)].into());
        mirror.fold(&mut d1);

        let mut d2 = egui::TexturesDelta::default();
        d2.set.insert(id, vec![solid_image(egui::Color32::GREEN)].into());
        mirror.fold(&mut d2);

        let (sets, frees) = mirror.take_user_deltas();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].0, id);
        assert_eq!(sets[0].1.pixels[0], egui::Color32::GREEN);
        assert!(frees.is_empty());
    }

    #[test]
    fn fold_cancels_pending_set_when_freed_during_skipped_frames() {
        let mut mirror = AtlasMirror::default();
        let id = egui::TextureId::Managed(9);
        let mut d1 = egui::TexturesDelta::default();
        d1.set.insert(id, vec![solid_image(egui::Color32::BLUE)].into());
        mirror.fold(&mut d1);

        let mut d2 = egui::TexturesDelta::default();
        d2.free.insert(id);
        mirror.fold(&mut d2);

        let (sets, frees) = mirror.take_user_deltas();
        assert!(sets.is_empty(), "先 set 后 free 不应再上传废弃用户贴图");
        assert_eq!(frees, vec![id]);
    }

    #[test]
    fn fold_re_set_after_free_cancels_stale_free() {
        let mut mirror = AtlasMirror::default();
        let id = egui::TextureId::Managed(11);
        let mut d1 = egui::TexturesDelta::default();
        d1.free.insert(id);
        mirror.fold(&mut d1);

        let mut d2 = egui::TexturesDelta::default();
        d2.set.insert(id, vec![solid_image(egui::Color32::WHITE)].into());
        mirror.fold(&mut d2);

        let (sets, frees) = mirror.take_user_deltas();
        assert_eq!(sets.len(), 1);
        assert!(frees.is_empty());
    }
}

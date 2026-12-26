//! overlay 绘制段：字体图集 CPU 镜像 → 委托 [`OverlayGpu`] 整传新槽、镶嵌并缓存 [`UiStream`]、
//! 写 UI 顶点环，`paint_overlay` 把 [`EguiFrame`] 变成 [`UiPaint`]。本模块零 Vulkan 句柄依赖。
//!
//! 图集路线：epaint 字体图集增量是 dirty-rect 局部补丁，先折入 CPU 镜像再整传至 [`OverlayGpu`]
//!（新槽发布、旧代入 graveyard）。

use std::sync::Arc;

use bevy::{ecs::system::SystemParam, prelude::*};

use ash_common::error_syntax::{OnceLog, ResultTierExt};
use ash_render_core::error::{Result, VulkanError};
use ash_render_core::{BindlessTextureTable, Context, SlotBinding, Uploader, MAX_FRAMES_IN_FLIGHT};
use ash_render_base::{OverlayGpu, UiDrawCall, UiPaint, UiVertex};

use super::ui::{EguiFrame, EguiLayer, EguiState};

/// 字体图集的 CPU 镜像（Update 侧由 [`super::ui`] 折入，绘制段按代数差整传）。
#[derive(Resource, Default)]
pub struct AtlasMirror {
    image: Option<egui::epaint::ColorImage>,
    generation: u64,
    warned_orphan: OnceLog,
    warned_non_atlas: OnceLog,
}

impl AtlasMirror {
    /// 折入一帧的字体图集增量（pass 出口调用，纯 CPU）。
    pub fn fold(&mut self, delta: &mut egui::TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas {
                let egui::epaint::ImageData::Color(patch) = &d.image;
                if *id != egui::TextureId::Managed(0) {
                    self.warned_non_atlas
                        .log(|| warn!("视口 HUD 仅支持字体图集 Managed(0)，跳过纹理增量 {id:?}"));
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
        delta.clear();
    }

    pub fn snapshot(&self) -> (Option<&egui::epaint::ColorImage>, u64) {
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
pub struct UiDrawData<'w> {
    pub egui: Res<'w, EguiState>,
    pub frame: ResMut<'w, EguiFrame>,
    pub mirror: ResMut<'w, AtlasMirror>,
}

/// `paint_overlay` 的跨帧状态（`draw_frame` 的 `Local`）：一次性日志去重 + 镶嵌与流缓存。
pub struct OverlayLogState {
    warned_overflow: OnceLog,
    warned_callback: OnceLog,
    warned_no_atlas: OnceLog,
    warned_non_atlas: OnceLog,
    painted_logged: OnceLog,
    panel_meshes: (u64, Vec<egui::epaint::ClippedPrimitive>),
    /// 字体图集槽代数（图集换代后 +1，使 `UiStream` 缓存失效）。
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
            warned_non_atlas: OnceLog::default(),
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
pub struct PaintOverlayCtx<'a> {
    pub ctx: &'a Context,
    pub egui: &'a EguiState,
    pub frame: &'a mut EguiFrame,
    pub mirror: &'a mut AtlasMirror,
    pub gpu: &'a mut OverlayGpu,
    pub tables: &'a mut BindlessTextureTable,
    pub uploader: &'a mut Uploader,
    pub slot: usize,
    pub screen_px: [u32; 2],
    pub log: &'a mut OverlayLogState,
}

/// overlay 绘制段：字体图集整传 → 镶嵌 → 缓存流摊平 → 写顶点环。
pub fn paint_overlay(args: PaintOverlayCtx<'_>) -> Result<Option<UiPaint>, BevyError> {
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

    let ppp = frame.pixels_per_point;
    if screen_px[0] == 0
        || screen_px[1] == 0
        || !ppp.is_finite()
        || ppp <= 0.0
        || slot >= MAX_FRAMES_IN_FLIGHT
    {
        return Ok(None);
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
            },
            &mut log.warned_callback,
            &mut log.warned_non_atlas,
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

struct StreamResolveCtx {
    ppp: f32,
    screen_px: [u32; 2],
    atlas: Option<SlotBinding>,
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
        resolve: StreamResolveCtx,
        warned_callback: &mut OnceLog,
        warned_non_atlas: &mut OnceLog,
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
                other => {
                    warned_non_atlas
                        .log(|| warn!("视口 HUD 仅支持字体图集 Managed(0)，跳过 clip {other:?}"));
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

    #[test]
    fn fold_updates_font_atlas_and_ignores_non_atlas_textures() {
        let mut mirror = AtlasMirror::default();
        let mut delta = egui::TexturesDelta::default();
        delta.set.insert(
            egui::TextureId::Managed(0),
            vec![egui::epaint::ImageDelta::full(
                egui::epaint::ColorImage::filled([2, 2], egui::Color32::WHITE),
                egui::TextureOptions::NEAREST,
            )]
            .into(),
        );
        delta.set.insert(
            egui::TextureId::Managed(7),
            vec![egui::epaint::ImageDelta::full(
                egui::epaint::ColorImage::filled([2, 2], egui::Color32::RED),
                egui::TextureOptions::NEAREST,
            )]
            .into(),
        );
        mirror.fold(&mut delta);

        let (img, generation) = mirror.snapshot();
        assert_eq!(generation, 1);
        assert!(img.is_some());
        assert_eq!(img.unwrap().size, [2, 2]);
    }
}

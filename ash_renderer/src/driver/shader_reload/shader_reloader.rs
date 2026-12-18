//! 着色器外部资产加载与热重载执行引擎：
//! - 启动期直接从外部 `shaders/` 目录按内容哈希缓存多核并行加载着色器库、构建反向依赖并启动目录监听；
//! - 帧边界（先于 `draw_frame`）非阻塞消费保存事件与手动重载请求，编译校验与全管线 ABI 对账全通过后，
//!   单次 `device_wait_idle` 安全换入新管线并同步刷新磁盘缓存；任一步失败保留旧管线稳定渲染。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use ash_shader_compiler::{
    compile_entry_and_cache, load_or_compile_entry, locate_spirv_val, LoadedShader,
    ShaderCompileError,
};
use bevy::prelude::*;

use ash_macros::system;

use crate::common::error::{Result, VulkanError};
use crate::render::{
    Context, CoreRenderPacksMut, PipelineReloader, RenderFeatureHost, RuntimeShader, SetLayouts,
    ShaderDependencyGraph, ShaderLibrary, ShaderReloadState, ShaderReloadTrigger, ALL_PIPELINES,
};

use super::shader_dir::{resolve_shader_cache_dir, resolve_shaders_dir};
use super::shader_watcher::ShaderWatcher;

/// 驱动层独占的着色器运行态资源（零 Vulkan 句柄，无需进 `BaseVulkanChain` 拆除序）。
#[derive(Resource)]
pub(crate) struct ShaderHotReloader {
    graph: ShaderDependencyGraph,
    library: ShaderLibrary,
    cache_dir: Option<PathBuf>,
    overridden: BTreeSet<String>,
    watcher: Option<ShaderWatcher>,
    val_exe: Option<PathBuf>,
}

impl ShaderHotReloader {
    /// 启动期建管线时借用当前外部加载好的着色器库。
    #[must_use]
    pub(crate) fn library(&self) -> &ShaderLibrary {
        &self.library
    }
}

/// 启动期一次性从外部 `shaders/` 目录加载着色器库（命中本地哈希缓存秒读，未命中并行编译写回）、
/// 建立反向依赖并尝试启动目录监听；目录缺失或首次编译校验失败时向上冒泡触发优雅退出。
pub(crate) fn load_startup_shaders(state: &mut ShaderReloadState) -> Result<ShaderHotReloader> {
    let dir = match resolve_shaders_dir() {
        Ok(dir) => dir,
        Err(reason) => {
            state.set_unavailable(reason.clone());
            return Err(VulkanError::Init(reason));
        }
    };
    let cache_dir = resolve_shader_cache_dir();
    let val_exe = locate_spirv_val();

    let (library, graph) =
        match ShaderLibrary::load_from_dir(&dir, cache_dir.as_deref(), val_exe.as_deref()) {
            Ok(pair) => pair,
            Err(err) => {
                let reason = format!("启动加载外部着色器目录 {} 失败：{err}", dir.display());
                state.set_unavailable(reason.clone());
                return Err(VulkanError::Init(reason));
            }
        };

    let watcher = match ShaderWatcher::new(&dir) {
        Ok(w) => Some(w),
        Err(err) => {
            warn!("[startup] 着色器目录监听启动失败（将仅支持手动触发重载）: {err}");
            None
        }
    };

    let stats = library.load_stats();
    let dir_str = dir.display().to_string();
    let cache_str = cache_dir.as_ref().map(|p| p.display().to_string());
    let entry_count = graph.entry_count();
    let common_count = graph.common_count();
    let has_val = val_exe.is_some();

    state.set_external_ready(
        dir_str.clone(),
        cache_str.clone(),
        entry_count,
        common_count,
        has_val,
        watcher.is_some(),
        stats.elapsed_ms,
        stats.cache_hits,
        stats.compiled_count,
    );
    info!(
        "[startup] 外部着色器库就绪：{dir_str}（{entry_count} 入口 / {common_count} 公共，缓存命中 {} / 现编 {}，耗时 {:.1} ms，缓存={}，spirv-val={}）",
        stats.cache_hits,
        stats.compiled_count,
        stats.elapsed_ms,
        cache_str.as_deref().unwrap_or("关"),
        if has_val {
            "已启用"
        } else {
            "未找到，走无条件补丁"
        }
    );

    Ok(ShaderHotReloader {
        graph,
        library,
        cache_dir,
        overridden: BTreeSet::new(),
        watcher,
        val_exe,
    })
}

/// 帧边界着色器热重载系统（`Last` 中先于 `draw_frame` 运行，无变更时几乎零开销）。
///
/// 任何编译、结构体布局、SPIR-V 校验或管线 ABI 失败均只记录错误并保留旧管线稳定渲染，
/// 绝不触发程序退出。
#[system]
pub(crate) fn reload_shaders(
    ctx: Res<Context>,
    layouts: Res<SetLayouts>,
    mut state: ResMut<ShaderReloadState>,
    mut reloader: Option<ResMut<ShaderHotReloader>>,
    mut gpu_packs: CoreRenderPacksMut,
    mut feature_host: ResMut<RenderFeatureHost>,
) {
    if crate::common::error::fatal_pending() {
        return;
    }

    let manual_requests = state.take_pending_requests();
    let watched_paths = reloader
        .as_deref_mut()
        .and_then(|r| r.watcher.as_mut().map(ShaderWatcher::poll_ready))
        .unwrap_or_default();

    if manual_requests.is_empty() && watched_paths.is_empty() {
        return;
    }

    let Some(reloader) = reloader.as_deref_mut() else {
        let reason = state
            .fallback_reason
            .clone()
            .unwrap_or_else(|| "着色器运行态未初始化，无法执行热重载".to_owned());
        for req in manual_requests {
            let targets = req.targets.unwrap_or_else(|| vec!["<all>".to_owned()]);
            state.record_failure(req.trigger, 0.0, Vec::new(), targets, reason.clone(), false);
        }
        return;
    };

    if !watched_paths.is_empty() {
        let changed_labels = format_changed_paths(&watched_paths, reloader.graph.shaders_dir());
        let stems = reloader.graph.affected_stems_for_paths(&watched_paths);
        if !stems.is_empty() {
            execute_reload_batch(
                &ctx,
                &layouts,
                reloader,
                &mut gpu_packs,
                &mut feature_host,
                &mut state,
                ShaderReloadTrigger::FileWatch,
                stems,
                changed_labels,
            );
        }
    }

    for req in manual_requests {
        let (stems, changed_labels) = resolve_manual_targets(&reloader.graph, req.targets);
        if stems.is_empty() {
            state.record_failure(
                req.trigger,
                0.0,
                Vec::new(),
                changed_labels.clone(),
                format!(
                    "未找到匹配的着色器入口或公共片段：{}",
                    changed_labels.join(", ")
                ),
                false,
            );
            continue;
        }
        execute_reload_batch(
            &ctx,
            &layouts,
            reloader,
            &mut gpu_packs,
            &mut feature_host,
            &mut state,
            req.trigger,
            stems,
            changed_labels,
        );
    }
}

/// 执行一批入口着色器的完整热重载：并行重编并刷新缓存 → 全部受影响管线 ABI 对账 → 单次 `device_wait_idle` → 原子换管线。
#[expect(
    clippy::too_many_arguments,
    reason = "集中编排单批热重载所需的编译、校验与 GPU 重建句柄，拆参数束徒增样板"
)]
fn execute_reload_batch(
    ctx: &Context,
    layouts: &SetLayouts,
    reloader: &mut ShaderHotReloader,
    gpu_packs: &mut CoreRenderPacksMut<'_>,
    feature_host: &mut RenderFeatureHost,
    state: &mut ShaderReloadState,
    trigger: ShaderReloadTrigger,
    stems: Vec<String>,
    changed_files: Vec<String>,
) {
    let started = Instant::now();
    let force_recompile = trigger == ShaderReloadTrigger::Manual;

    let mut targets: Vec<(String, PathBuf)> = Vec::with_capacity(stems.len());
    for stem in &stems {
        let Some(entry_path) = reloader.graph.entry_path(stem).map(PathBuf::from) else {
            let msg = format!("着色器入口 `{stem}` 不在当前目录索引中，已保留旧管线继续渲染");
            error!("[shader-reload] {msg}");
            state.record_failure(
                trigger,
                elapsed_ms(started),
                stems,
                changed_files,
                msg,
                false,
            );
            return;
        };
        targets.push((stem.clone(), entry_path));
    }

    // 1. CPU 侧并行重编 + 跨端布局守卫 + naga 校验 + spirv-val 补丁 + 同步刷新磁盘缓存（尚未触碰 GPU）
    let compiled_results = compile_reload_targets(
        &targets,
        reloader.graph.common_dir(),
        reloader.cache_dir.as_deref(),
        reloader.val_exe.as_deref(),
        force_recompile,
    );

    let mut compiled_map: HashMap<String, RuntimeShader> = HashMap::with_capacity(stems.len());
    let mut updated_imports: Vec<(String, Vec<String>)> = Vec::with_capacity(stems.len());
    for (stem, res) in compiled_results {
        match res {
            Ok(loaded) => {
                updated_imports.push((stem.clone(), loaded.imports));
                compiled_map.insert(stem, RuntimeShader::from_compiled(loaded.compiled));
            }
            Err(err) => {
                let requires_restart =
                    matches!(err, ShaderCompileError::HostLayoutViolation { .. });
                let msg = if requires_restart {
                    format!("{err}（宿主结构体布局已变化，热重载已拦截并保留旧管线，请重启程序生效）")
                } else {
                    format!("{err}（已保留旧管线继续稳定渲染）")
                };
                error!("[shader-reload] 重编 `{stem}` 失败：{msg}");
                state.record_failure(
                    trigger,
                    elapsed_ms(started),
                    stems,
                    changed_files,
                    msg,
                    requires_restart,
                );
                return;
            }
        }
    }

    // 2. 用新反射 ABI 对所有受影响管线跑完整 PipelineDesc::check_with() 对账
    if let Err(abi_errors) =
        ShaderDependencyGraph::validate_reloaded_abi(ALL_PIPELINES, &compiled_map)
    {
        let msg = abi_errors.join("\n");
        error!("[shader-reload] 接口对账未通过，已保留旧管线：\n{msg}");
        state.record_failure(
            trigger,
            elapsed_ms(started),
            stems,
            changed_files,
            msg,
            true,
        );
        return;
    }

    // 3. 准备候选着色器库并同步刷新公共片段反向依赖边
    for (stem, imports) in updated_imports {
        reloader.graph.refresh_entry_imports(&stem, imports);
    }
    let dirty_set: HashSet<String> = compiled_map.keys().cloned().collect();
    let mut candidate_library = reloader.library.clone();
    candidate_library.extend_from(compiled_map.into_values());

    // 4. 帧边界唯一一次全设备排空：确保在飞帧已退出，旧管线句柄随后可安全销毁
    // # Safety: `ctx.device` 在主线程存活期内有效。
    if let Err(err) = unsafe { ctx.device.device_wait_idle() } {
        let msg = format!("热重载排空 GPU 失败（{err}），已保留旧管线");
        error!("[shader-reload] {msg}");
        state.record_failure(
            trigger,
            elapsed_ms(started),
            stems,
            changed_files,
            msg,
            false,
        );
        return;
    }

    // 5. 按统一生命周期契约重建全部受影响的核心包与扩展通道管线并在排空态安全替换销毁旧句柄
    let mut rebuilt_labels = Vec::new();
    let reload_result = {
        let mut pipe_reloader =
            PipelineReloader::new(ctx, layouts, &candidate_library, &dirty_set, &mut rebuilt_labels);
        gpu_packs
            .as_borrow_mut()
            .reload_all_pipelines_idle(&mut pipe_reloader)
            .and_then(|()| feature_host.reload_all_pipelines_idle(&mut pipe_reloader))
    };
    match reload_result {
        Ok(()) => {
            reloader.library = candidate_library;
            reloader.overridden.extend(dirty_set);
            let rebuilt: Vec<String> = rebuilt_labels.into_iter().map(str::to_owned).collect();
            let ms = elapsed_ms(started);
            let overridden: Vec<String> = reloader.overridden.iter().cloned().collect();
            info!(
                "[shader-reload] 热重载成功（{}，{ms:.1} ms）：重编 {} 个着色器 [{}]，重建 {} 条管线 [{}]",
                trigger.label_zh(),
                stems.len(),
                stems.join(", "),
                rebuilt.len(),
                rebuilt.join(", ")
            );
            state.record_success(trigger, ms, stems, rebuilt, changed_files, overridden);
        }
        Err(err) => {
            let msg = format!("重建 Vulkan 管线失败（{err}），受影响旧管线已尽量保持原状");
            error!("[shader-reload] {msg}");
            state.record_failure(
                trigger,
                elapsed_ms(started),
                stems,
                changed_files,
                msg,
                false,
            );
        }
    }
}

type ReloadCompileItem = (String, std::result::Result<LoadedShader, ShaderCompileError>);

/// 批量重编多个入口（>1 个时自动走多核并行，提升全量手动重载与公共片段重载速度）。
fn compile_reload_targets(
    targets: &[(String, PathBuf)],
    common_dir: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
    val_exe: Option<&std::path::Path>,
    force_recompile: bool,
) -> Vec<ReloadCompileItem> {
    let compile_one = |(stem, path): &(String, PathBuf)| {
        let res = if force_recompile {
            compile_entry_and_cache(path, common_dir, stem, cache_dir, val_exe)
        } else {
            load_or_compile_entry(path, common_dir, stem, cache_dir, val_exe)
        };
        (stem.clone(), res)
    };
    if targets.len() <= 1 {
        return targets.iter().map(compile_one).collect();
    }
    let worker_count = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 16)
        .min(targets.len());
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let mut slots: Vec<Option<ReloadCompileItem>> = (0..targets.len()).map(|_| None).collect();
    let chunks: Vec<Vec<(usize, ReloadCompileItem)>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(worker_count);
            for _ in 0..worker_count {
                handles.push(scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let idx = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= targets.len() {
                            break;
                        }
                        local.push((idx, compile_one(&targets[idx])));
                    }
                    local
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });
    for chunk in chunks {
        for (idx, item) in chunk {
            slots[idx] = Some(item);
        }
    }
    slots
        .into_iter()
        .enumerate()
        .map(|(idx, slot)| {
            slot.unwrap_or_else(|| {
                let stem = targets[idx].0.clone();
                (
                    stem.clone(),
                    Err(ShaderCompileError::SpvWrite {
                        stem,
                        message: "并行热重载线程意外中止".to_owned(),
                    }),
                )
            })
        })
        .collect()
}

/// 将手动触发请求的目标清单（可为空=全量，也可填入口 stem 或公共片段名）解析为去重入口列表。
fn resolve_manual_targets(
    graph: &ShaderDependencyGraph,
    targets: Option<Vec<String>>,
) -> (Vec<String>, Vec<String>) {
    let Some(raw_targets) = targets else {
        let all = graph.all_stems();
        return (all, vec!["<all>".to_owned()]);
    };
    if raw_targets.is_empty() {
        let all = graph.all_stems();
        return (all, vec!["<all>".to_owned()]);
    }
    let mut resolved = BTreeSet::new();
    for raw in &raw_targets {
        let normalized = raw.trim().replace('\\', "/");
        let no_ext = normalized.strip_suffix(".wgsl").unwrap_or(&normalized);
        let stem = no_ext.rsplit('/').next().unwrap_or(no_ext);
        if graph.entry_path(stem).is_some() {
            resolved.insert(stem.to_owned());
            continue;
        }
        let common_query = no_ext
            .split_once("common/")
            .map_or(no_ext, |(_, tail)| tail);
        let deps = graph.common_dependents_matching(common_query);
        if !deps.is_empty() {
            for dep in deps {
                resolved.insert(dep);
            }
        } else if common_query != stem {
            for dep in graph.common_dependents_matching(stem) {
                resolved.insert(dep);
            }
        }
    }
    (resolved.into_iter().collect(), raw_targets)
}

fn format_changed_paths(paths: &[PathBuf], base: &std::path::Path) -> Vec<String> {
    paths
        .iter()
        .map(|p| {
            p.strip_prefix(base)
                .unwrap_or(p)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect()
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn resolve_manual_targets_supports_all_entry_and_common_names() {
        let shaders_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let graph = ShaderDependencyGraph::scan(&shaders_dir).expect("扫描仓库着色器");

        // None → 全量入口
        let (all, labels) = resolve_manual_targets(&graph, None);
        assert_eq!(all.len(), graph.entry_count());
        assert_eq!(labels, vec!["<all>"]);

        // 业务入口（带/不带 .wgsl 后缀）
        let (single, _) =
            resolve_manual_targets(&graph, Some(vec!["present_tonemap.wgsl".to_owned()]));
        assert_eq!(single, vec!["present_tonemap"]);

        // 公共片段名（支持短名和子目录路径）→ 展开到全部依赖入口
        let (from_common, _) =
            resolve_manual_targets(&graph, Some(vec!["tonemap_shared".to_owned()]));
        assert!(from_common.iter().any(|s| s == "present_tonemap"));
        let (from_common_subpath, _) = resolve_manual_targets(
            &graph,
            Some(vec!["common/post/tonemap_shared.wgsl".to_owned()]),
        );
        assert!(from_common_subpath.iter().any(|s| s == "present_tonemap"));

        // 不存在的名字 → 空列表（调用方回报错）
        let (missing, _) =
            resolve_manual_targets(&graph, Some(vec!["no_such_shader_xyz".to_owned()]));
        assert!(missing.is_empty());
    }
}

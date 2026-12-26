//! 着色器反向依赖表：维护「公共片段（`common/<name>.wgsl`）→ 全部直接/间接引用入口
//! `stem` → 受影响管线清单」，支持文件修改后精准定位要重编和重建的最小集合。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ash_shader_compiler::{
    discover_shader_entries, expand_imports, LoadedShaderDir, ShaderCompileError,
};

use super::pipeline_layout::PipelineDesc;
use super::shader_library::RuntimeShader;

/// 外部 `shaders/` 目录的入口索引与公共片段反向依赖图。
#[derive(Clone, Debug, Default)]
pub struct ShaderDependencyGraph {
    shaders_dir: PathBuf,
    common_dir: PathBuf,
    /// 入口 `stem` → 磁盘 `.wgsl` 路径。
    entry_paths: HashMap<String, PathBuf>,
    /// 入口 `stem` → 直接/间接引用的公共片段名集合（不含 `.wgsl`）。
    entry_imports: HashMap<String, Vec<String>>,
    /// 公共片段名 → 所有直接/间接引用它的入口 `stem`（已排序去重）。
    common_dependents: HashMap<String, Vec<String>>,
}

impl ShaderDependencyGraph {
    /// 扫描指定 `shaders_dir`，展开所有入口的 `// #import` 构建完整反向依赖表。
    ///
    /// 坑：单入口若存在非法 `#import` 时跳过其反向边并留给重编阶段报错，不让单个坏文件阻断整目录监听启动。
    pub fn scan(shaders_dir: &Path) -> Result<Self, ShaderCompileError> {
        let common_dir = shaders_dir.join("common");
        let entries = discover_shader_entries(shaders_dir)?;
        let mut graph = Self {
            shaders_dir: shaders_dir.to_path_buf(),
            common_dir: common_dir.clone(),
            entry_paths: HashMap::with_capacity(entries.len()),
            entry_imports: HashMap::with_capacity(entries.len()),
            common_dependents: HashMap::new(),
        };
        for entry in entries {
            let imports = expand_imports(&entry.path, &common_dir)
                .map(|expanded| expanded.imports)
                .unwrap_or_default();
            graph.entry_paths.insert(entry.stem.clone(), entry.path);
            graph.entry_imports.insert(entry.stem, imports);
        }
        graph.rebuild_reverse_index();
        Ok(graph)
    }

    /// 直接由已完成的目录加载结果构建反向依赖图，免去启动期二次磁盘扫描与展开。
    #[must_use]
    pub fn from_loaded(shaders_dir: &Path, loaded: &LoadedShaderDir) -> Self {
        let common_dir = shaders_dir.join("common");
        let mut graph = Self {
            shaders_dir: shaders_dir.to_path_buf(),
            common_dir,
            entry_paths: HashMap::with_capacity(loaded.shaders.len()),
            entry_imports: HashMap::with_capacity(loaded.shaders.len()),
            common_dependents: HashMap::new(),
        };
        for item in &loaded.shaders {
            graph
                .entry_paths
                .insert(item.stem.clone(), item.path.clone());
            graph
                .entry_imports
                .insert(item.stem.clone(), item.imports.clone());
        }
        graph.rebuild_reverse_index();
        graph
    }

    #[must_use]
    pub fn shaders_dir(&self) -> &Path {
        &self.shaders_dir
    }

    #[must_use]
    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.entry_paths.len()
    }

    #[must_use]
    pub fn common_count(&self) -> usize {
        self.common_dependents.len()
    }

    #[must_use]
    pub fn entry_path(&self, stem: &str) -> Option<&Path> {
        self.entry_paths.get(stem).map(PathBuf::as_path)
    }

    #[must_use]
    pub fn all_stems(&self) -> Vec<String> {
        let mut stems: Vec<String> = self.entry_paths.keys().cloned().collect();
        stems.sort();
        stems
    }

    /// 某公共片段被哪些入口着色器直接或间接引用（按规范路径键精确查找，如 `post/tonemap_shared`）。
    #[must_use]
    pub fn common_dependents(&self, fragment: &str) -> &[String] {
        self.common_dependents
            .get(fragment)
            .map_or(&[], Vec::as_slice)
    }

    /// 按规范路径键（如 `post/tonemap_shared`）或末段短名（如 `tonemap_shared`）查找引用它的全部入口。
    #[must_use]
    pub fn common_dependents_matching(&self, query: &str) -> Vec<String> {
        if let Some(exact) = self.common_dependents.get(query) {
            return exact.clone();
        }
        let mut out = BTreeSet::new();
        for (key, stems) in &self.common_dependents {
            if key.rsplit('/').next() == Some(query) {
                for stem in stems {
                    out.insert(stem.clone());
                }
            }
        }
        out.into_iter().collect()
    }

    /// 某入口成功重编展开后刷新它的导入列表，并同步更新公共片段反向依赖表。
    pub fn refresh_entry_imports(&mut self, stem: &str, imports: Vec<String>) {
        if self.entry_imports.get(stem) == Some(&imports) {
            return;
        }
        self.entry_imports.insert(stem.to_owned(), imports);
        self.rebuild_reverse_index();
    }

    /// 把一组变更的文件路径解析成需要重编的入口 `stem` 集合（已排序去重）。
    ///
    /// - 改的是 `shaders/common/<subpath>.wgsl`：展开到所有直接或间接引用 `<subpath>` 的入口；
    /// - 改的是某个业务入口 `.wgsl`：直接映射为该入口的 `stem`；
    /// - 非 `.wgsl` 文件（如 `.png` LUT 或编辑器临时交换文件）自动忽略。
    #[must_use]
    pub fn affected_stems_for_paths(&self, paths: &[PathBuf]) -> Vec<String> {
        let mut out = BTreeSet::new();
        for path in paths {
            if path.extension().and_then(|e| e.to_str()) != Some("wgsl") {
                continue;
            }
            if let Some(frag_key) = common_fragment_key(path, &self.common_dir) {
                for dep in self.common_dependents(&frag_key) {
                    out.insert(dep.clone());
                }
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if self.entry_paths.contains_key(stem) {
                out.insert(stem.to_owned());
            }
        }
        out.into_iter().collect()
    }

    /// 查出一组入口 `stem` 对应的所有已登记管线配方（供重载前全量 ABI 对账与日志展示）。
    #[must_use]
    pub fn affected_pipelines(
        pipelines: &[&'static PipelineDesc],
        stems: &HashSet<String>,
    ) -> Vec<&'static PipelineDesc> {
        pipelines
            .iter()
            .copied()
            .filter(|desc| stems.contains(desc.shader))
            .collect()
    }

    /// 用新编译好的运行期着色器对所有受影响管线跑完整 `PipelineDesc::check_with()` 对账。
    ///
    /// 任一入口缺失、binding 类型/槽位/阶段变化、push 范围超界或颜色输出数变化都会被拦下，
    /// 返回清晰中文错误并附带重启提示，不碰任何已有 Vulkan 管线。
    pub fn validate_reloaded_abi(
        pipelines: &[&'static PipelineDesc],
        compiled: &HashMap<String, RuntimeShader>,
    ) -> Result<Vec<&'static str>, Vec<String>> {
        let stems: HashSet<String> = compiled.keys().cloned().collect();
        let affected = Self::affected_pipelines(pipelines, &stems);
        let mut errors = Vec::new();
        let mut labels = Vec::with_capacity(affected.len());
        for desc in affected {
            labels.push(desc.label);
            if let Some(runtime) = compiled.get(desc.shader)
                && let Err(err) = desc.check_with(runtime)
            {
                errors.push(format!("{err}（热重载不支持修改绑定/入口/push 接口，请重启程序生效）"));
            }
        }
        if errors.is_empty() {
            Ok(labels)
        } else {
            Err(errors)
        }
    }

    fn rebuild_reverse_index(&mut self) {
        let mut map: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (stem, imports) in &self.entry_imports {
            for frag in imports {
                map.entry(frag.clone()).or_default().insert(stem.clone());
            }
        }
        self.common_dependents = map
            .into_iter()
            .map(|(frag, stems)| (frag, stems.into_iter().collect()))
            .collect();
    }
}

/// 若路径位于 `common_dir` 下，返回其相对于 `common_dir` 的规范片段键（`/` 分隔、去 `.wgsl` 后缀，
/// 如 `post/tonemap_shared`）；同时兼容规范化绝对路径、相对路径及未规范化盘符路径。
fn common_fragment_key(path: &Path, common_dir: &Path) -> Option<String> {
    let rel = if let Ok(r) = path.strip_prefix(common_dir) {
        r.to_path_buf()
    } else if let (Ok(p), Ok(c)) = (std::fs::canonicalize(path), std::fs::canonicalize(common_dir)) {
        // 两者均已规范化仍不共享 `common_dir` 前缀：明确不是公共片段，禁止回退扫组件误判
        p.strip_prefix(&c).ok()?.to_path_buf()
    } else {
        // 兜底：当路径尚未在磁盘规范化时，查找路径组件中的 `common` 目录
        let mut seen_common = false;
        let mut tail = PathBuf::new();
        for comp in path.components() {
            if seen_common {
                tail.push(comp);
            } else if comp.as_os_str() == "common" {
                seen_common = true;
            }
        }
        if !seen_common || tail.as_os_str().is_empty() {
            return None;
        }
        tail
    };
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let stripped = rel_str.strip_suffix(".wgsl")?;
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash_shader_compiler::compile_wgsl;

    #[test]
    fn scans_repo_shaders_and_resolves_common_reverse_dependencies() {
        let shaders_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders");
        let graph = ShaderDependencyGraph::scan(&shaders_dir).expect("扫描仓库着色器目录");
        assert!(graph.entry_count() >= 50);
        assert!(graph.common_count() >= 10);

        // post/tonemap_shared 被 present_tonemap 引用（完整路径键与短名查找都应命中）
        let tonemap_deps = graph.common_dependents("post/tonemap_shared");
        assert!(
            tonemap_deps.iter().any(|s| s == "present_tonemap"),
            "post/tonemap_shared 应映射到 present_tonemap，实际：{tonemap_deps:?}"
        );
        assert!(
            graph
                .common_dependents_matching("tonemap_shared")
                .iter()
                .any(|s| s == "present_tonemap"),
            "短名 tonemap_shared 也应匹配到 present_tonemap"
        );
        // 路径解析：修改 common/post/tonemap_shared.wgsl 命中 present_tonemap
        let affected = graph.affected_stems_for_paths(&[
            shaders_dir
                .join("common")
                .join("post")
                .join("tonemap_shared.wgsl"),
            shaders_dir.join("post").join("smaa").join("_smaa_area_lut.png"),
        ]);
        assert!(affected.iter().any(|s| s == "present_tonemap"));

        // 对应管线表应覆盖 present_tonemap 管线
        let stem_set: HashSet<String> = affected.into_iter().collect();
        let pipelines = ShaderDependencyGraph::affected_pipelines(&[&TEST_TONEMAP_DESC], &stem_set);
        assert!(pipelines.iter().any(|p| p.label == "present_tonemap"));

        // 真实存在于磁盘但不在 common_dir 下的文件即使祖先目录含 "common" 也绝不误判为公共片段
        let tmp_root = std::env::temp_dir().join("ash_dep_graph_common_test");
        let fake_common = tmp_root.join("common").join("entry.wgsl");
        let _ = std::fs::create_dir_all(fake_common.parent().unwrap());
        std::fs::write(&fake_common, "// dummy").expect("写临时测试文件");
        assert_eq!(common_fragment_key(&fake_common, graph.common_dir()), None);
        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    static TEST_TONEMAP_DESC: PipelineDesc = PipelineDesc {
        label: "present_tonemap",
        shader: "present_tonemap",
        entries: &[c"vs_main", c"fs_main"],
        sets: &[],
        push: None,
        color_formats: &[ash::vk::Format::R8G8B8A8_SRGB],
        depth_format: None,
    };

    #[test]
    fn validate_reloaded_abi_accepts_valid_and_rejects_interface_breaks() {
        let valid_wgsl = r#"
@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0);
}
"#;
        let compiled = compile_wgsl(
            valid_wgsl,
            "present_tonemap.wgsl",
            "present_tonemap",
            None,
            &[],
            None,
        )
        .expect("编译测试着色器");
        let mut valid_map = HashMap::new();
        valid_map.insert(
            "present_tonemap".to_owned(),
            RuntimeShader::from_compiled(compiled),
        );
        let ok_labels =
            ShaderDependencyGraph::validate_reloaded_abi(&[&TEST_TONEMAP_DESC], &valid_map)
                .expect("同接口重编必须通过 ABI 对账");
        assert_eq!(ok_labels, vec!["present_tonemap"]);

        // 2. 破坏接口：塞入不存在的 @group(9) @binding(0)
        let broken_binding_wgsl = r#"
@group(9) @binding(0) var<uniform> extra_bad: vec4<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return extra_bad;
}
"#;
        let broken = compile_wgsl(
            broken_binding_wgsl,
            "present_tonemap.wgsl",
            "present_tonemap",
            None,
            &[],
            None,
        )
        .expect("语法本身合法");
        let mut broken_map = HashMap::new();
        broken_map.insert(
            "present_tonemap".to_owned(),
            RuntimeShader::from_compiled(broken),
        );
        let errs = ShaderDependencyGraph::validate_reloaded_abi(&[&TEST_TONEMAP_DESC], &broken_map)
            .expect_err("破坏 binding ABI 必须被拒");
        assert!(
            errs.iter().any(|e| e.contains("@group(9)") && e.contains("重启")),
            "错误信息应点明越界 group 并提示重启，实际：{errs:#?}"
        );

        // 3. 破坏入口名：把 fs_main 改名为 fs_wrong
        let missing_entry_wgsl = r#"
@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_wrong() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0);
}
"#;
        let broken_entry = compile_wgsl(
            missing_entry_wgsl,
            "present_tonemap.wgsl",
            "present_tonemap",
            None,
            &[],
            None,
        )
        .expect("语法合法");
        let mut entry_map = HashMap::new();
        entry_map.insert(
            "present_tonemap".to_owned(),
            RuntimeShader::from_compiled(broken_entry),
        );
        let errs = ShaderDependencyGraph::validate_reloaded_abi(&[&TEST_TONEMAP_DESC], &entry_map)
            .expect_err("缺失入口必须被拒");
        assert!(
            errs.iter().any(|e| e.contains("没有入口 fs_main")),
            "错误信息应点明缺入口，实际：{errs:#?}"
        );
    }
}

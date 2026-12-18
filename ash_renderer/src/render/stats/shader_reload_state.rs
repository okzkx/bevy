//! 着色器热重载的纯数据运行态账面与手动触发队列（零 Vulkan/驱动层依赖，
//! 供调试面板与 BRP 只读查询或提交重载请求，由驱动层 `reload_shaders` 帧边界消费）。

use bevy::prelude::Resource;

/// 着色器外部资产与热重载的当前工作模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShaderReloadMode {
    /// 正在监听外部 `shaders/` 目录，保存 `.wgsl` 自动重编重建管线。
    Watching,
    /// 已从外部 `shaders/` 目录加载着色器，但文件监听启动失败，仅支持手动重载。
    ManualOnly,
    /// 尚未完成启动期着色器加载或加载失败。
    #[default]
    Unavailable,
}

impl ShaderReloadMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::ManualOnly => "manual_only",
            Self::Unavailable => "unavailable",
        }
    }

    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Watching => "监听中",
            Self::ManualOnly => "仅手动重载",
            Self::Unavailable => "未就绪",
        }
    }
}

/// 触发本次热重载的来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderReloadTrigger {
    /// 文件监听防抖触发。
    FileWatch,
    /// 调试面板按钮或 BRP 手动触发。
    Manual,
}

impl ShaderReloadTrigger {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileWatch => "file_watch",
            Self::Manual => "manual",
        }
    }

    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::FileWatch => "保存自动触发",
            Self::Manual => "手动触发",
        }
    }
}

/// 最近一次热重载尝试的完整结果摘要。
#[derive(Clone, Debug)]
pub struct ShaderReloadRecord {
    /// 递增序号（每次尝试成功或失败均 +1）。
    pub generation: u64,
    pub trigger: ShaderReloadTrigger,
    pub ok: bool,
    pub elapsed_ms: f64,
    /// 本次参与重编的入口着色器 stem 清单。
    pub stems: Vec<String>,
    /// 本次成功重建的管线标签清单。
    pub rebuilt_pipelines: Vec<String>,
    /// 触发本次重载的文件或目标名。
    pub changed_files: Vec<String>,
    /// 失败时的清晰错误摘要（成功为 `None`）。
    pub error: Option<String>,
    /// 是否因接口（入口/绑定/push/结构体布局）变动被拦下、需要重启生效。
    pub requires_restart: bool,
}

/// 面板按钮或 BRP 排入的手动重载请求。
#[derive(Clone, Debug)]
pub struct ShaderReloadRequest {
    /// `None` 表示全量重编当前目录下全部入口；`Some(list)` 支持入口 stem 或公共片段名。
    pub targets: Option<Vec<String>>,
    pub trigger: ShaderReloadTrigger,
}

/// 着色器热重载的全局状态资源（由驱动层维护，界面与 BRP 只读/入队）。
#[derive(Resource, Debug, Default)]
pub struct ShaderReloadState {
    pub mode: ShaderReloadMode,
    pub shaders_dir: Option<String>,
    pub cache_dir: Option<String>,
    pub fallback_reason: Option<String>,
    pub entry_count: usize,
    pub common_count: usize,
    pub spirv_val_available: bool,
    pub startup_load_ms: f64,
    pub startup_cache_hits: usize,
    pub startup_compiled_count: usize,
    pub overridden_stems: Vec<String>,
    pub success_count: u64,
    pub failure_count: u64,
    pub generation: u64,
    pub last: Option<ShaderReloadRecord>,
    pending_requests: Vec<ShaderReloadRequest>,
}

impl ShaderReloadState {
    /// 登记为外部目录加载就绪（`watching = true` 为自动监听，`false` 为仅手动触发）。
    #[expect(
        clippy::too_many_arguments,
        reason = "启动期一次性同步外部着色器目录、缓存目录、数量与冷热加载统计"
    )]
    pub fn set_external_ready(
        &mut self,
        shaders_dir: String,
        cache_dir: Option<String>,
        entry_count: usize,
        common_count: usize,
        spirv_val_available: bool,
        watching: bool,
        startup_load_ms: f64,
        startup_cache_hits: usize,
        startup_compiled_count: usize,
    ) {
        self.mode = if watching {
            ShaderReloadMode::Watching
        } else {
            ShaderReloadMode::ManualOnly
        };
        self.shaders_dir = Some(shaders_dir);
        self.cache_dir = cache_dir;
        self.fallback_reason = None;
        self.entry_count = entry_count;
        self.common_count = common_count;
        self.spirv_val_available = spirv_val_available;
        self.startup_load_ms = startup_load_ms;
        self.startup_cache_hits = startup_cache_hits;
        self.startup_compiled_count = startup_compiled_count;
    }

    /// 登记为监听模式就绪（测试与简写辅助）。
    #[cfg(test)]
    pub fn set_watching(
        &mut self,
        shaders_dir: String,
        entry_count: usize,
        common_count: usize,
        spirv_val_available: bool,
    ) {
        self.set_external_ready(
            shaders_dir,
            None,
            entry_count,
            common_count,
            spirv_val_available,
            true,
            0.0,
            entry_count,
            0,
        );
    }

    /// 登记外部着色器未就绪原因。
    pub fn set_unavailable(&mut self, reason: String) {
        self.mode = ShaderReloadMode::Unavailable;
        self.shaders_dir = None;
        self.cache_dir = None;
        self.fallback_reason = Some(reason);
        self.entry_count = 0;
        self.common_count = 0;
        self.spirv_val_available = false;
        self.startup_load_ms = 0.0;
        self.startup_cache_hits = 0;
        self.startup_compiled_count = 0;
    }

    /// 排入一次手动重载请求（`targets = None` 表示全量重载）。
    pub fn request_manual(&mut self, targets: Option<Vec<String>>) {
        self.pending_requests.push(ShaderReloadRequest {
            targets,
            trigger: ShaderReloadTrigger::Manual,
        });
    }

    /// 取出全部待处理的手动请求（供驱动层帧边界系统消费）。
    pub fn take_pending_requests(&mut self) -> Vec<ShaderReloadRequest> {
        std::mem::take(&mut self.pending_requests)
    }

    #[must_use]
    pub fn has_pending_requests(&self) -> bool {
        !self.pending_requests.is_empty()
    }

    /// 落账一次成功的重载结果。
    pub fn record_success(
        &mut self,
        trigger: ShaderReloadTrigger,
        elapsed_ms: f64,
        stems: Vec<String>,
        rebuilt_pipelines: Vec<String>,
        changed_files: Vec<String>,
        overridden_stems: Vec<String>,
    ) {
        self.generation += 1;
        self.success_count += 1;
        self.overridden_stems = overridden_stems;
        self.last = Some(ShaderReloadRecord {
            generation: self.generation,
            trigger,
            ok: true,
            elapsed_ms,
            stems,
            rebuilt_pipelines,
            changed_files,
            error: None,
            requires_restart: false,
        });
    }

    /// 落账一次失败的重载结果（保留原有覆盖表与旧管线不动）。
    pub fn record_failure(
        &mut self,
        trigger: ShaderReloadTrigger,
        elapsed_ms: f64,
        stems: Vec<String>,
        changed_files: Vec<String>,
        error: String,
        requires_restart: bool,
    ) {
        self.generation += 1;
        self.failure_count += 1;
        self.last = Some(ShaderReloadRecord {
            generation: self.generation,
            trigger,
            ok: false,
            elapsed_ms,
            stems,
            rebuilt_pipelines: Vec::new(),
            changed_files,
            error: Some(error),
            requires_restart,
        });
    }
}

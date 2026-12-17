//! IBL 描述符集布局声明与 RAII 池/集封装（任意建期失败零句柄泄漏）。

use ash::{vk, Device};

use crate::common::error::{Result, VulkanError};
use crate::render::core::binding::descriptor_writer::DescriptorWriter;
use crate::render::core::binding::set_layout::{
    merged_pool_sizes, stages, BindingDesc, DescKind, DescSet, SetLayout, SetLayoutDesc, SetLayouts,
};
use crate::render::core::device::context::MAX_FRAMES_IN_FLIGHT;
use crate::render::resident::tables::frame_uniform_table::{FrameUniformTable, FRAME_UBO_SIZE};

use super::targets::{
    IblTargets, IBL_CUBE_MIPS, IBL_PROBE_BUFFER_SIZE, IBL_SH_BUFFER_SIZE, IBL_STATS_BUFFER_SIZE,
    PARTIAL_BUFFER_SIZE, RADIANCE_BUFFER_SIZE,
};

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;

// ===== 描述符集布局声明 =====

/// 捕获：b0 = mip0 的 2D-array storage 视图（6 层），b1 = 帧 UBO（天空参数/海拔）。
pub(crate) static IBL_CAPTURE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_capture",
    &[
        BindingDesc::new(0, DescKind::StorageImage, CS),
        BindingDesc::new(1, DescKind::UniformBuffer, CS),
    ],
);

/// SH 投影：b0 = mip0 cube 采样、b1 = 采样器、b2 = radiance 缓存、b3 = partial 表。
pub(crate) static IBL_SH_PROJECT_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_sh_project",
    &[
        BindingDesc::new(0, DescKind::SampledImage, CS),
        BindingDesc::new(1, DescKind::Sampler, CS),
        BindingDesc::new(2, DescKind::StorageBuffer, CS),
        BindingDesc::new(3, DescKind::StorageBuffer, CS),
    ],
);

/// SH 归约：b0 = partial 表、b1 = SH 缓冲。
pub(crate) static IBL_SH_REDUCE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_sh_reduce",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, CS),
        BindingDesc::new(1, DescKind::StorageBuffer, CS),
    ],
);

/// SH 自检：b0 = radiance 缓存、b1 = SH 缓冲、b2 = stats。
pub(crate) static IBL_SH_CHECK_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_sh_check",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, CS),
        BindingDesc::new(1, DescKind::StorageBuffer, CS),
        BindingDesc::new(2, DescKind::StorageBuffer, CS),
    ],
);

/// GlobalProbe 投影：b0 = mip0 cube 采样、b1 = 采样器、b2 = 16 桶 buffer。
pub(crate) static IBL_GLOBAL_PROBE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_global_probe",
    &[
        BindingDesc::new(0, DescKind::SampledImage, CS),
        BindingDesc::new(1, DescKind::Sampler, CS),
        BindingDesc::new(2, DescKind::StorageBuffer, CS),
    ],
);

/// 预滤波：b0 = mip0 cube 采样、b1 = 采样器、b2 = 目标 mip 的 2D-array storage 视图。
pub(crate) static IBL_PREFILTER_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_prefilter",
    &[
        BindingDesc::new(0, DescKind::SampledImage, CS),
        BindingDesc::new(1, DescKind::Sampler, CS),
        BindingDesc::new(2, DescKind::StorageImage, CS),
    ],
);

/// DFG LUT 生成：b0 = 目标 2D storage。
pub(crate) static IBL_DFG_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl_dfg",
    &[BindingDesc::new(0, DescKind::StorageImage, CS)],
);

/// 合成/透明前向读的 IBL 集（两条管线的 group 4）：b0 = 预滤波 cube（全 mip）、
/// b1 = 采样器（cube 与 LUT 共用）、b2 = DFG LUT、b3 = SH 系数（9×vec4）、
/// b4 = GlobalProbe 16 桶（16×4 vec4 = 1KB）。
///
/// b0/b1 与 b3/b4 的可见阶段含 COMPUTE：estimation 天空未命中直接采环境 cubemap，
/// 播种（patch_alloc）读 SH/桶系数当种子基线；b2 仍仅片元可见。
pub(crate) static IBL_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl",
    &[
        BindingDesc::new(0, DescKind::SampledImage, stages(&[FS, CS])),
        BindingDesc::new(1, DescKind::Sampler, stages(&[FS, CS])),
        BindingDesc::new(2, DescKind::SampledImage, FS),
        BindingDesc::new(3, DescKind::StorageBuffer, stages(&[FS, CS])),
        BindingDesc::new(4, DescKind::StorageBuffer, stages(&[FS, CS])),
    ],
);

// ===== RAII 句柄封装 =====

/// 独占 `vk::DescriptorSetLayout` RAII 包装：Drop 自动销毁，杜绝半建泄漏。
struct OwnedSetLayout {
    device: Device,
    raw: vk::DescriptorSetLayout,
}

impl OwnedSetLayout {
    fn create(device: &Device, desc: &SetLayoutDesc) -> Result<Self> {
        let raw = desc.create(device)?;
        Ok(Self {
            device: device.clone(),
            raw,
        })
    }

    fn raw(&self) -> vk::DescriptorSetLayout {
        self.raw
    }
}

impl Drop for OwnedSetLayout {
    fn drop(&mut self) {
        unsafe { self.device.destroy_descriptor_set_layout(self.raw, None) };
    }
}

/// 独占 `vk::DescriptorPool` RAII 包装：Drop 自动销毁池及池内全部集。
struct OwnedDescriptorPool {
    device: Device,
    raw: vk::DescriptorPool,
}

impl OwnedDescriptorPool {
    fn create(device: &Device, max_sets: u32, sizes: &[vk::DescriptorPoolSize]) -> Result<Self> {
        let raw = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(max_sets)
                    .pool_sizes(sizes),
                None,
            )
        }?;
        Ok(Self {
            device: device.clone(),
            raw,
        })
    }

    fn allocate(
        &self,
        layout: vk::DescriptorSetLayout,
        count: usize,
    ) -> Result<Vec<vk::DescriptorSet>> {
        let layouts = vec![layout; count];
        unsafe {
            self.device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(self.raw)
                        .set_layouts(&layouts),
                )
                .map_err(VulkanError::from)
        }
    }
}

impl Drop for OwnedDescriptorPool {
    fn drop(&mut self) {
        unsafe { self.device.destroy_descriptor_pool(self.raw, None) };
    }
}

/// IBL 全部 8 个描述符集布局（7 个内部烘焙布局 + 1 个对外帧采样布局）。
pub(crate) struct IblLayouts {
    capture: OwnedSetLayout,
    project: OwnedSetLayout,
    reduce: OwnedSetLayout,
    check: OwnedSetLayout,
    probe: OwnedSetLayout,
    prefilter: OwnedSetLayout,
    dfg: OwnedSetLayout,
    frame: OwnedSetLayout,
}

impl IblLayouts {
    pub(crate) fn new(device: &Device) -> Result<Self> {
        Ok(Self {
            capture: OwnedSetLayout::create(device, &IBL_CAPTURE_SET_DESC)?,
            project: OwnedSetLayout::create(device, &IBL_SH_PROJECT_SET_DESC)?,
            reduce: OwnedSetLayout::create(device, &IBL_SH_REDUCE_SET_DESC)?,
            check: OwnedSetLayout::create(device, &IBL_SH_CHECK_SET_DESC)?,
            probe: OwnedSetLayout::create(device, &IBL_GLOBAL_PROBE_SET_DESC)?,
            prefilter: OwnedSetLayout::create(device, &IBL_PREFILTER_SET_DESC)?,
            dfg: OwnedSetLayout::create(device, &IBL_DFG_SET_DESC)?,
            frame: OwnedSetLayout::create(device, &IBL_SET_DESC)?,
        })
    }

    /// 供 `IblPipelines::new` 构造七条内部 compute 管线的临时布局索引。
    pub(crate) fn internal_set_layouts(&self) -> Result<SetLayouts> {
        SetLayouts::new([
            SetLayout::new(&IBL_CAPTURE_SET_DESC, self.capture.raw()),
            SetLayout::new(&IBL_SH_PROJECT_SET_DESC, self.project.raw()),
            SetLayout::new(&IBL_SH_REDUCE_SET_DESC, self.reduce.raw()),
            SetLayout::new(&IBL_SH_CHECK_SET_DESC, self.check.raw()),
            SetLayout::new(&IBL_GLOBAL_PROBE_SET_DESC, self.probe.raw()),
            SetLayout::new(&IBL_PREFILTER_SET_DESC, self.prefilter.raw()),
            SetLayout::new(&IBL_DFG_SET_DESC, self.dfg.raw()),
        ])
    }

    /// 帧集声明的布局（登记给合成/透明前向/反射/GI 管线配方）。
    #[must_use]
    pub(crate) fn frame_set_layout(&self) -> SetLayout {
        SetLayout::new(&IBL_SET_DESC, self.frame.raw())
    }
}

/// IBL 全部描述符池与已写入的描述符集（字段自动 Drop，无需手写析构）。
pub(crate) struct IblDescriptorSets {
    #[expect(dead_code, reason = "RAII 持有即保活：销毁池时连带释放内部描述符集")]
    pool: OwnedDescriptorPool,
    #[expect(dead_code, reason = "RAII 持有即保活：销毁池时连带释放帧采样描述符集")]
    frame_pool: OwnedDescriptorPool,
    pub(crate) capture_sets: Vec<vk::DescriptorSet>,
    pub(crate) project_set: vk::DescriptorSet,
    pub(crate) reduce_set: vk::DescriptorSet,
    pub(crate) check_set: vk::DescriptorSet,
    pub(crate) probe_set: vk::DescriptorSet,
    pub(crate) prefilter_sets: Vec<vk::DescriptorSet>,
    pub(crate) dfg_set: vk::DescriptorSet,
    frame_set: vk::DescriptorSet,
}

impl IblDescriptorSets {
    pub(crate) fn new(
        device: &Device,
        layouts: &IblLayouts,
        targets: &IblTargets,
        frame_uniform_table: &FrameUniformTable,
    ) -> Result<Self> {
        let prefilter_count = IBL_CUBE_MIPS - 1;
        let pool_sizes = merged_pool_sizes(&[
            (&IBL_CAPTURE_SET_DESC, MAX_FRAMES_IN_FLIGHT as u32),
            (&IBL_SH_PROJECT_SET_DESC, 1),
            (&IBL_SH_REDUCE_SET_DESC, 1),
            (&IBL_SH_CHECK_SET_DESC, 1),
            (&IBL_GLOBAL_PROBE_SET_DESC, 1),
            (&IBL_PREFILTER_SET_DESC, prefilter_count),
            (&IBL_DFG_SET_DESC, 1),
        ]);
        let pool = OwnedDescriptorPool::create(
            device,
            MAX_FRAMES_IN_FLIGHT as u32 + 5 + prefilter_count,
            &pool_sizes,
        )?;
        let capture_sets = pool.allocate(layouts.capture.raw(), MAX_FRAMES_IN_FLIGHT)?;
        let project_set = pool.allocate(layouts.project.raw(), 1)?[0];
        let reduce_set = pool.allocate(layouts.reduce.raw(), 1)?[0];
        let check_set = pool.allocate(layouts.check.raw(), 1)?[0];
        let probe_set = pool.allocate(layouts.probe.raw(), 1)?[0];
        let prefilter_sets = pool.allocate(layouts.prefilter.raw(), prefilter_count as usize)?;
        let dfg_set = pool.allocate(layouts.dfg.raw(), 1)?[0];

        // 捕获 set 按帧槽各一份：b1 绑该槽的帧 UBO（天空参数随帧槽轮转）
        for (slot, set) in capture_sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&IBL_CAPTURE_SET_DESC, *set);
            writer
                .image(0, targets.storage_view(0), vk::ImageLayout::GENERAL)
                .buffer(1, frame_uniform_table.ubo_handle(slot), 0, FRAME_UBO_SIZE);
            writer.submit(device)?;
        }
        {
            // 捕获链全程 GENERAL（同图不同子资源：写 mip0、读 mip0、写 mip1..8）
            let mut writer = DescriptorWriter::new(&IBL_SH_PROJECT_SET_DESC, project_set);
            writer
                .image(0, targets.mip0_view(), vk::ImageLayout::GENERAL)
                .sampler(1, targets.sampler())
                .buffer(2, targets.radiance_buffer(), 0, RADIANCE_BUFFER_SIZE)
                .buffer(3, targets.partial_buffer(), 0, PARTIAL_BUFFER_SIZE);
            writer.submit(device)?;
        }
        {
            let mut writer = DescriptorWriter::new(&IBL_SH_REDUCE_SET_DESC, reduce_set);
            writer
                .buffer(0, targets.partial_buffer(), 0, PARTIAL_BUFFER_SIZE)
                .buffer(1, targets.sh_buffer(), 0, IBL_SH_BUFFER_SIZE);
            writer.submit(device)?;
        }
        {
            let mut writer = DescriptorWriter::new(&IBL_SH_CHECK_SET_DESC, check_set);
            writer
                .buffer(0, targets.radiance_buffer(), 0, RADIANCE_BUFFER_SIZE)
                .buffer(1, targets.sh_buffer(), 0, IBL_SH_BUFFER_SIZE)
                .buffer(2, targets.stats_buffer(), 0, IBL_STATS_BUFFER_SIZE);
            writer.submit(device)?;
        }
        {
            let mut writer = DescriptorWriter::new(&IBL_GLOBAL_PROBE_SET_DESC, probe_set);
            writer
                .image(0, targets.mip0_view(), vk::ImageLayout::GENERAL)
                .sampler(1, targets.sampler())
                .buffer(2, targets.probe_buffer(), 0, IBL_PROBE_BUFFER_SIZE);
            writer.submit(device)?;
        }
        for (index, set) in prefilter_sets.iter().enumerate() {
            let mut writer = DescriptorWriter::new(&IBL_PREFILTER_SET_DESC, *set);
            writer
                .image(0, targets.mip0_view(), vk::ImageLayout::GENERAL)
                .sampler(1, targets.sampler())
                .image(2, targets.storage_view(index + 1), vk::ImageLayout::GENERAL);
            writer.submit(device)?;
        }
        {
            let mut writer = DescriptorWriter::new(&IBL_DFG_SET_DESC, dfg_set);
            writer.image(0, targets.dfg_view(), vk::ImageLayout::GENERAL);
            writer.submit(device)?;
        }

        // 帧集（合成/透明前向/反射/GI 绑定）：全链 cube + 采样器 + DFG LUT + SH + GlobalProbe
        let frame_sizes = IBL_SET_DESC.pool_sizes_vec(1);
        let frame_pool = OwnedDescriptorPool::create(device, 1, &frame_sizes)?;
        let frame_set = frame_pool.allocate(layouts.frame.raw(), 1)?[0];
        {
            let mut writer = DescriptorWriter::new(&IBL_SET_DESC, frame_set);
            writer
                .image(
                    0,
                    targets.full_view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .sampler(1, targets.sampler())
                .image(
                    2,
                    targets.dfg_view(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
                .buffer(3, targets.sh_buffer(), 0, IBL_SH_BUFFER_SIZE)
                .buffer(4, targets.probe_buffer(), 0, IBL_PROBE_BUFFER_SIZE);
            writer.submit(device)?;
        }

        Ok(Self {
            pool,
            frame_pool,
            capture_sets,
            project_set,
            reduce_set,
            check_set,
            probe_set,
            prefilter_sets,
            dfg_set,
            frame_set,
        })
    }

    /// 合成/透明前向绑定的 IBL 集（group 4）。
    #[must_use]
    pub(crate) fn frame_set(&self) -> DescSet {
        DescSet::new(&IBL_SET_DESC, self.frame_set)
    }
}

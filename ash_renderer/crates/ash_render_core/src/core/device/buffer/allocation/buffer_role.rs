//! buffer 用途角色：每种角色要什么 usage、内存类型必须有和最好有哪些属性，只在
//! [`BufferRole::spec`] 写一份，创建 buffer 和挑内存类型都从这里读。

use ash::vk;

/// 一个角色的规格。
#[derive(Clone, Copy, Debug)]
pub struct RoleSpec {
    pub usage: vk::BufferUsageFlags,
    /// 内存类型必须全含的属性；设备给不出就报错，不降级。
    pub required: vk::MemoryPropertyFlags,
    /// 必需之外的偏好：命中越多越优，不构成否决。
    pub preferred: vk::MemoryPropertyFlags,
}

/// buffer 用途角色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferRole {
    // ── 顶点/索引池：图形阶段的几何数据池 ──
    /// 顶点/索引大池：transfer 写入，图形阶段读。
    DevicePool,
    // ── 传输中转：staging 写入与回读出口 ──
    /// 上传暂存：宿主写，transfer 读。
    Staging,
    /// 回读：transfer 写，宿主读。
    Readback,
    // ── 宿主可见：逐帧直写/直读，不经设备存储 ──
    /// 每帧 UBO（frame 描述符集的载体）：宿主每帧写，着色器读；每帧槽一个 buffer。
    FrameUniform,
    /// 宿主可见的 storage：帧槽环、探针参数表这类宿主直写/直读、GPU 按索引读写的数据。
    Storage,
    /// UI 顶点/索引：每帧整份重写，宿主直写不经 staging；容量固定，超容由调用方丢弃。
    DynamicDraw,
    // ── 设备 storage：显存常驻、间接绘制与计数，宿主不逐帧直写 ──
    /// 显存里的常驻参数表（对象表、可见标记等）：只经上传批次改写，从不覆盖仍在被
    /// 在飞 draw 读的记录（更新走"新槽 + 旧槽停尸房"，见 instance_table）。
    DeviceStorage,
    /// indirect 绘制命令环：compute 每帧全量重写，`cmd_draw_indexed_indirect` 读，宿主不碰。
    IndirectCommands,
    /// shadow 命令压缩计数：compute 每帧原子累加，`cmd_draw_indexed_indirect_count` 当
    /// count buffer 读，另作每帧拷贝到回读镜像的源；容量固定 12×u32。
    ShadowCounts,
    // ── 加速结构：光线求交池、AS 构建期 scratch 与实例 ──
    /// 光线求交变体网格池：在 [`Self::DevicePool`] 基础上加 storage 读（命中重建）与 AS 构建输入
    /// 位（VUID-03673）+ BDA。只在 光线求交开启时创建（`SHADER_DEVICE_ADDRESS` 在 BDA 未启用时非法）。
    RayTracingPool,
    /// BLAS/TLAS 构建期 scratch：`SHADER_DEVICE_ADDRESS` + storage，DEVICE_LOCAL；构建完即可退场。
    AccelerationStructureScratch,
    /// 加速结构存储 buffer：`ACCELERATION_STRUCTURE_STORAGE_KHR`（VUID-09542 同时要求
    /// `SHADER_DEVICE_ADDRESS`），DEVICE_LOCAL，offset 0（256 倍数天然满足 VUID-03734）。
    AccelerationStructureStorage,
    /// TLAS 实例数组：compute 写（storage）、TLAS 构建经设备地址读（BUILD_INPUT_READ_ONLY_KHR）。
    TlasInstances,
}

impl BufferRole {
    /// 枚举变体总数（供按角色汇总分配统计定长数组使用）。
    pub const COUNT: usize = 13;

    /// 全部角色按索引序排列（与 [`Self::index`] 对应）。
    pub const ALL: [Self; Self::COUNT] = [
        Self::DevicePool,
        Self::Staging,
        Self::Readback,
        Self::FrameUniform,
        Self::Storage,
        Self::DynamicDraw,
        Self::DeviceStorage,
        Self::IndirectCommands,
        Self::ShadowCounts,
        Self::RayTracingPool,
        Self::AccelerationStructureScratch,
        Self::AccelerationStructureStorage,
        Self::TlasInstances,
    ];

    /// 角色在 [`Self::ALL`] 中的索引。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::DevicePool => 0,
            Self::Staging => 1,
            Self::Readback => 2,
            Self::FrameUniform => 3,
            Self::Storage => 4,
            Self::DynamicDraw => 5,
            Self::DeviceStorage => 6,
            Self::IndirectCommands => 7,
            Self::ShadowCounts => 8,
            Self::RayTracingPool => 9,
            Self::AccelerationStructureScratch => 10,
            Self::AccelerationStructureStorage => 11,
            Self::TlasInstances => 12,
        }
    }

    /// 角色规格。Staging 以外的 `TRANSFER_SRC` 是给内容抽查用的：池迁移/扩容、回读校验
    /// 和 BRP 环对账都要把这些 buffer 当拷贝源。
    #[must_use]
    pub fn spec(self) -> RoleSpec {
        use vk::BufferUsageFlags as U;
        use vk::MemoryPropertyFlags as M;
        let (usage, required, preferred) = match self {
            Self::DevicePool => (
                U::VERTEX_BUFFER | U::INDEX_BUFFER | U::TRANSFER_DST | U::TRANSFER_SRC,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::Staging => (U::TRANSFER_SRC, M::HOST_VISIBLE, M::HOST_COHERENT),
            Self::Readback => (
                U::TRANSFER_DST,
                M::HOST_VISIBLE,
                M::HOST_CACHED | M::HOST_COHERENT,
            ),
            Self::FrameUniform => (
                U::UNIFORM_BUFFER,
                M::HOST_VISIBLE,
                M::HOST_CACHED | M::HOST_COHERENT,
            ),
            Self::Storage => (
                U::STORAGE_BUFFER | U::TRANSFER_DST | U::TRANSFER_SRC,
                M::HOST_VISIBLE,
                M::HOST_CACHED | M::HOST_COHERENT,
            ),
            Self::DynamicDraw => (
                U::VERTEX_BUFFER | U::INDEX_BUFFER,
                M::HOST_VISIBLE,
                M::HOST_CACHED | M::HOST_COHERENT,
            ),
            Self::DeviceStorage => (
                U::STORAGE_BUFFER | U::TRANSFER_DST | U::TRANSFER_SRC,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::IndirectCommands => (
                U::STORAGE_BUFFER | U::INDIRECT_BUFFER | U::TRANSFER_SRC,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::ShadowCounts => (
                // 同时作 storage（原子累加）、indirect count buffer（draw 读）、拷贝源与清零目标
                U::STORAGE_BUFFER | U::INDIRECT_BUFFER | U::TRANSFER_DST | U::TRANSFER_SRC,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::RayTracingPool => (
                U::VERTEX_BUFFER
                    | U::INDEX_BUFFER
                    | U::TRANSFER_DST
                    | U::TRANSFER_SRC
                    | U::STORAGE_BUFFER
                    | U::SHADER_DEVICE_ADDRESS
                    | U::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::AccelerationStructureScratch => (
                U::STORAGE_BUFFER | U::SHADER_DEVICE_ADDRESS,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::AccelerationStructureStorage => (
                U::ACCELERATION_STRUCTURE_STORAGE_KHR
                    | U::SHADER_DEVICE_ADDRESS
                    | U::STORAGE_BUFFER,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
            Self::TlasInstances => (
                U::STORAGE_BUFFER
                    | U::SHADER_DEVICE_ADDRESS
                    | U::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR
                    | U::TRANSFER_SRC,
                M::DEVICE_LOCAL,
                M::empty(),
            ),
        };
        RoleSpec {
            usage,
            required,
            preferred,
        }
    }
}

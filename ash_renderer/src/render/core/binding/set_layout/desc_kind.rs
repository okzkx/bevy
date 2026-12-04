use ash::vk;

/// 描述符种类（WGSL 资源类型与 Vulkan 描述符类型的公共子集）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescKind {
    SampledImage,
    StorageImage,
    Sampler,
    UniformBuffer,
    StorageBuffer,
    /// 顶层加速结构（TLAS）：ray query 的求交入口。
    AccelerationStructure,
}

impl DescKind {
    pub(crate) const fn vk(self) -> vk::DescriptorType {
        match self {
            Self::SampledImage => vk::DescriptorType::SAMPLED_IMAGE,
            Self::StorageImage => vk::DescriptorType::STORAGE_IMAGE,
            Self::Sampler => vk::DescriptorType::SAMPLER,
            Self::UniformBuffer => vk::DescriptorType::UNIFORM_BUFFER,
            Self::StorageBuffer => vk::DescriptorType::STORAGE_BUFFER,
            Self::AccelerationStructure => vk::DescriptorType::ACCELERATION_STRUCTURE_KHR,
        }
    }
}

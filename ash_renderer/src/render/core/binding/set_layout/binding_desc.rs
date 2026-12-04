use ash::vk;

use super::desc_kind::DescKind;

/// 阶段旗标的 const 合并（ash 的 `|` 不是 const）。
pub(crate) const fn stages(list: &[vk::ShaderStageFlags]) -> vk::ShaderStageFlags {
    let mut raw = 0;
    let mut i = 0;
    while i < list.len() {
        raw |= list[i].as_raw();
        i += 1;
    }
    vk::ShaderStageFlags::from_raw(raw)
}

/// 一个 binding 的声明。
#[derive(Clone, Copy, Debug)]
pub struct BindingDesc {
    pub binding: u32,
    pub kind: DescKind,
    /// 描述符个数；shader 侧非数组时必须是 1。
    pub count: u32,
    pub stages: vk::ShaderStageFlags,
    pub flags: vk::DescriptorBindingFlags,
}

impl BindingDesc {
    /// 单个描述符、无 binding 旗标。
    pub(crate) const fn new(binding: u32, kind: DescKind, stages: vk::ShaderStageFlags) -> Self {
        Self {
            binding,
            kind,
            count: 1,
            stages,
            flags: vk::DescriptorBindingFlags::empty(),
        }
    }

    pub(crate) const fn array(self, count: u32, flags: vk::DescriptorBindingFlags) -> Self {
        Self {
            count,
            flags,
            ..self
        }
    }
}

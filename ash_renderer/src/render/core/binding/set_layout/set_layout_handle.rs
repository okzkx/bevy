use ash::vk;

use super::set_layout_desc::SetLayoutDesc;

/// 一个已建成的布局句柄和它的声明。句柄归资源族，这里只是借出时带上身份。
#[derive(Clone, Copy)]
pub struct SetLayout {
    desc: &'static SetLayoutDesc,
    raw: vk::DescriptorSetLayout,
}

impl SetLayout {
    /// `raw` 必须是由 `desc.create` 建出来的。
    pub(crate) fn new(desc: &'static SetLayoutDesc, raw: vk::DescriptorSetLayout) -> Self {
        Self { desc, raw }
    }

    /// 裸句柄（给不走布局配方的探针用）。
    #[must_use]
    pub fn raw(self) -> vk::DescriptorSetLayout {
        self.raw
    }

    pub(crate) const fn desc(self) -> &'static SetLayoutDesc {
        self.desc
    }
}

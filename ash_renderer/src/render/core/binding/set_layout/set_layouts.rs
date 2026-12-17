use ash::vk;

use crate::common::error::{Result, VulkanError};
use crate::render::core::device::context::Context;

use super::set_layout_desc::SetLayoutDesc;

use super::set_layout_handle::SetLayout;

/// 各资源族借出的布局登记表，管线按声明取句柄（常驻运行期供着色器热重载重建管线）。
#[derive(bevy::prelude::Resource)]
pub struct SetLayouts {
    entries: Vec<SetLayout>,
}

impl SetLayouts {
    /// # Errors
    /// 同名声明登记了两次，或登记了空句柄。
    pub fn new(layouts: impl IntoIterator<Item = SetLayout>) -> Result<Self> {
        let mut entries: Vec<SetLayout> = Vec::new();
        for layout in layouts {
            if entries.iter().any(|e| e.desc().name == layout.desc().name) {
                return Err(VulkanError::Init(format!(
                    "描述符集布局 {} 登记了两次",
                    layout.desc().name
                )));
            }
            if layout.raw() == vk::DescriptorSetLayout::null() {
                return Err(VulkanError::Init(format!(
                    "描述符集布局 {} 登记时还没建",
                    layout.desc().name
                )));
            }
            entries.push(layout);
        }
        Ok(Self { entries })
    }

    /// 给登记的全部布局挂调试名（验证层报错与 RenderDoc 按名字显示；best-effort）。
    pub(crate) fn name_all(&self, ctx: &Context) {
        for e in &self.entries {
            ctx.name_object(e.raw(), &format!("set_layout: {}", e.desc().name));
        }
    }

    /// 按声明取句柄；登记的必须正是这一份声明，不只是同名。
    ///
    /// # Errors
    /// 登记表里没有这份声明。
    pub(crate) fn get(&self, desc: &'static SetLayoutDesc) -> Result<vk::DescriptorSetLayout> {
        self.entries
            .iter()
            .find(|e| std::ptr::eq(e.desc(), desc))
            .map(|e| e.raw())
            .ok_or_else(|| VulkanError::Init(format!("描述符集布局 {} 没有登记", desc.name)))
    }
}

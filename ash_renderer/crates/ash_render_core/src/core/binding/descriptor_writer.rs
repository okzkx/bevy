//! 描述符写入器：每次写入都按 [`SetLayoutDesc`] 声明校验（binding 存在、描述符种类
//! 匹配、数组元素在界内），`submit` 前再按声明查完备性——非 PARTIALLY_BOUND 的
//! binding 必须写满全部元素。错误发生在 `vkUpdateDescriptorSets` 之前，报的是
//! 声明名 + binding 号，不是 VUID。
//!
//! 完备性口径：布局是各管线共享的超集，所以完备性按“整份集”查，与某条管线用不用
//! 无关；带 PARTIALLY_BOUND 的 binding（bindless 表按槽发布）不做写满要求，但每次
//! 写入仍过种类与元素界校验。

use ash::{vk, Device};

use crate::error::{Result, VulkanError};
use crate::core::device::buffer::BufferHandle;

use super::set_layout::{DescKind, SetLayoutDesc};

/// 一条待提交的写入（句柄值拷贝，不借用外部数据；提交时再组装 WriteDescriptorSet）。
#[derive(Clone, Copy)]
enum Write {
    Buffer {
        binding: u32,
        element: u32,
        info: vk::DescriptorBufferInfo,
    },
    Image {
        binding: u32,
        element: u32,
        info: vk::DescriptorImageInfo,
    },
    Sampler {
        binding: u32,
        element: u32,
        info: vk::DescriptorImageInfo,
    },
    /// 加速结构没有 Buffer/Image 视图信息，裸句柄进 WriteDescriptorSetAccelerationStructureKHR。
    AccelerationStructure {
        binding: u32,
        element: u32,
        handle: vk::AccelerationStructureKHR,
    },
}

impl Write {
    /// `(binding, 数组元素)`。
    fn target(&self) -> (u32, u32) {
        match *self {
            Self::Buffer {
                binding, element, ..
            }
            | Self::Image {
                binding, element, ..
            }
            | Self::Sampler {
                binding, element, ..
            }
            | Self::AccelerationStructure {
                binding, element, ..
            } => (binding, element),
        }
    }
}

/// 按声明校验的描述符写入器。一次收集、一次提交；`check` 不通过整批拒写。
pub struct DescriptorWriter {
    desc: &'static SetLayoutDesc,
    set: vk::DescriptorSet,
    writes: Vec<Write>,
}

impl DescriptorWriter {
    pub fn new(desc: &'static SetLayoutDesc, set: vk::DescriptorSet) -> Self {
        Self {
            desc,
            set,
            writes: Vec::new(),
        }
    }

    /// 写单个 buffer。种类须是 uniform/storage buffer。
    pub fn buffer(
        &mut self,
        binding: u32,
        buffer: BufferHandle,
        offset: u64,
        range: u64,
    ) -> &mut Self {
        self.buffer_at(binding, 0, buffer, offset, range)
    }

    /// 写 buffer 数组的单个元素（bindless 按槽发布）。
    pub fn buffer_at(
        &mut self,
        binding: u32,
        element: u32,
        buffer: BufferHandle,
        offset: u64,
        range: u64,
    ) -> &mut Self {
        self.writes.push(Write::Buffer {
            binding,
            element,
            info: vk::DescriptorBufferInfo::default()
                .buffer(buffer.raw())
                .offset(offset)
                .range(range),
        });
        self
    }

    /// 写一张图（sampled/storage image；种类按声明核对）。
    pub fn image(
        &mut self,
        binding: u32,
        view: vk::ImageView,
        layout: vk::ImageLayout,
    ) -> &mut Self {
        self.image_at(binding, 0, view, layout)
    }

    pub fn image_at(
        &mut self,
        binding: u32,
        element: u32,
        view: vk::ImageView,
        layout: vk::ImageLayout,
    ) -> &mut Self {
        self.writes.push(Write::Image {
            binding,
            element,
            info: vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(layout),
        });
        self
    }

    /// 写一个采样器（独立 binding 或数组元素）。
    pub fn sampler(&mut self, binding: u32, sampler: vk::Sampler) -> &mut Self {
        self.sampler_at(binding, 0, sampler)
    }

    pub fn sampler_at(
        &mut self,
        binding: u32,
        element: u32,
        sampler: vk::Sampler,
    ) -> &mut Self {
        self.writes.push(Write::Sampler {
            binding,
            element,
            info: vk::DescriptorImageInfo::default().sampler(sampler),
        });
        self
    }

    /// 写一个加速结构（种类须是 [`DescKind::AccelerationStructure`]）。
    pub fn acceleration_structure(
        &mut self,
        binding: u32,
        handle: vk::AccelerationStructureKHR,
    ) -> &mut Self {
        self.writes.push(Write::AccelerationStructure {
            binding,
            element: 0,
            handle,
        });
        self
    }

    /// 校验每个写入：目标集非空、binding 存在、句柄非空、buffer 范围合法、无重复目标、
    /// 描述符种类匹配写入形状、元素在声明数量内。返回全部问题，空 = 通过。
    fn write_problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.set == vk::DescriptorSet::null() {
            out.push("目标描述符集句柄为空".to_owned());
        }
        for (i, write) in self.writes.iter().enumerate() {
            let (binding, element) = write.target();
            if self.writes[..i]
                .iter()
                .any(|prev| prev.target() == (binding, element))
            {
                out.push(format!("b{binding}[{element}]：同批次重复写入"));
            }
            let (shape, is_null) = match write {
                Write::Buffer { info, .. } => {
                    if info.range == 0 {
                        out.push(format!("b{binding}：buffer 写入 range 不得为 0（须 > 0 或 WHOLE_SIZE）"));
                    }
                    ("buffer", info.buffer == vk::Buffer::null())
                }
                Write::Image { info, .. } => ("image", info.image_view == vk::ImageView::null()),
                Write::Sampler { info, .. } => ("sampler", info.sampler == vk::Sampler::null()),
                Write::AccelerationStructure { handle, .. } => (
                    "acceleration_structure",
                    *handle == vk::AccelerationStructureKHR::null(),
                ),
            };
            if is_null {
                out.push(format!("b{binding}：写入了空的 {shape} 句柄"));
            }
            let Some(b) = self.desc.binding(binding) else {
                out.push(format!("b{binding}：{} 里没有这个 binding", self.desc.name));
                continue;
            };
            let kind_ok = matches!(
                (shape, b.kind),
                ("buffer", DescKind::UniformBuffer)
                    | ("buffer", DescKind::StorageBuffer)
                    | ("image", DescKind::SampledImage)
                    | ("image", DescKind::StorageImage)
                    | ("sampler", DescKind::Sampler)
                    | ("acceleration_structure", DescKind::AccelerationStructure)
            );
            if !kind_ok {
                out.push(format!(
                    "b{binding}：声明是 {:?}，不能按 {shape} 写",
                    b.kind
                ));
            }
            if element >= b.count {
                out.push(format!(
                    "b{binding}：元素 {element} 超出声明的 {} 个",
                    b.count
                ));
            }
        }
        out
    }

    /// 完备性：非 PARTIALLY_BOUND 的 binding 必须写满全部元素（声明是共享超集，
    /// 集是整份绑定的，缺一个就是绑定时读未定义描述符）。
    fn coverage_problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for b in self.desc.bindings {
            if b.flags
                .contains(vk::DescriptorBindingFlags::PARTIALLY_BOUND)
            {
                continue;
            }
            let mut covered = vec![false; b.count as usize];
            for (wb, we) in self.writes.iter().map(Write::target) {
                if wb == b.binding && we < b.count {
                    covered[we as usize] = true;
                }
            }
            let missing = (0..b.count as usize).filter(|&i| !covered[i]).count();
            if missing > 0 {
                out.push(format!(
                    "b{}：声明要求写满 {} 个，还缺 {missing}",
                    b.binding, b.count
                ));
            }
        }
        out
    }

    /// 只校验不提交（写入项 + 完备性）；`submit` 先过这一步。
    ///
    /// # Errors
    /// 任一写入不合法，或完备性不满足。
    pub fn check(&self) -> Result<()> {
        let mut problems = self.write_problems();
        problems.extend(self.coverage_problems());
        if problems.is_empty() {
            Ok(())
        } else {
            Err(VulkanError::Init(format!(
                "声明 {} 的描述符写入对不上：{}",
                self.desc.name,
                problems.join("；")
            )))
        }
    }

    /// 校验后整批提交。
    ///
    /// 加速结构写入需要 `VkWriteDescriptorSetAccelerationStructureKHR` 挂在 pNext 上，且该
    /// 结构体要活到 `vkUpdateDescriptorSets` 返回——与批量写入的借用形状不兼容，所以
    /// AS 写入逐条单独提交（光线求交集只在重建/换绑时写，频次低）。
    ///
    /// # Errors
    /// 任一写入不合法，或完备性不满足。
    pub fn submit(self, device: &Device) -> Result<()> {
        self.check()?;
        let mut writes: Vec<vk::WriteDescriptorSet> = Vec::new();
        let mut accel_writes: Vec<(u32, u32, vk::DescriptorType, vk::AccelerationStructureKHR)> =
            Vec::new();
        for w in &self.writes {
            let (binding, element) = w.target();
            // 描述符类型以声明为准（种类匹配已在 check 核对），不由写入形状猜
            let ty = self
                .desc
                .binding(binding)
                .ok_or_else(|| {
                    VulkanError::Init(format!("b{binding}：{} 里没有这个 binding", self.desc.name))
                })?
                .kind
                .vk();
            match w {
                Write::Buffer { info, .. } => {
                    writes.push(
                        vk::WriteDescriptorSet::default()
                            .dst_set(self.set)
                            .dst_binding(binding)
                            .dst_array_element(element)
                            .descriptor_type(ty)
                            .buffer_info(std::slice::from_ref(info)),
                    );
                }
                Write::Image { info, .. } | Write::Sampler { info, .. } => {
                    writes.push(
                        vk::WriteDescriptorSet::default()
                            .dst_set(self.set)
                            .dst_binding(binding)
                            .dst_array_element(element)
                            .descriptor_type(ty)
                            .image_info(std::slice::from_ref(info)),
                    );
                }
                Write::AccelerationStructure { handle, .. } => {
                    accel_writes.push((binding, element, ty, *handle));
                }
            }
        }
        if !writes.is_empty() {
            unsafe { device.update_descriptor_sets(&writes, &[]) };
        }
        // AS 写入逐条提交：结构体与 WriteDescriptorSet 在同一迭代内配对活到调用结束
        for (binding, element, ty, handle) in accel_writes {
            let mut info = vk::WriteDescriptorSetAccelerationStructureKHR::default()
                .acceleration_structures(std::slice::from_ref(&handle));
            // 坑：AS 写入没有 buffer/image_info 那种"顺带写 count"的构造器，descriptorCount
            // 必须显式给 1（默认 0 会撞 VUID-VkWriteDescriptorSet-descriptorCount-arraylength）
            let write = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(binding)
                .dst_array_element(element)
                .descriptor_count(1)
                .descriptor_type(ty)
                .push_next(&mut info);
            unsafe { device.update_descriptor_sets(std::slice::from_ref(&write), &[]) };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ash::vk::Handle;

    use super::*;
    use crate::core::binding::set_layout::BindingDesc;

    static TEST_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "writer_test",
        &[BindingDesc::new(
            0,
            DescKind::StorageBuffer,
            vk::ShaderStageFlags::COMPUTE,
        )],
    );

    #[test]
    fn writer_rejects_null_set_zero_range_and_duplicate_targets() {
        let valid_buf = BufferHandle::new(vk::Buffer::from_raw(1));
        let valid_set = vk::DescriptorSet::from_raw(1);

        let mut null_set = DescriptorWriter::new(&TEST_SET_DESC, vk::DescriptorSet::null());
        null_set.buffer(0, valid_buf, 0, vk::WHOLE_SIZE);
        assert!(null_set.check().is_err());

        let mut zero_range = DescriptorWriter::new(&TEST_SET_DESC, valid_set);
        zero_range.buffer(0, valid_buf, 0, 0);
        assert!(zero_range.check().is_err());

        let mut dup = DescriptorWriter::new(&TEST_SET_DESC, valid_set);
        dup.buffer(0, valid_buf, 0, 64);
        dup.buffer(0, valid_buf, 0, 64);
        assert!(dup.check().is_err());

        let mut ok = DescriptorWriter::new(&TEST_SET_DESC, valid_set);
        ok.buffer(0, valid_buf, 0, vk::WHOLE_SIZE);
        assert!(ok.check().is_ok());
    }
}

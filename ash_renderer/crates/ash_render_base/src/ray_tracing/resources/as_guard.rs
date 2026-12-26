//! 加速结构构造期 RAII 护栏：任一后续分配或校验失败时先销毁 AS，再释放底层 storage。

use ash::vk;

/// 保护刚创建的 BLAS / TLAS 句柄，构造成功调用 [`Self::take`] 移交所有权。
pub(super) struct AsGuard<'a> {
    accel: &'a ash::khr::acceleration_structure::Device,
    handle: vk::AccelerationStructureKHR,
}

impl<'a> AsGuard<'a> {
    pub(super) fn new(
        accel: &'a ash::khr::acceleration_structure::Device,
        handle: vk::AccelerationStructureKHR,
    ) -> Self {
        Self { accel, handle }
    }

    pub(super) fn take(mut self) -> vk::AccelerationStructureKHR {
        let handle = self.handle;
        self.handle = vk::AccelerationStructureKHR::null();
        handle
    }
}

impl Drop for AsGuard<'_> {
    fn drop(&mut self) {
        if self.handle != vk::AccelerationStructureKHR::null() {
            unsafe { self.accel.destroy_acceleration_structure(self.handle, None) };
        }
    }
}

//! 一次性日志旗标：首次 [`OnceLog::log`] 执行回调并置位，此后静默。
//! 代替各系统内散落的 `Local<bool>` "未置位则置位并打日志" 三行样板。

/// 一次性日志门控；支持 `Local<OnceLog>` 跨帧去重，也可在条件复位时调 [`Self::reset`] 重臂。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnceLog(bool);

impl OnceLog {
    /// 首次调用执行 `f` 并置位；已触发后直接跳过。
    pub fn log(&mut self, f: impl FnOnce()) {
        if !self.0 {
            self.0 = true;
            f();
        }
    }

    /// 查询是否已经触发过。
    #[must_use]
    pub fn fired(&self) -> bool {
        self.0
    }

    /// 复位为未触发状态（适用于可逆告警，如条件恢复后再次触发需重新记录）。
    pub fn reset(&mut self) {
        self.0 = false;
    }
}

#[cfg(test)]
mod tests {
    use super::OnceLog;

    #[test]
    fn once_log_fires_once_until_reset() {
        let mut gate = OnceLog::default();
        let mut hits = 0u32;
        assert!(!gate.fired());
        gate.log(|| hits += 1);
        gate.log(|| hits += 1);
        assert!(gate.fired());
        assert_eq!(hits, 1);

        gate.reset();
        assert!(!gate.fired());
        gate.log(|| hits += 1);
        assert_eq!(hits, 2);
    }
}

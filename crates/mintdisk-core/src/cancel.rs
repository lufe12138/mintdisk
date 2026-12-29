use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 跨线程共享的轻量级任务取消令牌。
/// 切换页面、点击停止或关闭窗口时调用 `cancel()`，工作线程可在毫秒级感知并退出。
#[derive(Clone, Debug, Default)]
pub struct ScanCancelToken {
    cancelled: Arc<AtomicBool>,
}

impl ScanCancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::ScanCancelToken;

    #[test]
    fn cancel_token_propagates_across_clones() {
        let token = ScanCancelToken::new();
        let worker_view = token.clone();
        assert!(!worker_view.is_cancelled());
        token.cancel();
        assert!(worker_view.is_cancelled());
    }
}

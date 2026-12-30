use crate::cancellation::{Cancellation, Cancelled};
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};
use supermooo_core::{AppResult, performance::PerformancePlan};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub struct RuntimeResources {
    pub plan: PerformancePlan,
    media: Arc<Semaphore>,
    media_threads: AtomicI32,
    heavy_count: Arc<AtomicI32>,
}

impl RuntimeResources {
    pub fn new(plan: PerformancePlan) -> Self {
        Self {
            media: Arc::new(Semaphore::new(plan.media_parallel.max(1) as usize)),
            media_threads: AtomicI32::new(plan.media_threads),
            heavy_count: Arc::new(AtomicI32::new(0)),
            plan,
        }
    }
    pub fn media_threads(&self) -> i32 {
        self.media_threads.load(Ordering::Relaxed).max(1)
    }
    pub fn heavy_processes(&self) -> i32 {
        self.heavy_count.load(Ordering::Relaxed)
    }
    pub async fn acquire_media(&self, cancel: &Cancellation) -> AppResult<OwnedSemaphorePermit> {
        tokio::select! {
            permit = self.media.clone().acquire_owned() => Ok(permit?),
            _ = cancel.cancelled() => Err(Cancelled.into()),
        }
    }
    pub fn track_process(&self) -> HeavyProcess {
        self.heavy_count.fetch_add(1, Ordering::Relaxed);
        HeavyProcess(self.heavy_count.clone())
    }
}

pub struct HeavyProcess(Arc<AtomicI32>);
impl Drop for HeavyProcess {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

use crate::cancellation::Cancellation;
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use supermooo_core::AppResult;
use tokio::sync::oneshot;

type ExitAction = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = AppResult<()>> + Send>> + Send>;

#[derive(Clone)]
struct Request {
    id: u64,
    write: bool,
    owner: Option<String>,
    route_id: Option<String>,
}
struct Waiter {
    request: Request,
    ready: oneshot::Sender<Request>,
}
struct Writer {
    owner: Option<String>,
    route_id: Option<String>,
    count: usize,
    exit: Option<ExitAction>,
}
#[derive(Default)]
struct State {
    next_id: u64,
    readers: usize,
    read_owners: HashMap<String, usize>,
    grants: HashMap<u64, Request>,
    writer: Option<Writer>,
    waiting: Vec<Waiter>,
    reserved_until: Option<Instant>,
    exiting: bool,
    recovery_error: Option<String>,
}

#[derive(Default)]
pub struct MachineRouteLock {
    state: Mutex<State>,
}

pub struct MachineRouteHold {
    lock: Arc<MachineRouteLock>,
    request: Option<Request>,
    runtime: tokio::runtime::Handle,
}

#[derive(Debug)]
pub(super) struct RouteBusy;

impl std::fmt::Display for RouteBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Tuyến mạng cả máy đang do tài khoản khác sử dụng hoặc đang chờ lượt; thử lại sau.",
        )
    }
}

impl std::error::Error for RouteBusy {}

impl MachineRouteLock {
    pub async fn read(
        self: &Arc<Self>,
        owner: Option<&str>,
        wait: Duration,
        cancel: &Cancellation,
    ) -> AppResult<MachineRouteHold> {
        self.enter(owner, None, wait, cancel).await
    }
    pub async fn write(
        self: &Arc<Self>,
        owner: Option<&str>,
        route_id: &str,
        wait: Duration,
        cancel: &Cancellation,
    ) -> AppResult<MachineRouteHold> {
        self.enter(owner, Some(route_id), wait, cancel).await
    }

    async fn enter(
        self: &Arc<Self>,
        owner: Option<&str>,
        route_id: Option<&str>,
        wait: Duration,
        cancel: &Cancellation,
    ) -> AppResult<MachineRouteHold> {
        cancel.check()?;
        let (sender, receiver) = oneshot::channel();
        let request = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(error) = &state.recovery_error {
                return Err(error.clone().into());
            }
            state.next_id = state.next_id.wrapping_add(1);
            let request = Request {
                id: state.next_id,
                write: route_id.is_some(),
                owner: owner.map(Into::into),
                route_id: route_id.map(Into::into),
            };
            if state.can_grant(&request) {
                return Ok(MachineRouteHold {
                    lock: self.clone(),
                    request: Some(state.grant(request)),
                    runtime: tokio::runtime::Handle::current(),
                });
            }
            state.waiting.push(Waiter {
                request: request.clone(),
                ready: sender,
            });
            request
        };
        let mut pending = PendingRequest {
            lock: self.clone(),
            request: Some(request.clone()),
            runtime: tokio::runtime::Handle::current(),
        };
        let granted = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            result = receiver => Some(result.map_err(|_| "Mất lượt chờ tuyến mạng.")?),
            _ = tokio::time::sleep(wait) => None,
        };
        if let Some(granted) = granted {
            pending.request = None;
            let hold = MachineRouteHold {
                lock: self.clone(),
                request: Some(granted),
                runtime: tokio::runtime::Handle::current(),
            };
            cancel.check()?;
            return Ok(hold);
        }
        // Khi hết hạn đồng thời được cấp lượt, PendingRequest trả lại lượt đã cấp trước khi báo lỗi.
        let reserve = !cancel.is_cancelled() && request.write && request.owner.is_some();
        if reserve {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.reserved_until = Some(Instant::now() + Duration::from_secs(180));
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(181)).await;
                if let Some(lock) = weak.upgrade() {
                    lock.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pump();
                }
            });
        }
        drop(pending);
        cancel.check()?;
        Err(RouteBusy.into())
    }

    fn release(
        self: &Arc<Self>,
        request: Request,
        runtime: &tokio::runtime::Handle,
    ) -> Option<oneshot::Receiver<Result<(), String>>> {
        let exit = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let request = state.grants.remove(&request.id)?;
            let exit = if request.write {
                if let Some(writer) = state.writer.as_mut() {
                    writer.count = writer.count.saturating_sub(1);
                    if writer.count == 0 {
                        let exit = writer.exit.take();
                        if exit.is_some() {
                            state.exiting = true;
                        } else {
                            state.writer = None;
                        }
                        exit
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                state.readers = state.readers.saturating_sub(1);
                if let Some(owner) = request.owner
                    && let Some(count) = state.read_owners.get_mut(&owner)
                {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        state.read_owners.remove(&owner);
                    }
                }
                None
            };
            state.pump();
            exit
        };
        if let Some(exit) = exit {
            let lock = self.clone();
            let (finished, receiver) = oneshot::channel();
            runtime.spawn(async move {
                let result = exit().await.map_err(|error| error.to_string());
                let mut state = lock.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                state.exiting = false;
                state.writer = None;
                if let Err(error) = &result {
                    state.recovery_error = Some(format!("Không khôi phục được tuyến mạng sau tác vụ: {error}. Kiểm tra VPN trước khi tiếp tục."));
                }
                state.pump();
                let _ = finished.send(result);
            });
            return Some(receiver);
        }
        None
    }

    pub async fn settle(&self) -> AppResult<()> {
        loop {
            {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(error) = &state.recovery_error {
                    return Err(error.clone().into());
                }
                if !state.exiting {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

impl State {
    fn can_grant(&self, request: &Request) -> bool {
        if self.exiting || self.recovery_error.is_some() {
            return false;
        }
        if request.write {
            if let Some(writer) = &self.writer {
                return request.owner.is_some()
                    && request.owner == writer.owner
                    && request.route_id == writer.route_id;
            }
            return self.readers == 0
                && self
                    .waiting
                    .iter()
                    .find(|waiter| waiter.request.write)
                    .is_none_or(|first| first.request.id == request.id);
        }
        if let Some(writer) = &self.writer {
            return request.owner.is_some() && request.owner == writer.owner;
        }
        if request
            .owner
            .as_ref()
            .is_some_and(|owner| self.read_owners.contains_key(owner))
        {
            return true;
        }
        !self.waiting.iter().any(|waiter| waiter.request.write)
            && self
                .reserved_until
                .is_none_or(|until| until <= Instant::now())
    }
    fn grant(&mut self, mut request: Request) -> Request {
        if !request.write
            && let Some(writer) = &self.writer
        {
            // Read lồng trong write cùng tài khoản phải giữ VPN đến khi chính read đó xong.
            request.write = true;
            request.route_id = writer.route_id.clone();
        }
        if request.write {
            self.reserved_until = None;
            if let Some(writer) = &mut self.writer {
                writer.count += 1;
            } else {
                self.writer = Some(Writer {
                    owner: request.owner.clone(),
                    route_id: request.route_id.clone(),
                    count: 1,
                    exit: None,
                });
            }
        } else {
            self.readers += 1;
            if let Some(owner) = &request.owner {
                *self.read_owners.entry(owner.clone()).or_default() += 1;
            }
        }
        self.grants.insert(request.id, request.clone());
        request
    }
    fn pump(&mut self) {
        let mut index = 0;
        while index < self.waiting.len() {
            if self.waiting[index].ready.is_closed() {
                self.waiting.remove(index);
            } else if self.can_grant(&self.waiting[index].request) {
                let waiter = self.waiting.remove(index);
                let granted = self.grant(waiter.request);
                // Bảng grants cho phép PendingRequest nhả đúng kiểu lượt nếu receiver bị bỏ ngay lúc send.
                let _ = waiter.ready.send(granted);
            } else {
                index += 1;
            }
        }
    }
}

struct PendingRequest {
    lock: Arc<MachineRouteLock>,
    request: Option<Request>,
    runtime: tokio::runtime::Handle,
}
impl Drop for PendingRequest {
    fn drop(&mut self) {
        let Some(request) = self.request.take() else {
            return;
        };
        let granted = {
            let mut state = self
                .lock
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(index) = state
                .waiting
                .iter()
                .position(|waiter| waiter.request.id == request.id)
            {
                state.waiting.remove(index);
                state.pump();
                false
            } else {
                true
            }
        };
        if granted {
            let _ = self.lock.release(request, &self.runtime);
        }
    }
}

impl MachineRouteHold {
    pub async fn release(mut self) -> AppResult<()> {
        if let Some(request) = self.request.take()
            && let Some(finished) = self.lock.release(request, &self.runtime)
        {
            finished
                .await
                .map_err(|_| "Mất kết quả khôi phục tuyến mạng.")?
                .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> { error.into() })?;
        }
        Ok(())
    }
    pub fn on_last_release(
        &self,
        exit: impl FnOnce() -> Pin<Box<dyn Future<Output = AppResult<()>> + Send>> + Send + 'static,
    ) {
        if self.request.as_ref().is_some_and(|request| request.write) {
            let mut state = self
                .lock
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(writer) = state.writer.as_mut()
                && writer.exit.is_none()
            {
                writer.exit = Some(Box::new(exit));
            }
        }
    }
}
impl Drop for MachineRouteHold {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            let _ = self.lock.release(request, &self.runtime);
        }
    }
}

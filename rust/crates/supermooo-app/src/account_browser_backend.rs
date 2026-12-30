use super::{Backend, Event, Events};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use supermooo_core::{AppResult, platform};
use supermooo_infrastructure::{
    browser_windows::{self, BrowserWindow},
    cancellation::Cancellation,
};

#[derive(Default)]
pub(crate) struct WindowState {
    pub count: usize,
    pub status: &'static str,
}

enum SessionWindows {
    Starting,
    Closed,
    Untracked,
    Open(Vec<BrowserWindow>),
}

impl Backend {
    fn browser_windows(&self) -> AppResult<HashMap<String, SessionWindows>> {
        let mut sessions = self
            .account_browsers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut pids = HashSet::new();
        for session in sessions.values_mut() {
            if let Some(process) = &mut session.process {
                if process.try_wait()?.is_none() {
                    pids.insert(process.id());
                } else {
                    session.process = None;
                }
            }
        }
        let mut windows = HashMap::<_, Vec<_>>::new();
        for window in browser_windows::collect(&pids) {
            windows.entry(window.process_id()).or_default().push(window);
        }
        Ok(sessions
            .iter_mut()
            .map(|(id, session)| {
                let state = if let Some(found) = session
                    .process
                    .as_ref()
                    .and_then(|p| windows.remove(&p.id()))
                {
                    session.seen_window = true;
                    SessionWindows::Open(found)
                } else if session.seen_window {
                    SessionWindows::Closed
                } else if session.process.is_some() {
                    SessionWindows::Starting
                } else {
                    SessionWindows::Untracked
                };
                (id.clone(), state)
            })
            .collect())
    }

    pub(crate) fn browser_states(&self) -> AppResult<HashMap<String, WindowState>> {
        Ok(self
            .browser_windows()?
            .into_iter()
            .map(|(id, state)| {
                let (count, status) = match state {
                    SessionWindows::Starting => (0, "Đang khởi động"),
                    SessionWindows::Closed => (0, "Đã đóng"),
                    SessionWindows::Untracked => (0, "Không theo dõi được"),
                    SessionWindows::Open(windows) => (windows.len(), "Đang mở"),
                };
                (id, WindowState { count, status })
            })
            .collect())
    }

    pub(crate) fn focus_account_browser(&self, id: &str) -> AppResult<()> {
        if let Some(SessionWindows::Open(windows)) = self.browser_windows()?.get(id) {
            return windows[0].focus();
        }
        Err("Không tìm thấy cửa sổ của tài khoản trong phiên ứng dụng này.".into())
    }

    pub(crate) fn arrange_account_browsers(
        &self,
        ids: &[String],
        columns: usize,
    ) -> AppResult<String> {
        let mut states = self.browser_windows()?;
        let mut windows = Vec::new();
        for id in ids {
            if let Some(SessionWindows::Open(mut found)) = states.remove(id) {
                windows.append(&mut found);
            }
        }
        browser_windows::arrange(&windows, columns)
    }

    pub(crate) fn open_account_browsers(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        ids: Vec<String>,
        auto_columns: Option<usize>,
        events: Events,
    ) -> AppResult<String> {
        let id = platform::new_id()?;
        let operation = id.clone();
        let backend = self.clone();
        let cancel = Cancellation::default();
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        runtime.spawn(async move {
            let worker = backend.clone();
            let progress = events.clone();
            let task_id = operation.clone();
            let result = tokio::spawn(async move {
                worker
                    .run_browser_batch(ids, auto_columns, &task_id, &cancel, &progress)
                    .await
            })
            .await;
            backend
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&operation);
            match result {
                Ok(Ok((message, errors))) => {
                    events.send(Event::BrowserBatchFinished(operation, message, errors))
                }
                Ok(Err(error)) => events.send(Event::BrowserBatchFinished(
                    operation,
                    "Mở tài khoản thất bại.".into(),
                    vec![error.to_string()],
                )),
                Err(_) => events.send(Event::BrowserBatchFinished(
                    operation,
                    "Mở tài khoản bị gián đoạn.".into(),
                    Vec::new(),
                )),
            }
        });
        Ok(id)
    }

    async fn run_browser_batch(
        &self,
        ids: Vec<String>,
        auto_columns: Option<usize>,
        operation: &str,
        cancel: &Cancellation,
        events: &Events,
    ) -> AppResult<(String, Vec<String>)> {
        let connections = self
            .connections
            .list()?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect::<HashMap<_, _>>();
        let total = ids.len();
        let mut opened = Vec::new();
        let mut errors = Vec::new();
        for (index, id) in ids.into_iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            let Some(account) = connections.get(&id) else {
                errors.push("Tài khoản đã bị xoá.".into());
                continue;
            };
            events.send(Event::BrowserBatchProgress(
                operation.into(),
                index + 1,
                total,
                account.display_name.clone(),
            ));
            let result = async {
                if account.mode == "web_session" {
                    return Err("Hãy mở tài khoản dùng phiên web từ mục Tài khoản.".into());
                }
                self.open_browser_profile(account, cancel).await?;
                self.wait_browser_window(&id, cancel).await
            }
            .await;
            match result {
                Ok(()) => opened.push(id),
                Err(_) if cancel.is_cancelled() => break,
                Err(error) => errors.push(format!("{}: {error}", account.display_name)),
            }
        }
        if let Some(columns) = auto_columns
            && !cancel.is_cancelled()
            && !opened.is_empty()
            && let Err(error) = self.arrange_account_browsers(&opened, columns)
        {
            errors.push(error.to_string());
        }
        let status = if cancel.is_cancelled() {
            "Đã dừng"
        } else {
            "Hoàn tất"
        };
        Ok((
            format!("{status} · {}/{total} tài khoản có cửa sổ.", opened.len()),
            errors,
        ))
    }

    async fn wait_browser_window(&self, id: &str, cancel: &Cancellation) -> AppResult<()> {
        let ready = async {
            loop {
                match self.browser_windows()?.get(id) {
                    Some(SessionWindows::Open(_)) => return Ok(()),
                    Some(SessionWindows::Closed | SessionWindows::Untracked) | None => {
                        return Err("Không theo dõi được cửa sổ. Nếu hồ sơ đang mở từ phiên trước, hãy đóng cửa sổ đó rồi thử lại.".into());
                    }
                    Some(SessionWindows::Starting) => {}
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => Ok(cancel.check()?),
            result = tokio::time::timeout(Duration::from_secs(8), ready) => {
                result.map_err(|_| "Chưa tìm thấy cửa sổ trong thời gian chờ.")?
            }
        }
    }
}

use std::{ffi::OsString, process::Stdio, sync::Arc, time::Duration};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::{
    cancellation::Cancellation, motion_browser::find_browser, process::ProcessTree,
    resources::RuntimeResources,
};
use supermooo_media::overlay::TemporaryDirectory;
use tokio::{process::Command, task::JoinHandle};

pub(crate) struct LiveGameWindow {
    pid: u32,
    cancel: Cancellation,
    task: JoinHandle<AppResult<()>>,
}

impl LiveGameWindow {
    pub async fn open(
        paths: &AppPaths,
        url: &str,
        resources: Arc<RuntimeResources>,
    ) -> AppResult<Self> {
        let profile = TemporaryDirectory::new(paths, "livegame-window")?;
        let mut directory = OsString::from("--user-data-dir=");
        directory.push(profile.path());
        let mut command = Command::new(find_browser(paths)?);
        command.arg(directory).arg(format!("--app={url}")).args([
            "--window-size=1080,1920",
            "--autoplay-policy=no-user-gesture-required",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-backgrounding-occluded-windows",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-features=MediaRouter,OptimizationHints,Translate,AutofillServerCommunication",
            "--proxy-server=http://127.0.0.1:1",
            "--proxy-bypass-list=127.0.0.1",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
        ])
        .envs(paths.child_environment())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .kill_on_drop(true);
        let mut child = command.spawn()?;
        let tree = ProcessTree::attach(&child)?;
        let pid = child
            .id()
            .ok_or("Trình duyệt đóng trước khi mở cửa sổ phát.")?;
        if let Ok(status) = tokio::time::timeout(Duration::from_millis(400), child.wait()).await {
            return Err(format!("Trình duyệt đóng khi mở cửa sổ phát ({}).", status?).into());
        }
        let cancel = Cancellation::default();
        let cancellation = cancel.clone();
        let tracked = resources.track_process();
        let task = tokio::spawn(async move {
            let _profile = profile;
            let _tracked = tracked;
            tokio::select! {
                status = child.wait() => { status?; }
                _ = cancellation.cancelled() => {
                    let stopped = tree.stop().await;
                    drop(tree);
                    child.wait().await?;
                    return stopped;
                }
            }
            drop(tree);
            Ok(())
        });
        Ok(Self { pid, cancel, task })
    }

    pub fn active_pid(&self) -> Option<u32> {
        (!self.task.is_finished()).then_some(self.pid)
    }

    pub async fn close(mut self) -> AppResult<()> {
        self.cancel.cancel();
        (&mut self.task).await?
    }
}

impl Drop for LiveGameWindow {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

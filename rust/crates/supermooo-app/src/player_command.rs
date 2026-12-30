use crate::{
    native_player::{Player, PlayerState},
    native_surface::{HiddenWindow, Surface, pump_messages},
};
use serde::Deserialize;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use supermooo_core::{AppResult, paths::AppPaths};
#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlayerCommand {
    pub source_path: PathBuf,
    pub start_seconds: f64,
    pub paused: bool,
    pub seek_seconds: Option<f64>,
    pub volume: i32,
    pub snapshot_path: Option<PathBuf>,
    pub seconds: f64,
}
impl Default for PlayerCommand {
    fn default() -> Self {
        Self {
            source_path: PathBuf::new(),
            start_seconds: 0.0,
            paused: false,
            seek_seconds: None,
            volume: 80,
            snapshot_path: None,
            seconds: 0.5,
        }
    }
}
pub fn execute(paths: AppPaths, mut command: PlayerCommand) -> AppResult<serde_json::Value> {
    command.snapshot_path = command
        .snapshot_path
        .as_ref()
        .map(std::path::absolute)
        .transpose()?;
    if !command.seconds.is_finite()
        || !(0.0..=60.0).contains(&command.seconds)
        || !(0..=100).contains(&command.volume)
    {
        return Err("Thời gian phát 0–60 giây; âm lượng 0–100.".into());
    }
    let host = HiddenWindow::new()?;
    let mut surface = Surface::new(host.handle())?;
    surface.place([0, 0, 1280, 720], [0, 0, 1280, 720], true)?;
    let mut player = Player::new(paths)?;
    let result = (|| -> AppResult<_> {
        player.open(
            &command.source_path,
            surface.handle(),
            !command.paused,
            command.start_seconds,
        )?;
        let opened = wait(&player, Duration::from_secs(20), |s| {
            s.width > 0 && s.height > 0 && (s.playing || s.paused)
        })?;
        player.volume(command.volume)?;
        if let Some(at) = command.seek_seconds {
            player.pause(true)?;
            wait(&player, Duration::from_secs(5), |s| s.paused)?;
            player.seek(at)?;
            wait(&player, Duration::from_secs(5), |s| {
                (s.time_seconds - at).abs() < 0.2
            })?;
        }
        let deadline = Instant::now() + Duration::from_secs_f64(command.seconds);
        while Instant::now() < deadline {
            pump_messages();
            std::thread::sleep(Duration::from_millis(15));
        }
        if let Some(path) = &command.snapshot_path {
            player.snapshot(path)?;
            wait(&player, Duration::from_secs(10), |s| {
                s.snapshot.as_ref() == Some(path)
            })?;
        }
        let final_state = player.state();
        if let Some(error) = &final_state.error {
            return Err(error.clone().into());
        }
        Ok(serde_json::json!({"opened":opened,"state":final_state}))
    })();
    player.shutdown();
    let end = Instant::now() + Duration::from_secs(15);
    while !player.is_closed() && Instant::now() < end {
        pump_messages();
        std::thread::sleep(Duration::from_millis(10));
    }
    if !player.is_closed() {
        return Err("Trình phát chưa dừng xong.".into());
    }
    result
}
fn wait(
    player: &Player,
    timeout: Duration,
    condition: impl Fn(&PlayerState) -> bool,
) -> AppResult<PlayerState> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        pump_messages();
        let s = player.state();
        if let Some(error) = &s.error {
            return Err(error.clone().into());
        }
        if condition(&s) {
            return Ok(s);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err("Trình phát không phản hồi trong thời gian chờ.".into())
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod livegame_rules;
mod livegame_speech;
#[cfg(windows)]
mod livegame_window;
mod media_preferences;
mod media_preview;
mod native_player;
mod native_surface;
mod player_command;
mod screens;
mod temple_calendar;
mod ui;
mod workspace_relocation;

use std::{path::PathBuf, time::Duration};
use supermooo_core::{AppResult, paths::AppPaths, platform::InstanceLock};
use supermooo_infrastructure::cancellation::Cancellation;
pub const APP_TITLE: &str = "SuperMOOO · Rust";

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        if !std::env::args_os().any(|arg| {
            arg == "--probe"
                || arg == "--paths"
                || arg == "--run-media"
                || arg == "--worker-info"
                || arg == "--quota-info"
                || arg == "--run-subtitles"
                || arg == "--translate-local"
                || arg == "--run-translation"
                || arg == "--run-llm"
                || arg == "--run-tts"
                || arg == "--run-dubbing"
                || arg == "--run-frame"
                || arg == "--run-youtube"
                || arg == "--run-review"
                || arg == "--run-reup"
                || arg == "--run-player"
                || arg == "--run-timeline"
                || arg == "--run-motion"
                || arg == "--run-audio"
                || arg == "--run-livegame"
                || arg == "--run-music"
                || arg == "--run-whiteboard"
                || arg == "--run-queue"
                || arg == "--run-publish-draft"
        }) {
            supermooo_core::platform::show_error(&error.to_string());
        }
        std::process::exit(1);
    }
}

async fn finish_ai<T>(backend: &backend::Backend, result: AppResult<T>) -> AppResult<T> {
    match (result, backend.shutdown_ai().await) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(format!("{error}; dọn AI: {cleanup}").into()),
    }
}
fn run() -> AppResult<()> {
    let mut args = std::env::args_os().skip(1);
    let (mut data_root, mut app_root, mut probe, mut paths_only) = (None, None, None, false);
    let mut media_request = None;
    let mut worker_info = false;
    let mut quota_info = false;
    let mut subtitle_request = None;
    let mut translation_request = None;
    let mut routed_translation = None;
    let mut llm_command = None;
    let mut tts_command = None;
    let mut dubbing_request = None;
    let mut frame_request = None;
    let mut youtube_request = None;
    let mut review_request = None;
    let mut reup_request = None;
    let mut timeline_request = None;
    let mut motion_request = None;
    let mut player_request = None;
    let mut audio_request = None;
    let mut livegame_request = None;
    let mut music_request = None;
    let mut whiteboard_request = None;
    let mut queue_request = None;
    let mut publish_draft_request = None;
    let mut workspace_state = None;
    let mut apply_workspace = false;
    let mut apply_restore = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--run-motion") => {
                motion_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-motion.")?,
                ));
            }
            Some("--run-timeline") => {
                timeline_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-timeline.")?,
                ));
            }
            Some("--run-player") => {
                player_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-player.")?,
                ));
            }
            Some("--run-reup") => {
                reup_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-reup.")?,
                ));
            }
            Some("--run-review") => {
                review_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-review.")?,
                ));
            }
            Some("--run-publish-draft") => {
                publish_draft_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-publish-draft.")?,
                ));
            }
            Some("--run-queue") => {
                queue_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-queue.")?,
                ));
            }
            Some("--run-tts") => {
                tts_command = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-tts.")?,
                ));
            }
            Some("--run-youtube") => {
                youtube_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-youtube.")?,
                ));
            }
            Some("--run-dubbing") => {
                dubbing_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-dubbing.")?,
                ));
            }
            Some("--run-frame") => {
                frame_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-frame.")?,
                ));
            }
            Some("--run-audio") => {
                audio_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-audio.")?,
                ));
            }
            Some("--run-livegame") => {
                livegame_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-livegame.")?,
                ));
            }
            Some("--run-music") => {
                music_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-music.")?,
                ));
            }
            Some("--run-whiteboard") => {
                whiteboard_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-whiteboard.")?,
                ));
            }
            Some("--data-root") => {
                data_root = Some(PathBuf::from(
                    args.next().ok_or("Thiếu đường dẫn sau --data-root.")?,
                ))
            }
            Some("--workspace-state") => {
                workspace_state = Some(PathBuf::from(
                    args.next().ok_or("Thiếu thư mục sau --workspace-state.")?,
                ));
            }
            Some("--apply-workspace") => apply_workspace = true,
            Some("--apply-restore") => apply_restore = true,
            Some("--app-root") => {
                app_root = Some(PathBuf::from(
                    args.next().ok_or("Thiếu đường dẫn sau --app-root.")?,
                ))
            }
            Some("--probe") => {
                probe = Some(PathBuf::from(args.next().ok_or("Thiếu tệp sau --probe.")?))
            }
            Some("--paths") => paths_only = true,
            Some("--worker-info") => worker_info = true,
            Some("--quota-info") => quota_info = true,
            Some("--run-translation") => {
                routed_translation = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-translation.")?,
                ))
            }
            Some("--run-llm") => {
                llm_command = Some(PathBuf::from(
                    args.next().ok_or("Thiếu JSON sau --run-llm.")?,
                ))
            }
            Some("--translate-local") => {
                translation_request = Some(PathBuf::from(
                    args.next()
                        .ok_or("Thiếu file JSON sau --translate-local.")?,
                ))
            }
            Some("--run-subtitles") => {
                subtitle_request = Some(PathBuf::from(
                    args.next().ok_or("Thiếu file JSON sau --run-subtitles.")?,
                ))
            }
            Some("--run-media") => {
                media_request = Some(PathBuf::from(
                    args.next()
                        .ok_or("Thiếu tệp request JSON sau --run-media.")?,
                ))
            }
            _ => {
                return Err(format!("Tham số không được hỗ trợ: {}", arg.to_string_lossy()).into());
            }
        }
    }
    let modes = usize::from(paths_only)
        + usize::from(probe.is_some())
        + usize::from(media_request.is_some())
        + usize::from(worker_info)
        + usize::from(quota_info)
        + usize::from(subtitle_request.is_some())
        + usize::from(translation_request.is_some())
        + usize::from(routed_translation.is_some())
        + usize::from(llm_command.is_some())
        + usize::from(tts_command.is_some())
        + usize::from(dubbing_request.is_some())
        + usize::from(frame_request.is_some())
        + usize::from(youtube_request.is_some())
        + usize::from(review_request.is_some())
        + usize::from(reup_request.is_some())
        + usize::from(timeline_request.is_some())
        + usize::from(motion_request.is_some())
        + usize::from(player_request.is_some())
        + usize::from(audio_request.is_some())
        + usize::from(livegame_request.is_some())
        + usize::from(music_request.is_some())
        + usize::from(whiteboard_request.is_some())
        + usize::from(queue_request.is_some())
        + usize::from(publish_draft_request.is_some());
    if modes > 1 {
        return Err(
            "Chỉ chọn một chế độ: --paths, --probe, --run-media, --run-subtitles, --translate-local, --run-translation, --run-llm, --run-tts, --run-dubbing, --run-frame, --run-audio, --run-queue, --run-publish-draft, --worker-info hoặc --quota-info."
                .into(),
        );
    }
    if apply_workspace && (!paths_only || workspace_state.is_none()) {
        return Err("--apply-workspace cần --paths và --workspace-state.".into());
    }
    if apply_restore && (!paths_only || workspace_state.is_none()) {
        return Err("--apply-restore cần --paths và --workspace-state.".into());
    }
    let pointer = if let Some(directory) = &workspace_state {
        let pointer = std::path::absolute(directory)?.join("workspace.json");
        if !pointer.is_file() || data_root.is_some() {
            return Err(
                "--workspace-state cần workspace.json riêng và không dùng cùng --data-root.".into(),
            );
        }
        pointer
    } else {
        AppPaths::pointer_file()?
    };
    let workspace_enabled = data_root.is_none();
    let mut paths = AppPaths::discover_from(data_root.as_deref(), app_root.as_deref(), &pointer)?;
    if workspace_state.is_some() && paths.workspace.is_none() {
        return Err("workspace.json riêng không có thư mục làm việc hợp lệ.".into());
    }
    let apply_relocation = workspace_enabled && (modes == 0 || apply_workspace);
    let shared_lock = if workspace_state.is_none() && apply_relocation {
        Some(InstanceLock::acquire("Local\\SuperMOOO.SingleInstance")?)
    } else {
        None
    };
    let isolated_lock = if workspace_state.is_some() {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        pointer.to_string_lossy().to_lowercase().hash(&mut hash);
        Some(InstanceLock::acquire(&format!(
            "Local\\SuperMOOO.Workspace.{:016x}",
            hash.finish()
        ))?)
    } else {
        None
    };
    if apply_relocation {
        paths = AppPaths::discover_from(None, app_root.as_deref(), &pointer)?;
        match workspace_relocation::apply_pending(&pointer, &paths) {
            Ok(Some(message)) => {
                eprintln!("{message}");
                paths = AppPaths::discover_from(None, app_root.as_deref(), &pointer)?;
            }
            Ok(None) => {}
            Err(error) => {
                return Err(error);
            }
        }
    }
    if paths_only {
        if apply_restore && let Some(message) = supermooo_workflows::backup::apply_pending(&paths)?
        {
            eprintln!("{message}");
        }
        println!("{}", serde_json::to_string_pretty(&ui::paths_json(&paths))?);
        return Ok(());
    }
    if let Some(file) = player_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Request trình phát vượt 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&player_command::execute(paths, command)?)?
        );
        return Ok(());
    }
    if quota_info {
        paths.ensure_created()?;
        let database = supermooo_data::Database::new(&paths);
        database.initialize()?;
        let quota = supermooo_publishing::quota::QuotaGuard::new(database).usage()?;
        println!("{}", serde_json::to_string_pretty(&quota)?);
        return Ok(());
    }
    let default_paths = AppPaths::discover(None, app_root.as_deref())?;
    let same_data = default_paths
        .data_root
        .to_string_lossy()
        .eq_ignore_ascii_case(&paths.data_root.to_string_lossy());
    let lock_name = if same_data {
        "Local\\SuperMOOO.SingleInstance".to_owned()
    } else {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        paths
            .data_root
            .to_string_lossy()
            .to_lowercase()
            .hash(&mut hash);
        format!("Local\\SuperMOOO.Native.{:016x}", hash.finish())
    };
    let _instance = if shared_lock.is_none() && isolated_lock.is_none() {
        Some(InstanceLock::acquire(&lock_name)?)
    } else {
        None
    };
    let restore_note = if modes == 0 {
        match supermooo_workflows::backup::apply_pending(&paths) {
            Ok(note) => note,
            Err(error) if !paths.data_root.join("restore-applying").exists() => {
                Some(format!("Chưa khôi phục được dữ liệu. {error}"))
            }
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let backend = backend::Backend::new(paths)?;
    if let Some(file) = subtitle_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request phụ đề vượt giới hạn 1 MB.".into());
        }
        let request = serde_json::from_slice(&std::fs::read(file)?)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&backend.execute_subtitles(request)?)?
        );
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    if let Some(file) = youtube_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Request YouTube vượt giới hạn 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_youtube_command(command, &Cancellation::default())
                .await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = timeline_request {
        if std::fs::metadata(&file)?.len() > 12 * 1024 * 1024 {
            return Err("Request Timeline vượt 12 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result =
            runtime.block_on(backend.execute_timeline(command, None, &Cancellation::default()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = motion_request {
        if std::fs::metadata(&file)?.len() > 4_194_304 {
            return Err("Request đồ hoạ vượt 4 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result =
            runtime.block_on(backend.execute_motion(command, None, &Cancellation::default()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = livegame_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Request Live tương tác vượt giới hạn 1 MB.".into());
        }
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let commands: Vec<backend::LiveGameCommand> = if raw.is_array() {
            serde_json::from_value(raw)?
        } else {
            vec![serde_json::from_value(raw)?]
        };
        let result = runtime.block_on(async {
            let result = async {
                let mut values = Vec::with_capacity(commands.len());
                for command in commands {
                    if matches!(command, backend::LiveGameCommand::WaitOverlay { .. }) {
                        use std::io::Write;
                        println!("{}", serde_json::to_string(&values)?);
                        std::io::stdout().flush()?;
                        values.clear();
                    }
                    values.push(
                        backend
                            .execute_livegame(command, &Cancellation::default())
                            .await?,
                    );
                }
                Ok(values)
            }
            .await;
            let stopped = backend.stop_livegame().await;
            finish_ai(
                &backend,
                result.and_then(|value| {
                    stopped?;
                    Ok(value)
                }),
            )
            .await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = music_request {
        if std::fs::metadata(&file)?.len() > 4 * 1024 * 1024 {
            return Err("Request Nhạc & Playlist vượt giới hạn 4 MB.".into());
        }
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let commands: Vec<backend::MusicCommand> = if raw.is_array() {
            serde_json::from_value(raw)?
        } else {
            vec![serde_json::from_value(raw)?]
        };
        let result = runtime.block_on(async {
            let mut values = Vec::with_capacity(commands.len());
            for command in commands {
                values.push(
                    backend
                        .execute_music(command, &Cancellation::default())
                        .await?,
                );
            }
            finish_ai(&backend, Ok(values)).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = whiteboard_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Request Whiteboard vượt giới hạn 1 MB.".into());
        }
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let commands: Vec<backend::WhiteboardCommand> = if raw.is_array() {
            serde_json::from_value(raw)?
        } else {
            vec![serde_json::from_value(raw)?]
        };
        let result = runtime.block_on(async {
            let mut values = Vec::with_capacity(commands.len());
            for command in commands {
                values.push(
                    backend
                        .execute_whiteboard(command, &Cancellation::default())
                        .await?,
                );
            }
            finish_ai(&backend, Ok(values)).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = reup_request {
        if std::fs::metadata(&file)?.len() > 4_194_304 {
            return Err("Request Reup vượt giới hạn 4 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_reup_command(command, &Cancellation::default())
                .await;
            let stopped = backend.stop_queue().await;
            let result = match (result, stopped) {
                (Ok(v), Ok(())) => Ok(v),
                (Err(e), _) => Err(e),
                (Ok(_), Err(e)) => Err(e),
            };
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = review_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Request review vượt giới hạn 1 MB.".into());
        }
        let command: backend::ReviewCommand = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_review_command(command, &Cancellation::default())
                .await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = publish_draft_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Request publication vượt 1 MB.".into());
        }
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let video = value
            .get("videoPath")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let image_paths = value
            .get("images")
            .map(|paths| serde_json::from_value::<Vec<PathBuf>>(paths.clone()))
            .transpose()?;
        let image_refs = image_paths
            .as_ref()
            .map(|paths| paths.iter().map(PathBuf::as_path).collect::<Vec<_>>());
        if video.trim().is_empty() && image_refs.is_none() {
            return Err("Request cần videoPath hoặc images.".into());
        }
        let destination = value
            .get("destinationId")
            .and_then(serde_json::Value::as_str)
            .ok_or("Thiếu destinationId.")?;
        let id = backend.create_publication_draft(supermooo_publishing::drafts::DraftRequest {
            video: std::path::Path::new(video),
            images: image_refs.as_deref(),
            destination,
            title: value
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
            description: value
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
            privacy: value
                .get("privacy")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Private"),
            scheduled_at: value.get("scheduledAt").and_then(serde_json::Value::as_i64),
            platform_settings: value.get("platformSettings"),
        })?;
        println!("{}", serde_json::json!({"id":id,"status":"Draft"}));
        return Ok(());
    }
    if let Some(file) = queue_request {
        if std::fs::metadata(&file)?.len() > 16_777_216 {
            return Err("Request hàng đợi vượt 16 MB.".into());
        }
        let request: backend::QueueBatchRequest = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .run_queue_batch(request, &Cancellation::default())
                .await;
            let stopped = backend.stop_queue().await;
            let result = match (result, stopped) {
                (Ok(value), Ok(())) => Ok(value),
                (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
                (Err(error), Err(stop)) => Err(format!("{error}; dừng hàng đợi: {stop}").into()),
            };
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        if result["succeeded"] != true {
            return Err("Có tác vụ bị huỷ hoặc thất bại trong batch.".into());
        }
        return Ok(());
    }
    if let Some(file) = tts_command {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request TTS vượt giới hạn 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend.execute_tts(command, &Cancellation::default()).await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = dubbing_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request lồng tiếng vượt giới hạn 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_dubbing(command, None, &Cancellation::default())
                .await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = frame_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request khung xem trước vượt giới hạn 1 MB.".into());
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct FrameRequest {
            source_path: PathBuf,
            output_path: Option<PathBuf>,
            at: f64,
            #[serde(default)]
            overwrite: bool,
        }
        let request: FrameRequest = serde_json::from_slice(&std::fs::read(file)?)?;
        let cancel = Cancellation::default();
        let result = if let Some(output) = request.output_path {
            let (at, last) = runtime.block_on(backend.media.capture_frame(
                &request.source_path,
                &output,
                request.at,
                request.overwrite,
                &cancel,
            ))?;
            serde_json::json!({"path":output,"at":at,"last":last})
        } else {
            let frame = runtime.block_on(backend.preview_dubbing_frame(
                &request.source_path,
                request.at,
                &cancel,
            ))?;
            serde_json::json!({"at":frame.at,"last":frame.last,"width":frame.image.width(),"height":frame.image.height()})
        };
        println!("{result}");
        return Ok(());
    }
    if let Some(file) = audio_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request xử lý audio vượt giới hạn 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_audio_process(command, None, &Cancellation::default())
                .await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = llm_command {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request LLM vượt giới hạn 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend.execute_llm(command, &Cancellation::default()).await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = routed_translation {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request dịch vượt giới hạn 1 MB.".into());
        }
        let command = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_translation(command, &Cancellation::default())
                .await;
            finish_ai(&backend, result).await
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = translation_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request dịch vượt giới hạn 1 MB.".into());
        }
        let request = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute_local_translation(request, &Cancellation::default())
                .await;
            let cleanup = backend.shutdown_ai().await;
            match (result, cleanup) {
                (Ok(value), Ok(())) => Ok(value),
                (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
                (Err(error), Err(cleanup)) => Err(format!("{error}; dọn AI: {cleanup}").into()),
            }
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if worker_info {
        let result = runtime.block_on(async {
            let result = backend.ai.capabilities(&Cancellation::default()).await;
            backend.shutdown_ai().await?;
            result
        })?;
        println!("{result:#?}");
        return Ok(());
    }
    if let Some(file) = probe {
        let result = runtime.block_on(backend.probe.probe(&file, &Cancellation::default()))?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    if let Some(file) = media_request {
        if std::fs::metadata(&file)?.len() > 1_048_576 {
            return Err("Tệp request media vượt giới hạn 1 MB.".into());
        }
        let request: backend::MediaRequest = serde_json::from_slice(&std::fs::read(file)?)?;
        let result = runtime.block_on(async {
            let result = backend
                .execute(request, None, &Cancellation::default())
                .await;
            backend.shutdown_ai().await?;
            result
        })?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    let handle = runtime.handle().clone();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 900.0])
            .with_min_inner_size([960.0, 640.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    let result = eframe::run_native(
        APP_TITLE,
        options,
        Box::new({
            let backend = backend.clone();
            move |context| {
                let mut app = ui::NativeApp::new(
                    context,
                    backend,
                    handle,
                    workspace_enabled.then_some(pointer),
                );
                app.storage_startup_notice(restore_note);
                Ok(Box::new(app))
            }
        }),
    );
    runtime.block_on(async {
        let reup = backend.stop_auto_reup().await;
        let queue = backend.stop_queue().await;
        let game = backend.stop_livegame().await;
        let preferences = backend.flush_screen_preferences().await;
        let oauth = backend.oauth.shutdown().await;
        let worker = backend.shutdown_ai().await;
        reup?;
        queue?;
        game?;
        preferences?;
        oauth?;
        worker
    })?;
    runtime.shutdown_timeout(Duration::from_secs(10));
    result.map_err(|error| error.to_string().into())
}

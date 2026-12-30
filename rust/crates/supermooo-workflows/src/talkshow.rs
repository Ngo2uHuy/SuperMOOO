use crate::subtitles::{self, SubtitleEntry};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use supermooo_ai::tts::{native::TtsRequest, service::TtsService, tags, wav};
use supermooo_core::{AppResult, paths::AppPaths};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    dub::{self, DubSegment},
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::TemporaryDirectory,
    stage::{self, StageOptions},
    tools::tempo_chain,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkshowTurn {
    #[serde(alias = "Role")]
    pub role: String,
    #[serde(alias = "Text")]
    pub text: String,
    #[serde(default = "default_pause", alias = "Pause")]
    pub pause: f64,
}
fn default_pause() -> f64 {
    0.35
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TalkshowRequest {
    pub project_metadata: serde_json::Map<String, serde_json::Value>,
    pub title: String,
    pub script: String,
    pub turns: Vec<TalkshowTurn>,
    pub voice_a: String,
    pub voice_b: String,
    pub speed_a: f64,
    pub speed_b: f64,
    pub language: Option<String>,
    pub pause_ms: u32,
    pub stage_path: PathBuf,
    pub scenery_path: PathBuf,
    pub music_path: Option<PathBuf>,
    pub music_volume: f64,
    pub height: i32,
    pub captions: bool,
    pub screen_key: bool,
    pub export: Option<ExportSettings>,
    pub output_path: PathBuf,
}
impl Default for TalkshowRequest {
    fn default() -> Self {
        Self {
            project_metadata: Default::default(),
            title: "Chuyện bên tách trà".into(),
            script: String::new(),
            turns: Vec::new(),
            voice_a: "cpp_vieneu_minh_quan_pro".into(),
            voice_b: "cpp_vieneu_ngoc_huyen".into(),
            speed_a: 1.0,
            speed_b: 1.0,
            language: Some("vi".into()),
            pause_ms: 350,
            stage_path: PathBuf::new(),
            scenery_path: PathBuf::new(),
            music_path: None,
            music_volume: 0.06,
            height: 720,
            captions: true,
            screen_key: true,
            export: None,
            output_path: PathBuf::new(),
        }
    }
}
impl TalkshowRequest {
    pub fn from_project(value: &serde_json::Value, output_path: PathBuf) -> AppResult<Self> {
        use supermooo_data::settings::field;
        let mut request = Self {
            output_path,
            ..Default::default()
        };
        let text = |name: &str| field(value, name).and_then(serde_json::Value::as_str);
        if let Some(title) = text("Title") {
            request.title = title.into();
        }
        if let Some(language) = text("Language") {
            request.language = (!language.is_empty()).then(|| language.into());
        }
        let turns: Vec<TalkshowTurn> = serde_json::from_value(
            field(value, "Turns")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )?;
        if let Some(first) = turns.first().filter(|first| {
            turns
                .iter()
                .all(|turn| (turn.pause - first.pause).abs() < 0.000001)
        }) {
            request.pause_ms = (first.pause * 1000.0).clamp(0.0, 3000.0).round_ties_even() as u32;
        }
        request.turns = turns;
        for (key, voice, speed) in [
            ("Host", &mut request.voice_a, &mut request.speed_a),
            ("Guest", &mut request.voice_b, &mut request.speed_b),
        ] {
            if let Some(setting) = field(value, key) {
                if let Some(id) = field(setting, "VoiceId").and_then(serde_json::Value::as_str) {
                    *voice = id.into();
                }
                if let Some(rate) = field(setting, "Speed").and_then(serde_json::Value::as_f64) {
                    *speed = rate;
                }
            }
        }
        request.stage_path = PathBuf::from(text("Stage").unwrap_or(""));
        request.scenery_path = PathBuf::from(text("Scenery").unwrap_or(""));
        request.music_path = text("Music").filter(|s| !s.is_empty()).map(PathBuf::from);
        if let Some(volume) = field(value, "MusicVolume").and_then(serde_json::Value::as_f64) {
            request.music_volume = volume;
        }
        if let Some(height) = field(value, "Height").and_then(serde_json::Value::as_i64) {
            request.height = height.try_into()?;
        }
        if let Some(captions) = field(value, "Captions").and_then(serde_json::Value::as_bool) {
            request.captions = captions;
        }
        if let Some(key) = field(value, "ScreenKey").and_then(serde_json::Value::as_bool) {
            request.screen_key = key;
        }
        request.export = field(value, "Export")
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        let consumed = [
            "title",
            "language",
            "turns",
            "host",
            "guest",
            "stage",
            "scenery",
            "music",
            "musicvolume",
            "height",
            "captions",
            "screenkey",
            "export",
            "outputfolder",
        ];
        request.project_metadata = value
            .as_object()
            .ok_or("Dữ liệu dự án Talkshow phải là đối tượng JSON.")?
            .iter()
            .filter(|(key, _)| !consumed.contains(&key.to_lowercase().as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(request)
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkshowResult {
    pub path: PathBuf,
    pub subtitle_path: PathBuf,
    pub turns: usize,
    pub duration_seconds: f64,
    pub voices: (String, String),
    pub warnings: Vec<String>,
}
pub fn parse(script: &str, pause: f64) -> AppResult<Vec<TalkshowTurn>> {
    parse_part(script, pause, true)
}
fn parse_part(script: &str, pause: f64, validate: bool) -> AppResult<Vec<TalkshowTurn>> {
    let mut turns: Vec<TalkshowTurn> = Vec::new();
    for raw in script.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let marker = line.split_once(':').and_then(|(speaker, text)| {
            let role = match speaker.trim().to_uppercase().as_str() {
                "MC" | "HOST" | "NGƯỜI DẪN" | "A" | "1" => "host",
                "KHÁCH MỜI" | "KHÁCH" | "GUEST" | "B" | "2" => "guest",
                _ => return None,
            };
            Some((role, text.trim()))
        });
        if let Some((role, text)) = marker {
            turns.push(TalkshowTurn {
                role: role.into(),
                text: text.into(),
                pause,
            });
        } else if let Some(turn) = turns.last_mut() {
            turn.text.push(' ');
            turn.text.push_str(line);
        } else {
            return Err("Mỗi lượt thoại phải bắt đầu bằng MC: hoặc KHÁCH:".into());
        }
    }
    if validate {
        validate_turns(&turns)?;
    }
    Ok(turns)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScriptRequest {
    pub apply_lessons: bool,
    pub lesson_destination_id: Option<String>,
    pub topic: String,
    pub prompt: String,
    pub minutes: u32,
    pub language: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub lessons: Option<String>,
}
impl Default for ScriptRequest {
    fn default() -> Self {
        Self {
            apply_lessons: true,
            lesson_destination_id: None,
            topic: "Gia đình & tình thân".into(),
            prompt: String::new(),
            minutes: 3,
            language: "vi".into(),
            provider: None,
            model: None,
            lessons: None,
        }
    }
}
pub const TOPICS: &[(&str, &str)] = &[
    ("Gia đình & tình thân", "Gia đình & tình thân"),
    ("Tuổi già & con cái", "Tuổi già & con cái"),
    ("Hôn nhân & tình yêu", "Hôn nhân & tình yêu"),
    ("Mâu thuẫn & hòa giải", "Mâu thuẫn & hòa giải"),
    ("Nghị lực & cuộc sống", "Nghị lực & cuộc sống"),
    ("Chủ đề tự nhập", "Chủ đề tự nhập"),
];
pub async fn generate_script(
    llm: &supermooo_ai::llm::LlmRegistry,
    custom: &str,
    request: &ScriptRequest,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<Vec<TalkshowTurn>> {
    use supermooo_ai::llm::{ChatMessage, ChatRole, LlmRequest};
    if request.topic.trim().is_empty() && request.prompt.trim().is_empty() {
        return Err("Chọn chủ đề hoặc nhập prompt.".into());
    }
    if request.topic == "Chủ đề tự nhập" && request.prompt.trim().is_empty() {
        return Err("Nhập prompt cho chủ đề tự chọn.".into());
    }
    if !(1..=90).contains(&request.minutes) {
        return Err("Thời lượng kịch bản từ 1 đến 90 phút.".into());
    }
    if request.topic.encode_utf16().count() > 5000 || request.prompt.encode_utf16().count() > 20000
    {
        return Err("Chủ đề tối đa 5.000 ký tự, prompt tối đa 20.000 ký tự.".into());
    }
    let language = supermooo_core::languages::text_language(&request.language)?;
    let parts = request.minutes.div_ceil(3);
    let mut turns = Vec::new();
    for part in 0..parts {
        cancel.check()?;
        if let Some(progress) = &progress {
            progress(
                f64::from(part) / f64::from(parts),
                &format!("AI viết phần {}/{}…", part + 1, parts),
            );
        }
        let length = 3.min(request.minutes - part * 3);
        let context = format_script(&turns[turns.len().saturating_sub(4)..]);
        let context = context
            .chars()
            .rev()
            .take(3500)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        let values=vec![("part",(part+1).to_string()),("parts",parts.to_string()),("language",language.to_owned()),("minutes",length.to_string()),("words",(length*210).to_string()),("totalMinutes",request.minutes.to_string()),("topic",request.topic.clone()),("request",request.prompt.clone()),
            ("opening",if part==0{"Mở đầu thu hút, giới thiệu câu chuyện. "}else{"Tiếp nối câu chuyện, giữ nguyên nhân vật và các chi tiết đã kể; không chào lại khán giả. "}.into()),
            ("ending",if part==parts-1{"Kết thúc có sự thấu hiểu và lời chào ngắn. "}else{"Chưa kết thúc câu chuyện; mở đường cho phần tiếp theo. "}.into()),
            ("context",if context.is_empty(){String::new()}else{format!("Các đoạn gần nhất để nối mạch:\n{context}")})];
        let instruction = render_script_prompt(custom, &values);
        let mut messages = Vec::new();
        if let Some(lessons) = request.lessons.as_ref().filter(|s| !s.trim().is_empty()) {
            messages.push(ChatMessage {
                role: ChatRole::System,
                content: lessons.clone(),
            });
        }
        messages.push(ChatMessage {
            role: ChatRole::User,
            content: instruction,
        });
        let response = llm
            .complete(
                request.provider.as_deref(),
                &LlmRequest {
                    messages,
                    model: request.model.clone().filter(|v| !v.trim().is_empty()),
                    max_tokens: 8192,
                    temperature: 0.8,
                    ..Default::default()
                },
                cancel,
            )
            .await?;
        let part_turns = parse_part(&response.text, 0.35, false)?;
        if part_turns.is_empty() {
            return Err(format!("AI trả phần {} không có lời thoại.", part + 1).into());
        }
        turns.extend(part_turns);
        if turns.len() > 400 {
            return Err("Kịch bản vượt 400 lượt thoại; giảm thời lượng.".into());
        }
    }
    validate_turns(&turns)?;
    if let Some(progress) = progress {
        progress(1.0, "Đã viết xong kịch bản Talkshow.");
    }
    Ok(turns)
}
pub fn format_script(turns: &[TalkshowTurn]) -> String {
    turns
        .iter()
        .map(|turn| {
            format!(
                "{}: {}",
                if turn.role == "host" { "MC" } else { "KHÁCH" },
                turn.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}
fn render_script_prompt(custom: &str, values: &[(&str, String)]) -> String {
    const DEFAULT: &str = concat!(
        "Viết phần {part}/{parts} của một kịch bản talkshow hư cấu mới bằng {language}. ",
        "Phần này khoảng {minutes} phút, {words} từ. Tổng chương trình {totalMinutes} phút. Chủ đề: {topic}. Yêu cầu của người dùng: {request}. ",
        "MC hỏi chuyện một khách mời. Diễn biến cụ thể, câu hỏi tự nhiên, chi tiết đời thường, cảm xúc tiết chế. {opening}{ending}",
        "Không dùng tên, danh tính hay lời thoại của MC hoặc kênh có thật. Không khẳng định câu chuyện là có thật. ",
        "Chỉ trả về đối thoại; mỗi đoạn bắt đầu đúng MC: hoặc KHÁCH:. Không tiêu đề, không markdown, không chỉ dẫn sân khấu. MC nói ngắn, khách kể dài hơn. ",
        "Khách kể ở ngôi thứ nhất, tự xưng tôi; MC xưng tôi và gọi khách là bạn. Câu văn tự nhiên khi đọc, ngắt đoạn mỗi 2 đến 4 câu. {context}"
    );
    let mut template = if custom.trim().is_empty() {
        DEFAULT
    } else {
        custom
    }
    .to_owned();
    if !template.to_lowercase().contains("khách:") {
        template.push_str("\nChỉ trả về đối thoại; mỗi đoạn bắt đầu đúng MC: hoặc KHÁCH:. Không tiêu đề, không markdown.");
    }
    for (token, append) in [
        ("topic", "\nChủ đề: {topic}."),
        ("request", "\nYêu cầu của người dùng: {request}."),
        ("context", "\n{context}"),
    ] {
        if !template.to_lowercase().contains(&format!("{{{token}}}")) {
            template.push_str(append);
        }
    }
    let mut output = String::new();
    let mut rest = template.as_str();
    while let Some(start) = rest.find('{') {
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        if let Some(end) = rest.find('}') {
            let key = &rest[1..end];
            if !key.is_empty()
                && key.bytes().all(|c| c.is_ascii_alphabetic())
                && let Some((_, value)) = values
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
            {
                output.push_str(value);
                rest = &rest[end + 1..];
                continue;
            }
        }
        output.push('{');
        rest = &rest[1..];
    }
    output.push_str(rest);
    output
}
pub fn validate_turns(turns: &[TalkshowTurn]) -> AppResult<()> {
    if turns.len() < 2
        || !turns.iter().any(|t| t.role == "host")
        || !turns.iter().any(|t| t.role == "guest")
    {
        return Err("Kịch bản cần ít nhất một lượt MC: và một lượt KHÁCH:".into());
    }
    if turns.len() > 400 {
        return Err(
            "Kịch bản vượt 400 lượt thoại; giảm thời lượng hoặc tăng độ dài mỗi lượt.".into(),
        );
    }
    for turn in turns {
        if !["host", "guest"].contains(&turn.role.as_str())
            || turn.text.trim().is_empty()
            || turn.text.encode_utf16().count() > 5000
            || !turn.pause.is_finite()
            || !(0.0..=3.0).contains(&turn.pause)
        {
            return Err("Mỗi lượt thoại cần vai MC/khách, có chữ (tối đa 5.000 ký tự) và nghỉ từ 0 đến 3 giây.".into());
        }
        if tags::strip(&turn.text)?.trim().is_empty() {
            return Err("Lượt thoại không có lời đọc sau khi bỏ thẻ giọng.".into());
        }
    }
    Ok(())
}
pub fn validate(request: &TalkshowRequest) -> AppResult<Vec<TalkshowTurn>> {
    if request.voice_a.trim().is_empty() || request.voice_b.trim().is_empty() {
        return Err("Chọn đủ hai giọng Talkshow.".into());
    }
    if request.pause_ms > 3000 {
        return Err("Khoảng nghỉ mỗi lượt từ 0 đến 3 giây.".into());
    }
    if [request.speed_a, request.speed_b]
        .iter()
        .any(|s| !s.is_finite() || !(0.7..=1.4).contains(s))
    {
        return Err("Tốc độ mỗi giọng từ 0,7 đến 1,4.".into());
    }
    if !request.music_volume.is_finite() || !(0.0..=0.5).contains(&request.music_volume) {
        return Err("Âm lượng nhạc nền từ 0 đến 0,5.".into());
    }
    if !(720..=1080).contains(&request.height) {
        return Err("Độ cao sân khấu từ 720 đến 1080.".into());
    }
    if request.output_path.as_os_str().is_empty()
        || request
            .output_path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("mp4"))
    {
        return Err("Chọn file MP4 xuất Talkshow.".into());
    }
    if request.output_path.exists() || request.output_path.with_extension("srt").exists() {
        return Err("File MP4 hoặc SRT đã tồn tại; chọn tên mới để giữ thành phẩm cũ.".into());
    }
    if !request.script.trim().is_empty() && !request.turns.is_empty() {
        return Err("Chỉ truyền script hoặc turns, tránh bỏ sót chỉnh sửa lời thoại.".into());
    }
    if request.turns.is_empty() {
        parse(&request.script, f64::from(request.pause_ms) / 1000.0)
    } else {
        validate_turns(&request.turns)?;
        Ok(request.turns.clone())
    }
}
pub fn stage_paths(paths: &AppPaths, request: &TalkshowRequest) -> AppResult<(PathBuf, PathBuf)> {
    let pick = |chosen: &Path, name: &str| -> AppResult<PathBuf> {
        let path = if chosen.as_os_str().is_empty() {
            let installed = paths.app_root.join("Assets/talkshow").join(name);
            if installed.is_file() {
                installed
            } else {
                let bytes: &[u8] = match name {
                    "studio.png" => include_bytes!(
                        "../../../../src/SuperMOOO.Workflows/Assets/talkshow/studio.png"
                    ),
                    "coast.png" => include_bytes!(
                        "../../../../src/SuperMOOO.Workflows/Assets/talkshow/coast.png"
                    ),
                    _ => return Err("Ảnh mẫu Talkshow không hợp lệ.".into()),
                };
                let digest = supermooo_core::platform::sha256(bytes)?;
                let cached = paths.cache("talkshow").join(format!("{digest}-{name}"));
                if !cached.is_file() {
                    subtitles::atomic_write(&cached, bytes)?;
                }
                cached
            }
        } else {
            std::path::absolute(chosen)?
        };
        if !path.is_file() {
            return Err(format!("Chưa có hình/video sân khấu: {}", path.display()).into());
        }
        Ok(path)
    };
    Ok((
        pick(&request.stage_path, "studio.png")?,
        pick(&request.scenery_path, "coast.png")?,
    ))
}
pub async fn execute(
    paths: &AppPaths,
    tts: &Arc<TtsService>,
    ffmpeg: &Arc<FfmpegRunner>,
    request: &TalkshowRequest,
    encoder: EncoderProfile,
    progress: Option<Progress>,
    cancel: &Cancellation,
) -> AppResult<TalkshowResult> {
    let turns = validate(request)?;
    let (stage_path, scenery) = stage_paths(paths, request)?;
    let output = std::path::absolute(&request.output_path)?;
    let mut inputs = vec![stage_path.as_path(), scenery.as_path()];
    if let Some(music) = &request.music_path {
        if !music.is_file() {
            return Err("Không tìm thấy nhạc nền.".into());
        }
        inputs.push(music);
    }
    stage::protect_output(&output, &inputs)?;
    stage::protect_output(&output.with_extension("srt"), &inputs)?;
    let route_a = tts
        .route(&request.voice_a, request.language.as_deref(), cancel)
        .await?;
    let route_b = tts
        .route(&request.voice_b, request.language.as_deref(), cancel)
        .await?;
    let work = TemporaryDirectory::new(paths, "aivs-talkshow")?;
    let mut segments = Vec::new();
    let mut cues = Vec::new();
    let mut cursor = 0.0;
    for (index, turn) in turns.iter().enumerate() {
        cancel.check()?;
        if let Some(progress) = &progress {
            progress(
                0.5 * index as f64 / turns.len() as f64,
                &format!("Tạo lượt thoại {}/{}", index + 1, turns.len()),
            );
        }
        let host = turn.role == "host";
        let (voice, route, speed) = if host {
            (&request.voice_a, &route_a, request.speed_a)
        } else {
            (&request.voice_b, &route_b, request.speed_b)
        };
        let raw = work.path().join(format!("turn_{index:04}.wav"));
        let result = tts
            .synthesize_using_route(
                &TtsRequest {
                    text: turn.text.clone(),
                    voice_id: voice.clone(),
                    language: request.language.clone(),
                    output_path: raw,
                    ..Default::default()
                },
                None,
                Some(route),
                cancel,
            )
            .await?;
        let path = if (speed - 1.0).abs() > 0.001 {
            let path = work.path().join(format!("turn_{index:04}.speed.wav"));
            ffmpeg
                .run(
                    FfmpegJob::new(
                        vec![
                            "-i".into(),
                            result.path.as_os_str().to_owned(),
                            "-af".into(),
                            tempo_chain(speed)?.into(),
                            "-c:a".into(),
                            "pcm_s16le".into(),
                        ],
                        Some(path.clone()),
                        Some(result.duration_seconds / speed),
                        "Tốc độ lượt thoại",
                    ),
                    None,
                    cancel,
                )
                .await?;
            path
        } else {
            result.path
        };
        let (speaking, _) = wav::describe_file(&path)?;
        if speaking <= 0.05 {
            return Err(format!("Lượt thoại {} không có âm thanh hợp lệ.", index + 1).into());
        }
        let plain = tags::strip(&turn.text)?;
        let words = plain.split_whitespace().collect::<Vec<_>>();
        let mut offset = cursor;
        for piece in words.chunks(14) {
            let end = offset + speaking * piece.len() as f64 / words.len() as f64;
            cues.push(SubtitleEntry {
                start: offset,
                end,
                text: format!("{}: {}", if host { "MC" } else { "Khách" }, piece.join(" ")),
                translation: String::new(),
                words: None,
            });
            offset = end;
        }
        segments.push(DubSegment {
            path,
            start: cursor,
        });
        cursor += speaking + turn.pause;
    }
    let assembled = work.path().join("dialogue.wav");
    dub::assemble(
        paths, ffmpeg, &segments, cursor, &assembled, 48000, None, cancel,
    )
    .await?;
    let plan = ExportPlan::resolve(request.export.as_ref(), stage::size(request.height));
    let (cw, ch) = plan
        .as_ref()
        .map_or(stage::size(request.height), |p| (p.width, p.height));
    let ass = work.path().join("caps.ass");
    if request.captions {
        tokio::fs::write(&ass, caption_ass(&cues, cw, ch)).await?;
    }
    let srt = work.path().join("captions.srt");
    subtitles::write_srt(&srt, &cues, false)?;
    let scaled = progress.map(|sink| {
        Arc::new(move |fraction: f64, message: &str| sink(0.5 + fraction * 0.5, message))
            as Progress
    });
    let warnings = stage::render(
        ffmpeg,
        StageOptions {
            stage: &stage_path,
            scenery: &scenery,
            screen_key: request.screen_key,
            height: request.height,
            dialogue: &assembled,
            music: request.music_path.as_deref(),
            music_volume: request.music_volume,
            captions: request.captions.then_some(ass.as_path()),
            export: request.export.as_ref(),
        },
        cursor,
        &output,
        encoder,
        scaled,
        cancel,
    )
    .await?;
    let subtitle_path = output.with_extension("srt");
    subtitles::atomic_write(&subtitle_path, &tokio::fs::read(srt).await?)?;
    Ok(TalkshowResult {
        path: output,
        subtitle_path,
        turns: turns.len(),
        duration_seconds: cursor,
        voices: (route_a.1, route_b.1),
        warnings,
    })
}
fn caption_ass(cues: &[SubtitleEntry], width: i32, height: i32) -> String {
    let font = (f64::from(width.min(height)) * 0.045).round_ties_even() as i32;
    let margin = (f64::from(width) * 0.05).round_ties_even() as i32;
    let bottom = (f64::from(height) * 0.06).round_ties_even() as i32;
    let mut text = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {width}\nPlayResY: {height}\nWrapStyle: 0\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,{font},&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,3,0,2,{margin},{margin},{bottom},1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    for cue in cues {
        let escaped = cue
            .text
            .replace(['{', '}', '\\'], "")
            .replace('\r', "")
            .replace('\n', "\\N");
        text.push_str(&format!(
            "Dialogue: 0,{},{},Default,,0,0,0,,{}\n",
            ass_time(cue.start),
            ass_time(cue.end),
            escaped
        ));
    }
    text
}
fn ass_time(seconds: f64) -> String {
    let cs = (seconds * 100.0).round_ties_even() as u64;
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360000,
        cs / 6000 % 60,
        cs / 100 % 60,
        cs % 100
    )
}

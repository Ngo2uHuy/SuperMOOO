use super::{Chapter, Options, Project, Renderer, save};
use crate::tts_studio::scaled;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use supermooo_ai::{
    asr::AsrOptions,
    llm::{ChatMessage, ChatRole, LlmRegistry, LlmRequest},
    translation::{TranslateOptions, TranslatorRouter, split_text},
};
use supermooo_core::{AppResult, languages, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    ffmpeg::{FfmpegJob, Progress},
    overlay::TemporaryDirectory,
    speech::split_speech,
    tools::format_number as number,
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Silence {
    pub threshold_db: f64,
    pub min_seconds: f64,
    pub chapter_seconds: f64,
}
impl Default for Silence {
    fn default() -> Self {
        Self {
            threshold_db: -35.0,
            min_seconds: 2.5,
            chapter_seconds: 180.0,
        }
    }
}

impl Renderer<'_> {
    pub async fn split(
        &self,
        chapter: &Chapter,
        silence: Silence,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Vec<Chapter>> {
        if chapter.is_text
            || !(-70.0..=-5.0).contains(&silence.threshold_db)
            || !(0.1..=180.0).contains(&silence.min_seconds)
            || !(0.1..=7200.0).contains(&silence.chapter_seconds)
        {
            return Err("Chọn chương audio và ngưỡng tách hợp lệ.".into());
        }
        let source = chapter
            .source_path
            .as_ref()
            .filter(|path| path.is_file())
            .ok_or("Thiếu nguồn chương audio.")?;
        let media = self.probe.probe(source, cancel).await?;
        let start = chapter.clip_start.unwrap_or_default();
        let end = chapter
            .clip_end
            .unwrap_or(media.duration_seconds)
            .min(media.duration_seconds);
        if media.audio.is_none() || !end.is_finite() || end - start < 2.0 * silence.chapter_seconds
        {
            return Err("Thời lượng không đủ để tách chương theo các ngưỡng đã chọn.".into());
        }
        let work = TemporaryDirectory::new(self.paths, "audiobook-silence")?;
        let filter = format!(
            "atrim=duration={},silencedetect=noise={}dB:d={},ametadata=mode=print:file=silence.txt",
            number(end - start, 6),
            number(silence.threshold_db, 2),
            number(silence.min_seconds, 3)
        );
        let mut job = FfmpegJob::new(
            vec![
                "-ss".into(),
                number(start, 6).into(),
                "-i".into(),
                source.as_os_str().into(),
                "-map".into(),
                "0:a:0".into(),
                "-vn".into(),
                "-af".into(),
                filter.into(),
                "-f".into(),
                "null".into(),
                "-".into(),
            ],
            None,
            Some(end - start),
            "Dò khoảng lặng",
        );
        job.working_directory = Some(work.path().into());
        self.ffmpeg.run(job, progress, cancel).await?;
        let content = match tokio::fs::read_to_string(work.path().join("silence.txt")).await {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let mut points = vec![start];
        let mut active = None;
        let mut previous = start;
        for line in content.lines() {
            if let Some(value) = line.strip_prefix("lavfi.silence_start=") {
                active = value.parse::<f64>().ok();
            } else if let Some(value) = line.strip_prefix("lavfi.silence_end=")
                && let Some(at) = active.take()
                && let Ok(to) = value.parse::<f64>()
            {
                let point = start + (at + to) / 2.0;
                if point - previous >= silence.chapter_seconds
                    && end - point >= silence.chapter_seconds
                {
                    points.push(point);
                    previous = point;
                }
            }
        }
        if points.len() == 1 {
            return Err("Không tìm thấy khoảng lặng phù hợp để tách chương.".into());
        }
        if points.len() > super::MAX_CHAPTERS {
            return Err("Điểm tách tạo quá 500 chương.".into());
        }
        points.push(end);
        points
            .windows(2)
            .enumerate()
            .map(|(i, bounds)| {
                Ok(Chapter {
                    id: platform::new_id()?,
                    title: format!(
                        "{} - Phần {}",
                        chapter.title.chars().take(140).collect::<String>(),
                        i + 1
                    ),
                    source_path: chapter.source_path.clone(),
                    image_path: chapter.image_path.clone(),
                    clip_start: Some(round_time(bounds[0])),
                    clip_end: (i + 2 < points.len() || chapter.clip_end.is_some())
                        .then(|| round_time(bounds[1])),
                    ..Chapter::default()
                })
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn prepare(
        &self,
        project: &mut Project,
        path: &Path,
        force: Option<&str>,
        translator: &TranslatorRouter,
        llm: &LlmRegistry,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        project.validate()?;
        let options = project.options.clone();
        if options.mode == "keep" || project.chapters.is_empty() {
            return Err(
                "Chọn chế độ dịch hoặc kể lại và thêm chương trước khi chuẩn bị lời.".into(),
            );
        }
        let target = languages::locale_code(&options.target_language)?;
        if target == "auto" {
            return Err("Chọn ngôn ngữ đích cho sách nói.".into());
        }
        if let Some(id) = force
            && !project.chapters.iter().any(|chapter| chapter.id == id)
        {
            return Err("Không còn chương cần chuẩn bị lại.".into());
        }
        let source = languages::locale_code(&options.source_language)?;
        let mut asr = AsrOptions {
            language: source.clone(),
            word_timestamps: false,
            ..AsrOptions::default()
        };
        if project
            .chapters
            .iter()
            .any(|chapter| !chapter.is_text && force.is_none_or(|id| id == chapter.id))
        {
            self.asr.configure(&mut asr)?;
        }
        let work = TemporaryDirectory::new(self.paths, "audiobook-prepare")?;
        let translation = if options.mode == "translate" {
            Some(translator.resolve(None, cancel).await?)
        } else {
            None
        };
        let llm_settings = if options.mode == "retell" {
            Some(llm.models_settings().await?)
        } else {
            None
        };
        let provider = options
            .llm_provider
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .or_else(|| {
                llm_settings
                    .as_ref()
                    .map(|settings| settings.text_provider.as_str())
            });
        let model = options
            .llm_model
            .as_ref()
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .or_else(|| {
                llm_settings
                    .as_ref()
                    .filter(|settings| Some(settings.text_provider.as_str()) == provider)
                    .map(|settings| settings.text_model.clone())
            });
        let count = project.chapters.len();
        for i in 0..count {
            cancel.check()?;
            let chapter = &mut project.chapters[i];
            if force.is_some_and(|id| id != chapter.id) {
                continue;
            }
            if force.is_none()
                && !chapter.text.trim().is_empty()
                && chapter.prepared_key.as_deref().is_some_and(|key| {
                    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
                })
            {
                // Dự án WPF đã có lời có thể đã được sửa. Giữ lời cho tới khi người dùng yêu cầu làm lại chương.
                continue;
            }
            let stage = scaled(&progress, i as f64 / count as f64, 1.0 / count as f64);
            if !chapter.is_text {
                let cues = self
                    .recognize(
                        chapter,
                        &asr,
                        options.reuse_cache && force.is_none(),
                        work.path(),
                        scaled(&stage, 0.0, 0.3),
                        cancel,
                    )
                    .await?;
                chapter.source_text = cues
                    .into_iter()
                    .map(|cue| cue.text)
                    .collect::<Vec<_>>()
                    .join("\n\n");
            }
            if chapter.source_text.trim().is_empty() {
                return Err(format!("Chương «{}» không có lời gốc.", chapter.title).into());
            }
            let context = options.translation_context.trim();
            let context = if context.is_empty() {
                format!("Sách nói: {}", project.title)
            } else {
                context.into()
            };
            let key = platform::sha256(&serde_json::to_vec(&json!([
                1,
                options.mode,
                source,
                target,
                context,
                options.retell_style,
                options.retell_extra,
                provider,
                model,
                translation.map(|t| t.as_str()),
                chapter.source_text
            ]))?)?;
            let key = format!("rust-{key}");
            if force.is_none()
                && chapter.prepared_key.as_ref() == Some(&key)
                && !chapter.text.trim().is_empty()
            {
                continue;
            }
            if let Some(progress) = &stage {
                progress(0.35, &format!("Chuẩn bị lời chương {}", chapter.title));
            }
            chapter.text = if let Some(backend) = translation {
                let blocks = split_speech(&chapter.source_text);
                let mut text = String::new();
                let options = TranslateOptions {
                    source_language: source.clone(),
                    target_language: target.clone(),
                    context: Some(context),
                };
                for batch in blocks.chunks(20) {
                    cancel.check()?;
                    let values = batch
                        .iter()
                        .map(|block| block.text.clone())
                        .collect::<Vec<_>>();
                    let translated = translator
                        .translate(backend, &values, &options, None, cancel)
                        .await?;
                    if translated.len() != batch.len() {
                        return Err("Bộ dịch trả số khối không khớp lời gốc.".into());
                    }
                    for (text_out, block) in translated.iter().zip(batch) {
                        text.push_str(text_out.trim());
                        if let Some(pause) = block.pause_after {
                            text.push_str(&format!(" [nghỉ {}s]", number(pause, 3)));
                        }
                        text.push_str(if block.ends_paragraph { "\n\n" } else { " " });
                    }
                }
                text.trim().into()
            } else {
                retell(
                    llm,
                    &options,
                    &project.title,
                    chapter,
                    &target,
                    (provider, model.as_deref()),
                    cancel,
                )
                .await?
            };
            if chapter.text.trim().is_empty() {
                return Err("Bộ xử lý trả lời chương rỗng.".into());
            }
            chapter.prepared_key = Some(key);
            cancel.check()?;
            save(project, path)?;
        }
        if let Some(progress) = progress {
            progress(1.0, "Đã chuẩn bị lời, có thể sửa trước khi dựng.");
        }
        Ok(())
    }
}

fn round_time(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

async fn retell(
    llm: &LlmRegistry,
    options: &Options,
    book: &str,
    chapter: &Chapter,
    target: &str,
    (provider, model): (Option<&str>, Option<&str>),
    cancel: &Cancellation,
) -> AppResult<String> {
    let task = match options.retell_style.as_str() {
        "retell" => {
            "Kể lại đầy đủ bằng lời tự nhiên khi đọc to, giữ mọi tình tiết, không thêm chi tiết mới."
        }
        "keypoints" => {
            "Trình bày các ý chính thành các đoạn văn nói ngắn, có câu dẫn, không gạch đầu dòng."
        }
        _ => "Tóm tắt còn khoảng 10–15% độ dài gốc, giữ mạch và ý quan trọng.",
    };
    let system = format!(
        "Biên tập lời sách nói. {task} Viết hoàn toàn bằng {}. Chỉ trả nội dung, tách đoạn bằng dòng trống, không định dạng Markdown. Yêu cầu thêm: {}",
        languages::text_language(target)?,
        options.retell_extra.trim()
    );
    let complete = |content: String| {
        let request = LlmRequest {
            messages: vec![
                ChatMessage {
                    role: ChatRole::System,
                    content: system.clone(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    content,
                },
            ],
            model: model.map(str::to_owned),
            max_tokens: 8192,
            temperature: 0.7,
            json_output: false,
        };
        async move {
            let response = llm.complete(provider, &request, cancel).await?;
            let text = response
                .text
                .trim()
                .lines()
                .filter(|line| !line.trim_start().starts_with("```"))
                .map(|line| line.trim_start_matches('#').trim_start())
                .collect::<Vec<_>>()
                .join("\n");
            if text.trim().is_empty() {
                return Err("AI trả lời chương rỗng.".into());
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(text)
        }
    };
    let chunks = split_text(&chapter.source_text, 7000);
    let mut result: Vec<String> = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let mut prompt = format!(
            "Sách: {book}\nChương: {}\nPhần {}/{}",
            chapter.title,
            i + 1,
            chunks.len()
        );
        if options.retell_style == "retell"
            && let Some(last) = result.last()
        {
            let start = last.char_indices().rev().nth(599).map_or(0, |(i, _)| i);
            prompt.push_str("\nNối mạch đoạn trước, không lặp lại: ");
            prompt.push_str(&last[start..]);
        }
        prompt.push_str("\n\nNội dung gốc:\n");
        prompt.push_str(chunk);
        result.push(complete(prompt).await?);
    }
    let text = result.join("\n\n");
    if options.retell_style != "retell" && result.len() > 1 {
        complete(format!(
            "Gộp các bản tóm tắt sau thành bài liền mạch:\n\n{text}"
        ))
        .await
    } else {
        Ok(text)
    }
}

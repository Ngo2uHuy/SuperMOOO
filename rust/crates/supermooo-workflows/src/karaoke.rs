#[path = "karaoke_align.rs"]
mod align;

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use supermooo_ai::{
    asr::{AsrOptions, LocalWhisperAsr, Transcript},
    audio::AudioCleanup,
};
use supermooo_core::{AppResult, languages, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::{
    audio::WavPreparer,
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings, even},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    karaoke_ass::{self, Layout},
    overlay::TemporaryDirectory,
    probe::MediaProbe,
    subtitles::Cue,
    tools::format_number,
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Background {
    #[default]
    Source,
    Video,
    Image,
    Color,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub language: String,
    pub lyrics: String,
    pub lyrics_file: Option<PathBuf>,
    pub separation_quality: String,
    pub vocal_volume: f64,
    pub background: Background,
    pub background_path: Option<PathBuf>,
    pub background_color: String,
    pub zoom: bool,
    pub text_color: String,
    pub sung_color: String,
    pub font_name: String,
    pub title: String,
    pub show_title: bool,
    pub pitch_semitones: i32,
    pub tempo_percent: u32,
    pub lyrics_offset: f64,
    pub export: Option<ExportSettings>,
    pub output_folder: Option<PathBuf>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            lyrics: String::new(),
            lyrics_file: None,
            separation_quality: "roformer".into(),
            vocal_volume: 0.0,
            background: Background::Source,
            background_path: None,
            background_color: "#101828".into(),
            zoom: true,
            text_color: "#FFFFFF".into(),
            sung_color: "#FF6600".into(),
            font_name: String::new(),
            title: String::new(),
            show_title: false,
            pitch_semitones: 0,
            tempo_percent: 100,
            lyrics_offset: 0.0,
            export: None,
            output_folder: None,
        }
    }
}
impl Options {
    pub fn validate(&self) -> AppResult<()> {
        if self.lyrics.encode_utf16().count() > 20_000 {
            return Err("Lời bài hát tối đa 20.000 ký tự.".into());
        }
        if !(0.0..=0.3).contains(&self.vocal_volume)
            || !(-6..=6).contains(&self.pitch_semitones)
            || !(80..=120).contains(&self.tempo_percent)
            || !(-1.0..=1.0).contains(&self.lyrics_offset)
        {
            return Err(
                "Giọng gốc từ 0 đến 30%, tone từ -6 đến +6, tốc độ 80–120% và lệch lời ±1 giây."
                    .into(),
            );
        }
        if [&self.background_color, &self.text_color, &self.sung_color]
            .iter()
            .any(|value| {
                value
                    .strip_prefix('#')
                    .is_none_or(|hex| hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()))
            })
        {
            return Err("Màu phải có dạng #RRGGBB.".into());
        }
        if !matches!(self.separation_quality.as_str(), "roformer" | "mdx")
            || self.font_name.chars().count() > 120
            || self.title.chars().count() > 300
        {
            return Err("Chất lượng tách giọng, tên font hoặc tiêu đề không hợp lệ.".into());
        }
        languages::locale_code(&self.language)?;
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewLine {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub doubtful: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prepared {
    pub source: PathBuf,
    pub title: String,
    pub language: String,
    pub lyrics_source: String,
    pub lyrics: Vec<String>,
    pub line_starts: Option<Vec<f64>>,
    pub lines: Vec<ReviewLine>,
    pub transcript: Transcript,
    pub warnings: Vec<String>,
    pub background: Option<PathBuf>,
    pub duration_seconds: f64,
    #[serde(default)]
    pub has_video: Option<bool>,
    pub source_bytes: u64,
    pub source_modified: std::time::SystemTime,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub path: PathBuf,
    pub output_audio: PathBuf,
    pub ass_file: PathBuf,
    pub lrc_file: PathBuf,
    pub matched_ratio: f64,
    pub duration_seconds: f64,
    pub warnings: Vec<String>,
}

pub struct Services<'a> {
    pub paths: &'a AppPaths,
    pub probe: &'a MediaProbe,
    pub ffmpeg: &'a Arc<FfmpegRunner>,
    pub cleanup: &'a AudioCleanup,
    pub wav: &'a WavPreparer,
    pub asr: &'a LocalWhisperAsr,
}

impl Services<'_> {
    pub async fn prepare(
        &self,
        source: &Path,
        options: &Options,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Prepared> {
        options.validate()?;
        let source = std::path::absolute(source)?;
        if !source.is_file() {
            return Err("Chọn file bài hát trên máy.".into());
        }
        let metadata = tokio::fs::metadata(&source).await?;
        let info = self.probe.probe(&source, cancel).await?;
        let duration = info.duration_seconds;
        if info.audio.is_none() || !(0.1..=14_400.0).contains(&duration) {
            return Err("Nguồn cần có âm thanh và dài tối đa 4 giờ.".into());
        }
        let (lines, starts) = read_lyrics(options).await?;
        let separation = super::separation::execute(
            self.paths,
            self.cleanup,
            self.ffmpeg,
            self.probe,
            &source,
            &options.separation_quality,
            super::tts_studio::scaled(&progress, 0.0, 0.55),
            cancel,
        )
        .await?;
        let background = separation.background_path.ok_or_else(|| {
            format!(
                "Không tạo được nhạc không lời. {}",
                separation.warnings.join(" ")
            )
        })?;
        let work = TemporaryDirectory::new(self.paths, "karaoke-prepare")?;
        let voice = work.path().join("vocals.wav");
        self.extract_vocals(&source, &background, &voice, duration, cancel)
            .await?;
        let wav = self.wav.prepare(&voice, 16_000, cancel).await?;
        let selected = languages::locale_code(&options.language)?;
        let asr_language = match selected.as_str() {
            "auto" => "",
            "zh-TW" | "zh-CN" => "zh",
            _ => selected.split('-').next().unwrap_or(""),
        };
        let mut transcript = self
            .asr
            .transcribe(
                &wav.path,
                &AsrOptions {
                    language: asr_language.to_owned(),
                    vad_filter: false,
                    condition_on_previous_text: Some(false),
                    hallucination_silence_threshold: Some(2.0),
                    ..Default::default()
                },
                super::tts_studio::scaled(&progress, 0.58, 0.38),
                cancel,
            )
            .await?;
        if selected != "auto" {
            transcript.language = selected;
        }
        transcript.duration_seconds = duration;
        let (cues, ratio) = align::align(&transcript, &lines, starts.as_deref(), cancel)?;
        if cues.is_empty() {
            return Err("Whisper chưa nhận được lời. Hãy nhập lời rồi chuẩn bị lại.".into());
        }
        let mut warnings = separation.warnings;
        if lines.is_empty() {
            warnings.push("Lời do Whisper nhận diện. Hãy nghe và soát chữ trước khi dựng.".into());
        } else if ratio < 0.5 {
            warnings.push(format!(
                "Khớp {:.0}% đơn vị lời. Kiểm tra mốc và nội dung.",
                ratio * 100.0
            ));
        }
        let review = cues
            .into_iter()
            .map(|cue| {
                let doubtful = if lines.is_empty() {
                    transcript
                        .segments
                        .iter()
                        .flat_map(|s| &s.words)
                        .filter(|w| {
                            w.probability < 0.5 && w.start >= cue.start && w.start < cue.end
                        })
                        .map(|w| w.text.trim().to_owned())
                        .collect()
                } else {
                    Vec::new()
                };
                ReviewLine {
                    start: cue.start,
                    end: cue.end,
                    text: cue.text,
                    doubtful,
                }
            })
            .collect::<Vec<_>>();
        let lyrics_source = if lines.is_empty() { "asr" } else { "pasted" }.to_owned();
        let lyrics = if lines.is_empty() {
            review.iter().map(|l| l.text.clone()).collect()
        } else {
            lines
        };
        Ok(Prepared {
            title: source
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            source,
            language: transcript.language.clone(),
            lyrics_source,
            lyrics,
            line_starts: starts,
            lines: review,
            transcript,
            warnings,
            background: Some(background),
            duration_seconds: duration,
            has_video: Some(info.video.is_some()),
            source_bytes: metadata.len(),
            source_modified: metadata.modified()?,
        })
    }

    async fn extract_vocals(
        &self,
        source: &Path,
        background: &Path,
        output: &Path,
        duration: f64,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        // Background from the worker is the original at 44.1 kHz minus the isolated vocal.
        let args = vec![
            "-i".into(), source.as_os_str().to_owned(), "-i".into(), background.as_os_str().to_owned(),
            "-filter_complex".into(),
            "[0:a:0]aformat=sample_rates=44100:channel_layouts=stereo[o];[1:a:0]aformat=sample_rates=44100:channel_layouts=stereo,aeval=exprs='-val(0)|-val(1)':c=stereo[b];[o][b]amix=inputs=2:normalize=0:duration=first[vocal]".into(),
            "-map".into(), "[vocal]".into(), "-c:a".into(), "pcm_f32le".into(),
        ];
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    args,
                    Some(output.to_owned()),
                    Some(duration),
                    "Tách phần giọng",
                ),
                None,
                cancel,
            )
            .await?;
        Ok(())
    }

    pub async fn render(
        &self,
        prepared: Prepared,
        options: &Options,
        output_root: &Path,
        encoder: EncoderProfile,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<Output> {
        options.validate()?;
        cancel.check()?;
        let metadata = tokio::fs::metadata(&prepared.source).await?;
        if metadata.len() != prepared.source_bytes
            || metadata.modified()? != prepared.source_modified
        {
            return Err("Bài hát nguồn đã đổi. Hãy chuẩn bị lời lại.".into());
        }
        let original_duration = prepared.duration_seconds;
        if !(0.1..=14_400.0).contains(&original_duration) {
            return Err("Thời lượng chuẩn bị lời không hợp lệ.".into());
        }
        let mut warnings = prepared.warnings;
        let background = match prepared.background {
            Some(path) if path.is_file() => path,
            _ => {
                let separated = super::separation::execute(
                    self.paths,
                    self.cleanup,
                    self.ffmpeg,
                    self.probe,
                    &prepared.source,
                    &options.separation_quality,
                    super::tts_studio::scaled(&progress, 0.0, 0.18),
                    cancel,
                )
                .await?;
                warnings.extend(separated.warnings);
                separated.background_path.ok_or(
                    "Không tìm thấy nhạc nền đã tách. Kiểm tra model tách giọng rồi thử lại.",
                )?
            }
        };
        self.cleanup
            .validate_background(&background, original_duration, cancel)
            .await?;
        let (mut lyrics, supplied_starts) = read_lyrics(options).await?;
        let keep_asr =
            prepared.lyrics_source == "asr" && (lyrics.is_empty() || lyrics == prepared.lyrics);
        if lyrics.is_empty() && !keep_asr {
            lyrics = prepared.lyrics;
        }
        let starts = supplied_starts
            .or(prepared.line_starts)
            .filter(|s| s.len() == lyrics.len());
        let (mut cues, ratio) = align::align(
            &prepared.transcript,
            if keep_asr { &[] } else { &lyrics },
            starts.as_deref(),
            cancel,
        )?;
        let tempo = f64::from(options.tempo_percent) / 100.0;
        let duration = original_duration / tempo;
        scale_cues(&mut cues, tempo, options.lyrics_offset, duration);
        if cues.is_empty() {
            return Err("Không có lời hợp lệ để dựng.".into());
        }
        let visual = match options.background {
            Background::Source => Some(prepared.source.clone()),
            Background::Video | Background::Image => Some(std::path::absolute(
                options
                    .background_path
                    .as_ref()
                    .ok_or("Chọn file nền karaoke.")?,
            )?),
            Background::Color => None,
        };
        let source_size = if let Some(path) = &visual {
            let info = self.probe.probe(path, cancel).await?;
            if info.video.is_none() {
                return Err("Nguồn nền không có hình. Hãy chọn video, ảnh hoặc màu nền.".into());
            }
            info.display_size()
        } else {
            (1920, 1080)
        };
        let plan = ExportPlan::resolve_for(options.export.as_ref(), source_size, 30.0, None);
        let (w, h) = plan
            .as_ref()
            .map_or_else(|| fit(source_size), |p| (p.width, p.height));
        let work = TemporaryDirectory::new_in(output_root, "karaoke-stage")?;
        let ass = work.path().join("karaoke.ass");
        let lrc = work.path().join("karaoke.lrc");
        let beat = work.path().join("beat.wav");
        let video = work.path().join("karaoke.mp4");
        let title = options
            .show_title
            .then_some(if options.title.trim().is_empty() {
                prepared.title.as_str()
            } else {
                options.title.trim()
            });
        let language = &prepared.language;
        let spaced = align::spaced(language);
        let layout = Layout {
            width: w,
            height: h,
            spaced,
            title,
            font: if options.font_name.trim().is_empty() {
                font(language)
            } else {
                options.font_name.trim()
            },
            text_color: &options.text_color,
            sung_color: &options.sung_color,
        };
        tokio::fs::write(&ass, karaoke_ass::write(&cues, &layout)).await?;
        tokio::fs::write(&lrc, karaoke_ass::lrc(&cues, spaced, title)).await?;
        let shift = if options.pitch_semitones == 0 && options.tempo_percent == 100 {
            "anull".to_owned()
        } else {
            let pitch = 2.0_f64.powf(f64::from(options.pitch_semitones) / 12.0);
            format!("rubberband=pitch={pitch:.6}:tempo={tempo:.3}")
        };
        const LOUDNESS: &str = "loudnorm=I=-14:TP=-1.5:LRA=11";
        let beat_args = vec![
            "-i".into(),
            background.as_os_str().to_owned(),
            "-map".into(),
            "0:a:0".into(),
            "-af".into(),
            format!("{shift},{LOUDNESS}").into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-c:a".into(),
            "pcm_s16le".into(),
            "-rf64".into(),
            "auto".into(),
        ];
        self.ffmpeg
            .run(
                FfmpegJob::new(
                    beat_args,
                    Some(beat.clone()),
                    Some(duration),
                    "Xuất nhạc không lời",
                ),
                super::tts_studio::scaled(&progress, 0.18, 0.12),
                cancel,
            )
            .await?;
        let mut args = Vec::<OsString>::new();
        match options.background {
            Background::Video => args.extend(["-stream_loop".into(), "-1".into()]),
            Background::Image => {
                args.extend(["-loop".into(), "1".into(), "-framerate".into(), "30".into()])
            }
            _ => {}
        }
        if let Some(path) = visual {
            args.extend(["-i".into(), path.into_os_string()]);
        } else {
            args.extend([
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                format!(
                    "color=c=0x{}:s={w}x{h}:r=30",
                    &options.background_color[1..]
                )
                .into(),
            ]);
        }
        let mut graph = visual_graph(options, plan.as_ref(), source_size, (w, h), tempo, duration);
        let audio_map = if options.vocal_volume > 0.0 {
            let voice = work.path().join("vocal.tmp.wav");
            self.extract_vocals(
                &prepared.source,
                &background,
                &voice,
                original_duration,
                cancel,
            )
            .await?;
            args.extend([
                "-i".into(),
                background.into_os_string(),
                "-i".into(),
                voice.into_os_string(),
            ]);
            graph.push_str(&format!(";[1:a]{shift}[b];[2:a]{shift},volume={:.3}[g];[b][g]amix=inputs=2:normalize=0:duration=first,{LOUDNESS}[a]",
                options.vocal_volume));
            "[a]"
        } else {
            args.extend(["-i".into(), beat.as_os_str().to_owned()]);
            "1:a:0"
        };
        args.extend([
            "-filter_complex".into(),
            graph.into(),
            "-map".into(),
            "[v]".into(),
            "-map".into(),
            audio_map.into(),
        ]);
        args.extend(plan.as_ref().map_or_else(
            || encoder.video_args(Some("veryfast"), None, 20),
            |p| p.video_args_with_preset(encoder, "veryfast"),
        ));
        args.extend([
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "192k".into(),
            "-ar".into(),
            "48000".into(),
            "-movflags".into(),
            "+faststart".into(),
            "-t".into(),
            format_number(duration, 6).into(),
        ]);
        let mut job = FfmpegJob::new(
            args,
            Some(video.clone()),
            Some(duration),
            "Dựng video karaoke",
        );
        job.working_directory = Some(work.path().to_owned());
        self.ffmpeg
            .run(
                job,
                super::tts_studio::scaled(&progress, 0.30, 0.70),
                cancel,
            )
            .await?;
        if let Some(plan) = &plan {
            warnings.extend(plan.limit_warnings(duration, std::fs::metadata(&video)?.len()));
        }
        let name = super::youtube::safe_name(&prepared.title, 0);
        let root = output_root.join(format!("{name}-karaoke-{}", &platform::new_id()?[..8]));
        let product = TemporaryDirectory::new_in(output_root, "karaoke-product")?;
        for file in [&video, &beat, &ass, &lrc] {
            tokio::fs::rename(
                file,
                product
                    .path()
                    .join(file.file_name().ok_or("Thiếu tên thành phẩm.")?),
            )
            .await?;
        }
        cancel.check()?;
        platform::publish_new(product.path(), &root)?;
        Ok(Output {
            path: root.join("karaoke.mp4"),
            output_audio: root.join("beat.wav"),
            ass_file: root.join("karaoke.ass"),
            lrc_file: root.join("karaoke.lrc"),
            matched_ratio: ratio,
            duration_seconds: duration,
            warnings,
        })
    }
}

async fn read_lyrics(options: &Options) -> AppResult<(Vec<String>, Option<Vec<f64>>)> {
    if !options.lyrics.trim().is_empty() {
        return Ok((align::split_lines(&options.lyrics), None));
    }
    let Some(path) = &options.lyrics_file else {
        return Ok((Vec::new(), None));
    };
    if tokio::fs::metadata(path).await?.len() > 512 * 1024 {
        return Err("File lời vượt 512 KB.".into());
    }
    let text = super::subtitles::read_text(path)?;
    if text.encode_utf16().count() > 20_000 {
        return Err("File lời vượt 20.000 ký tự.".into());
    }
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lrc"))
    {
        return Ok((align::split_lines(&text), None));
    }
    let mut stamped = Vec::new();
    for line in text.lines() {
        let mut tail = line.trim();
        let mut times = Vec::new();
        while let Some((tag, rest)) = tail.strip_prefix('[').and_then(|s| s.split_once(']')) {
            let Some((m, s)) = tag.split_once(':') else {
                break;
            };
            let (Ok(m), Ok(s)) = (m.parse::<u32>(), s.replace(',', ".").parse::<f64>()) else {
                break;
            };
            if !(0.0..60.0).contains(&s) {
                break;
            }
            times.push(f64::from(m) * 60.0 + s);
            tail = rest;
        }
        let mut clean = String::new();
        let mut in_tag = false;
        for c in tail.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                _ if !in_tag => clean.push(c),
                _ => {}
            }
        }
        if !clean.trim().is_empty() {
            stamped.extend(times.into_iter().map(|at| (at, clean.trim().to_owned())));
        }
    }
    if stamped.is_empty() {
        return Err("Không tìm thấy mốc lời trong file LRC.".into());
    }
    stamped.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (times, lyrics) = stamped.into_iter().unzip();
    Ok((lyrics, Some(times)))
}

fn scale_cues(cues: &mut Vec<Cue>, tempo: f64, offset: f64, duration: f64) {
    let map = |t: f64| ((t + offset) / tempo).clamp(0.0, duration);
    for cue in cues.iter_mut() {
        cue.start = map(cue.start);
        cue.end = map(cue.end);
        if let Some(words) = &mut cue.words {
            for word in words.iter_mut() {
                word.start = map(word.start);
                word.end = map(word.end);
            }
            words.retain(|w| w.start < duration && w.end > 0.0);
        }
    }
    cues.retain(|cue| {
        cue.end - cue.start >= 0.01 && cue.words.as_ref().is_some_and(|w| !w.is_empty())
    });
}

fn fit((w, h): (i32, i32)) -> (i32, i32) {
    let scale = 1.0_f64
        .min(1080.0 / f64::from(w.min(h).max(1)))
        .min(3840.0 / f64::from(w.max(h).max(1)));
    (even(scale * f64::from(w)), even(scale * f64::from(h)))
}

fn visual_graph(
    options: &Options,
    plan: Option<&ExportPlan>,
    source: (i32, i32),
    (w, h): (i32, i32),
    tempo: f64,
    duration: f64,
) -> String {
    let zoom = if options.background == Background::Image && options.zoom {
        let frames = (duration * 30.0).ceil().max(1.0);
        format!(
            "zoompan=z='1+0.06*on/{frames}':x='iw/2-iw/zoom/2':y='ih/2-ih/zoom/2':d=1:s={w}x{h}:fps=30"
        )
    } else {
        "fps=30".into()
    };
    let speed = if options.background == Background::Source {
        format!("setpts=(PTS-STARTPTS)/{tempo:.3},tpad=stop_mode=clone:stop_duration={duration:.3}")
    } else {
        "null".into()
    };
    let layout = if options.background == Background::Color {
        "[0:v]setsar=1[fit]".to_owned()
    } else if let Some(p) = plan {
        format!("[0:v]{speed}[pre];{}", p.fit_graph_as("pre", "fit", source))
    } else if options.background == Background::Image {
        format!(
            "[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1[fit]"
        )
    } else {
        format!(
            "[0:v]{speed},scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1[fit]"
        )
    };
    format!("{layout};[fit]{zoom},ass=filename=karaoke.ass[v]")
}

fn font(language: &str) -> &str {
    match language {
        "zh-TW" | "yue" => "Microsoft JhengHei",
        _ => match language.split('-').next().unwrap_or("") {
            "zh" => "Microsoft YaHei",
            "ja" => "Yu Gothic UI",
            "ko" => "Malgun Gothic",
            "th" | "lo" | "km" => "Leelawadee UI",
            "my" => "Myanmar Text",
            _ => "Arial",
        },
    }
}

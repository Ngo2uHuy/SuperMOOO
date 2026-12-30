use crate::{
    audio::{self, MixInput, MixRole},
    effects,
    encoder::EncoderProfile,
    export::{ExportPlan, ExportSettings, even},
    ffmpeg::{FfmpegJob, FfmpegRunner, Progress},
    overlay::{LogoOverlay, LogoPosition, TemporaryDirectory},
    probe::{MediaInfo, MediaProbe},
    stage::protect_output,
    subtitles::{self, AssOptions, Document, Style},
    tools::{format_number, tempo_chain},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use supermooo_core::{AppResult, paths::AppPaths, platform};
use supermooo_infrastructure::cancellation::Cancellation;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct CanvasOptions {
    #[serde(alias = "aspect")]
    pub aspect: String,
    #[serde(alias = "fit")]
    pub fit: String,
    #[serde(alias = "blurBackground")]
    pub blur_background: bool,
}
impl Default for CanvasOptions {
    fn default() -> Self {
        Self {
            aspect: "Original".into(),
            fit: "Contain".into(),
            blur_background: false,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct VideoEffects {
    #[serde(alias = "flipH")]
    pub flip_h: bool,
    #[serde(alias = "zoomPercent")]
    pub zoom_percent: f64,
    #[serde(alias = "speed")]
    pub speed: f64,
    #[serde(alias = "brightness")]
    pub brightness: f64,
    #[serde(alias = "contrast")]
    pub contrast: f64,
    #[serde(alias = "saturation")]
    pub saturation: f64,
    #[serde(alias = "trimStart", deserialize_with = "subtitles::optional_seconds")]
    pub trim_start: Option<f64>,
    #[serde(alias = "trimEnd", deserialize_with = "subtitles::optional_seconds")]
    pub trim_end: Option<f64>,
}
impl Default for VideoEffects {
    fn default() -> Self {
        Self {
            flip_h: false,
            zoom_percent: 100.0,
            speed: 1.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            trim_start: None,
            trim_end: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LogoOptions {
    #[serde(alias = "path")]
    pub path: PathBuf,
    #[serde(alias = "position")]
    pub position: String,
    #[serde(alias = "opacity")]
    pub opacity: f64,
    #[serde(alias = "maxWidthPercent")]
    pub max_width_percent: f64,
    #[serde(alias = "x")]
    pub x: Option<f64>,
    #[serde(alias = "y")]
    pub y: Option<f64>,
}
impl Default for LogoOptions {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            position: "TR".into(),
            opacity: 1.0,
            max_width_percent: 15.0,
            x: None,
            y: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SubtitleBurn {
    #[serde(alias = "document")]
    pub document: Document,
    #[serde(alias = "style")]
    pub style: Style,
    #[serde(alias = "timeBase")]
    pub time_base: String,
}
impl Default for SubtitleBurn {
    fn default() -> Self {
        Self {
            document: Document::default(),
            style: Style::default(),
            time_base: "Source".into(),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AudioMixSettings {
    #[serde(alias = "muteOriginal")]
    pub mute_original: bool,
    #[serde(alias = "originalVolume")]
    pub original_volume: f64,
    #[serde(alias = "voiceoverPath")]
    pub voiceover_path: Option<PathBuf>,
    #[serde(alias = "voiceoverOffset", deserialize_with = "subtitles::seconds")]
    pub voiceover_offset: f64,
    #[serde(alias = "voiceoverVolume")]
    pub voiceover_volume: f64,
    #[serde(alias = "bgmPath")]
    pub bgm_path: Option<PathBuf>,
    #[serde(alias = "bgmVolume")]
    pub bgm_volume: f64,
    #[serde(alias = "bgmLoop")]
    pub bgm_loop: bool,
    #[serde(alias = "smartDucking")]
    pub smart_ducking: bool,
    #[serde(alias = "denoise")]
    pub denoise: String,
    #[serde(alias = "voiceEffect")]
    pub voice_effect: Option<String>,
    #[serde(alias = "pitchSemitones")]
    pub pitch_semitones: f64,
    #[serde(alias = "separateVocals")]
    pub separate_vocals: bool,
    #[serde(alias = "separationQuality")]
    pub separation_quality: String,
    #[serde(alias = "backgroundPath")]
    pub background_path: Option<PathBuf>,
}
impl Default for AudioMixSettings {
    fn default() -> Self {
        Self {
            mute_original: false,
            original_volume: 1.0,
            voiceover_path: None,
            voiceover_offset: 0.0,
            voiceover_volume: 1.0,
            bgm_path: None,
            bgm_volume: 0.12,
            bgm_loop: true,
            smart_ducking: true,
            denoise: "Off".into(),
            voice_effect: None,
            pitch_semitones: 0.0,
            separate_vocals: false,
            separation_quality: "roformer".into(),
            background_path: None,
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct IntroOutro {
    #[serde(alias = "introPath")]
    pub intro_path: Option<PathBuf>,
    #[serde(alias = "outroPath")]
    pub outro_path: Option<PathBuf>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct OutputOptions {
    #[serde(alias = "height")]
    pub height: i32,
    #[serde(alias = "fps")]
    pub fps: i32,
    #[serde(alias = "encoder")]
    pub encoder: String,
    #[serde(alias = "preset")]
    pub preset: String,
    #[serde(alias = "bitrateKbps")]
    pub bitrate_kbps: Option<u32>,
    #[serde(alias = "stripMetadata")]
    pub strip_metadata: bool,
    #[serde(alias = "whenVoiceLonger")]
    pub when_voice_longer: String,
    #[serde(alias = "fileNameTemplate")]
    pub file_name_template: String,
    #[serde(alias = "export")]
    pub export: Option<ExportSettings>,
}
impl Default for OutputOptions {
    fn default() -> Self {
        Self {
            height: 1080,
            fps: 30,
            encoder: "auto".into(),
            preset: "medium".into(),
            bitrate_kbps: None,
            strip_metadata: true,
            when_voice_longer: "FreezeLastFrame".into(),
            file_name_template: "{name}_{preset}".into(),
            export: None,
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ReupEffectProfile {
    #[serde(alias = "presetId")]
    pub preset_id: String,
    #[serde(alias = "canvas")]
    pub canvas: CanvasOptions,
    #[serde(alias = "video")]
    pub video: VideoEffects,
    #[serde(alias = "logo")]
    pub logo: Option<LogoOptions>,
    #[serde(alias = "subtitles")]
    pub subtitles: Option<SubtitleBurn>,
    #[serde(alias = "audio")]
    pub audio: AudioMixSettings,
    #[serde(alias = "introOutro")]
    pub intro_outro: Option<IntroOutro>,
    #[serde(alias = "output")]
    pub output: OutputOptions,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ReupPreset {
    pub id: String,
    pub name: String,
    pub profile: ReupEffectProfile,
}
pub fn presets() -> AppResult<&'static [ReupPreset]> {
    static ALL: OnceLock<Result<Vec<ReupPreset>, String>> = OnceLock::new();
    ALL.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../src/SuperMOOO.Media/Presets/reup_presets.json"
        ))
        .map_err(|e| e.to_string())
    })
    .as_ref()
    .map(Vec::as_slice)
    .map_err(|e| e.clone().into())
}
pub fn preset(id: &str) -> AppResult<ReupEffectProfile> {
    presets()?
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(id))
        .map(|p| p.profile.clone())
        .ok_or_else(|| format!("Không có preset Reup '{id}'.").into())
}
pub fn apply_preset(id: &str, current: &ReupEffectProfile) -> AppResult<ReupEffectProfile> {
    let mut p = preset(id)?;
    p.logo = current.logo.clone();
    p.subtitles = current.subtitles.clone();
    p.intro_outro = current.intro_outro.clone();
    p.audio.voiceover_path = current.audio.voiceover_path.clone();
    p.audio.voiceover_offset = current.audio.voiceover_offset;
    p.audio.voiceover_volume = current.audio.voiceover_volume;
    p.audio.bgm_path = current.audio.bgm_path.clone();
    p.audio.bgm_volume = current.audio.bgm_volume;
    p.audio.bgm_loop = current.audio.bgm_loop;
    Ok(p)
}
pub fn dimensions(c: &CanvasOptions, height: i32, source: (i32, i32)) -> AppResult<(i32, i32)> {
    if source.0 < 2 || source.1 < 2 {
        return Err("Nguồn không có kích thước video hợp lệ.".into());
    }
    let text = c.aspect.trim();
    let (w, h) = if text.is_empty()
        || text.to_ascii_lowercase().starts_with("original")
        || text.to_lowercase().contains("gốc")
    {
        (even(f64::from(source.0)), even(f64::from(source.1)))
    } else {
        let (w, h) = text
            .split_whitespace()
            .next()
            .unwrap_or(text)
            .split_once(':')
            .ok_or("Tỉ lệ khung hình không hợp lệ.")?;
        let (w, h) = (w.parse::<u32>()?, h.parse::<u32>()?);
        if w == 0 || h == 0 {
            return Err("Tỉ lệ khung hình phải dương.".into());
        }
        let ratio = f64::from(w) / f64::from(h);
        let side = f64::from(height.clamp(360, 2160));
        if ratio >= 1.0 {
            (even(side * ratio), even(side))
        } else {
            (even(side), even(side / ratio))
        }
    };
    if w < 2 || h < 2 || w > 8192 || h > 8192 {
        return Err("Khung hình Reup tối đa 8192 pixel mỗi chiều.".into());
    }
    Ok((w, h))
}
impl ReupEffectProfile {
    pub fn apply_export(&mut self, settings: Option<&ExportSettings>) {
        if let Some(settings) = settings
            && let Some(plan) = ExportPlan::resolve(Some(settings), (0, 0))
        {
            let aspect = match settings.target.as_str() {
                "youtube" | "facebook_landscape" => "16:9",
                "facebook_feed" | "instagram_feed" => "4:5",
                "facebook_square" => "1:1",
                _ => "9:16",
            };
            self.canvas = CanvasOptions {
                aspect: aspect.into(),
                fit: if settings.fit == "crop" {
                    "Cover"
                } else {
                    "Contain"
                }
                .into(),
                blur_background: settings.fit == "blur",
            };
            self.output.height = plan.width.min(plan.height);
            self.output.fps = 30;
            self.output.bitrate_kbps = None;
            self.output.export = Some(settings.clone());
        }
    }

    pub fn validate(&self) -> AppResult<()> {
        let v = &self.video;
        let a = &self.audio;
        let o = &self.output;
        for (value, min, max, label) in [
            (v.zoom_percent, 100.0, 115.0, "Thu phóng"),
            (v.speed, 0.5, 2.0, "Tốc độ"),
            (v.brightness, -1.0, 1.0, "Độ sáng"),
            (v.contrast, 0.0, 3.0, "Tương phản"),
            (v.saturation, 0.0, 3.0, "Bão hoà"),
            (a.original_volume, 0.0, 4.0, "Âm lượng gốc"),
            (a.voiceover_volume, 0.0, 4.0, "Âm lượng lời đọc"),
            (a.bgm_volume, 0.0, 4.0, "Âm lượng nhạc"),
            (a.pitch_semitones, -6.0, 6.0, "Cao độ"),
            (a.voiceover_offset, -14400.0, 14400.0, "Độ lệch lời đọc"),
        ] {
            if !value.is_finite() || !(min..=max).contains(&value) {
                return Err(format!("{label} phải từ {min} đến {max}.").into());
            }
        }
        if [v.trim_start, v.trim_end]
            .into_iter()
            .flatten()
            .any(|t| !t.is_finite() || !(0.0..=14400.0).contains(&t))
            || v.trim_start.zip(v.trim_end).is_some_and(|(a, b)| b <= a)
        {
            return Err("Mốc cắt không hợp lệ.".into());
        }
        if !(360..=2160).contains(&o.height)
            || !(1..=120).contains(&o.fps)
            || o.bitrate_kbps
                .is_some_and(|b| !(100..=200_000).contains(&b))
        {
            return Err("Độ phân giải, fps hoặc bitrate không hợp lệ.".into());
        }
        if !["FreezeLastFrame", "LoopVideo", "CutVoice"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&o.when_voice_longer))
        {
            return Err("Chế độ khi lời đọc dài hơn video không hợp lệ.".into());
        }
        if !["Off", "Fast", "Ai"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&a.denoise))
            || !["roformer", "mdx"].contains(&a.separation_quality.as_str())
        {
            return Err("Chế độ xử lý âm thanh không hợp lệ.".into());
        }
        if !["Contain", "Cover"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&self.canvas.fit))
        {
            return Err("Cách khớp khung phải là Contain hoặc Cover.".into());
        }
        dimensions(&self.canvas, o.height, (1920, 1080))?;
        effects::filter(a.voice_effect.as_deref(), a.pitch_semitones, 48000)?;
        if let Some(s) = &self.subtitles {
            if !["Source", "Output"]
                .iter()
                .any(|b| b.eq_ignore_ascii_case(&s.time_base))
            {
                return Err("Mốc phụ đề phải theo Source hoặc Output.".into());
            }
            subtitles::ass(
                &s.document,
                &s.style,
                &AssOptions {
                    width: 1920,
                    height: 1080,
                    source_time: s.time_base.eq_ignore_ascii_case("Source"),
                    trim_start: v.trim_start.unwrap_or(0.0),
                    speed: v.speed,
                    duration: 14400.0,
                },
            )?;
        }
        if let Some(l) = &self.logo
            && (!["TL", "TR", "BL", "BR", "Center", "C"].contains(&l.position.as_str())
                || !l.opacity.is_finite()
                || !(0.0..=1.0).contains(&l.opacity)
                || !l.max_width_percent.is_finite()
                || !(5.0..=50.0).contains(&l.max_width_percent)
                || [l.x, l.y]
                    .into_iter()
                    .flatten()
                    .any(|n| !n.is_finite() || !(0.0..=100.0).contains(&n)))
        {
            return Err("Thông số logo không hợp lệ.".into());
        }
        Ok(())
    }
}
pub struct ReupGraph {
    pub input_args: Vec<OsString>,
    pub input_count: usize,
    pub filter: String,
    pub video_label: String,
    pub audio_label: Option<String>,
    pub duration: f64,
    pub width: i32,
    pub height: i32,
    pub ass: Option<String>,
}
pub fn build(
    source: &MediaInfo,
    p: &ReupEffectProfile,
    voice_seconds: Option<f64>,
    video_only: bool,
) -> AppResult<ReupGraph> {
    p.validate()?;
    if source.video.is_none()
        || !source.duration_seconds.is_finite()
        || !(0.1..=14400.0).contains(&source.duration_seconds)
    {
        return Err("Nguồn phải có video từ 0,1 giây đến 4 giờ.".into());
    }
    let (w, h) = dimensions(&p.canvas, p.output.height, source.display_size())?;
    let start = p.video.trim_start.unwrap_or(0.0);
    let end = p
        .video
        .trim_end
        .unwrap_or(source.duration_seconds)
        .min(source.duration_seconds);
    let clip = end - start;
    if clip < 0.1 {
        return Err("Đoạn cắt quá ngắn hoặc nằm ngoài video.".into());
    }
    let speed = p.video.speed;
    let video_out = clip / speed;
    let has_voice = !video_only && p.audio.voiceover_path.is_some();
    let voice = if has_voice {
        let d = voice_seconds.ok_or("Lời đọc phải được probe trước khi dựng.")?;
        if !d.is_finite() || d <= 0.0 {
            return Err("Lời đọc không có thời lượng hợp lệ.".into());
        }
        d
    } else {
        0.0
    };
    let duration = if has_voice && !p.output.when_voice_longer.eq_ignore_ascii_case("CutVoice") {
        video_out.max(p.audio.voiceover_offset + voice)
    } else {
        video_out
    };
    if duration > 14400.0 {
        return Err("Video đầu ra tối đa 4 giờ.".into());
    }
    let extra = duration - video_out;
    let looping = extra > 0.001
        && p.output.when_voice_longer.eq_ignore_ascii_case("LoopVideo")
        && start == 0.0
        && p.video.trim_end.is_none();
    let mut seek: Vec<OsString> = Vec::new();
    if looping {
        seek.extend(["-stream_loop".into(), "-1".into()]);
    } else {
        if start > 0.0 {
            seek.extend(["-ss".into(), format_number(start, 6).into()]);
        }
        if end < source.duration_seconds {
            seek.extend(["-t".into(), format_number(clip, 6).into()]);
        }
    }
    let mut args = seek.clone();
    args.extend(["-i".into(), source.path.as_os_str().to_owned()]);
    let mut next = 1_usize;
    let use_background = !video_only
        && source.audio.is_some()
        && !p.audio.mute_original
        && p.audio.background_path.is_some();
    let mut background = None;
    let mut voice_index = None;
    let mut music = None;
    let mut logo = None;
    if use_background {
        args.extend(seek);
        args.extend([
            "-i".into(),
            p.audio
                .background_path
                .as_ref()
                .unwrap()
                .as_os_str()
                .to_owned(),
        ]);
        background = Some(next);
        next += 1;
    }
    if has_voice {
        args.extend([
            "-i".into(),
            p.audio
                .voiceover_path
                .as_ref()
                .unwrap()
                .as_os_str()
                .to_owned(),
        ]);
        voice_index = Some(next);
        next += 1;
    }
    if !video_only && let Some(path) = &p.audio.bgm_path {
        if p.audio.bgm_loop {
            args.extend(["-stream_loop".into(), "-1".into()]);
        }
        args.extend(["-i".into(), path.as_os_str().to_owned()]);
        music = Some(next);
        next += 1;
    }
    if let Some(l) = &p.logo {
        args.extend([
            "-loop".into(),
            "1".into(),
            "-i".into(),
            l.path.as_os_str().to_owned(),
        ]);
        logo = Some(next);
    }
    let original = p.canvas.aspect.eq_ignore_ascii_case("Original")
        || p.canvas.aspect.trim().is_empty()
        || p.canvas.aspect.to_lowercase().contains("gốc");
    let canvas = if original {
        format!("[0:v]scale={w}:{h},setsar=1[c]")
    } else if p.canvas.fit.eq_ignore_ascii_case("Cover") {
        format!("[0:v]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1[c]")
    } else if p.canvas.blur_background {
        let (bw, bh) = (
            even(f64::from(w) / 8.0).max(2),
            even(f64::from(h) / 8.0).max(2),
        );
        format!(
            "[0:v]split=2[bgsrc][fgsrc];[bgsrc]scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},boxblur=3:2,scale={w}:{h}:flags=bilinear[bg];[fgsrc]scale={w}:{h}:force_original_aspect_ratio=decrease[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2,setsar=1[c]"
        )
    } else {
        format!(
            "[0:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black,setsar=1[c]"
        )
    };
    let mut graph = vec![canvas];
    let mut fx = vec!["setpts=PTS-STARTPTS".to_owned()];
    if p.video.flip_h {
        fx.push("hflip".into());
    }
    if p.video.zoom_percent > 100.0001 {
        let z = p.video.zoom_percent / 100.0;
        fx.push(format!(
            "scale={}:{},crop={w}:{h}",
            even(f64::from(w) * z),
            even(f64::from(h) * z)
        ));
    }
    if p.video.brightness.abs() > 0.0001
        || (p.video.contrast - 1.0).abs() > 0.0001
        || (p.video.saturation - 1.0).abs() > 0.0001
    {
        fx.push(format!(
            "eq=brightness={}:contrast={}:saturation={}",
            format_number(p.video.brightness, 3),
            format_number(p.video.contrast, 3),
            format_number(p.video.saturation, 3)
        ));
    }
    if (speed - 1.0).abs() > 0.0001 {
        fx.push(format!("setpts={}*PTS", format_number(1.0 / speed, 6)));
    }
    fx.push(format!("fps={}", p.output.fps));
    if extra > 0.001 && !looping {
        fx.push(format!(
            "tpad=stop_mode=clone:stop_duration={}",
            format_number(extra, 6)
        ));
    }
    let ass = p
        .subtitles
        .as_ref()
        .filter(|s| !s.document.cues.is_empty())
        .map(|s| {
            subtitles::ass(
                &s.document,
                &s.style,
                &AssOptions {
                    width: w,
                    height: h,
                    source_time: s.time_base.eq_ignore_ascii_case("Source"),
                    trim_start: start,
                    speed,
                    duration,
                },
            )
        })
        .transpose()?;
    if ass.is_some() {
        fx.push("ass=filename=subs.ass".into());
    }
    fx.push("format=yuv420p,setsar=1".into());
    graph.push(format!("[c]{}[v1]", fx.join(",")));
    let mut video_label = "v1".to_owned();
    if let Some(index) = logo {
        let l = p.logo.as_ref().unwrap();
        let position = match l.position.as_str() {
            "TL" => LogoPosition::TopLeft,
            "BL" => LogoPosition::BottomLeft,
            "BR" => LogoPosition::BottomRight,
            "C" | "Center" => LogoPosition::Center,
            _ => LogoPosition::TopRight,
        };
        graph.push(
            LogoOverlay {
                position,
                opacity: l.opacity,
                max_width_percent: l.max_width_percent,
                x: l.x,
                y: l.y,
            }
            .build(w, h, &format!("{index}:v"), "v1", "vout")?,
        );
        video_label = "vout".into();
    }
    let mut mix = Vec::new();
    if !video_only && source.audio.is_some() && !p.audio.mute_original {
        let mut pre = vec!["asetpts=PTS-STARTPTS".into()];
        if !use_background && p.audio.denoise.eq_ignore_ascii_case("Fast") {
            pre.push("afftdn=nr=12:nf=-25".into());
        }
        if (speed - 1.0).abs() > 0.0001 {
            pre.push(tempo_chain(speed)?);
        }
        if !use_background
            && let Some(filter) = effects::filter(
                p.audio.voice_effect.as_deref(),
                p.audio.pitch_semitones,
                48000,
            )?
        {
            pre.push(filter);
        }
        let mut input = MixInput::new(
            format!("{}:a", background.unwrap_or(0)),
            MixRole::Original,
            p.audio.original_volume,
        );
        input.pre_filter = Some(pre.join(","));
        mix.push(input);
    }
    if let Some(index) = voice_index {
        let mut input = MixInput::new(
            format!("{index}:a"),
            MixRole::Voice,
            p.audio.voiceover_volume,
        );
        input.delay_seconds = p.audio.voiceover_offset;
        mix.push(input);
    }
    if let Some(index) = music {
        mix.push(MixInput::new(
            format!("{index}:a"),
            MixRole::Bgm,
            p.audio.bgm_volume,
        ));
    }
    let audio_label = if mix.is_empty() {
        None
    } else {
        let m = audio::build_graph(
            &mix,
            duration,
            p.audio.smart_ducking,
            "aout",
            if use_background {
                audio::LIGHT_DUCK_DB
            } else {
                audio::DUCK_DB
            },
        )?;
        graph.push(m.filter);
        Some(m.output_label)
    };
    Ok(ReupGraph {
        input_args: args,
        input_count: next + usize::from(logo.is_some()),
        filter: graph.join(";"),
        video_label,
        audio_label,
        duration,
        width: w,
        height: h,
        ass,
    })
}
pub fn output_args(p: &ReupEffectProfile, g: &ReupGraph, encoder: EncoderProfile) -> Vec<OsString> {
    let o = &p.output;
    let mut args = vec!["-map".into(), format!("[{}]", g.video_label).into()];
    if let Some(label) = &g.audio_label {
        args.extend(["-map".into(), format!("[{label}]").into()]);
    } else {
        args.push("-an".into());
    }
    let plan = ExportPlan::resolve_for(
        o.export.as_ref(),
        (g.width, g.height),
        f64::from(o.fps),
        Some((g.width, g.height)),
    );
    args.extend(if o.bitrate_kbps.is_some() {
        encoder.video_args(Some(&o.preset), o.bitrate_kbps, 23)
    } else {
        plan.as_ref().map_or_else(
            || encoder.video_args(Some(&o.preset), None, 23),
            |p| p.video_args_exact_preset(encoder, &o.preset),
        )
    });
    if g.audio_label.is_some() {
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", plan.as_ref().map_or(192, |p| p.audio_kbps)).into(),
            "-ar".into(),
            "48000".into(),
        ]);
    }
    args.extend([
        "-t".into(),
        format_number(g.duration, 6).into(),
        "-movflags".into(),
        "+faststart".into(),
    ]);
    if o.strip_metadata {
        args.extend(
            [
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-fflags",
                "+bitexact",
                "-flags:v",
                "+bitexact",
                "-metadata:s:v:0",
                "encoder=",
            ]
            .into_iter()
            .map(Into::into),
        );
        if g.audio_label.is_some() {
            args.extend(["-flags:a".into(), "+bitexact".into()]);
        }
    }
    args
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReupRenderResult {
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub width: i32,
    pub height: i32,
    pub warnings: Vec<String>,
}
pub struct ReupRenderer<'a> {
    pub paths: &'a AppPaths,
    pub ffmpeg: &'a FfmpegRunner,
    pub probe: &'a MediaProbe,
    pub encoder: EncoderProfile,
}
impl ReupRenderer<'_> {
    pub async fn prepare(
        &self,
        source: &Path,
        p: &ReupEffectProfile,
        video_only: bool,
        cancel: &Cancellation,
    ) -> AppResult<ReupGraph> {
        p.validate()?;
        let info = self.probe.probe(source, cancel).await?;
        let mut voice = None;
        if !video_only {
            for (path, is_voice) in [
                (&p.audio.voiceover_path, true),
                (&p.audio.bgm_path, false),
                (&p.audio.background_path, false),
            ] {
                if let Some(path) = path {
                    let info = self.probe.probe(path, cancel).await?;
                    if info.audio.is_none() || info.duration_seconds <= 0.0 {
                        return Err(
                            format!("File không có âm thanh hợp lệ: {}", path.display()).into()
                        );
                    }
                    if is_voice {
                        voice = Some(info.duration_seconds);
                    }
                }
            }
        }
        if let Some(logo) = &p.logo {
            if !logo.path.is_file() {
                return Err("Không tìm thấy file logo.".into());
            }
            let info = self.probe.probe(&logo.path, cancel).await?;
            if info.video.is_none() {
                return Err("Logo phải là tệp ảnh.".into());
            }
        }
        build(&info, p, voice, video_only)
    }
    pub async fn render(
        &self,
        source: &Path,
        p: &ReupEffectProfile,
        output: &Path,
        progress: Option<Progress>,
        cancel: &Cancellation,
    ) -> AppResult<ReupRenderResult> {
        protect_output(output, &[source])?;
        if output.exists() {
            return Err("Thành phẩm đã tồn tại.".into());
        }
        let output = std::path::absolute(output)?;
        let root = output.parent().ok_or("Thiếu thư mục xuất.")?;
        let staging = TemporaryDirectory::new_in(root, "aivs-reup-output")?;
        let work = TemporaryDirectory::new(self.paths, "aivs-reup")?;
        let mut g = self.prepare(source, p, false, cancel).await?;
        if let Some(ass) = &g.ass {
            std::fs::write(work.path().join("subs.ass"), ass)?;
        }
        let warnings = self.append_intro_outro(&mut g, p, cancel).await?;
        let mut args = g.input_args.clone();
        args.extend(["-filter_complex".into(), g.filter.clone().into()]);
        args.extend(output_args(p, &g, self.encoder));
        let file = staging.path().join("body.mp4");
        let mut job = FfmpegJob::new(args, Some(file.clone()), Some(g.duration), "Đang xuất Reup");
        job.working_directory = Some(work.path().into());
        job.replace_existing = false;
        self.ffmpeg.run(job, progress, cancel).await?;
        let info = self.probe.probe(&file, cancel).await?;
        if info.video.is_none()
            || (info.duration_seconds - g.duration).abs() > 0.25_f64.max(g.duration * 0.01)
        {
            return Err("Thời lượng video Reup không khớp dự kiến.".into());
        }
        cancel.check()?;
        platform::publish_new(&file, &output)?;
        Ok(ReupRenderResult {
            path: output,
            duration_seconds: info.duration_seconds,
            width: g.width,
            height: g.height,
            warnings,
        })
    }
    async fn append_intro_outro(
        &self,
        g: &mut ReupGraph,
        p: &ReupEffectProfile,
        cancel: &Cancellation,
    ) -> AppResult<Vec<String>> {
        let Some(io) = &p.intro_outro else {
            return Ok(Vec::new());
        };
        let mut warnings = Vec::new();
        let mut intro = None;
        let mut outro = None;
        let mut filters = vec![g.filter.clone()];
        for (path, kind, slot) in [
            (&io.intro_path, "intro", &mut intro),
            (&io.outro_path, "outro", &mut outro),
        ] {
            let Some(path) = path else {
                continue;
            };
            if !path.is_file() {
                warnings.push(format!(
                    "Bỏ qua {kind} không còn tồn tại: {}",
                    path.display()
                ));
                continue;
            }
            let info = self.probe.probe(path, cancel).await?;
            if info.video.is_none()
                || !info.duration_seconds.is_finite()
                || info.duration_seconds < 0.1
            {
                return Err(format!("{kind} không có video hợp lệ.").into());
            }
            let i = g.input_count;
            g.input_count += 1;
            g.input_args
                .extend(["-i".into(), info.path.as_os_str().to_owned()]);
            let (w, h, fps) = (g.width, g.height, p.output.fps);
            let duration = format_number(info.duration_seconds, 6);
            filters.push(format!("[{i}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},format=yuv420p,settb=AVTB,setpts=PTS-STARTPTS[reup_{kind}_v]"));
            filters.push(if info.audio.is_some(){format!("[{i}:a]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=duration={duration},asetpts=PTS-STARTPTS[reup_{kind}_a]")}else{format!("anullsrc=r=48000:cl=stereo,atrim=duration={duration},asetpts=PTS-STARTPTS[reup_{kind}_a]")});
            *slot = Some(info.duration_seconds);
        }
        if intro.is_none() && outro.is_none() {
            return Ok(warnings);
        }
        let duration = format_number(g.duration, 6);
        filters.push(format!(
            "[{}]trim=duration={duration},setsar=1,settb=AVTB,setpts=PTS-STARTPTS[reup_body_v]",
            g.video_label
        ));
        filters.push(if let Some(label)=&g.audio_label{format!("[{label}]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=duration={duration},asetpts=PTS-STARTPTS[reup_body_a]")}else{format!("anullsrc=r=48000:cl=stereo,atrim=duration={duration},asetpts=PTS-STARTPTS[reup_body_a]")});
        let mut order = Vec::new();
        if intro.is_some() {
            order.push("[reup_intro_v][reup_intro_a]");
        }
        order.push("[reup_body_v][reup_body_a]");
        if outro.is_some() {
            order.push("[reup_outro_v][reup_outro_a]");
        }
        filters.push(format!(
            "{}concat=n={}:v=1:a=1[reup_concat_v][reup_concat_a]",
            order.join(""),
            order.len()
        ));
        g.duration += intro.unwrap_or(0.0) + outro.unwrap_or(0.0);
        if g.duration > 14400.0 {
            return Err("Video gồm intro/outro tối đa 4 giờ.".into());
        }
        g.video_label = "reup_concat_v".into();
        g.audio_label = Some("reup_concat_a".into());
        g.filter = filters.join(";");
        Ok(warnings)
    }
    pub async fn frame(
        &self,
        source: &Path,
        p: &ReupEffectProfile,
        at: f64,
        output: &Path,
        cancel: &Cancellation,
    ) -> AppResult<()> {
        if !at.is_finite() || at < 0.0 {
            return Err("Mốc xem trước không hợp lệ.".into());
        }
        protect_output(output, &[source])?;
        if output.exists() {
            return Err("Ảnh xuất đã tồn tại.".into());
        }
        let info = self.probe.probe(source, cancel).await?;
        let mut p = p.clone();
        p.video.trim_start = Some(at.clamp(0.0, (info.duration_seconds - 0.2).max(0.0)));
        p.video.trim_end = None;
        p.intro_outro = None;
        let g = self.prepare(source, &p, true, cancel).await?;
        let work = TemporaryDirectory::new(self.paths, "aivs-reup-frame")?;
        if let Some(ass) = g.ass {
            std::fs::write(work.path().join("subs.ass"), ass)?;
        }
        let output = std::path::absolute(output)?;
        let staging = TemporaryDirectory::new_in(
            output.parent().ok_or("Thiếu thư mục xuất.")?,
            "aivs-reup-frame",
        )?;
        let file = staging
            .path()
            .join(output.file_name().ok_or("Thiếu tên ảnh.")?);
        let mut args = g.input_args;
        args.extend([
            "-filter_complex".into(),
            g.filter.into(),
            "-map".into(),
            format!("[{}]", g.video_label).into(),
            "-frames:v".into(),
            "1".into(),
            "-an".into(),
            "-update".into(),
            "1".into(),
        ]);
        let mut job = FfmpegJob::new(args, Some(file.clone()), None, "Khung xem trước Reup");
        job.light = true;
        job.working_directory = Some(work.path().into());
        job.replace_existing = false;
        self.ffmpeg.run(job, None, cancel).await?;
        cancel.check()?;
        platform::publish_new(&file, &output)
    }
    pub async fn preview(
        &self,
        source: &Path,
        p: &ReupEffectProfile,
        start: f64,
        seconds: f64,
        output: &Path,
        cancel: &Cancellation,
    ) -> AppResult<ReupRenderResult> {
        if !start.is_finite() || !seconds.is_finite() {
            return Err("Thời gian xem trước không hợp lệ.".into());
        }
        let info = self.probe.probe(source, cancel).await?;
        let mut p = p.clone();
        let original = p.video.trim_start.unwrap_or(0.0);
        let start = start.clamp(original, original.max(info.duration_seconds - 0.5));
        let shift = (start - original).max(0.0) / p.video.speed;
        p.video.trim_start = Some(start);
        p.video.trim_end = Some((start + seconds.clamp(3.0, 10.0)).min(info.duration_seconds));
        p.audio.voiceover_offset -= shift;
        p.intro_outro = None;
        if let Some(s) = &mut p.subtitles
            && s.time_base.eq_ignore_ascii_case("Output")
        {
            for c in &mut s.document.cues {
                c.start -= shift;
                c.end -= shift;
                if let Some(words) = &mut c.words {
                    for w in words {
                        w.start -= shift;
                        w.end -= shift;
                    }
                }
            }
            s.document.cues.retain(|c| c.end > 0.0);
        }
        p.output.height = p.output.height.min(720);
        p.output.encoder = "x264".into();
        p.output.preset = "ultrafast".into();
        p.output.bitrate_kbps = None;
        p.output.export = None;
        p.output.when_voice_longer = "CutVoice".into();
        p.output.strip_metadata = false;
        Self {
            encoder: EncoderProfile::X264,
            ..*self
        }
        .render(source, &p, output, None, cancel)
        .await
    }
}

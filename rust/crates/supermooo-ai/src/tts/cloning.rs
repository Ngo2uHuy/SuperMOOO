use super::{native, routing, service::TtsService, voices::VoiceInfo, wav};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use supermooo_core::{AppResult, languages, platform};
use supermooo_data::voices::VoiceProfile;
use supermooo_infrastructure::cancellation::Cancellation;
use supermooo_media::ffmpeg::FfmpegJob;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceCloneRequest {
    pub name: String,
    pub reference_audio_path: PathBuf,
    pub reference_text: String,
    pub language: Option<String>,
}
#[derive(Serialize)]
pub struct CloneResult {
    pub voice: VoiceInfo,
    pub warnings: Vec<String>,
}
impl TtsService {
    pub async fn clone_voice(
        &self,
        request: &VoiceCloneRequest,
        cancel: &Cancellation,
    ) -> AppResult<CloneResult> {
        let name = request.name.trim();
        if name.is_empty() || name.encode_utf16().count() > 80 {
            return Err("Tên giọng cần 1–80 ký tự.".into());
        }
        let transcript = request.reference_text.trim();
        if transcript.is_empty() {
            return Err("Nhập đúng lời nói có trong audio mẫu.".into());
        }
        if !request.reference_audio_path.is_file() {
            return Err("Không tìm thấy audio mẫu.".into());
        }
        let locale = languages::locale_code(request.language.as_deref().unwrap_or("auto"))?;
        let speech = languages::speech_code(&locale)?;
        let root = self.native.runtime.paths.data_root.join("voices");
        tokio::fs::create_dir_all(&root).await?;
        let id = format!("cpp_omni_clone_{}", platform::new_id()?);
        let output = root.join(format!("{id}.wav"));
        let result = async {
            let mut job = FfmpegJob::new(
                vec![
                    "-i".into(),
                    request.reference_audio_path.as_os_str().to_owned(),
                    "-t".into(),
                    "31".into(),
                    "-vn".into(),
                    "-ac".into(),
                    "1".into(),
                    "-ar".into(),
                    "24000".into(),
                    "-c:a".into(),
                    "pcm_s16le".into(),
                ],
                Some(output.clone()),
                None,
                "Chuẩn hoá mẫu clone",
            );
            job.light = true;
            self.ffmpeg.run(job, None, cancel).await?;
            let path = output.clone();
            let (duration, _) =
                tokio::task::spawn_blocking(move || wav::describe_file(&path)).await??;
            if !(3.0..=30.0).contains(&duration) {
                return Err(format!(
                    "Mẫu giọng có tiếng cần dài 3–30 giây (hiện {duration:.1} giây)."
                )
                .into());
            }
            let vietnamese = speech == "vi"
                || (speech == "auto"
                    && transcript.to_lowercase().chars().any(|ch| {
                        "ăđơưạảấầẩẫậắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ".contains(ch)
                    }));
            if vietnamese {
                super::vina::prepare_clone(&self.native.runtime, &id, &output, cancel).await?;
            }
            cancel.check()?;
            let profile = VoiceProfile {
                id: id.clone(),
                provider: routing::OMNIVOICE.into(),
                name: name.into(),
                language: Some(locale.clone()),
                gender: None,
                ref_path: Some(output.to_string_lossy().into_owned()),
                ref_text: Some(transcript.into()),
                status: "ready".into(),
                extra_json: None,
                created_at: None,
            };
            let store = self.native.voices.profiles.clone();
            tokio::task::spawn_blocking(move || store.upsert(&profile)).await??;
            Ok(CloneResult {
                voice: VoiceInfo {
                    id: id.clone(),
                    provider_id: routing::OMNIVOICE.into(),
                    name: name.into(),
                    locale,
                    gender: String::new(),
                    is_cloned: true,
                },
                warnings: Vec::new(),
            })
        }
        .await;
        if result.is_err() {
            native::cleanup(&output).await;
        }
        result
    }
    pub async fn delete_clone(&self, id: &str, cancel: &Cancellation) -> AppResult<()> {
        if !id.starts_with("cpp_omni_clone_") {
            return Err("Chỉ được xoá giọng clone đã lưu.".into());
        }
        let (store, voice) = (self.native.voices.profiles.clone(), id.to_owned());
        let profile = tokio::task::spawn_blocking(move || store.get(&voice))
            .await??
            .ok_or("Không tìm thấy giọng clone.")?;
        if profile.provider != routing::OMNIVOICE {
            return Err("Hồ sơ không thuộc clone OmniVoice.".into());
        }
        let reference = profile.ref_path.map(PathBuf::from);
        if let Some(reference) = &reference {
            let folder = std::path::absolute(self.native.runtime.paths.data_root.join("voices"))?;
            let canonical_root = tokio::fs::canonicalize(&folder).await?;
            let absolute = std::path::absolute(reference)?;
            let parent = tokio::fs::canonicalize(
                absolute
                    .parent()
                    .ok_or("Đường dẫn mẫu clone không hợp lệ.")?,
            )
            .await?;
            if !inside(&canonical_root, &parent)
                && !canonical_root
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&parent.to_string_lossy())
            {
                return Err("Audio mẫu không thuộc thư mục giọng clone.".into());
            }
            let canonical_file = match tokio::fs::canonicalize(&absolute).await {
                Ok(path) => path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => parent.join(
                    absolute
                        .file_name()
                        .ok_or("Tên file mẫu clone không hợp lệ.")?,
                ),
                Err(error) => return Err(error.into()),
            };
            if !inside(&canonical_root, &canonical_file) {
                return Err("Audio mẫu không thuộc thư mục giọng clone.".into());
            }
        }
        cancel.check()?;
        super::vina::remove_voice(&self.native.runtime, id, cancel).await?;
        if let Some(reference) = reference {
            for path in [
                reference.with_extension("vieneu_codes.txt"),
                reference.with_extension("vieneu_emb.txt"),
                reference,
            ] {
                if let Err(error) = tokio::fs::remove_file(&path).await
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(
                        format!("Không xoá được file clone {}: {error}", path.display()).into(),
                    );
                }
            }
        }
        let (store, voice) = (self.native.voices.profiles.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || store.delete(&voice)).await??;
        Ok(())
    }
}
fn inside(root: &Path, path: &Path) -> bool {
    let root = root.to_string_lossy().to_lowercase();
    let path = path.to_string_lossy().to_lowercase();
    path.strip_prefix(root.trim_end_matches(['\\', '/']))
        .is_some_and(|tail| tail.starts_with(['\\', '/']))
}

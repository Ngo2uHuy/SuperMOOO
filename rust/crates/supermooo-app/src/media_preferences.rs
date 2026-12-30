use crate::backend::{Action, MediaRequest};
use serde_json::{Map, Value, json};
use supermooo_core::AppResult;
use supermooo_data::settings::{SettingsStore, field};

impl MediaRequest {
    pub fn operation_fields(&self) -> AppResult<Map<String, Value>> {
        let input_key = if matches!(
            self.action,
            Action::Info | Action::MergeAudio | Action::BackgroundMusic
        ) {
            "videoPath"
        } else {
            "inputPath"
        };
        let mut values = Map::new();
        values.insert(input_key.into(), serde_json::to_value(&self.input_path)?);
        if self.action != Action::Info {
            values.insert(
                "outputFolder".into(),
                serde_json::to_value(&self.output_folder)?,
            );
        }
        let extra = match self.action {
            Action::Info => json!({}),
            Action::Transcribe => json!({"asr":self.asr}),
            Action::Download => {
                json!({"url":self.url,"downloadFormat":self.download_format,"noWatermark":self.download_no_watermark,"startTime":self.start_time,"endTime":self.end_time})
            }
            Action::DownloadCatalog => json!({"url":self.url}),
            Action::BurnSubtitles => {
                json!({"subtitlePath":self.subtitle_path,"style":self.subtitle_style,"fontSize":self.subtitle_font_size})
            }
            Action::Split => {
                json!({"mode":self.split_mode,"parts":self.split_parts,"segmentSeconds":self.split_segment_seconds,"sceneThreshold":self.split_scene_threshold,"minSeconds":self.split_min_seconds,"reencode":self.reencode})
            }
            Action::Concat => {
                json!({"inputPaths":self.input_paths_text.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>()})
            }
            Action::Enhance => json!({"level":self.enhance_level,"audioBoost":self.audio_boost}),
            Action::Convert => json!({"targetFormat":self.target_format,"quality":self.quality}),
            Action::Compress => json!({"crf":self.crf}),
            Action::ExtractAudio => {
                json!({"targetFormat":self.target_format,"bitrate":self.bitrate})
            }
            Action::Trim => {
                json!({"startTime":self.start_time,"endTime":self.end_time,"reencode":self.reencode})
            }
            Action::ChangeSpeed => serde_json::to_value(self.speed)?,
            Action::MergeAudio => {
                let mut options = serde_json::to_value(self.merge_audio)?;
                options["audioPath"] = serde_json::to_value(&self.auxiliary_path)?;
                options
            }
            Action::BackgroundMusic => {
                let mut options = serde_json::to_value(self.background_music)?;
                options["musicPath"] = serde_json::to_value(&self.auxiliary_path)?;
                options
            }
            Action::Watermark => {
                let mut options = serde_json::to_value(&self.watermark)?;
                options["imageLogoPath"] = if self.auxiliary_path.as_os_str().is_empty() {
                    Value::Null
                } else {
                    serde_json::to_value(&self.auxiliary_path)?
                };
                options
            }
            Action::MaskRegion => json!({"maskRegion":self.mask.region,"maskStyle":self.mask.style,
                "x":self.mask.custom.x,"y":self.mask.custom.y,"w":self.mask.custom.w,"h":self.mask.custom.h,"color":self.mask.color}),
        };
        values.extend(
            extra
                .as_object()
                .ok_or("Thông số công cụ media không hợp lệ.")?
                .clone(),
        );
        if matches!(
            self.action,
            Action::Convert | Action::Compress | Action::Concat | Action::BurnSubtitles
        ) {
            values.insert("export".into(), serde_json::to_value(&self.export)?);
        }
        Ok(values)
    }

    pub fn from_operation(action: Action, value: &Value) -> AppResult<Self> {
        if !value.is_object() {
            return Err("Thông số công cụ đã lưu không phải đối tượng JSON.".into());
        }
        let mut native = serde_json::to_value(Self {
            action,
            ..Default::default()
        })?;
        let input = if matches!(
            action,
            Action::Info | Action::MergeAudio | Action::BackgroundMusic
        ) {
            "videoPath"
        } else {
            "inputPath"
        };
        copy_fields(
            value,
            &mut native,
            &[
                (input, "inputPath"),
                ("outputFolder", "outputFolder"),
                ("crf", "crf"),
                ("bitrate", "bitrate"),
                ("startTime", "startTime"),
                ("endTime", "endTime"),
                ("reencode", "reencode"),
                ("audioBoost", "audioBoost"),
                ("export", "export"),
            ],
        );
        match action {
            Action::Transcribe => copy_fields(value, &mut native, &[("asr", "asr")]),
            Action::Enhance => copy_enum(
                value,
                "level",
                &mut native["enhanceLevel"],
                &["Super", "Ultra", "FourK"],
            )?,
            Action::Convert => {
                copy_enum(
                    value,
                    "targetFormat",
                    &mut native["targetFormat"],
                    &["Mp4", "Mp3", "Wav", "Flac", "M4a", "Gif", "Webm"],
                )?;
                copy_enum(
                    value,
                    "quality",
                    &mut native["quality"],
                    &["Standard", "High", "Ultra"],
                )?;
            }
            Action::ExtractAudio => copy_enum(
                value,
                "targetFormat",
                &mut native["targetFormat"],
                &["Mp3", "Wav", "Flac"],
            )?,
            Action::ChangeSpeed => copy_fields(
                value,
                &mut native["speed"],
                &[
                    ("speedFactor", "speedFactor"),
                    ("volumeFactor", "volumeFactor"),
                    ("reverse", "reverse"),
                ],
            ),
            Action::MergeAudio => {
                copy_fields(value, &mut native, &[("audioPath", "auxiliaryPath")]);
                copy_fields(
                    value,
                    &mut native["mergeAudio"],
                    &[
                        ("replaceAudio", "replaceAudio"),
                        ("audioVolume", "audioVolume"),
                        ("videoVolume", "videoVolume"),
                        ("smartDucking", "smartDucking"),
                    ],
                );
            }
            Action::Concat => {
                if let Some(paths) = field(value, "inputPaths") {
                    native["inputPathsText"] = match paths {
                        Value::Array(paths) => paths
                            .iter()
                            .map(|path| {
                                path.as_str()
                                    .ok_or("Danh sách clip phải chứa đường dẫn dạng chuỗi.")
                            })
                            .collect::<Result<Vec<_>, _>>()?
                            .join("\n")
                            .into(),
                        Value::String(_) => paths.clone(),
                        _ => return Err("Danh sách clip đã lưu không hợp lệ.".into()),
                    };
                }
            }
            Action::BackgroundMusic => {
                copy_fields(value, &mut native, &[("musicPath", "auxiliaryPath")]);
                copy_fields(
                    value,
                    &mut native["backgroundMusic"],
                    &[
                        ("videoVolume", "videoVolume"),
                        ("musicVolume", "musicVolume"),
                        ("loopMusic", "loopMusic"),
                        ("fadeIn", "fadeIn"),
                        ("fadeOut", "fadeOut"),
                        ("smartDucking", "smartDucking"),
                    ],
                );
            }
            Action::Watermark => {
                copy_fields(value, &mut native, &[("imageLogoPath", "auxiliaryPath")]);
                copy_fields(
                    value,
                    &mut native["watermark"],
                    &[
                        ("text", "text"),
                        ("fontSize", "fontSize"),
                        ("opacity", "opacity"),
                    ],
                );
                copy_enum(
                    value,
                    "position",
                    &mut native["watermark"]["position"],
                    &["TopLeft", "TopRight", "BottomLeft", "BottomRight", "Center"],
                )?;
            }
            Action::MaskRegion => {
                copy_enum(
                    value,
                    "maskRegion",
                    &mut native["mask"]["region"],
                    &["Bottom", "BottomThick", "Top", "Center", "Custom"],
                )?;
                copy_enum(
                    value,
                    "maskStyle",
                    &mut native["mask"]["style"],
                    &["Blur", "Gradient", "BlackBox", "ColorBox"],
                )?;
                copy_fields(value, &mut native["mask"], &[("color", "color")]);
                copy_fields(
                    value,
                    &mut native["mask"]["custom"],
                    &[("x", "x"), ("y", "y"), ("w", "w"), ("h", "h")],
                );
            }
            Action::Info | Action::Compress | Action::Trim => {}
            Action::Download => {
                copy_fields(
                    value,
                    &mut native,
                    &[("url", "url"), ("noWatermark", "downloadNoWatermark")],
                );
                copy_enum(
                    value,
                    "downloadFormat",
                    &mut native["downloadFormat"],
                    &[
                        "Best",
                        "Best4K",
                        "P1080",
                        "P720",
                        "P480",
                        "AudioBest",
                        "VideoMuted",
                    ],
                )?;
            }
            Action::DownloadCatalog => copy_fields(value, &mut native, &[("url", "url")]),
            Action::BurnSubtitles => {
                copy_fields(
                    value,
                    &mut native,
                    &[
                        ("subtitlePath", "subtitlePath"),
                        ("fontSize", "subtitleFontSize"),
                    ],
                );
                copy_enum(
                    value,
                    "style",
                    &mut native["subtitleStyle"],
                    &["CapCutYellow", "NeonCyan", "ClassicWhite", "BlackBox"],
                )?;
            }
            Action::Split => {
                copy_enum(
                    value,
                    if field(value, "mode").is_some() {
                        "mode"
                    } else {
                        "splitMode"
                    },
                    &mut native["splitMode"],
                    &["EqualParts", "ByDuration", "SceneChange"],
                )?;
                copy_fields(
                    value,
                    &mut native,
                    &[
                        ("parts", "splitParts"),
                        ("segmentSeconds", "splitSegmentSeconds"),
                        ("sceneThreshold", "splitSceneThreshold"),
                        ("minSeconds", "splitMinSeconds"),
                        ("reencode", "reencode"),
                    ],
                );
            }
        }
        Ok(serde_json::from_value(native)?)
    }
}

fn copy_fields(source: &Value, target: &mut Value, names: &[(&str, &str)]) {
    for &(source_key, target_key) in names {
        if let Some(value) = field(source, source_key) {
            target[target_key] = if value.is_null() && target[target_key].is_string() {
                Value::String(String::new())
            } else {
                value.clone()
            };
        }
    }
}

fn copy_enum(source: &Value, name: &str, target: &mut Value, choices: &[&str]) -> AppResult<()> {
    let Some(value) = field(source, name) else {
        return Ok(());
    };
    let choice = if let Some(index) = value.as_u64() {
        usize::try_from(index)
            .ok()
            .and_then(|index| choices.get(index))
            .copied()
    } else {
        value.as_str().and_then(|text| {
            choices
                .iter()
                .copied()
                .find(|choice| choice.eq_ignore_ascii_case(text))
        })
    };
    *target = Value::String(
        choice
            .ok_or_else(|| format!("Thông số {name} đã lưu không hợp lệ."))?
            .into(),
    );
    Ok(())
}

pub fn remember(settings: &SettingsStore, request: &MediaRequest) -> AppResult<()> {
    let new_fields = request.operation_fields()?;
    settings.update_object("ui.s13", |root| {
        let map_key = root
            .keys()
            .find(|key| key.eq_ignore_ascii_case("LastRequests"))
            .cloned()
            .unwrap_or_else(|| "LastRequests".into());
        let saved = root
            .entry(map_key)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("Danh sách thông số S13 đã lưu không hợp lệ.")?;
        let key = request.action.key();
        let mut fields: Map<String, Value> = match saved.get(key).and_then(Value::as_str) {
            Some(old) => match serde_json::from_str(old) {
                Ok(fields) => fields,
                Err(error) => {
                    eprintln!("Thông số media cũ bị lỗi, thay bằng thông số vừa nhập: {error}");
                    Map::new()
                }
            },
            None => Map::new(),
        };
        for (name, value) in new_fields {
            let existing = fields
                .keys()
                .find(|key| key.eq_ignore_ascii_case(&name))
                .cloned()
                .unwrap_or(name);
            fields.insert(existing, value);
        }
        saved.insert(key.into(), Value::String(serde_json::to_string(&fields)?));
        Ok(())
    })
}

pub fn saved_requests(root: &Value) -> Option<std::collections::HashMap<String, MediaRequest>> {
    let requests = field(root, "LastRequests")?.as_object()?;
    let mut result = std::collections::HashMap::new();
    for action in Action::ALL {
        let key = action.key();
        let Some(raw) = requests
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .and_then(|(_, value)| value.as_str())
        else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if let Ok(request) = MediaRequest::from_operation(action, &value) {
            result.insert(key.into(), request);
        }
    }
    Some(result)
}

use eframe::egui;
use serde_json::Value;

pub(super) fn edit(
    ui: &mut egui::Ui,
    root: &Value,
    schema: &Value,
    value: &mut Value,
    depth: usize,
) {
    if depth > 8
        || ["oneOf", "anyOf", "allOf"]
            .iter()
            .any(|key| schema.get(key).is_some())
    {
        ui.weak("Dùng ô tham số JSON cho cấu trúc này.");
        return;
    }
    if let Some(reference) = schema["$ref"].as_str() {
        if let Some(target) = reference
            .strip_prefix('#')
            .and_then(|path| root.pointer(path))
        {
            edit(ui, root, target, value, depth + 1);
        } else {
            ui.weak("Dùng ô tham số JSON cho tham chiếu này.");
        }
        return;
    }
    if value.is_null()
        && let Some(default) = schema.get("default")
    {
        *value = default.clone();
    }
    if let Some(constant) = schema.get("const") {
        *value = constant.clone();
        ui.monospace(constant.to_string());
        return;
    }
    if let Some(options) = schema["enum"].as_array() {
        let mut choices = vec![(Value::Null, "Để trống".into())];
        choices.extend(
            options
                .iter()
                .filter(|item| !item.is_null())
                .map(|item| (item.clone(), label(item))),
        );
        choice(ui, value, &choices);
        return;
    }
    let kind = schema["type"]
        .as_str()
        .or_else(|| {
            schema["type"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|kind| *kind != "null")
        })
        .unwrap_or(if depth == 0 || schema["properties"].is_object() {
            "object"
        } else {
            "string"
        });
    match kind {
        "object" => {
            let mut fields = value.as_object().cloned().unwrap_or_default();
            for (name, child) in schema["properties"].as_object().into_iter().flatten() {
                let mut field = fields.remove(name).unwrap_or(Value::Null);
                let required = schema["required"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(name)));
                ui.push_id(name, |ui| {
                    let title = child["title"].as_str().unwrap_or(name);
                    ui.label(if required {
                        format!("{title} *")
                    } else {
                        title.to_owned()
                    });
                    if let Some(description) = child["description"].as_str() {
                        ui.weak(description);
                    }
                    edit(ui, root, child, &mut field, depth + 1);
                });
                if !field.is_null() {
                    fields.insert(name.clone(), field);
                }
            }
            if depth == 0 || !fields.is_empty() || value.is_object() {
                *value = Value::Object(fields);
            }
        }
        "array" => {
            if !schema["items"].is_object() {
                ui.weak("Dùng ô tham số JSON cho danh sách này.");
                return;
            }
            let mut items = value.as_array().cloned().unwrap_or_default();
            let max = schema["maxItems"].as_u64().unwrap_or(100).min(100) as usize;
            if ui
                .add_enabled(items.len() < max, egui::Button::new("Thêm mục"))
                .clicked()
            {
                items.push(Value::Null);
            }
            let mut remove = None;
            for (index, item) in items.iter_mut().enumerate() {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!("Mục {}", index + 1));
                        if ui.button("Bỏ mục").clicked() {
                            remove = Some(index);
                        }
                    });
                    edit(ui, root, &schema["items"], item, depth + 1);
                });
            }
            if let Some(index) = remove {
                items.remove(index);
            }
            if !items.is_empty() || value.is_array() {
                *value = Value::Array(items);
            }
        }
        "boolean" => choice(
            ui,
            value,
            &[
                (Value::Null, "Để trống".into()),
                (Value::Bool(true), "Có".into()),
                (Value::Bool(false), "Không".into()),
            ],
        ),
        "integer" | "number" => {
            let mut has_value = value.is_number();
            if ui.checkbox(&mut has_value, "Nhập giá trị").changed() {
                let zero = schema["minimum"].as_f64().unwrap_or(0.0).max(0.0);
                *value = if !has_value {
                    Value::Null
                } else if kind == "integer" {
                    Value::from(zero.ceil() as i64)
                } else {
                    Value::from(zero)
                };
            }
            if let Some(number) = value.as_number() {
                if kind == "integer" {
                    let mut input = number.as_i64().unwrap_or_default();
                    if ui.add(egui::DragValue::new(&mut input)).changed() {
                        *value = Value::from(input);
                    }
                } else {
                    let mut input = number.as_f64().unwrap_or_default();
                    if ui.add(egui::DragValue::new(&mut input)).changed() {
                        *value = Value::from(input);
                    }
                }
            }
        }
        "string" => {
            let mut text = value.as_str().unwrap_or_default().to_owned();
            if ui
                .add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .char_limit(32_768),
                )
                .changed()
            {
                *value = if text.trim().is_empty() {
                    Value::Null
                } else {
                    Value::String(text)
                };
            }
        }
        _ => {
            ui.weak("Dùng ô tham số JSON cho trường này.");
        }
    }
}

fn label(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}

fn choice(ui: &mut egui::Ui, value: &mut Value, choices: &[(Value, String)]) {
    let id = ui.next_auto_id();
    let mut search = ui.data_mut(|data| data.get_temp::<String>(id).unwrap_or_default());
    let options = choices
        .iter()
        .map(|(item, label)| (item.clone(), label.as_str()))
        .collect::<Vec<_>>();
    super::super::combo(ui, "suno_field", value, &options, &mut search);
    ui.data_mut(|data| data.insert_temp(id, search));
}

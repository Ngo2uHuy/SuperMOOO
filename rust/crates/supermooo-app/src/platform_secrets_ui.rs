use super::{NativeApp, combo, egui};
use crate::backend::Event;
use std::time::Instant;
use supermooo_core::{AppResult, now_ms};
use supermooo_data::{
    rusqlite::{Connection, TransactionBehavior},
    secrets::SecretStore,
};

const FIELDS: [(&str, &str, &str); 28] = [
    ("youtube", "cookie", "YouTube · Cookie"),
    ("youtube", "token", "YouTube · Access token"),
    ("youtube", "api_key", "YouTube · API key"),
    ("tiktok", "cookie", "TikTok · Cookie"),
    ("tiktok", "token", "TikTok · Access token"),
    (
        "tiktok",
        "provider_api_key",
        "TikTok · API key nhà cung cấp",
    ),
    ("facebook", "cookie", "Facebook · Cookie"),
    ("facebook", "token", "Facebook · Access token"),
    ("instagram", "cookie", "Instagram · Cookie"),
    ("instagram", "token", "Instagram · Access token"),
    ("douyin", "cookie", "Douyin · Cookie"),
    ("douyin", "token", "Douyin · Access token"),
    ("xiaohongshu", "cookie", "Xiaohongshu · Cookie"),
    ("xiaohongshu", "token", "Xiaohongshu · Access token"),
    ("weibo", "cookie", "Weibo · Cookie"),
    ("weibo", "token", "Weibo · Access token"),
    ("bilibili", "cookie", "Bilibili · Cookie"),
    ("bilibili", "token", "Bilibili · Access token"),
    ("bilibili", "sessdata", "Bilibili · SESSDATA"),
    ("kuaishou", "cookie", "Kuaishou · Cookie"),
    ("kuaishou", "token", "Kuaishou · Access token"),
    ("twitter", "cookie", "Twitter / X · Cookie"),
    ("twitter", "token", "Twitter / X · Access token"),
    ("twitter", "bearer_token", "Twitter / X · Bearer token"),
    ("threads", "cookie", "Threads · Cookie"),
    ("plex", "token", "Plex · Token"),
    ("meta", "token", "Meta · Access token"),
    ("meta", "ads_token", "Meta · Ads token"),
];

#[derive(Default)]
pub(super) struct State {
    field: usize,
    input: String,
    present: Option<bool>,
    requested: bool,
    pending: bool,
    clear_prompt: Option<usize>,
}

impl NativeApp {
    pub(super) fn platform_secrets_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.platform_secrets;
        let mut reload = !state.requested;
        let mut save = false;
        let mut clear = None;
        ui.add_enabled_ui(!state.pending && state.clear_prompt.is_none(), |ui| {
            let choices =
                std::array::from_fn::<_, { FIELDS.len() }, _>(|index| (index, FIELDS[index].2));
            if combo(
                ui,
                "platform_secret_field",
                &mut state.field,
                &choices,
                self.filters.entry("platform_secret_field").or_default(),
            ) {
                state.input.clear();
                state.present = None;
                reload = true;
            }
            ui.add(
                egui::TextEdit::singleline(&mut state.input)
                    .id_salt(("platform_secret", state.field))
                    .password(true)
                    .hint_text("Nhập giá trị mới"),
            );
            save = ui
                .add_enabled(
                    !state.input.trim().is_empty(),
                    egui::Button::new("Lưu thông tin nền tảng"),
                )
                .clicked();
            if ui.button("Xoá thông tin đăng nhập…").clicked() {
                state.clear_prompt = Some(state.field);
            }
            ui.label(match state.present {
                Some(true) => "Đã lưu bằng DPAPI.",
                Some(false) => "Chưa lưu.",
                None => "Chưa kiểm tra trạng thái.",
            });
        });
        if let Some(field) = state.clear_prompt {
            let label = FIELDS[field]
                .2
                .split_once(" · ")
                .map_or(FIELDS[field].2, |(label, _)| label);
            let modal = egui::Modal::new(egui::Id::new("clear_platform_secret")).show(ui.ctx(), |ui| {
                ui.heading(format!("Xoá thông tin đăng nhập của {label}?"));
                ui.label("Toàn bộ cookie, token và API key đã lưu ở mục Nền tảng cho nền tảng này sẽ bị xoá khỏi máy.");
                ui.horizontal(|ui| {
                    if ui.button("Xác nhận xoá").clicked() {
                        clear = Some(FIELDS[field].0);
                    }
                    if ui.button("Huỷ").clicked() {
                        state.clear_prompt = None;
                    }
                });
            });
            if modal.should_close() {
                state.clear_prompt = None;
            }
        }
        if let Some(platform) = clear {
            state.clear_prompt = None;
            state.input.clear();
            state.pending = true;
            state.requested = true;
            let database = self.backend.database.clone();
            let events = self.events.clone();
            self.runtime.spawn_blocking(move || {
                let result = (|| -> AppResult<()> {
                    let scope = format!("platform:{platform}");
                    let mut connection = database.open()?;
                    let tx =
                        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    for (_, name, _) in FIELDS.iter().filter(|(id, _, _)| *id == platform) {
                        tx.execute(
                            "DELETE FROM secret WHERE scope=?1 AND name=?2",
                            (scope.as_str(), *name),
                        )?;
                    }
                    update_status(
                        &tx,
                        platform,
                        "none",
                        "not_configured",
                        "Đã xoá thông tin đăng nhập.",
                    )?;
                    tx.commit()?;
                    Ok(())
                })()
                .map_err(|error| error.to_string());
                events.send(Event::PlatformSecretCleared(result));
            });
        }
        if state.pending {
            ui.spinner();
        } else if reload || save {
            let value = save.then(|| std::mem::take(&mut state.input));
            let (platform, name, _) = FIELDS[state.field];
            state.requested = true;
            state.pending = true;
            let database = self.backend.database.clone();
            let events = self.events.clone();
            self.runtime.spawn_blocking(move || {
                let result = (|| -> AppResult<bool> {
                    let scope = format!("platform:{platform}");
                    if let Some(value) = value {
                        let value = value.trim();
                        if value.len() > 32_768 || value.bytes().any(|byte| byte.is_ascii_control())
                        {
                            return Err(
                                "Thông tin nền tảng quá dài hoặc chứa ký tự điều khiển.".into()
                            );
                        }
                        let mut connection = database.open()?;
                        let tx =
                            connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                        SecretStore::set_in_transaction(&tx, &scope, name, value, "ok")?;
                        let auth_type = session_auth_type(&tx, platform, &scope)?;
                        update_status(
                            &tx,
                            platform,
                            auth_type,
                            "configured",
                            "Đã lưu thông tin đăng nhập; chưa xác thực phiên với nền tảng.",
                        )?;
                        tx.commit()?;
                        return Ok(true);
                    }
                    Ok(SecretStore::new(database)
                        .list(&scope)?
                        .iter()
                        .any(|secret| secret.name == name))
                })();
                events.send(Event::PlatformSecret(
                    save,
                    result.map_err(|err| err.to_string()),
                ));
            });
        }
    }

    pub(super) fn receive_platform_secret(&mut self, saved: bool, result: Result<bool, String>) {
        self.platform_secrets.pending = false;
        match result {
            Ok(present) => {
                self.platform_secrets.present = Some(present);
                if saved {
                    self.toast = Some(("Đã lưu thông tin nền tảng.".into(), Instant::now()));
                }
            }
            Err(error) => self.report_error(error),
        }
    }

    pub(super) fn receive_platform_secret_cleared(&mut self, result: Result<(), String>) {
        self.platform_secrets.pending = false;
        match result {
            Ok(()) => {
                self.platform_secrets.present = Some(false);
                self.toast = Some(("Đã xóa thông tin nền tảng.".into(), Instant::now()));
            }
            Err(error) => self.report_error(error),
        }
    }
}

fn session_auth_type(db: &Connection, platform: &str, scope: &str) -> AppResult<&'static str> {
    let mut exists =
        db.prepare("SELECT EXISTS(SELECT 1 FROM secret WHERE scope=?1 AND name=?2)")?;
    for (_, name, _) in FIELDS.iter().filter(|(id, _, _)| *id == platform) {
        if exists.query_row((scope, *name), |row| row.get::<_, bool>(0))? {
            return Ok(if matches!(*name, "cookie" | "sessdata") {
                "cookie"
            } else {
                "token"
            });
        }
    }
    Err("Không tìm thấy loại thông tin vừa lưu.".into())
}

fn update_status(
    db: &Connection,
    platform: &str,
    auth_type: &str,
    status: &str,
    message: &str,
) -> AppResult<()> {
    db.execute(
        "INSERT INTO platform_session(platform,auth_type,status,message,checked_at,expires_at,updated_at)
         VALUES (?1,?2,?3,?4,?5,NULL,?5)
         ON CONFLICT(platform) DO UPDATE SET auth_type=excluded.auth_type,status=excluded.status,
         message=excluded.message,checked_at=excluded.checked_at,expires_at=NULL,updated_at=excluded.updated_at",
        (platform, auth_type, status, message, now_ms()),
    )?;
    Ok(())
}

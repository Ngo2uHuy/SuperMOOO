use super::{Backend, Event, Events};
use serde_json::Value;
use std::sync::Arc;
use supermooo_core::AppResult;
use supermooo_data::settings::SettingsStore;
use tokio::{sync::watch, task::JoinHandle};

pub(super) struct PendingSave {
    sender: watch::Sender<Value>,
    task: JoinHandle<AppResult<()>>,
}
impl Backend {
    pub fn save_screen_preferences(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        section: &'static str,
        value: Value,
        events: Events,
    ) -> AppResult<()> {
        if !value.is_object() {
            return Err("Cài đặt màn phải là đối tượng JSON.".into());
        }
        let mut saves = self
            .preference_saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(save) = saves.get(section) {
            save.sender.send_replace(value);
        } else {
            let (sender, receiver) = watch::channel(value);
            let settings = self.settings.clone();
            let task =
                runtime.spawn(async move { save_loop(settings, section, receiver, events).await });
            saves.insert(section, PendingSave { sender, task });
        }
        Ok(())
    }
    pub async fn flush_screen_preferences(&self) -> AppResult<()> {
        let saves = std::mem::take(
            &mut *self
                .preference_saves
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let tasks = saves
            .into_values()
            .map(|save| {
                let value = save.sender.borrow().clone();
                save.sender.send_replace(value);
                drop(save.sender);
                save.task
            })
            .collect::<Vec<_>>();
        let mut errors = Vec::new();
        for task in tasks {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => errors.push(error.to_string()),
                Err(error) => errors.push(error.to_string()),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" | ").into())
        }
    }
}
async fn save_loop(
    settings: SettingsStore,
    section: &'static str,
    mut receiver: watch::Receiver<Value>,
    events: Events,
) -> AppResult<()> {
    loop {
        let mut closed = false;
        let value = loop {
            let value = receiver.borrow_and_update().clone();
            match tokio::time::timeout(std::time::Duration::from_millis(250), receiver.changed())
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(_)) => {
                    closed = true;
                    break value;
                }
                Err(_) => break value,
            }
        };
        let store = settings.clone();
        let result = tokio::task::spawn_blocking(move || {
            store.update_object(section, |root| {
                let fields = value.as_object().ok_or("Cài đặt màn không hợp lệ.")?;
                for (name, value) in fields {
                    let key = root
                        .keys()
                        .find(|key| key.eq_ignore_ascii_case(name))
                        .cloned()
                        .unwrap_or_else(|| name.clone());
                    root.insert(key, value.clone());
                }
                Ok(())
            })
        })
        .await;
        let result = match result {
            Ok(result) => result,
            Err(error) => Err(error.into()),
        };
        if let Err(error) = &result {
            events.send(Event::Error(format!(
                "Không lưu được lựa chọn {section}: {error}"
            )));
        }
        if closed {
            return result;
        }
        if receiver.changed().await.is_err() {
            return result;
        }
    }
}

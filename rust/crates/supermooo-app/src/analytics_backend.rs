use super::{Backend, Event, Events};
use std::{sync::Arc, time::Duration};
use supermooo_core::AppResult;
use supermooo_publishing::{
    analytics_country, analytics_health, analytics_store::AnalyticsSettings, analytics_sync,
};
use tokio::{runtime::Handle, task::JoinHandle};

impl Backend {
    pub fn load_country_report(
        self: &Arc<Self>,
        runtime: &Handle,
        events: Events,
        destination: String,
        start: chrono::NaiveDate,
        end: chrono::NaiveDate,
    ) {
        let backend = self.clone();
        runtime.spawn(async move {
            let result = analytics_country::read(
                &backend.database,
                &backend.oauth,
                &destination,
                start,
                end,
                &supermooo_infrastructure::cancellation::Cancellation::default(),
            )
            .await;
            events.send(Event::AnalyticsCountry(
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn analytics_settings(
        &self,
        runtime: &Handle,
        events: Events,
        save: Option<AnalyticsSettings>,
    ) {
        let store = self.analytics.clone();
        runtime.spawn_blocking(move || {
            let saving = save.is_some();
            let result = (|| {
                if let Some(settings) = save {
                    store.save_settings(&settings)?;
                }
                store.settings()
            })();
            events.send(Event::AnalyticsSettings(
                saving,
                result.map_err(|error| error.to_string()),
            ));
        });
    }

    pub fn queue_analytics(self: &Arc<Self>, runtime: &Handle, events: Events) {
        let backend = self.clone();
        runtime.spawn_blocking(move || {
            let result = backend
                .plan_analytics()
                .map(|(ids, posts)| (ids.len(), posts))
                .map_err(|error| error.to_string());
            events.send(Event::AnalyticsQueued(result));
        });
    }

    pub fn start_analytics(self: &Arc<Self>, runtime: &Handle, events: Events) -> JoinHandle<()> {
        let backend = self.clone();
        runtime.spawn(async move {
            let every = Duration::from_secs(600);
            let mut timer = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(180),
                every,
            );
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut compacted = None;
            loop {
                timer.tick().await;
                let backend = backend.clone();
                let compact = compacted.is_none_or(|at: tokio::time::Instant| {
                    at.elapsed() >= Duration::from_secs(3600)
                });
                match tokio::task::spawn_blocking(move || {
                    let compacted = compact
                        && match backend.analytics.compact(supermooo_core::now_ms()) {
                            Ok(()) => true,
                            Err(error) => {
                                eprintln!("Không gộp được số liệu thống kê: {error}");
                                false
                            }
                        };
                    if let Err(error) = backend.plan_analytics() {
                        eprintln!("Không xếp được tác vụ thống kê: {error}");
                    }
                    let health = analytics_health::evaluate(&backend.database, chrono::Utc::now());
                    (compacted, health)
                })
                .await
                {
                    Ok((did_compact, health)) => {
                        if did_compact {
                            compacted = Some(tokio::time::Instant::now());
                        }
                        match health {
                            Ok(scan) if scan.events > 0 => {
                                events.send(Event::AnalyticsHealth(scan))
                            }
                            Ok(_) => {}
                            Err(error) => eprintln!("Không kiểm tra được sức khỏe kênh: {error}"),
                        }
                    }
                    Err(error) => eprintln!("Luồng lập lịch thống kê bị dừng: {error}"),
                }
            }
        })
    }

    pub(super) fn plan_analytics(&self) -> AppResult<(Vec<String>, usize)> {
        let requests = analytics_sync::plan(&self.database, chrono::Utc::now())?;
        if requests.is_empty() {
            return Ok((Vec::new(), 0));
        }
        self.queue.enqueue_group_transactional(|| {
            let (ids, posts) = analytics_sync::enqueue(&self.database, requests)?;
            Ok((ids.clone(), (ids, posts)))
        })
    }
}

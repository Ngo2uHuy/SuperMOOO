pub use crate::analytics_metrics::{CountryReport, CountryRow};
use crate::{
    analytics_metrics::{MetricsClient, youtube_scope},
    analytics_sync::reserve,
    connections::read_publish_settings,
    meta_graph::Graph,
    oauth_connect::{OAuthConnectService, connection_mode},
};
use chrono::NaiveDate;
use rusqlite::OptionalExtension;
use supermooo_core::{AppResult, publishing::ConnectionMode};
use supermooo_data::Database;
use supermooo_infrastructure::{cancellation::Cancellation, job_queue::DeferredJob};

pub async fn read(
    database: &Database,
    oauth: &OAuthConnectService,
    destination: &str,
    start: NaiveDate,
    end: NaiveDate,
    cancel: &Cancellation,
) -> AppResult<CountryReport> {
    if end < start {
        return Err("Ngày kết thúc phải từ ngày bắt đầu trở đi.".into());
    }
    cancel.check()?;
    let (account, scopes) = target(database, destination)?;
    let circuit = oauth.breaker().peek("YouTube", &account);
    if !circuit.allowed {
        return Err(circuit
            .reason
            .unwrap_or_else(|| "Tài khoản YouTube đang tạm ngắt.".into())
            .into());
    }
    reserve(database, "YouTube", "country", 1, cancel).map_err(|error| {
        if let Some(deferred) = error.downcast_ref::<DeferredJob>() {
            deferred.reason.clone().into()
        } else {
            error
        }
    })?;
    if !youtube_scope(&scopes, "yt-analytics.readonly") {
        return Ok(CountryReport {
            rows: Vec::new(),
            note: Some("Thiếu quyền yt-analytics.readonly. Bật \"YouTube Analytics\" trong Cài đặt rồi kết nối lại tài khoản.".into()),
        });
    }

    let (route, token) = oauth
        .authenticated_destination_route(&account, destination, cancel)
        .await?;
    let context = oauth.traffic().scope("YouTube", &account, true);
    let client = MetricsClient {
        graph: Graph {
            route: &route,
            token: &token,
            context: &context,
            cancel,
        },
        platform: "YouTube",
        scopes: &scopes,
        youtube_analytics: true,
    };
    let result = route.run(client.country_report(start, end), cancel).await;
    let released = route.release().await;
    match (result, released) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), released) => {
            if let Err(release) = released {
                eprintln!("Không giải phóng được tuyến thống kê YouTube: {release}");
            }
            Err(error)
        }
    }
}

fn target(database: &Database, destination: &str) -> AppResult<(String, String)> {
    let db = database.open_read_only()?;
    let (account, name, status, scopes, remote) = db.query_row(
        "SELECT c.id,c.display_name,c.api_status,COALESCE(c.scopes,''),d.remote_id
         FROM pub_destinations d JOIN pub_connections c ON c.id=d.connection_id
         WHERE d.id=?1 AND d.platform='YouTube' AND c.platform='YouTube' AND d.enabled=1 AND d.removed_at IS NULL",
        [destination],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
                  row.get::<_, String>(3)?, row.get::<_, String>(4)?)),
    ).optional()?.ok_or("Không tìm thấy kênh YouTube.")?;
    if remote == "web-session"
        || connection_mode(&read_publish_settings(&db)?, &account)? == ConnectionMode::WebSession
    {
        return Err("Báo cáo theo quốc gia cần kênh YouTube kết nối qua API.".into());
    }
    if status != "Connected" {
        return Err(format!("Tài khoản \"{name}\" cần kết nối lại.").into());
    }
    Ok((account, scopes))
}

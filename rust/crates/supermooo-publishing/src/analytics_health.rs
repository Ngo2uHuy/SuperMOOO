use crate::{
    analytics::{AnomalyDirection, AnomalyOptions, AnomalyResult, evaluate_anomaly},
    analytics_store::{POST_VIEW_SAMPLES, health_auto_pause, view_samples},
    campaigns::{auto_pause, raise},
    connections::read_publish_settings,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, Statement, TransactionBehavior, params};
use supermooo_core::{AppResult, platform};
use supermooo_data::Database;

struct Destination {
    id: String,
    connection: String,
    title: String,
    platform: String,
}

struct Finding {
    kind: &'static str,
    observed: f64,
    result: AnomalyResult,
    detail: String,
}

#[derive(Default)]
pub struct HealthScan {
    pub events: usize,
    pub campaigns_paused: usize,
}

pub fn evaluate(database: &Database, now: DateTime<Utc>) -> AppResult<HealthScan> {
    let day = now.format("%Y-%m-%d").to_string();
    let findings = {
        let mut db = database.open_read_only()?;
        let tx = db.transaction()?;
        let findings = scan(&tx, now, &day)?;
        tx.commit()?;
        findings
    };
    let mut summary = HealthScan::default();
    if findings.is_empty() {
        return Ok(summary);
    }

    let mut db = database.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let auto_pause_enabled = health_auto_pause(&read_publish_settings(&tx)?);
    let at = now.timestamp_millis();
    for (destination, findings) in findings {
        for finding in findings {
            let event_id = platform::new_id()?;
            let added = tx.execute(
                "INSERT INTO pub_account_health_events
                 (id,connection_id,destination_id,kind,day,detail,observed,baseline,z_score,created_at)
                 SELECT ?1,d.connection_id,d.id,?4,?5,?6,?7,?8,?9,?10
                 FROM pub_destinations d WHERE d.id=?2 AND d.connection_id=?3 AND d.removed_at IS NULL
                 ON CONFLICT(destination_id,kind,day) DO NOTHING",
                params![
                    event_id, destination.id, destination.connection, finding.kind, day,
                    finding.detail, finding.observed, finding.result.mean, finding.result.z_score, at
                ],
            )?;
            if added == 0 {
                continue;
            }
            summary.events += 1;
            let alert = format!(
                "Kênh \"{}\" ({}) có dấu hiệu bất thường",
                destination.title, destination.platform
            );
            raise(
                &tx,
                "AccountHealth",
                &destination.id,
                &alert,
                &finding.detail,
                at,
            )?;
            tx.execute(
                "INSERT INTO audit_log(source,action,target,status,records_count,created_at)
                 VALUES('publishing:analytics','health.event',?1,?2,1,?3)",
                params![destination.id, finding.kind, at],
            )?;
            if auto_pause_enabled {
                let paused = pause_campaigns(&tx, &destination, &finding.detail, at)?;
                if paused > 0 {
                    tx.execute(
                        "UPDATE pub_account_health_events SET campaigns_paused=?2 WHERE id=?1",
                        params![event_id, i64::try_from(paused)?],
                    )?;
                    summary.campaigns_paused += paused;
                }
            }
        }
    }
    tx.commit()?;
    Ok(summary)
}

fn scan(
    db: &Connection,
    now: DateTime<Utc>,
    day: &str,
) -> AppResult<Vec<(Destination, Vec<Finding>)>> {
    let mut channels = db.prepare(
        "SELECT id,connection_id,title,platform FROM pub_destinations
         WHERE removed_at IS NULL ORDER BY id",
    )?;
    let mut outcomes = db.prepare(
        "SELECT date((CASE WHEN status='Published' THEN COALESCE(published_at,updated_at) ELSE updated_at END)/1000,'unixepoch') AS day,
            SUM(status<>'Published'),COUNT(*)
         FROM pub_publications
         WHERE destination_id=?1 AND updated_at BETWEEN ?2 AND ?3
          AND status IN ('Failed','NeedsAction','Unknown','Published')
         GROUP BY day ORDER BY day",
    )?;
    let mut views = db.prepare(POST_VIEW_SAMPLES)?;
    let mut results = Vec::new();
    let mut channels = channels.query([])?;
    while let Some(row) = channels.next()? {
        let destination = Destination {
            id: row.get(0)?,
            connection: row.get(1)?,
            title: row.get(2)?,
            platform: row.get(3)?,
        };
        let failure = failure_rate(&mut outcomes, &destination.id, now, day)?;
        let views = view_samples(&mut views, &destination.id, &destination.platform, now)?;
        let findings: Vec<_> = failure.into_iter().chain(view_drop(&views)).collect();
        if !findings.is_empty() {
            results.push((destination, findings));
        }
    }
    Ok(results)
}

fn failure_rate(
    query: &mut Statement<'_>,
    destination: &str,
    now: DateTime<Utc>,
    day: &str,
) -> AppResult<Option<Finding>> {
    let cutoff = (now - Duration::days(30)).timestamp_millis();
    let mut rows = query.query(params![destination, cutoff, now.timestamp_millis()])?;
    let mut history = Vec::new();
    let mut today = None;
    while let Some(row) = rows.next()? {
        let date: Option<String> = row.get(0)?;
        let failed: i64 = row.get(1)?;
        let total: i64 = row.get(2)?;
        let rate = failed as f64 / total as f64;
        match date.as_deref() {
            Some(date) if date < day => history.push(rate),
            Some(date) if date == day && total >= 3 && rate >= 0.30 => {
                today = Some((rate, failed, total))
            }
            _ => {}
        }
    }
    let Some((rate, failed, total)) = today else {
        return Ok(None);
    };
    let result = evaluate_anomaly(
        &history,
        rate,
        AnomalyDirection::Increase,
        AnomalyOptions::default(),
    );
    Ok(result.is_anomaly.then(|| Finding {
        kind: "PublishFailureRate", observed: rate,
        detail: format!(
            "Tỉ lệ lỗi đăng hôm nay {:.0}% ({failed}/{total} bài) cao bất thường so với mức nền {:.0}% của kênh (z = {:.1}).",
            rate * 100.0, result.mean * 100.0, result.z_score),
        result,
    }))
}

fn view_drop(samples: &[(i64, f64)]) -> Option<Finding> {
    const WINDOW: usize = 3;
    let options = AnomalyOptions::default();
    if samples.len() < WINDOW + options.min_history {
        return None;
    }
    let (history, recent) = samples.split_at(samples.len() - WINDOW);
    let observed = recent.iter().map(|(_, views)| views).sum::<f64>() / WINDOW as f64;
    let history: Vec<_> = history.iter().map(|(_, views)| *views).collect();
    let result = evaluate_anomaly(&history, observed, AnomalyDirection::Decrease, options);
    result.is_anomaly.then(|| Finding {
        kind: "ViewDrop", observed,
        detail: format!(
            "Lượt xem/phát trung bình của {WINDOW} bài gần nhất ({observed:.0}) sụt mạnh so với mức nền {:.0} của kênh (z = {:.1}). Chỉ so các bài đã đăng đủ lâu trong cùng nền tảng.",
            result.mean, result.z_score),
        result,
    })
}

fn pause_campaigns(
    db: &Connection,
    destination: &Destination,
    detail: &str,
    now: i64,
) -> AppResult<usize> {
    let mut query = db.prepare(
        "SELECT DISTINCT c.id,c.name FROM pub_campaigns c JOIN pub_campaign_rules r ON r.campaign_id=c.id
         JOIN json_each(CASE WHEN json_valid(r.destination_ids_json) THEN r.destination_ids_json ELSE '[]' END) d
         WHERE c.status='Active' AND typeof(d.key)='integer' AND d.type='text' AND d.value=?1
         ORDER BY c.id",
    )?;
    let rows = query
        .query_map([&destination.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let reason = format!(
        "Kênh \"{}\" có dấu hiệu bất thường: {detail}",
        destination.title
    );
    let mut paused = 0;
    for (id, name) in rows {
        paused += usize::from(auto_pause(db, &id, &name, &reason, now)?);
    }
    Ok(paused)
}

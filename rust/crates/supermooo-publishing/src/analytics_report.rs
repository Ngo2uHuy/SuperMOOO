use chrono::{DateTime, Days, Utc};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap};
use supermooo_core::AppResult;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupBy {
    #[default]
    Platform,
    Channel,
    Campaign,
    Source,
    Post,
}

#[derive(Clone)]
pub struct ReportRequest {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub platform: Option<String>,
    pub campaign: Option<String>,
    pub source: Option<String>,
    pub group_by: GroupBy,
}

#[derive(Clone)]
pub struct ReportRow {
    pub group: String,
    pub platform: String,
    pub metric: String,
    pub unit: String,
    pub value: Option<f64>,
    pub previous: Option<f64>,
    pub delta: Option<f64>,
    pub status: String,
    pub detail: Option<String>,
    pub source: Option<String>,
    pub captured_at: Option<i64>,
    pub coverage: (usize, usize),
}

#[derive(Clone)]
pub struct Chart {
    pub platform: String,
    pub metric: String,
    pub unit: String,
    pub points: Vec<Option<f64>>,
}

#[derive(Clone)]
pub struct ReportFilters {
    pub campaigns: Vec<(String, String)>,
    pub sources: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct Breakdown {
    pub request: ReportRequest,
    pub rows: Vec<ReportRow>,
    pub charts: Vec<Chart>,
    pub filters: ReportFilters,
}

struct Definition {
    platform: String,
    key: String,
    label: String,
    unit: String,
    aggregation: String,
    is_post: bool,
}

struct Point {
    at: i64,
    value: Option<f64>,
    source: String,
    status: String,
    detail: Option<String>,
}

#[derive(Default)]
struct Group {
    posts: Vec<String>,
    channels: Vec<String>,
}

type GroupKey = (String, String, String);
type Points = HashMap<String, HashMap<String, Vec<Point>>>;

fn names(db: &Connection, sql: &str) -> AppResult<Vec<(String, String)>> {
    let mut statement = db.prepare(sql)?;
    Ok(statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?)
}

fn groups(db: &Connection, request: &ReportRequest) -> AppResult<BTreeMap<GroupKey, Group>> {
    let mut groups = BTreeMap::<_, Group>::new();
    let mut posts = db.prepare(
        "SELECT p.id,d.id,d.title,d.platform,p.title,p.campaign_id,c.name,i.source_id,s.name
         FROM pub_publications p JOIN pub_destinations d ON d.id=p.destination_id
         JOIN pub_content_items i ON i.id=p.content_item_id
         LEFT JOIN pub_campaigns c ON c.id=p.campaign_id
         LEFT JOIN pub_content_sources s ON s.id=i.source_id
         WHERE p.status='Published' AND p.remote_id IS NOT NULL
          AND COALESCE(p.published_at,p.updated_at)<=?1
          AND (?2 IS NULL OR d.platform=?2) AND (?3 IS NULL OR p.campaign_id=?3)
          AND (?4 IS NULL OR i.source_id=?4)",
    )?;
    let mut posts = posts.query(params![
        request.to.timestamp_millis(),
        request.platform,
        request.campaign,
        request.source
    ])?;
    while let Some(row) = posts.next()? {
        let id: String = row.get(0)?;
        let platform: String = row.get(3)?;
        let (label, key) = match request.group_by {
            GroupBy::Platform => (platform.clone(), String::new()),
            GroupBy::Channel => (row.get(2)?, row.get(1)?),
            GroupBy::Campaign => (
                row.get::<_, Option<String>>(6)?
                    .unwrap_or_else(|| "(Không thuộc chiến dịch)".into()),
                row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            ),
            GroupBy::Source => (
                row.get::<_, Option<String>>(8)?
                    .unwrap_or_else(|| "(Nhập tay / không rõ nguồn)".into()),
                row.get::<_, Option<String>>(7)?.unwrap_or_default(),
            ),
            GroupBy::Post => (
                format!(
                    "{} · {}",
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(2)?
                ),
                id.clone(),
            ),
        };
        groups
            .entry((platform, label, key))
            .or_default()
            .posts
            .push(id);
    }
    if matches!(request.group_by, GroupBy::Platform | GroupBy::Channel) {
        let filtered = request.campaign.is_some() || request.source.is_some();
        let mut channels = db.prepare(
            "SELECT id,title,platform FROM pub_destinations
             WHERE removed_at IS NULL AND (?1 IS NULL OR platform=?1)",
        )?;
        let mut channels = channels.query([&request.platform])?;
        while let Some(row) = channels.next()? {
            let id: String = row.get(0)?;
            let platform: String = row.get(2)?;
            let key = if request.group_by == GroupBy::Channel {
                (platform, row.get(1)?, id.clone())
            } else {
                (platform.clone(), platform, String::new())
            };
            if !filtered {
                groups.entry(key).or_default().channels.push(id);
            } else if request.group_by == GroupBy::Channel
                && let Some(group) = groups.get_mut(&key)
            {
                group.channels.push(id);
            }
        }
    }
    Ok(groups)
}

fn points(
    db: &Connection,
    previous_from: i64,
    request: &ReportRequest,
) -> AppResult<(Points, Points)> {
    let mut statement = db.prepare(
        "SELECT destination_id,publication_id,metric_key,captured_at,value,source,status,detail,1 AS raw,id AS tie
         FROM pub_metric_snapshots WHERE captured_at BETWEEN ?1 AND ?2 AND (?3 IS NULL OR platform=?3)
         UNION ALL
         SELECT destination_id,NULLIF(publication_id,''),metric_key,last_captured_at,value_last,source,'Ok',NULL,0,day
         FROM pub_daily_aggregates WHERE last_captured_at BETWEEN ?1 AND ?2 AND (?3 IS NULL OR platform=?3)
         ORDER BY captured_at,raw,tie",
    )?;
    let mut rows = statement.query(params![
        previous_from,
        request.to.timestamp_millis(),
        request.platform
    ])?;
    let (mut posts, mut channels) = (Points::new(), Points::new());
    while let Some(row) = rows.next()? {
        let (index, id) = match row.get::<_, Option<String>>(1)? {
            Some(id) => (&mut posts, id),
            None => (&mut channels, row.get(0)?),
        };
        index
            .entry(id)
            .or_default()
            .entry(row.get(2)?)
            .or_default()
            .push(Point {
                at: row.get(3)?,
                value: row.get(4)?,
                source: row.get(5)?,
                status: row.get(6)?,
                detail: row.get(7)?,
            });
    }
    Ok((posts, channels))
}

fn aggregate(definition: &Definition, values: impl Iterator<Item = f64>) -> Option<f64> {
    let (total, count) = values.fold((0.0, 0), |(total, n), value| (total + value, n + 1));
    (count > 0).then(|| {
        if definition.aggregation == "Mean" {
            total / f64::from(count)
        } else {
            total
        }
    })
}

fn valid(point: &&Point) -> bool {
    point.status == "Ok" && point.value.is_some_and(f64::is_finite)
}

fn report_row(def: &Definition, label: &str, series: &[&[Point]], from: i64) -> ReportRow {
    let latest: Vec<_> = series
        .iter()
        .filter_map(|samples| {
            samples.iter().rposition(|p| valid(&p)).map(|i| {
                (
                    &samples[i],
                    samples[..i]
                        .iter()
                        .rev()
                        .filter(valid)
                        .find(|p| p.at < from),
                    samples.last().unwrap(),
                )
            })
        })
        .collect();
    let captured_at = latest.iter().map(|(now, _, _)| now.at).min();
    let source = latest.first().map(|(first, _, _)| {
        if latest
            .iter()
            .all(|(point, _, _)| point.source == first.source)
        {
            first.source.clone()
        } else {
            "nhiều nguồn".into()
        }
    });
    let mut row = ReportRow {
        group: label.into(),
        platform: def.platform.clone(),
        metric: def.label.clone(),
        unit: def.unit.clone(),
        value: None,
        previous: None,
        delta: None,
        status: "NoData".into(),
        detail: None,
        source,
        captured_at,
        coverage: (latest.len(), series.len()),
    };
    if latest.is_empty() {
        for (status, reason) in [
            ("TokenExpired", "Token hết hạn. Kết nối lại tài khoản."),
            ("MissingPermission", "Thiếu quyền đọc số liệu."),
            ("NotYetAvailable", "Nền tảng chưa có số liệu."),
            ("NotAvailable", "Nền tảng không cung cấp số liệu này."),
        ] {
            if let Some(point) = series
                .iter()
                .filter_map(|s| s.last())
                .find(|p| p.status == status)
            {
                row.status = status.into();
                row.detail = Some(point.detail.clone().unwrap_or_else(|| reason.into()));
                return row;
            }
        }
        row.detail = Some("Chưa có dữ liệu trong kỳ.".into());
        return row;
    }
    if def.aggregation == "None" && series.len() > 1 {
        row.status = "NotAggregable".into();
        row.detail = Some("Chỉ số người dùng duy nhất có thể trùng giữa các bài hoặc kênh.".into());
        return row;
    }
    row.status = "Ok".into();
    row.value = aggregate(def, latest.iter().filter_map(|(now, _, _)| now.value));
    row.previous = aggregate(def, latest.iter().filter_map(|(_, prev, _)| (*prev)?.value));
    row.delta = aggregate(
        def,
        latest
            .iter()
            .filter_map(|(now, prev, _)| Some(now.value? - (*prev)?.value?)),
    );
    if let Some((_, _, failed)) = latest
        .iter()
        .find(|(now, _, any)| any.at > now.at && any.status != "Ok")
    {
        row.detail = Some(format!(
            "Lần đồng bộ mới nhất thất bại ({}). {}",
            failed.status,
            failed.detail.as_deref().unwrap_or_default()
        ));
    }
    row
}

pub(crate) fn build(db: &Connection, request: ReportRequest) -> AppResult<Breakdown> {
    let span = request.to - request.from;
    if span.num_milliseconds() <= 0 || span > chrono::Duration::days(400) {
        return Err("Kỳ báo cáo phải lớn hơn 0 và tối đa 400 ngày.".into());
    }
    let previous_from = request
        .from
        .checked_sub_signed(span)
        .ok_or("Kỳ trước ngoài phạm vi.")?;
    let groups = groups(db, &request)?;
    let (post_points, channel_points) = points(db, previous_from.timestamp_millis(), &request)?;
    let mut definitions = db.prepare(
        "SELECT platform,key,display_name,unit,aggregation,scope FROM pub_metric_definitions ORDER BY rowid",
    )?;
    let definitions = definitions
        .query_map([], |row| {
            Ok(Definition {
                platform: row.get(0)?,
                key: row.get(1)?,
                label: row.get(2)?,
                unit: row.get(3)?,
                aggregation: row.get(4)?,
                is_post: row.get::<_, String>(5)? == "Post",
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut rows = Vec::new();
    let mut charts = Vec::new();
    let from = request.from.timestamp_millis();
    for definition in &definitions {
        let index = if definition.is_post {
            &post_points
        } else {
            &channel_points
        };
        let mut chart_series = Vec::new();
        let mut has_ok = false;
        for ((platform, label, _), group) in &groups {
            if *platform != definition.platform {
                continue;
            }
            let ids = if definition.is_post {
                &group.posts
            } else {
                &group.channels
            };
            if ids.is_empty() {
                continue;
            }
            let series: Vec<_> = ids
                .iter()
                .map(|id| {
                    index
                        .get(id)
                        .and_then(|metrics| metrics.get(&definition.key))
                        .map_or(&[][..], Vec::as_slice)
                })
                .collect();
            let row = report_row(definition, label, &series, from);
            has_ok |= row.value.is_some();
            rows.push(row);
            chart_series.extend(series.into_iter().filter(|s| s.iter().any(|p| valid(&p))));
        }
        if has_ok {
            let mut day = request.from.date_naive();
            let mut points = Vec::new();
            while day <= request.to.date_naive() {
                let end = day
                    .checked_add_days(Days::new(1))
                    .ok_or("Ngày báo cáo ngoài phạm vi.")?;
                let cutoff = end
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp_millis();
                points.push(
                    if definition.aggregation == "None" && chart_series.len() > 1 {
                        None
                    } else {
                        aggregate(
                            definition,
                            chart_series.iter().filter_map(|s| {
                                s[..s.partition_point(|p| p.at < cutoff)]
                                    .iter()
                                    .rev()
                                    .find(valid)?
                                    .value
                            }),
                        )
                    },
                );
                day = end;
            }
            charts.push(Chart {
                platform: definition.platform.clone(),
                metric: definition.label.clone(),
                unit: definition.unit.clone(),
                points,
            });
        }
    }
    rows.sort_by(|a, b| (&a.platform, &a.group).cmp(&(&b.platform, &b.group)));
    Ok(Breakdown {
        request,
        rows,
        charts,
        filters: ReportFilters {
            campaigns: names(
                db,
                "SELECT id,name FROM pub_campaigns ORDER BY name COLLATE NOCASE,id",
            )?,
            sources: names(
                db,
                "SELECT id,name FROM pub_content_sources ORDER BY name COLLATE NOCASE,id",
            )?,
        },
    })
}

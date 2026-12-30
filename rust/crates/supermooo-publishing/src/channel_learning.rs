use chrono::{Datelike, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use supermooo_core::{AppResult, now_ms};
use supermooo_data::channel_lessons::{ChannelLessons, LearningPost, LessonChannel};

const DAY: i64 = 86_400_000;
const MIN_VIDEOS: usize = 6;
const MIN_GROUP: usize = 2;
const FOLLOWER_WINDOW: i64 = 7 * DAY;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub channel: LessonChannel,
    pub eligible: usize,
    pub total: usize,
    pub needed: usize,
    pub metric: String,
    pub findings: Vec<String>,
    pub message: String,
}

#[derive(Clone, Copy)]
enum Metric {
    Retained,
    WatchTime,
    Views,
}
impl Metric {
    fn name(self) -> &'static str {
        match self {
            Self::Retained => "tỷ lệ xem trung bình",
            Self::WatchTime => "thời lượng xem trung bình",
            Self::Views => "lượt xem",
        }
    }
    fn get(self, post: &LearningPost) -> Option<f64> {
        match self {
            Self::Retained => post.retained,
            Self::WatchTime => post.watch_seconds,
            Self::Views => Some(post.views),
        }
        .filter(|v| v.is_finite() && *v >= 0.0)
    }
    fn format(self, value: f64) -> String {
        match self {
            Self::Retained => format!("{value:.1}%"),
            Self::WatchTime => clock(value),
            Self::Views => format!("{value:.0}"),
        }
    }
}

pub fn analyze(store: &ChannelLessons, destination: &str) -> AppResult<Report> {
    let channel = store.channel(destination)?;
    let view = if channel.platform.eq_ignore_ascii_case("facebook") {
        "plays"
    } else {
        "views"
    };
    let (total, posts) = store.learning_posts(destination, now_ms() - 3 * DAY, view)?;
    let metric = [Metric::Retained, Metric::WatchTime, Metric::Views]
        .into_iter()
        .find(|metric| posts.iter().filter(|p| metric.get(p).is_some()).count() >= MIN_VIDEOS)
        .unwrap_or(Metric::Views);
    let mut scores = posts
        .iter()
        .filter_map(|post| metric.get(post).map(|score| (post, score)))
        .collect::<Vec<_>>();
    let mut report = Report {
        channel,
        total,
        eligible: scores.len(),
        needed: MIN_VIDEOS.saturating_sub(scores.len()),
        metric: metric.name().into(),
        findings: Vec::new(),
        message: String::new(),
    };
    if report.needed > 0 {
        report.message = format!(
            "Có {}/{} video đủ dữ liệu. Cần thêm {} video từ 100 lượt xem, đã đăng ít nhất 3 ngày và đã đồng bộ chỉ số.",
            report.eligible, report.total, report.needed
        );
        return Ok(report);
    }
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    report.findings = compare(&scores, metric);
    if let Some(first) = posts.iter().map(|p| p.publication_at).min() {
        let followers = store.followers(destination, first.saturating_sub(FOLLOWER_WINDOW))?;
        if let Some(best) = best_time(&posts, &followers) {
            report.findings.push(best);
        }
    }
    if matches!(metric, Metric::Views) {
        report.findings.push(
            "Chưa đủ số giữ chân người xem. So sánh theo lượt xem có thể lệch theo tuổi video."
                .into(),
        );
    }
    report.message = format!(
        "Đã so {}/{} video theo {}.",
        report.eligible, report.total, report.metric
    );
    Ok(report)
}

type Rated<'a> = (&'a LearningPost, f64);

fn compare(scores: &[Rated<'_>], metric: Metric) -> Vec<String> {
    let size = (scores.len() / 3).max(MIN_GROUP);
    let good = &scores[..size];
    let poor = &scores[scores.len() - size..];
    let all = median(scores.iter().map(|(_, q)| *q).collect());
    let mean = |items: &[Rated<'_>]| metric.format(median(items.iter().map(|(_, q)| *q).collect()));
    let examples = |items: &[Rated<'_>]| {
        items
            .iter()
            .take(3)
            .map(|(p, q)| {
                let title = p.title.chars().take(120).collect::<String>();
                format!("“{title}” ({})", metric.format(*q))
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let titles = |items: &[Rated<'_>]| {
        median(
            items
                .iter()
                .map(|(p, _)| p.title.encode_utf16().count() as f64)
                .collect(),
        )
    };
    let mut findings = vec![
        format!(
            "Xếp {} video theo {}. Trung vị nhóm tốt {} và nhóm kém {}, mỗi nhóm {size} video. Toàn kênh {}.",
            scores.len(),
            metric.name(),
            mean(good),
            mean(poor),
            metric.format(all)
        ),
        format!("Ví dụ nhóm tốt: {}.", examples(good)),
        format!(
            "Ví dụ nhóm kém: {}.",
            examples(&poor[poor.len().saturating_sub(3)..])
        ),
        format!(
            "Độ dài tiêu đề trung vị: nhóm tốt {:.0} ký tự, nhóm kém {:.0} ký tự.",
            titles(good),
            titles(poor)
        ),
    ];
    let mut openings = BTreeMap::<&str, Vec<f64>>::new();
    let mut tags = BTreeMap::<String, Vec<f64>>::new();
    for (post, score) in scores {
        openings
            .entry(opening(&post.title))
            .or_default()
            .push(*score);
        let unique = post
            .tags
            .iter()
            .map(|tag| tag.trim().to_lowercase())
            .filter(|tag| !tag.is_empty())
            .collect::<BTreeSet<_>>();
        for tag in unique {
            tags.entry(tag).or_default().push(*score);
        }
    }
    let mut kinds = openings
        .into_iter()
        .filter(|(_, q)| q.len() >= MIN_GROUP)
        .map(|(kind, q)| (kind, q.len(), median(q)))
        .collect::<Vec<_>>();
    kinds.sort_by(|a, b| b.2.total_cmp(&a.2));
    if !kinds.is_empty() {
        findings.push(format!(
            "Kiểu mở đầu theo trung vị {}: {}.",
            metric.name(),
            kinds
                .into_iter()
                .map(|(name, n, q)| format!("{name} {} ({n} video)", metric.format(q)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some((a, b)) = groups(good, poor, |p| p.duration) {
        findings.push(format!(
            "Độ dài video trung vị: nhóm tốt {}, nhóm kém {}.",
            clock(a),
            clock(b)
        ));
    }
    let mut tags = tags
        .into_iter()
        .filter(|(_, q)| q.len() >= 2)
        .map(|(tag, q)| (tag, q.len(), median(q)))
        .collect::<Vec<_>>();
    tags.sort_by(|a, b| b.2.total_cmp(&a.2));
    for (direction, rows) in [
        (
            "trên",
            tags.iter()
                .filter(|r| r.2 > all)
                .take(3)
                .collect::<Vec<_>>(),
        ),
        (
            "dưới",
            tags.iter()
                .rev()
                .filter(|r| r.2 < all)
                .take(3)
                .collect::<Vec<_>>(),
        ),
    ] {
        if !rows.is_empty() {
            findings.push(format!(
                "Chủ đề {direction} trung vị kênh: {}.",
                rows.into_iter()
                    .map(|(tag, n, q)| format!(
                        "{} {} ({n} video)",
                        tag.chars().take(80).collect::<String>(),
                        metric.format(*q)
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if let Some((a, b)) = groups(good, poor, |p| {
        (p.likes.is_some() || p.comments.is_some()).then(|| {
            100.0 * (p.likes.unwrap_or_default() + p.comments.unwrap_or_default()) / p.views
        })
    }) {
        findings.push(format!(
            "Tỷ lệ thích và bình luận trung vị: nhóm tốt {a:.2}%, nhóm kém {b:.2}%."
        ));
    }
    if let Some((a, b)) = groups(good, poor, |p| p.subscribers.map(|n| n * 1000.0 / p.views)) {
        findings.push(format!(
            "Đăng ký mới trên 1.000 lượt xem: nhóm tốt {a:.1}, nhóm kém {b:.1}."
        ));
    }
    findings
}

fn opening(title: &str) -> &'static str {
    let lower = title.to_lowercase();
    let has = |phrases: &str| {
        phrases.split('|').any(|phrase| {
            lower.match_indices(phrase).any(|(i, p)| {
                !lower[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric)
                    && !lower[i + p.len()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric)
            })
        })
    };
    if title.contains('?')
        || has(
            "tại sao|vì sao|làm sao|làm thế nào|thế nào|có nên|bao nhiêu|là gì|ai là|why|how|what|which|should",
        )
    {
        "Câu hỏi"
    } else if title.chars().any(char::is_numeric) {
        "Số liệu"
    } else if has("tôi|mình|câu chuyện|chuyện|hành trình|kể|ngày|khi|lần đầu|story|my|i")
    {
        "Kể chuyện"
    } else {
        "Khẳng định/khác"
    }
}

fn groups(
    good: &[Rated<'_>],
    poor: &[Rated<'_>],
    measure: impl Fn(&LearningPost) -> Option<f64>,
) -> Option<(f64, f64)> {
    let collect = |items: &[Rated<'_>]| {
        items
            .iter()
            .filter_map(|(p, _)| measure(p))
            .filter(|v| v.is_finite())
            .collect::<Vec<_>>()
    };
    let (a, b) = (collect(good), collect(poor));
    (a.len() >= MIN_GROUP && b.len() >= MIN_GROUP).then(|| (median(a), median(b)))
}

fn best_time(posts: &[LearningPost], followers: &[(i64, f64)]) -> Option<String> {
    let mut groups = BTreeMap::<(u32, u32), Vec<f64>>::new();
    for post in posts {
        let at = post.publication_at;
        let i = followers.partition_point(|(time, _)| *time < at);
        let nearest = i
            .checked_sub(1)
            .and_then(|n| followers.get(n))
            .into_iter()
            .chain(followers.get(i))
            .min_by_key(|(time, _)| time.abs_diff(at));
        if let Some((sample, count)) = nearest
            && sample.abs_diff(at) <= FOLLOWER_WINDOW as u64
            && *count > 0.0
            && count.is_finite()
            && let Some(local) =
                chrono::DateTime::from_timestamp_millis(at.saturating_add(7 * 3_600_000))
        {
            groups
                .entry((local.weekday().num_days_from_monday(), local.hour()))
                .or_default()
                .push(post.views * 1000.0 / count);
        }
    }
    let mut slots = groups
        .into_iter()
        .filter(|(_, q)| q.len() >= 5)
        .map(|(key, q)| (key, q.len(), median(q)))
        .collect::<Vec<_>>();
    slots.sort_by(|a, b| b.2.total_cmp(&a.2));
    (!slots.is_empty()).then(|| {
        format!(
            "Giờ đăng (giờ Việt Nam, lượt xem trên 1.000 người theo dõi): {}.",
            slots
                .into_iter()
                .take(3)
                .map(|((day, hour), n, q)| {
                    let name = if day == 6 {
                        "Chủ nhật".into()
                    } else {
                        format!("Thứ {}", day + 2)
                    };
                    format!("{name} {hour}h · {q:.2} ({n} video)")
                })
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    (values[(n - 1) / 2] + values[n / 2]) * 0.5
}

fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

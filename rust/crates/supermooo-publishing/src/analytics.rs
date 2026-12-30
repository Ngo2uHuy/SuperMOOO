use chrono::{DateTime, Datelike, Duration, FixedOffset, Timelike, Utc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CadenceTier {
    pub max_age: Duration,
    pub interval: Duration,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncCadenceOptions {
    pub tiers: Vec<CadenceTier>,
    pub fallback_interval: Duration,
}
impl Default for SyncCadenceOptions {
    fn default() -> Self {
        Self {
            tiers: vec![
                CadenceTier {
                    max_age: Duration::hours(48),
                    interval: Duration::hours(2),
                },
                CadenceTier {
                    max_age: Duration::days(7),
                    interval: Duration::hours(12),
                },
                CadenceTier {
                    max_age: Duration::days(30),
                    interval: Duration::days(2),
                },
            ],
            fallback_interval: Duration::days(7),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncItem {
    pub publication_id: String,
    pub published_utc: DateTime<Utc>,
    pub last_synced_utc: Option<DateTime<Utc>>,
}
pub fn interval_for(age: Duration, options: &SyncCadenceOptions) -> Duration {
    let mut tiers = options.tiers.clone();
    tiers.sort_by_key(|tier| tier.max_age);
    tiers
        .into_iter()
        .find(|tier| age < tier.max_age)
        .map_or(options.fallback_interval, |tier| tier.interval)
}
pub fn due_at(item: &SyncItem, now: DateTime<Utc>, options: &SyncCadenceOptions) -> DateTime<Utc> {
    item.last_synced_utc.map_or(item.published_utc, |last| {
        last + interval_for(now - item.published_utc, options)
    })
}
pub fn select_due(
    items: impl IntoIterator<Item = SyncItem>,
    now: DateTime<Utc>,
    budget: usize,
    options: &SyncCadenceOptions,
) -> Vec<SyncItem> {
    if budget == 0 {
        return Vec::new();
    }
    let mut due: Vec<_> = items
        .into_iter()
        .filter_map(|item| {
            let due = due_at(&item, now, options);
            if due > now {
                return None;
            }
            let interval = interval_for(now - item.published_utc, options);
            let ratio =
                (now - due).num_milliseconds() as f64 / interval.num_milliseconds().max(1) as f64;
            Some((item, ratio))
        })
        .collect();
    due.sort_by(|(a, ratio_a), (b, ratio_b)| {
        ratio_b
            .total_cmp(ratio_a)
            .then_with(|| b.published_utc.cmp(&a.published_utc))
            .then_with(|| a.publication_id.cmp(&b.publication_id))
    });
    due.into_iter().take(budget).map(|(item, _)| item).collect()
}

#[derive(Clone, Debug)]
pub struct PerformanceSample {
    pub published_utc: DateTime<Utc>,
    pub metric: Option<f64>,
    pub followers: Option<i64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BestTimeMethod {
    Median,
    Ewma,
}
#[derive(Clone, Copy, Debug)]
pub struct BestTimeOptions {
    pub min_samples_per_bucket: usize,
    pub method: BestTimeMethod,
    pub ewma_alpha: f64,
}
impl Default for BestTimeOptions {
    fn default() -> Self {
        Self {
            min_samples_per_bucket: 5,
            method: BestTimeMethod::Median,
            ewma_alpha: 0.3,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct TimeBucketScore {
    pub weekday: u32,
    pub hour: u32,
    pub score: f64,
    pub samples: usize,
}
type BucketValues = std::collections::BTreeMap<(u32, u32), Vec<(DateTime<Utc>, f64)>>;
pub fn rank_best_time(
    samples: impl IntoIterator<Item = PerformanceSample>,
    offset: FixedOffset,
    options: BestTimeOptions,
) -> Vec<TimeBucketScore> {
    let mut groups: BucketValues = std::collections::BTreeMap::new();
    for sample in samples {
        let (Some(metric), Some(followers)) = (sample.metric, sample.followers) else {
            continue;
        };
        if metric < 0.0 || followers <= 0 {
            continue;
        }
        let local = sample.published_utc.with_timezone(&offset);
        groups
            .entry((local.weekday().num_days_from_sunday(), local.hour()))
            .or_default()
            .push((sample.published_utc, metric / followers as f64 * 1000.0));
    }
    let mut result = Vec::new();
    for ((weekday, hour), mut values) in groups {
        if values.len() < options.min_samples_per_bucket {
            continue;
        }
        values.sort_by_key(|(at, _)| *at);
        let nums: Vec<_> = values.iter().map(|(_, value)| *value).collect();
        let score = match options.method {
            BestTimeMethod::Median => {
                let mut sorted = nums.clone();
                sorted.sort_by(f64::total_cmp);
                let mid = sorted.len() / 2;
                if sorted.len() % 2 == 1 {
                    sorted[mid]
                } else {
                    (sorted[mid - 1] + sorted[mid]) / 2.0
                }
            }
            BestTimeMethod::Ewma => nums.iter().skip(1).fold(nums[0], |mean, value| {
                options.ewma_alpha * value + (1.0 - options.ewma_alpha) * mean
            }),
        };
        result.push(TimeBucketScore {
            weekday,
            hour,
            score,
            samples: nums.len(),
        });
    }
    result.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.weekday.cmp(&b.weekday))
            .then_with(|| a.hour.cmp(&b.hour))
    });
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnomalyDirection {
    Increase,
    Decrease,
}
#[derive(Clone, Copy, Debug)]
pub struct AnomalyOptions {
    pub alpha: f64,
    pub min_history: usize,
    pub z_threshold: f64,
    pub relative_std_floor: f64,
    pub absolute_std_floor: f64,
}
impl Default for AnomalyOptions {
    fn default() -> Self {
        Self {
            alpha: 0.2,
            min_history: 10,
            z_threshold: 3.0,
            relative_std_floor: 0.05,
            absolute_std_floor: 1e-9,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnomalyResult {
    pub is_anomaly: bool,
    pub has_enough_history: bool,
    pub z_score: f64,
    pub mean: f64,
    pub std_dev: f64,
    pub history_count: usize,
}
pub fn evaluate_anomaly(
    history: &[f64],
    current: f64,
    direction: AnomalyDirection,
    options: AnomalyOptions,
) -> AnomalyResult {
    if history.len() < options.min_history {
        return AnomalyResult {
            is_anomaly: false,
            has_enough_history: false,
            z_score: 0.0,
            mean: 0.0,
            std_dev: 0.0,
            history_count: history.len(),
        };
    }
    let mut mean = history[0];
    let mut variance = 0.0;
    for value in &history[1..] {
        let diff = *value - mean;
        let incr = options.alpha * diff;
        mean += incr;
        variance = (1.0 - options.alpha) * (variance + diff * incr);
    }
    let std_dev = variance
        .sqrt()
        .max((mean.abs() * options.relative_std_floor).max(options.absolute_std_floor));
    let z_score = (current - mean) / std_dev;
    let is_anomaly = match direction {
        AnomalyDirection::Increase => z_score >= options.z_threshold,
        AnomalyDirection::Decrease => z_score <= -options.z_threshold,
    };
    AnomalyResult {
        is_anomaly,
        has_enough_history: true,
        z_score,
        mean,
        std_dev,
        history_count: history.len(),
    }
}

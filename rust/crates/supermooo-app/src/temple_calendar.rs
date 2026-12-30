use chrono::{Datelike, NaiveDate};

const CYCLE: f64 = 29.530588853;
const EPOCH: f64 = 2415021.076998695;
const TIME_ZONE: f64 = 7.0 / 24.0;

fn julian(date: NaiveDate) -> i32 {
    date.num_days_from_ce() + 1_721_425
}

fn sin(degrees: f64) -> f64 {
    degrees.to_radians().sin()
}

fn new_moon(cycle: i32) -> i32 {
    let k = f64::from(cycle);
    let t = k / 1236.85;
    let t2 = t * t;
    let t3 = t2 * t;
    let sun = 359.2242 + 29.10535608 * k - 0.0000333 * t2 - 0.00000347 * t3;
    let moon = 306.0253 + 385.81691806 * k + 0.0107306 * t2 + 0.00001236 * t3;
    let latitude = 21.2964 + 390.67050646 * k - 0.0016528 * t2 - 0.00000239 * t3;
    let terms = [
        (0.1734 - 0.000393 * t, sun),
        (0.0021, 2.0 * sun),
        (-0.4068, moon),
        (0.0161, 2.0 * moon),
        (-0.0004, 3.0 * moon),
        (0.0104, 2.0 * latitude),
        (-0.0051, sun + moon),
        (-0.0074, sun - moon),
        (0.0004, 2.0 * latitude + sun),
        (-0.0004, 2.0 * latitude - sun),
        (-0.0006, 2.0 * latitude + moon),
        (0.001, 2.0 * latitude - moon),
        (0.0005, 2.0 * moon + sun),
    ];
    let mean = 2415020.75933 + 29.53058868 * k + 0.0001178 * t2 - 0.000000155 * t3
        + 0.00033 * sin(166.56 + 132.87 * t - 0.009173 * t2);
    let delta = -0.000278 + 0.000265 * t + 0.000262 * t2;
    (mean
        + terms
            .into_iter()
            .map(|(weight, angle)| weight * sin(angle))
            .sum::<f64>()
        - delta
        + 0.5
        + TIME_ZONE)
        .floor() as i32
}

fn solar_sector(day: i32) -> i32 {
    let t = (f64::from(day) - 2451545.5 - TIME_ZONE) / 36525.0;
    let t2 = t * t;
    let anomaly = 357.52910 + 35999.05030 * t - 0.0001559 * t2 - 0.00000048 * t2 * t;
    let longitude = 280.46645
        + 36000.76983 * t
        + 0.0003032 * t2
        + (1.914600 - 0.004817 * t - 0.000014 * t2) * sin(anomaly)
        + (0.019993 - 0.000101 * t) * sin(2.0 * anomaly)
        + 0.000290 * sin(3.0 * anomaly);
    (longitude.rem_euclid(360.0) / 30.0).floor() as i32
}

fn winter_month(year: i32) -> i32 {
    let last = NaiveDate::from_ymd_opt(year, 12, 31).expect("valid calendar year");
    let cycle = (f64::from(julian(last) - 2415021) / CYCLE).floor() as i32;
    let day = new_moon(cycle);
    if solar_sector(day) >= 9 {
        new_moon(cycle - 1)
    } else {
        day
    }
}

fn leap_offset(start: i32) -> i32 {
    let cycle = ((f64::from(start) - EPOCH) / CYCLE + 0.5).floor() as i32;
    let mut sector = solar_sector(new_moon(cycle + 1));
    for i in 2..=14 {
        let next = solar_sector(new_moon(cycle + i));
        if next == sector {
            return i - 1;
        }
        sector = next;
    }
    13
}

pub(super) fn describe(date: NaiveDate) -> (String, &'static str) {
    let year = date.year();
    if !(1900..=2099).contains(&year) {
        return (date.format("%d/%m/%Y").to_string(), "");
    }
    let day_number = julian(date);
    let cycle = ((f64::from(day_number) - EPOCH) / CYCLE).floor() as i32;
    let mut month_start = new_moon(cycle + 1);
    if month_start > day_number {
        month_start = new_moon(cycle);
    }
    let mut start = winter_month(year);
    let mut end = start;
    if start >= month_start {
        start = winter_month(year - 1);
    } else {
        end = winter_month(year + 1);
    }
    let offset = (month_start - start).div_euclid(29);
    let mut month = offset + 11;
    let mut leap = false;
    if end - start > 365 {
        let extra = leap_offset(start);
        if offset >= extra {
            month -= 1;
            leap = offset == extra;
        }
    }
    if month > 12 {
        month -= 12;
    }
    let day = day_number - month_start + 1;
    let (festival, holiday) = match (day, month, leap) {
        (15, 1, false) => ("Tết Nguyên tiêu", "le"),
        (15, 4, false) => ("Phật Đản", "le"),
        (15, 7, false) => ("Vu Lan", "le"),
        (15, 10, false) => ("Hạ nguyên", "le"),
        (15, _, false) => ("Ngày rằm bình an", "ram"),
        (1, 1, false) => ("Mừng năm mới", "le"),
        (1, _, _) => ("Mùng một an lành", "mung1"),
        _ => ("", ""),
    };
    let leap_label = if leap { " nhuận" } else { "" };
    let mut label = format!("Ngày {day}/{month}{leap_label} âm lịch");
    if !festival.is_empty() {
        label.push_str(" · ");
        label.push_str(festival);
    }
    (label, holiday)
}

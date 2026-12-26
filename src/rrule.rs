//! RFC 5545 recurrence rules (the DeepSeek Harness `rrule` subset) used by the
//! scheduler.
//!
//! Supported: one `DTSTART` line (UTC `Z` or `TZID=<IANA zone>`) followed by one
//! `RRULE` line with `FREQ` (MINUTELY/HOURLY/DAILY/WEEKLY/MONTHLY/YEARLY; no
//! SECONDLY), `INTERVAL`, `COUNT` (at most 1000), `UNTIL` (UTC), `WKST`, `BYSECOND`
//! (single value), `BYMINUTE`, `BYHOUR`, `BYDAY` (with optional ordinals),
//! `BYMONTHDAY`, `BYYEARDAY`, `BYWEEKNO`, `BYMONTH` and `BYSETPOS`.
//!
//! `TZID` rules keep the local wall-clock time across daylight-saving changes:
//! nonexistent local times are skipped and repeated ones occur once, at the
//! earlier instant.

use anyhow::{anyhow, bail, Result};
use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc,
    Weekday,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

const MAX_CANDIDATES_PER_PERIOD: usize = 10_080;
const MAX_PERIOD_ITERATIONS: usize = 500_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freq {
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleZone {
    Utc,
    Iana(Tz),
}

impl RuleZone {
    fn parse_tzid(name: &str) -> Result<Tz> {
        name.parse::<Tz>().map_err(|_| {
            anyhow!("unknown TZID `{name}` (expected an IANA time zone such as Europe/Berlin)")
        })
    }

    fn local_to_utc(&self, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
        match self {
            RuleZone::Utc => Some(naive.and_utc()),
            RuleZone::Iana(tz) => tz
                .from_local_datetime(&naive)
                .earliest()
                .map(|d| d.with_timezone(&Utc)),
        }
    }

    fn label(&self) -> String {
        match self {
            RuleZone::Utc => "UTC".into(),
            RuleZone::Iana(tz) => tz.name().to_string(),
        }
    }

    fn local_string(&self, utc: DateTime<Utc>) -> String {
        match self {
            RuleZone::Utc => utc.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            RuleZone::Iana(tz) => {
                let local = utc.with_timezone(tz);
                local.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByDay {
    pub ordinal: Option<i32>,
    pub weekday: Weekday,
}

#[derive(Debug, Clone)]
pub struct RRule {
    pub raw: String,
    pub dtstart_local: NaiveDateTime,
    pub dtstart_utc: DateTime<Utc>,
    pub zone: RuleZone,
    pub freq: Freq,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<DateTime<Utc>>,
    pub bysecond: Vec<u32>,
    pub byminute: Vec<u32>,
    pub byhour: Vec<u32>,
    pub byday: Vec<ByDay>,
    pub bymonthday: Vec<i32>,
    pub byyearday: Vec<i32>,
    pub byweekno: Vec<i32>,
    pub bymonth: Vec<u32>,
    pub bysetpos: Vec<i32>,
    pub wkst: Weekday,
}

fn parse_weekday(token: &str) -> Result<Weekday> {
    Ok(match token {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        other => bail!("unknown weekday `{other}` in RRULE"),
    })
}

fn parse_weekday_token(token: &str, allow_ordinal: bool) -> Result<ByDay> {
    let token = token.trim();
    if token.len() < 2 {
        bail!("invalid BYDAY token `{token}`");
    }
    let (ord_part, day_part) = token.split_at(token.len() - 2);
    let weekday = parse_weekday(day_part)?;
    if ord_part.is_empty() {
        return Ok(ByDay {
            ordinal: None,
            weekday,
        });
    }
    if !allow_ordinal {
        bail!("ordinal BYDAY `{token}` requires MONTHLY or YEARLY");
    }
    let ordinal: i32 = ord_part
        .parse()
        .map_err(|_| anyhow!("invalid ordinal in BYDAY token `{token}`"))?;
    if ordinal == 0 || ordinal.abs() > 53 {
        bail!("BYDAY ordinal in `{token}` must be between -53 and 53 and nonzero");
    }
    Ok(ByDay {
        ordinal: Some(ordinal),
        weekday,
    })
}

fn parse_int_list(value: &str, name: &str) -> Result<Vec<i32>> {
    if value.trim().is_empty() {
        bail!("{name} must not be empty");
    }
    let mut out = Vec::new();
    for raw in value.split(',') {
        let raw = raw.trim();
        let n: i32 = raw
            .parse()
            .map_err(|_| anyhow!("invalid integer `{raw}` in {name}"))?;
        out.push(n);
    }
    Ok(out)
}

fn parse_u32_list(value: &str, name: &str, min: u32, max: u32) -> Result<Vec<u32>> {
    let ints = parse_int_list(value, name)?;
    let mut out = Vec::new();
    for n in ints {
        if n < min as i32 || n > max as i32 {
            bail!("{name} value {n} is outside {min}..={max}");
        }
        out.push(n as u32);
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

fn parse_datetime(raw: &str) -> Result<NaiveDateTime> {
    let raw = raw.trim();
    if raw.len() == 8 {
        let date = NaiveDate::parse_from_str(raw, "%Y%m%d")
            .map_err(|_| anyhow!("invalid DTSTART/UNTIL date `{raw}`"))?;
        return Ok(date.and_time(NaiveTime::from_hms_opt(0, 0, 0).unwrap()));
    }
    let trimmed = raw.trim_end_matches('Z');
    NaiveDateTime::parse_from_str(trimmed, "%Y%m%dT%H%M%S").map_err(|_| {
        anyhow!("invalid DTSTART/UNTIL datetime `{raw}` (expected YYYYMMDDTHHMMSS[Z])")
    })
}

impl RRule {
    pub fn parse(expr: &str) -> Result<Self> {
        let mut dtstart_line: Option<&str> = None;
        let mut rrule_line: Option<&str> = None;
        for line in expr.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if line.len() >= 7 && line[..7].eq_ignore_ascii_case("DTSTART") {
                if dtstart_line.is_some() {
                    bail!("rrule must contain exactly one DTSTART line");
                }
                dtstart_line = Some(line);
            } else if line.len() >= 6 && line[..6].eq_ignore_ascii_case("RRULE:") {
                if rrule_line.is_some() {
                    bail!("rrule must contain exactly one RRULE line");
                }
                rrule_line = Some(&line[6..]);
            } else {
                bail!("unsupported line in rrule: `{line}` (expected DTSTART and RRULE lines)");
            }
        }
        let dtstart_line =
            dtstart_line.ok_or_else(|| anyhow!("rrule is missing a DTSTART line"))?;
        let rrule_line = rrule_line.ok_or_else(|| anyhow!("rrule is missing an RRULE line"))?;

        // DTSTART[;TZID=Zone]:value
        let (left, value) = dtstart_line
            .split_once(':')
            .ok_or_else(|| anyhow!("DTSTART line is missing `:`"))?;
        let params: Vec<&str> = left.split(';').collect();
        let mut tzid: Option<&str> = None;
        let mut value_type_date = false;
        for p in params.iter().skip(1) {
            if let Some(tz) = p.strip_prefix("TZID=") {
                tzid = Some(tz);
            } else if p.eq_ignore_ascii_case("VALUE=DATE") {
                value_type_date = true;
            } else {
                bail!("unsupported DTSTART parameter `{p}`");
            }
        }
        let value = value.trim();
        let ends_z = value.ends_with('Z');
        if tzid.is_some() && ends_z {
            bail!("DTSTART must not combine TZID with a UTC `Z` suffix");
        }
        let zone = match tzid {
            Some(tz) => RuleZone::Iana(RuleZone::parse_tzid(tz)?),
            None => RuleZone::Utc,
        };
        let dtstart_local = if value_type_date && value.len() == 8 {
            parse_datetime(value)?
        } else {
            parse_datetime(value)?
        };
        if ends_z || tzid.is_none() {
            // DTSTART without TZID must end in Z (or be a date-only value).
            if tzid.is_none() && !ends_z && !value_type_date && value.len() != 8 {
                bail!("DTSTART without TZID must end in Z");
            }
        }
        let dtstart_utc = zone.local_to_utc(dtstart_local).ok_or_else(|| {
            anyhow!(
                "DTSTART names a local time that does not exist in {}",
                zone.label()
            )
        })?;

        // RRULE parts
        let mut freq: Option<Freq> = None;
        let mut interval: u32 = 1;
        let mut count: Option<u32> = None;
        let mut until: Option<DateTime<Utc>> = None;
        let mut bysecond: Vec<u32> = Vec::new();
        let mut byminute: Vec<u32> = Vec::new();
        let mut byhour: Vec<u32> = Vec::new();
        let mut byday: Vec<ByDay> = Vec::new();
        let mut bymonthday: Vec<i32> = Vec::new();
        let mut byyearday: Vec<i32> = Vec::new();
        let mut byweekno: Vec<i32> = Vec::new();
        let mut bymonth: Vec<u32> = Vec::new();
        let mut bysetpos: Vec<i32> = Vec::new();
        let mut wkst = Weekday::Mon;

        for part in rrule_line
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| anyhow!("invalid RRULE part `{part}` (expected KEY=VALUE)"))?;
            let key = key.trim().to_ascii_uppercase();
            let value = value.trim();
            match key.as_str() {
                "FREQ" => {
                    if freq.is_some() {
                        bail!("RRULE FREQ specified more than once");
                    }
                    freq = Some(match value.to_ascii_uppercase().as_str() {
                        "MINUTELY" => Freq::Minutely,
                        "HOURLY" => Freq::Hourly,
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        "YEARLY" => Freq::Yearly,
                        "SECONDLY" => bail!("RRULE FREQ=SECONDLY is not supported"),
                        other => bail!("unsupported RRULE FREQ `{other}`"),
                    });
                }
                "INTERVAL" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| anyhow!("invalid RRULE INTERVAL `{value}`"))?;
                    if n == 0 {
                        bail!("RRULE INTERVAL must be at least 1");
                    }
                    interval = n;
                }
                "COUNT" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| anyhow!("invalid RRULE COUNT `{value}`"))?;
                    if n == 0 || n > 1000 {
                        bail!("RRULE COUNT must be between 1 and 1000");
                    }
                    count = Some(n);
                }
                "UNTIL" => {
                    if !value.ends_with('Z') && value.len() != 8 {
                        bail!("RRULE UNTIL must be a UTC instant ending in Z");
                    }
                    let naive = parse_datetime(value)?;
                    until = Some(naive.and_utc());
                }
                "BYSECOND" => {
                    let list = parse_u32_list(value, "BYSECOND", 0, 59)?;
                    if list.len() != 1 {
                        bail!("BYSECOND accepts a single value");
                    }
                    bysecond = list;
                }
                "BYMINUTE" => byminute = parse_u32_list(value, "BYMINUTE", 0, 59)?,
                "BYHOUR" => byhour = parse_u32_list(value, "BYHOUR", 0, 23)?,
                "BYDAY" => {
                    for token in value.split(',') {
                        byday.push(parse_weekday_token(token, true)?);
                    }
                }
                "BYMONTHDAY" => {
                    for n in parse_int_list(value, "BYMONTHDAY")? {
                        if n == 0 || n < -31 || n > 31 {
                            bail!("BYMONTHDAY value {n} must be between -31 and 31 and nonzero");
                        }
                        bymonthday.push(n);
                    }
                }
                "BYYEARDAY" => {
                    for n in parse_int_list(value, "BYYEARDAY")? {
                        if n == 0 || n < -366 || n > 366 {
                            bail!("BYYEARDAY value {n} must be between -366 and 366 and nonzero");
                        }
                        byyearday.push(n);
                    }
                }
                "BYWEEKNO" => {
                    for n in parse_int_list(value, "BYWEEKNO")? {
                        if n == 0 || n < -53 || n > 53 {
                            bail!("BYWEEKNO value {n} must be between -53 and 53 and nonzero");
                        }
                        byweekno.push(n);
                    }
                }
                "BYMONTH" => bymonth = parse_u32_list(value, "BYMONTH", 1, 12)?,
                "BYSETPOS" => {
                    for n in parse_int_list(value, "BYSETPOS")? {
                        if n == 0 || n < -31 || n > 31 {
                            bail!("BYSETPOS value {n} must be between -31 and 31 and nonzero");
                        }
                        bysetpos.push(n);
                    }
                    if bysetpos.len() > 31 {
                        bail!("BYSETPOS accepts at most 31 values");
                    }
                }
                "WKST" => wkst = parse_weekday(value)?,
                other => bail!("unsupported RRULE part `{other}`"),
            }
        }
        let freq = freq.ok_or_else(|| anyhow!("RRULE is missing FREQ"))?;
        if count.is_some() && until.is_some() {
            bail!("RRULE must not combine COUNT and UNTIL");
        }
        if matches!(freq, Freq::Minutely | Freq::Hourly) {
            let has_by = !bysecond.is_empty()
                || !byminute.is_empty()
                || !byhour.is_empty()
                || !byday.is_empty()
                || !bymonthday.is_empty()
                || !byyearday.is_empty()
                || !byweekno.is_empty()
                || !bymonth.is_empty()
                || !bysetpos.is_empty();
            if has_by {
                bail!("MINUTELY and HOURLY rules do not accept BY parts; use DAILY or WEEKLY with BYHOUR/BYMINUTE");
            }
        }
        let has_ordinal_byday = byday.iter().any(|d| d.ordinal.is_some());
        if !bymonthday.is_empty() && !matches!(freq, Freq::Monthly | Freq::Yearly) {
            bail!("BYMONTHDAY requires FREQ=MONTHLY or YEARLY");
        }
        if has_ordinal_byday {
            if !matches!(freq, Freq::Monthly | Freq::Yearly) {
                bail!("ordinal BYDAY requires FREQ=MONTHLY or YEARLY");
            }
            if !byweekno.is_empty() {
                bail!("ordinal BYDAY cannot combine with BYWEEKNO");
            }
        }
        if (!byyearday.is_empty() || !byweekno.is_empty()) && freq != Freq::Yearly {
            bail!("BYYEARDAY and BYWEEKNO require FREQ=YEARLY");
        }
        if !bysetpos.is_empty()
            && bysecond.is_empty()
            && byminute.is_empty()
            && byhour.is_empty()
            && byday.is_empty()
            && bymonthday.is_empty()
            && byyearday.is_empty()
            && byweekno.is_empty()
            && bymonth.is_empty()
        {
            // RFC 5545: BYSETPOS only meaningful with another BYxxx part.
            bail!("BYSETPOS requires at least one other BY part");
        }

        Ok(Self {
            raw: expr.to_string(),
            dtstart_local,
            dtstart_utc,
            zone,
            freq,
            interval,
            count,
            until,
            bysecond,
            byminute,
            byhour,
            byday,
            bymonthday,
            byyearday,
            byweekno,
            bymonth,
            bysetpos,
            wkst,
        })
    }

    pub fn zone_label(&self) -> String {
        self.zone.label()
    }

    pub fn local_string(&self, utc: DateTime<Utc>) -> String {
        self.zone.local_string(utc)
    }

    fn default_hour(&self) -> u32 {
        self.dtstart_local.hour()
    }

    fn default_minute(&self) -> u32 {
        self.dtstart_local.minute()
    }

    fn default_second(&self) -> u32 {
        self.dtstart_local.second()
    }

    fn expand_times(&self, date: NaiveDate) -> Vec<NaiveDateTime> {
        let hours = if self.byhour.is_empty() {
            vec![self.default_hour()]
        } else {
            self.byhour.clone()
        };
        let minutes = if self.byminute.is_empty() {
            vec![self.default_minute()]
        } else {
            self.byminute.clone()
        };
        let seconds = if self.bysecond.is_empty() {
            vec![self.default_second()]
        } else {
            self.bysecond.clone()
        };
        let mut out = Vec::with_capacity(hours.len() * minutes.len() * seconds.len());
        for h in &hours {
            for m in &minutes {
                for s in &seconds {
                    if let Some(t) = NaiveTime::from_hms_opt(*h, *m, *s) {
                        out.push(date.and_time(t));
                    }
                }
            }
        }
        out
    }

    fn month_matches(&self, month: u32) -> bool {
        self.bymonth.is_empty() || self.bymonth.contains(&month)
    }

    fn expand_month(
        &self,
        year: i32,
        month: u32,
        ordinal_relative_to_year: bool,
    ) -> Vec<NaiveDate> {
        let days_in_month = days_in_month(year, month);
        let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
            return Vec::new();
        };
        let mut dates: Vec<NaiveDate> = Vec::new();
        if !self.bymonthday.is_empty() {
            for &md in &self.bymonthday {
                let day = if md > 0 {
                    md
                } else {
                    days_in_month as i32 + 1 + md
                };
                if day >= 1 && day <= days_in_month as i32 {
                    if let Some(d) = first.with_day(day as u32) {
                        if self.byday.is_empty()
                            || self.byday.iter().any(|bd| bd.weekday == d.weekday())
                        {
                            dates.push(d);
                        }
                    }
                }
            }
        } else if !self.byday.is_empty() {
            if ordinal_relative_to_year {
                // Ordinal BYDAY relative to the whole year.
                let all_year = weekdays_in_range(
                    NaiveDate::from_ymd_opt(year, 1, 1).unwrap(),
                    NaiveDate::from_ymd_opt(year, 12, 31).unwrap(),
                    &self.byday,
                );
                dates.extend(all_year.into_iter().filter(|d| d.month() == month));
            } else {
                for bd in &self.byday {
                    match bd.ordinal {
                        None => {
                            dates.extend(weekdays_in_month(year, month, bd.weekday));
                        }
                        Some(n) => {
                            let list = weekdays_in_month(year, month, bd.weekday);
                            let idx = if n > 0 {
                                Some((n - 1) as usize)
                            } else {
                                let len = list.len() as i32;
                                let i = len + n;
                                if i >= 0 {
                                    Some(i as usize)
                                } else {
                                    None
                                }
                            };
                            if let Some(i) = idx {
                                if let Some(d) = list.get(i) {
                                    dates.push(*d);
                                }
                            }
                        }
                    }
                }
            }
        } else {
            let day = self.dtstart_local.day();
            if day <= days_in_month {
                if let Some(d) = first.with_day(day) {
                    dates.push(d);
                }
            }
        }
        dates
    }

    fn expand_year(&self, year: i32) -> Vec<NaiveDate> {
        let mut dates: Vec<NaiveDate> = Vec::new();
        let jan1 = NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
        let dec31 = NaiveDate::from_ymd_opt(year, 12, 31).unwrap();
        let leap = jan1.leap_year();
        let year_len = if leap { 366 } else { 365 };

        if !self.byyearday.is_empty() {
            for &yd in &self.byyearday {
                let day = if yd > 0 { yd } else { year_len + 1 + yd };
                if day >= 1 && day <= year_len {
                    if let Some(d) = jan1.checked_add_signed(Duration::days((day - 1) as i64)) {
                        if self.bymonth.is_empty() || self.bymonth.contains(&d.month()) {
                            if self.byday.is_empty()
                                || self.byday.iter().any(|bd| bd.weekday == d.weekday())
                            {
                                dates.push(d);
                            }
                        }
                    }
                }
            }
        } else if !self.byweekno.is_empty() {
            let (first_week_start, total_weeks) = week_layout(year, self.wkst);
            for &wn in &self.byweekno {
                let week_idx = if wn > 0 {
                    Some(wn - 1)
                } else {
                    let i = total_weeks as i32 + 1 + wn;
                    if i >= 0 {
                        Some(i)
                    } else {
                        None
                    }
                };
                let Some(week_idx) = week_idx else { continue };
                let Some(week_start) =
                    first_week_start.checked_add_signed(Duration::days(week_idx as i64 * 7))
                else {
                    continue;
                };
                if self.byday.is_empty() {
                    // Default weekday is DTSTART's weekday.
                    for i in 0..7 {
                        let day = week_start + Duration::days(i);
                        if day.weekday() == self.dtstart_local.weekday() {
                            if self.bymonth.is_empty() || self.bymonth.contains(&day.month()) {
                                dates.push(day);
                            }
                        }
                    }
                } else {
                    for bd in &self.byday {
                        let offset = (bd.weekday.num_days_from_monday() as i64
                            - self.wkst.num_days_from_monday() as i64)
                            .rem_euclid(7);
                        let day = week_start + Duration::days(offset);
                        if self.bymonth.is_empty() || self.bymonth.contains(&day.month()) {
                            dates.push(day);
                        }
                    }
                }
            }
        } else if !self.bymonthday.is_empty() {
            let months: Vec<u32> = if self.bymonth.is_empty() {
                (1..=12).collect()
            } else {
                self.bymonth.clone()
            };
            for month in months {
                dates.extend(self.expand_month(year, month, false));
            }
        } else if !self.byday.is_empty() {
            if self.bymonth.is_empty() {
                let has_ordinal = self.byday.iter().any(|d| d.ordinal.is_some());
                if has_ordinal {
                    // Ordinals relative to the year; non-ordinal entries are all
                    // matching weekdays in the year.
                    let matching = weekdays_in_range(jan1, dec31, &self.byday);
                    dates.extend(matching);
                } else {
                    dates.extend(weekdays_in_range(jan1, dec31, &self.byday));
                }
            } else {
                for month in &self.bymonth {
                    dates.extend(self.expand_month(year, *month, false));
                }
            }
        } else {
            let months: Vec<u32> = if self.bymonth.is_empty() {
                vec![self.dtstart_local.month()]
            } else {
                self.bymonth.clone()
            };
            for month in months {
                dates.extend(self.expand_month(year, month, false));
            }
        }
        dates
    }

    /// Candidates for the period with index `k` (0-based from DTSTART).
    /// Returns local wall-clock datetimes sorted chronologically.
    fn period_candidates(&self, k: i64) -> Result<Vec<NaiveDateTime>> {
        let interval = self.interval as i64;
        let mut candidates: Vec<NaiveDateTime> = Vec::new();
        match self.freq {
            Freq::Minutely => {
                let base = self
                    .dtstart_local
                    .with_second(0)
                    .unwrap()
                    .with_nanosecond(0)
                    .unwrap();
                let naive = base + Duration::minutes(k * interval);
                candidates.push(naive);
            }
            Freq::Hourly => {
                let base = self
                    .dtstart_local
                    .with_minute(0)
                    .unwrap()
                    .with_second(0)
                    .unwrap()
                    .with_nanosecond(0)
                    .unwrap();
                let naive = base + Duration::hours(k * interval);
                candidates.push(naive);
            }
            Freq::Daily => {
                let date = self.dtstart_local.date() + Duration::days(k * interval);
                let weekday_ok = self.byday.is_empty()
                    || self.byday.iter().any(|bd| bd.weekday == date.weekday());
                if weekday_ok && self.month_matches(date.month()) {
                    candidates.extend(self.expand_times(date));
                }
            }
            Freq::Weekly => {
                let anchor = week_start(self.dtstart_local.date(), self.wkst);
                let start = anchor + Duration::days(k * interval * 7);
                let days: Vec<Weekday> = if self.byday.is_empty() {
                    vec![self.dtstart_local.weekday()]
                } else {
                    self.byday.iter().map(|d| d.weekday).collect()
                };
                for i in 0..7 {
                    let date = start + Duration::days(i);
                    if days.contains(&date.weekday()) && self.month_matches(date.month()) {
                        candidates.extend(self.expand_times(date));
                    }
                }
            }
            Freq::Monthly => {
                let (year, month) = add_months(
                    self.dtstart_local.year(),
                    self.dtstart_local.month(),
                    k * interval,
                );
                if self.month_matches(month) {
                    for date in self.expand_month(year, month, false) {
                        candidates.extend(self.expand_times(date));
                    }
                }
            }
            Freq::Yearly => {
                let year = self.dtstart_local.year() + (k * interval) as i32;
                for date in self.expand_year(year) {
                    candidates.extend(self.expand_times(date));
                }
            }
        }
        candidates.sort();
        candidates.dedup();
        if candidates.len() > MAX_CANDIDATES_PER_PERIOD {
            bail!(
                "recurrence period expands to {} candidates (limit {MAX_CANDIDATES_PER_PERIOD}); narrow the BY parts",
                candidates.len()
            );
        }
        if !self.bysetpos.is_empty() {
            let len = candidates.len() as i32;
            let mut selected: Vec<NaiveDateTime> = Vec::new();
            for &pos in &self.bysetpos {
                let idx = if pos > 0 {
                    Some(pos - 1)
                } else {
                    Some(len + pos)
                };
                if let Some(i) = idx {
                    if i >= 0 && i < len {
                        let item = candidates[i as usize];
                        if !selected.contains(&item) {
                            selected.push(item);
                        }
                    }
                }
            }
            selected.sort();
            candidates = selected;
        }
        Ok(candidates)
    }

    /// First occurrence strictly after `from` (UTC), or `None` when the rule is
    /// exhausted (`COUNT`/`UNTIL`).
    pub fn next_after(&self, from: DateTime<Utc>) -> Result<Option<DateTime<Utc>>> {
        // Without COUNT we can jump straight to the period near `from`; with
        // COUNT (at most 1000) we iterate from the beginning to count exactly.
        let mut k: i64 = if self.count.is_some() {
            0
        } else {
            self.jump_period(from)
        };
        let mut generated: u64 = 0;
        if k > 0 {
            // We skipped periods before `k`. COUNT is None here, so no counting
            // is needed.
        }
        let mut iterations = 0usize;
        loop {
            iterations += 1;
            if iterations > MAX_PERIOD_ITERATIONS {
                bail!("rrule search exceeded {MAX_PERIOD_ITERATIONS} periods");
            }
            let candidates = self.period_candidates(k)?;
            for naive in candidates {
                let Some(utc) = self.zone.local_to_utc(naive) else {
                    // Nonexistent local time around a DST jump: skip it.
                    continue;
                };
                if utc < self.dtstart_utc {
                    continue;
                }
                if let Some(until) = self.until {
                    if utc > until {
                        return Ok(None);
                    }
                }
                if self.count.is_some() {
                    generated += 1;
                    if generated > self.count.unwrap() as u64 {
                        return Ok(None);
                    }
                }
                if utc > from {
                    return Ok(Some(utc));
                }
            }
            k += 1;
            // Safety: if a COUNT rule can never produce out-of-range dates it
            // still terminates via `generated > count`; guard pathological
            // filters (e.g. BYMONTHDAY=31;BYMONTH=2) by bounding periods.
            if self.count.is_some() && k > 200_000 {
                return Ok(None);
            }
            // Avoid overflowing chrono dates.
            if k > 5_000_000 {
                return Ok(None);
            }
        }
    }

    fn jump_period(&self, from: DateTime<Utc>) -> i64 {
        let from = from.max(self.dtstart_utc);
        let interval = self.interval.max(1) as i64;
        let secs = (from - self.dtstart_utc).num_seconds();
        let k = match self.freq {
            Freq::Minutely => secs / (60 * interval),
            Freq::Hourly => secs / (3600 * interval),
            Freq::Daily => {
                let f = self.utc_to_local_date(from);
                (f.num_days_from_ce() as i64 - self.dtstart_local.date().num_days_from_ce() as i64)
                    / interval
            }
            Freq::Weekly => {
                let f = self.utc_to_local_date(from);
                let a = week_start(f, self.wkst);
                let b = week_start(self.dtstart_local.date(), self.wkst);
                (a.num_days_from_ce() as i64 - b.num_days_from_ce() as i64) / (7 * interval)
            }
            Freq::Monthly => {
                let f = self.utc_to_local_date(from);
                let months = (f.year() as i64 - self.dtstart_local.year() as i64) * 12
                    + (f.month() as i64 - self.dtstart_local.month() as i64);
                months / interval
            }
            Freq::Yearly => {
                let f = self.utc_to_local_date(from);
                (f.year() as i64 - self.dtstart_local.year() as i64) / interval
            }
        };
        // Back up one period so no candidate in the boundary period is missed.
        k.max(1) - 1
    }

    fn utc_to_local_date(&self, utc: DateTime<Utc>) -> NaiveDate {
        match self.zone {
            RuleZone::Utc => utc.date_naive(),
            RuleZone::Iana(tz) => utc.with_timezone(&tz).date_naive(),
        }
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = add_months(year, month, 1);
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let next_first = NaiveDate::from_ymd_opt(next.0, next.1, 1).unwrap();
    (next_first - first).num_days() as u32
}

fn add_months(year: i32, month: u32, delta: i64) -> (i32, u32) {
    let total = year as i64 * 12 + (month as i64 - 1) + delta;
    let y = total.div_euclid(12) as i32;
    let m = total.rem_euclid(12) as u32 + 1;
    (y, m)
}

fn week_start(date: NaiveDate, wkst: Weekday) -> NaiveDate {
    let offset = (date.weekday().num_days_from_monday() as i64
        - wkst.num_days_from_monday() as i64)
        .rem_euclid(7);
    date - Duration::days(offset)
}

/// First week start and number of weeks in `year` with week 1 containing at
/// least four days of the new year (RFC 5545 semantics).
fn week_layout(year: i32, wkst: Weekday) -> (NaiveDate, u32) {
    let jan1 = NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
    let mut start = week_start(jan1, wkst);
    // Days of this week that fall in `year`.
    let in_year = 7 - (jan1 - start).num_days();
    if in_year < 4 {
        start += Duration::days(7);
    }
    let next_jan1 = NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap();
    let mut next_start = week_start(next_jan1, wkst);
    let in_next = 7 - (next_jan1 - next_start).num_days();
    if in_next < 4 {
        next_start += Duration::days(7);
    }
    let weeks = ((next_start - start).num_days() / 7) as u32;
    (start, weeks)
}

fn weekdays_in_month(year: i32, month: u32, weekday: Weekday) -> Vec<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let dim = days_in_month(year, month);
    let mut out = Vec::new();
    for day in 1..=dim {
        if let Some(d) = first.with_day(day) {
            if d.weekday() == weekday {
                out.push(d);
            }
        }
    }
    out
}

fn weekdays_in_range(start: NaiveDate, end: NaiveDate, byday: &[ByDay]) -> Vec<NaiveDate> {
    // Gather all matching dates chronologically, keeping ordinals meaningful.
    let mut per_weekday: Vec<(ByDay, Vec<NaiveDate>)> = Vec::new();
    for bd in byday {
        let mut list = Vec::new();
        let mut d = start;
        while d <= end {
            if d.weekday() == bd.weekday {
                list.push(d);
            }
            d += Duration::days(1);
        }
        per_weekday.push((*bd, list));
    }
    let mut out = Vec::new();
    for (bd, list) in per_weekday {
        match bd.ordinal {
            None => out.extend(list),
            Some(n) => {
                let idx = if n > 0 {
                    Some((n - 1) as usize)
                } else {
                    let i = list.len() as i32 + n;
                    if i >= 0 {
                        Some(i as usize)
                    } else {
                        None
                    }
                };
                if let Some(i) = idx {
                    if let Some(d) = list.get(i) {
                        out.push(*d);
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn dt(y: i32, m: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, mi, s).unwrap()
    }

    #[test]
    fn daily_count_and_interval() {
        let rule = RRule::parse("DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;COUNT=3").unwrap();
        let from = dt(2025, 12, 31, 0, 0, 0);
        let first = rule.next_after(from).unwrap().unwrap();
        assert_eq!(first, dt(2026, 1, 1, 9, 0, 0));
        let second = rule.next_after(first).unwrap().unwrap();
        assert_eq!(second, dt(2026, 1, 2, 9, 0, 0));
        let third = rule.next_after(second).unwrap().unwrap();
        assert_eq!(third, dt(2026, 1, 3, 9, 0, 0));
        assert!(rule.next_after(third).unwrap().is_none());
        // Jump ahead preserves count semantics.
        assert!(rule.next_after(dt(2027, 1, 1, 0, 0, 0)).unwrap().is_none());

        let every2 = RRule::parse("DTSTART:20260101T090000Z\nRRULE:FREQ=DAILY;INTERVAL=2").unwrap();
        let next = every2.next_after(dt(2026, 1, 2, 0, 0, 0)).unwrap().unwrap();
        assert_eq!(next, dt(2026, 1, 3, 9, 0, 0));
    }

    #[test]
    fn weekly_byday_and_until() {
        let rule = RRule::parse(
            "DTSTART:20260105T083000Z\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;UNTIL=20260116T235959Z",
        )
        .unwrap();
        let mut out = Vec::new();
        let mut cursor = dt(2026, 1, 1, 0, 0, 0);
        while let Some(next) = rule.next_after(cursor).unwrap() {
            out.push(next);
            cursor = next;
        }
        let days: Vec<(u32, u32)> = out.iter().map(|d| (d.day(), d.month())).collect();
        assert_eq!(
            days,
            vec![(5, 1), (7, 1), (9, 1), (12, 1), (14, 1), (16, 1)]
        );
    }

    #[test]
    fn monthly_last_weekday_with_bysetpos() {
        // Last weekday of the month (DSH example, in Singapore time).
        let rule = RRule::parse(
            "DTSTART;TZID=Asia/Singapore:20260901T080000\nRRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
        )
        .unwrap();
        let first = rule.next_after(dt(2026, 8, 31, 0, 0, 0)).unwrap().unwrap();
        // 2026-09-30 is a Wednesday; 08:00 +08:00 == 00:00 UTC.
        assert_eq!(first, dt(2026, 9, 30, 0, 0, 0));
        assert_eq!(rule.local_string(first), "2026-09-30T08:00:00+08:00");
        let second = rule.next_after(first).unwrap().unwrap();
        // 2026-10-30 is a Friday (Oct 31 is Saturday).
        assert_eq!(second, dt(2026, 10, 30, 0, 0, 0));
    }

    #[test]
    fn monthly_ordinal_weekday() {
        let rule = RRule::parse("DTSTART:20260101T100000Z\nRRULE:FREQ=MONTHLY;BYDAY=2TU").unwrap();
        let first = rule.next_after(dt(2025, 12, 31, 0, 0, 0)).unwrap().unwrap();
        assert_eq!(first, dt(2026, 1, 13, 10, 0, 0));
        let rule2 =
            RRule::parse("DTSTART:20260101T100000Z\nRRULE:FREQ=MONTHLY;BYDAY=-1FR").unwrap();
        let first2 = rule2
            .next_after(dt(2025, 12, 31, 0, 0, 0))
            .unwrap()
            .unwrap();
        assert_eq!(first2, dt(2026, 1, 30, 10, 0, 0));
    }

    #[test]
    fn yearly_bymonth_byday_and_yearday() {
        let rule =
            RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=YEARLY;BYMONTH=7;BYMONTHDAY=4")
                .unwrap();
        let next = rule.next_after(dt(2026, 1, 1, 0, 0, 0)).unwrap().unwrap();
        assert_eq!(next, dt(2026, 7, 4, 0, 0, 0));
        let rule =
            RRule::parse("DTSTART:20260101T120000Z\nRRULE:FREQ=YEARLY;BYYEARDAY=-1").unwrap();
        let next = rule.next_after(dt(2026, 1, 1, 0, 0, 0)).unwrap().unwrap();
        assert_eq!(next, dt(2026, 12, 31, 12, 0, 0));
    }

    #[test]
    fn hourly_and_minutely_reject_by_parts_and_support_rules() {
        assert!(RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=HOURLY;BYHOUR=1").is_err());
        assert!(RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=SECONDLY").is_err());
        assert!(RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=DAILY;COUNT=1001").is_err());
        assert!(RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=DAILY;BYMONTHDAY=1").is_err());
        assert!(RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=WEEKLY;BYDAY=1MO").is_err());
        assert!(
            RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=YEARLY;BYWEEKNO=1;BYDAY=1MO")
                .is_err()
        );
        let hourly =
            RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=HOURLY;INTERVAL=6;COUNT=2").unwrap();
        assert_eq!(
            hourly
                .next_after(dt(2026, 1, 1, 0, 30, 0))
                .unwrap()
                .unwrap(),
            dt(2026, 1, 1, 6, 0, 0)
        );
        assert!(hourly
            .next_after(dt(2026, 1, 1, 6, 0, 0))
            .unwrap()
            .is_none());
        let minutely =
            RRule::parse("DTSTART:20260101T000000Z\nRRULE:FREQ=MINUTELY;INTERVAL=15").unwrap();
        assert_eq!(
            minutely
                .next_after(dt(2026, 1, 1, 0, 1, 0))
                .unwrap()
                .unwrap(),
            dt(2026, 1, 1, 0, 15, 0)
        );
    }

    #[test]
    fn daily_byhour_byminute_expands_times() {
        let rule =
            RRule::parse("DTSTART:20260101T080000Z\nRRULE:FREQ=DAILY;BYHOUR=9,17;BYMINUTE=0,30")
                .unwrap();
        let a = rule.next_after(dt(2025, 12, 31, 0, 0, 0)).unwrap().unwrap();
        assert_eq!(a, dt(2026, 1, 1, 9, 0, 0));
        let b = rule.next_after(a).unwrap().unwrap();
        assert_eq!(b, dt(2026, 1, 1, 9, 30, 0));
        let c = rule.next_after(dt(2026, 1, 1, 10, 0, 0)).unwrap().unwrap();
        assert_eq!(c, dt(2026, 1, 1, 17, 0, 0));
    }

    #[test]
    fn timezone_dst_keeps_local_clock() {
        // Europe/Berlin: DST starts 2026-03-29 (clocks jump 02:00 -> 03:00).
        let rule =
            RRule::parse("DTSTART;TZID=Europe/Berlin:20260328T090000\nRRULE:FREQ=DAILY;COUNT=3")
                .unwrap();
        let a = rule.next_after(dt(2026, 3, 27, 0, 0, 0)).unwrap().unwrap();
        assert_eq!(a, dt(2026, 3, 28, 8, 0, 0));
        let b = rule.next_after(a).unwrap().unwrap();
        assert_eq!(b, dt(2026, 3, 29, 7, 0, 0));
        let c = rule.next_after(b).unwrap().unwrap();
        assert_eq!(c, dt(2026, 3, 30, 7, 0, 0));
        // Nonexistent local time (02:30 on spring-forward day) is skipped.
        let rule =
            RRule::parse("DTSTART;TZID=Europe/Berlin:20260328T023000\nRRULE:FREQ=DAILY;COUNT=3")
                .unwrap();
        let mut out = Vec::new();
        let mut cursor = dt(2026, 3, 27, 0, 0, 0);
        while let Some(next) = rule.next_after(cursor).unwrap() {
            out.push(next);
            cursor = next;
        }
        // 03-28 02:30 CET, 03-29 02:30 does not exist and is skipped (not
        // counted), then 03-30 and 03-31 02:30 CEST fill COUNT=3.
        assert_eq!(
            out,
            vec![
                dt(2026, 3, 28, 1, 30, 0),
                dt(2026, 3, 30, 0, 30, 0),
                dt(2026, 3, 31, 0, 30, 0),
            ]
        );
    }
}

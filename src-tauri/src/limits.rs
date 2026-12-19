//! 识别各家 AI 工具“额度用完”的提示，并尽量解析出重置时间。
//!
//! 覆盖的典型提示：
//! - Claude Code: `Claude AI usage limit reached|1734567890`
//! - Claude Code: `5-hour limit reached ∙ resets 3pm`
//! - Claude Code: `You've hit your limit · resets 3am (Australia/Melbourne)`
//! - Claude Code: `Weekly limit reached ∙ resets Oct 9, 10am`
//! - Codex CLI:   `You've hit your usage limit ... try again in 2 hours 13 minutes`
//! - Codex CLI:   `... or try again at 3:45 PM.`
//! - Gemini CLI:  `429 RESOURCE_EXHAUSTED ... "retryDelay": "34s"` / `Please retry in 1h2m3s`

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone};
use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, PartialEq)]
pub struct LimitInfo {
    /// 解析出的重置时间（解析不出则为 None，由调用方用兜底等待时间）
    pub reset_at: Option<DateTime<Local>>,
    /// 命中的那一行提示，展示给用户看
    pub message: String,
}

static KEYWORDS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(usage limit|limit reached|hit your (usage )?limit|rate[ _-]?limit(ed)?|quota exceeded|exceeded your (current )?quota|resource_exhausted|too many requests|\b429\b|out of (extra )?usage|session limit|weekly limit|5-hour limit|limit will reset|credit balance is too low)",
    )
    .unwrap()
});

static EPOCH: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)limit[^|\n]{0,40}\|\s*(\d{10})\b").unwrap());

static ISO: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:reset|retry|available)[a-z_ ]*(?:at|after)?[\s:=]+(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2}))").unwrap()
});

static DURATION_PHRASE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:try again|retry|resets?|available again|reset)\s+in\s+(?:about\s+|approximately\s+|~)?((?:\d+(?:\.\d+)?\s*(?:days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)[\s,]*(?:and\s+)?)+)").unwrap()
});

static RETRY_DELAY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)retry[_ ]?delay"?\s*[:=]\s*"?(\d+(?:\.\d+)?)s"#).unwrap());

static DURATION_PART: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*(days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)").unwrap()
});

static MONTH_DAY: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:resets?|try again(?:\s+(?:at|after|on))?|available(?:\s+again)?(?:\s+(?:at|after|on))?)\s+(?:on\s+)?(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+(\d{1,2}),?\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)?(?:\s*\(([A-Za-z_]+(?:/[A-Za-z_+\-]+)*)\))?").unwrap()
});

static CLOCK: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:resets?|try again|available(?: again)?|reset)\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm|a\.m\.|p\.m\.)?(?:\s*\(([A-Za-z_]+(?:/[A-Za-z_+\-]+)*)\))?").unwrap()
});

/// 在输出文本里找额度用完的提示
pub fn detect_limit(text: &str, now: DateTime<Local>) -> Option<LimitInfo> {
    // 只看最后 8KB，避免 AI 正文里讨论“rate limit”造成误判
    let tail = tail_str(text, 8 * 1024);
    let m = KEYWORDS.find_iter(tail).last()?;
    let message = line_around(tail, m.start());
    let reset_at = parse_reset(tail, now);
    Some(LimitInfo { reset_at, message })
}

/// 解析重置时间
pub fn parse_reset(text: &str, now: DateTime<Local>) -> Option<DateTime<Local>> {
    if let Some(c) = EPOCH.captures_iter(text).last() {
        if let Ok(secs) = c[1].parse::<i64>() {
            if let Some(t) = Local.timestamp_opt(secs, 0).single() {
                return Some(t);
            }
        }
    }
    if let Some(c) = ISO.captures_iter(text).last() {
        let raw = c[1].replace(' ', "T");
        if let Ok(t) = DateTime::parse_from_rfc3339(&normalize_offset(&raw)) {
            return Some(t.with_timezone(&Local));
        }
    }
    if let Some(c) = DURATION_PHRASE.captures_iter(text).last() {
        if let Some(d) = parse_duration(&c[1]) {
            return Some(now + d);
        }
    }
    if let Some(c) = RETRY_DELAY.captures_iter(text).last() {
        if let Ok(s) = c[1].parse::<f64>() {
            return Some(now + Duration::milliseconds((s * 1000.0) as i64));
        }
    }
    if let Some(c) = MONTH_DAY.captures_iter(text).last() {
        let month = month_num(&c[1])?;
        let day: u32 = c[2].parse().ok()?;
        let (h, mi) = to_24h(c[3].parse().ok()?, c.get(4).map(|m| m.as_str()), c.get(5).map(|m| m.as_str()))?;
        let tz = c.get(6).map(|m| m.as_str());
        let mut year = now.year();
        let mut t = build_time(tz, year, month, day, h, mi)?;
        if t < now - Duration::days(1) {
            year += 1;
            t = build_time(tz, year, month, day, h, mi)?;
        }
        return Some(t);
    }
    // 时钟时间：必须带 am/pm 或 :mm，避免把 "resets in 5" 之类误判
    for c in CLOCK.captures_iter(text).collect::<Vec<_>>().into_iter().rev() {
        let has_min = c.get(2).is_some();
        let ampm = c.get(3).map(|m| m.as_str());
        if !has_min && ampm.is_none() {
            continue;
        }
        let hour: u32 = match c[1].parse() {
            Ok(h) => h,
            Err(_) => continue,
        };
        let (h, mi) = match to_24h(hour, c.get(2).map(|m| m.as_str()), ampm) {
            Some(v) => v,
            None => continue,
        };
        let tz = c.get(4).map(|m| m.as_str());
        return next_clock(tz, h, mi, now);
    }
    None
}

fn parse_duration(s: &str) -> Option<Duration> {
    let mut total = 0f64;
    let mut found = false;
    for c in DURATION_PART.captures_iter(s) {
        let n: f64 = c[1].parse().ok()?;
        let unit = c[2].to_lowercase();
        let secs = if unit.starts_with('d') {
            86400.0
        } else if unit.starts_with('h') {
            3600.0
        } else if unit.starts_with('m') {
            60.0
        } else {
            1.0
        };
        total += n * secs;
        found = true;
    }
    if found {
        Some(Duration::seconds(total.ceil() as i64))
    } else {
        None
    }
}

fn to_24h(hour: u32, min: Option<&str>, ampm: Option<&str>) -> Option<(u32, u32)> {
    let mi: u32 = min.map(|m| m.parse().unwrap_or(0)).unwrap_or(0);
    let mut h = hour;
    if let Some(p) = ampm {
        let p = p.to_lowercase();
        if !(1..=12).contains(&h) {
            return None;
        }
        if p.starts_with('p') && h != 12 {
            h += 12;
        }
        if p.starts_with('a') && h == 12 {
            h = 0;
        }
    }
    if h > 23 || mi > 59 {
        return None;
    }
    Some((h, mi))
}

fn month_num(s: &str) -> Option<u32> {
    let m = &s.to_lowercase()[..3];
    let idx = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        .iter()
        .position(|x| *x == m)?;
    Some(idx as u32 + 1)
}

fn build_time(tz: Option<&str>, y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Option<DateTime<Local>> {
    let date = NaiveDate::from_ymd_opt(y, mo, d)?;
    let naive = date.and_time(NaiveTime::from_hms_opt(h, mi, 0)?);
    if let Some(tz) = tz.and_then(|t| t.parse::<chrono_tz::Tz>().ok()) {
        return tz.from_local_datetime(&naive).earliest().map(|t| t.with_timezone(&Local));
    }
    Local.from_local_datetime(&naive).earliest()
}

fn next_clock(tz: Option<&str>, h: u32, mi: u32, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let tz_parsed = tz.and_then(|t| t.parse::<chrono_tz::Tz>().ok());
    let today = match tz_parsed {
        Some(z) => now.with_timezone(&z).date_naive(),
        None => now.date_naive(),
    };
    for add in 0..3 {
        let d = today + Duration::days(add);
        let t = match tz_parsed {
            Some(z) => z
                .from_local_datetime(&d.and_time(NaiveTime::from_hms_opt(h, mi, 0)?))
                .earliest()
                .map(|t| t.with_timezone(&Local)),
            None => build_time(None, d.year(), d.month(), d.day(), h, mi),
        };
        if let Some(t) = t {
            if t > now {
                return Some(t);
            }
        }
    }
    None
}

fn normalize_offset(s: &str) -> String {
    // 把 +0800 规范成 +08:00
    let re = Regex::new(r"([+-]\d{2})(\d{2})$").unwrap();
    re.replace(s, "$1:$2").to_string()
}

fn tail_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn line_around(s: &str, idx: usize) -> String {
    let start = s[..idx].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = s[idx..].find('\n').map(|i| idx + i).unwrap_or(s.len());
    let line = s[start..end].trim();
    let mut out: String = line.chars().take(300).collect();
    if line.chars().count() > 300 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 19, 22, 10, 0).unwrap()
    }

    #[test]
    fn claude_epoch() {
        let info = detect_limit("Claude AI usage limit reached|1766150400", now()).unwrap();
        assert_eq!(info.reset_at.unwrap().timestamp(), 1766150400);
    }

    #[test]
    fn claude_clock_pm() {
        let n = Local.with_ymd_and_hms(2026, 12, 19, 10, 0, 0).unwrap();
        let info = detect_limit("5-hour limit reached ∙ resets 3pm", n).unwrap();
        let r = info.reset_at.unwrap();
        assert_eq!(r, Local.with_ymd_and_hms(2026, 12, 19, 15, 0, 0).unwrap());
    }

    #[test]
    fn claude_clock_rolls_to_tomorrow() {
        let info = detect_limit("You've hit your limit · resets 3am", now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), Local.with_ymd_and_hms(2026, 12, 20, 3, 0, 0).unwrap());
    }

    #[test]
    fn claude_clock_with_tz() {
        let info = detect_limit("You've hit your limit · resets 3am (UTC)", now()).unwrap();
        let r = info.reset_at.unwrap();
        assert!(r > now());
        assert_eq!(r.with_timezone(&chrono::Utc).format("%H:%M").to_string(), "03:00");
    }

    #[test]
    fn claude_weekly_month_day() {
        let info = detect_limit("Weekly limit reached ∙ resets Dec 22, 10am", now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), Local.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap());
    }

    #[test]
    fn codex_try_again_in() {
        let info = detect_limit(
            "■ You've hit your usage limit. Upgrade to Pro (https://openai.com/chatgpt/pricing) or try again in 2 hours 13 minutes.",
            now(),
        )
        .unwrap();
        assert_eq!(info.reset_at.unwrap(), now() + Duration::minutes(133));
    }

    #[test]
    fn codex_try_again_in_days() {
        let info = detect_limit("You've hit your usage limit. try again in 1 day 3 hours", now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), now() + Duration::hours(27));
    }

    #[test]
    fn codex_try_again_at() {
        let info = detect_limit("You've hit your usage limit ... or try again at 11:45 PM.", now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), Local.with_ymd_and_hms(2026, 12, 19, 23, 45, 0).unwrap());
    }

    #[test]
    fn codex_try_again_after_date() {
        let info = detect_limit("You've reached your usage limit. Upgrade your plan or add credits to continue, or try again after Dec 20, 00:08.", now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), Local.with_ymd_and_hms(2026, 12, 20, 0, 8, 0).unwrap());
    }

    #[test]
    fn gemini_retry_delay() {
        let t = r#"[API Error: 429 RESOURCE_EXHAUSTED] {"retryDelay": "34s"}"#;
        let info = detect_limit(t, now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), now() + Duration::seconds(34));
    }

    #[test]
    fn gemini_retry_in_compact() {
        let info = detect_limit("Quota exceeded. Please retry in 1h2m3s.", now()).unwrap();
        assert_eq!(info.reset_at.unwrap(), now() + Duration::seconds(3723));
    }

    #[test]
    fn iso_time() {
        let info = detect_limit("rate_limit_error: limit resets at 2026-12-20T01:00:00Z", now()).unwrap();
        assert_eq!(info.reset_at.unwrap().with_timezone(&chrono::Utc).to_rfc3339(), "2026-12-20T01:00:00+00:00");
    }

    #[test]
    fn limit_without_time() {
        let info = detect_limit("Error: Too Many Requests", now()).unwrap();
        assert!(info.reset_at.is_none());
    }

    #[test]
    fn normal_output_not_limit() {
        assert!(detect_limit("All tests passed. Implemented the dark mode toggle.", now()).is_none());
    }
}

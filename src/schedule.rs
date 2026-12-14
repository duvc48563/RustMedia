//! 订阅日历排期引擎。
//!
//! 前端 `subscriptionCalendar-BQrFeao6.js` 的消费口径：
//! `GET /telegram_subscribe/calendar?month=YYYY-MM` →
//! `{success, data: {month, today, items:[...]}}`，其中每行：
//!
//! ```text
//! subscription_id  tmdb_id  title  poster_path  media_type
//! schedule_kind    tv_episode | movie_release
//! scheduled_date   YYYY-MM-DD
//! status           completed | overdue | today | upcoming
//! season_number  episode_number  episode_group  episode_name  enabled
//! ```
//!
//! 数据来源是订阅任务 `telegram_subscribe_tasks`，播出日期来自 TMDB：
//! * 电影：`release_date`；
//! * 剧集：`seasons` → 各季 `episodes` 的 `air_date`（只在需要时按季拉取）。
//!
//! 已入库判定沿用前端口径：`transfered_episodes` 含该集，或
//! `latest_episode >= 该集`，或 `is_completed=true`。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use serde_json::{json, Value};

use crate::integrations::tmdb_get;

/// 排期缓存有效期。
///
/// 前端切月时一次并行拉 6 个月，每个请求都从头查 TMDB 会立刻触发限流，
/// 被限流的那几个月就静默变成空日历。缓存 + single-flight 让同一订阅
/// 在一次页面加载里只查一遍。
const CACHE_TTL: Duration = Duration::from_secs(600);

type CacheEntry = (Instant, Vec<Value>);

static ROWS_CACHE: Lazy<Mutex<HashMap<String, CacheEntry>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

static INFLIGHT: Lazy<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn inflight_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut guard = INFLIGHT.lock().unwrap();
    guard
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn num(v: &Value, key: &str) -> i64 {
    v.get(key)
        .and_then(|x| match x {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        })
        .unwrap_or(0)
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

fn media_type_of(task: &Value) -> String {
    let raw = s(task, "type");
    let lower = raw.to_ascii_lowercase();
    if lower == "tv" || lower.contains("剧") || lower.contains("tv") {
        "tv".to_string()
    } else {
        "movie".to_string()
    }
}

fn year_of(date: &str) -> String {
    date.chars().take(4).collect()
}

/// 订阅任务里记录的已入库集号。
fn transferred(task: &Value) -> Vec<i64> {
    task.get("transfered_episodes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| match v {
                    Value::Number(n) => n.as_i64(),
                    Value::String(s) => s.trim().parse().ok(),
                    _ => None,
                })
                .filter(|n| *n > 0)
                .collect()
        })
        .unwrap_or_default()
}

fn episode_done(task: &Value, season: i64, episode: i64) -> bool {
    if flag(task, "is_completed") {
        return true;
    }
    if transferred(task).contains(&episode) {
        return true;
    }
    let latest = num(task, "latest_episode");
    if media_type_of(task) == "movie" {
        return latest >= 1;
    }
    // 只比集号，季号不一致时保守返回 false（单季订阅占绝大多数）。
    let task_season = num(&task, "season").max(1);
    latest >= episode && (season == 0 || season == task_season)
}

/// 一行排期。
fn row(
    task: &Value,
    kind: &str,
    date: &str,
    season: i64,
    episode: i64,
    episode_name: &str,
    today: &chrono::NaiveDate,
) -> Value {
    let completed = episode_done(task, season, episode);
    let status = if completed {
        "completed"
    } else {
        match chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") {
            Ok(d) if d < *today => "overdue",
            Ok(d) if d == *today => "today",
            Ok(_) => "upcoming",
            Err(_) => "upcoming",
        }
    };
    let ep = if kind == "movie_release" { 0 } else { episode };
    let poster = {
        let p = s(task, "poster_path");
        if p.is_empty() {
            s(task, "backdrop_path")
        } else {
            p
        }
    };
    json!({
        "subscription_id": s(task, "id"),
        "tmdb_id": num(task, "tmdbid"),
        "title": s(task, "title"),
        "poster_path": poster,
        "media_type": media_type_of(task),
        "schedule_kind": kind,
        "scheduled_date": date,
        "status": status,
        "season_number": if kind == "movie_release" { 0 } else { season },
        "episode_number": ep,
        "episode_group": "",
        "episode_name": episode_name,
        "enabled": !flag(task, "paused"),
    })
}

/// 电影：用 TMDB 的 `release_date`（没有则用订阅记录里的年份）。
async fn movie_rows(cfg: &Value, task: &Value, today: &chrono::NaiveDate) -> Vec<Value> {
    let tmdbid = num(task, "tmdbid");
    let mut date = String::new();
    if tmdbid > 0 {
        if let Ok(v) = tmdb_get(cfg, &format!("/movie/{tmdbid}"), &[]).await {
            let release = s(&v, "release_date");
            let mut task = task.clone();
            if let Some(poster) = v.get("poster_path").and_then(|x| x.as_str()) {
                if !poster.is_empty() && s(&task, "poster_path").is_empty() {
                    task["poster_path"] = json!(crate::integrations::image_url(cfg, poster));
                }
            }
            date = release;
        }
    }
    if date.is_empty() {
        let y = num(task, "year");
        if y <= 0 {
            return Vec::new();
        }
        date = format!("{y}-01-01");
    }
    vec![row(task, "movie_release", &date, 0, 1, "", today)]
}

/// 剧集：按季拉 TMDB 分集表。
async fn tv_rows(cfg: &Value, task: &Value, today: &chrono::NaiveDate) -> Vec<Value> {
    let tmdbid = num(task, "tmdbid");
    if tmdbid <= 0 {
        return Vec::new();
    }
    let detail = match tmdb_get(cfg, &format!("/tv/{tmdbid}"), &[]).await {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut task = task.clone();
    if s(&task, "poster_path").is_empty() {
        if let Some(poster) = detail.get("poster_path").and_then(|x| x.as_str()) {
            if !poster.is_empty() {
                task["poster_path"] = json!(crate::integrations::image_url(cfg, poster));
            }
        }
    }
    let subscribed_season = num(&task, "season").max(1);
    let mut seasons: Vec<i64> = detail
        .get("seasons")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|s| num(s, "season_number"))
                .filter(|n| *n > 0)
                .collect()
        })
        .unwrap_or_default();
    if seasons.is_empty() {
        seasons.push(subscribed_season);
    }
    // 季数很多时只取订阅季及相邻一季，避免一次请求太多。
    if seasons.len() > 2 {
        seasons.retain(|n| *n == subscribed_season || *n == subscribed_season + 1);
        if seasons.is_empty() {
            seasons.push(subscribed_season);
        }
    }

    let mut out = Vec::new();
    for season in seasons {
        let season_detail = match tmdb_get(
            cfg,
            &format!("/tv/{tmdbid}/season/{season}"),
            &[],
        )
        .await
        {
            Ok(v) => v,
            Err(_) => continue,
        };
        let episodes = season_detail
            .get("episodes")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for ep in episodes {
            let date = s(&ep, "air_date");
            if date.is_empty() {
                // 还没定档的剧集不排期，日历上别显示假日期。
                continue;
            }
            let number = num(&ep, "episode_number");
            let name = s(&ep, "name");
            out.push(row(&task, "tv_episode", &date, season, number, &name, today));
        }
    }
    // 兜底：TMDB 里一集都没有时，用订阅的集数区间给个粗略排期。
    if out.is_empty() {
        let start = num(&task, "start_episode").max(1);
        let total = if num(&task, "total_episode_count") > 0 {
            num(&task, "total_episode_count")
        } else {
            num(&task, "season_episode_count")
        };
        let last_update = s(&task, "last_update");
        let base = chrono::NaiveDate::parse_from_str(&last_update, "%Y-%m-%d")
            .unwrap_or(*today - chrono::Duration::days(7));
        let mut cursor = base;
        for ep in start..=(start + total.max(0).min(200) - 1) {
            cursor += chrono::Duration::days(7);
            out.push(row(
                &task,
                "tv_episode",
                &cursor.format("%Y-%m-%d").to_string(),
                subscribed_season,
                ep,
                "",
                today,
            ));
        }
    }
    out
}

/// 带缓存 + single-flight 地取一个订阅任务的全部排期（跨所有月份）。
///
/// 缓存键包含订阅 id、TMDB 标识和已入库进度：任务一有更新就会重新拉取。
async fn cached_rows(cfg: &Value, task: &Value, today: &chrono::NaiveDate) -> Vec<Value> {
    let key = format!(
        "{}|{}|{}|{}|{}|{}",
        s(task, "id"),
        num(task, "tmdbid"),
        s(task, "type"),
        num(task, "season"),
        s(task, "latest_episode"),
        s(task, "is_completed"),
    );
    if let Ok(guard) = ROWS_CACHE.lock() {
        if let Some((at, rows)) = guard.get(&key) {
            if at.elapsed() < CACHE_TTL {
                return rows.clone();
            }
        }
    }
    let lock = inflight_lock(&key);
    let _guard = lock.lock().await;
    // 等锁期间可能已被别的请求填好。
    if let Ok(guard) = ROWS_CACHE.lock() {
        if let Some((at, rows)) = guard.get(&key) {
            if at.elapsed() < CACHE_TTL {
                return rows.clone();
            }
        }
    }
    let rows = if media_type_of(task) == "movie" {
        movie_rows(cfg, task, today).await
    } else {
        tv_rows(cfg, task, today).await
    };
    // 空结果多半是 TMDB 临时失败/限流，不缓存，下次重试。
    if !rows.is_empty() {
        if let Ok(mut guard) = ROWS_CACHE.lock() {
            guard.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
            guard.insert(key, (Instant::now(), rows.clone()));
        }
    }
    rows
}

/// 汇总所有订阅任务的排期，并按月份筛。
pub async fn build(
    cfg: &Value,
    tasks: &[Value],
    month: &str,
    today: &chrono::NaiveDate,
) -> Vec<Value> {
    // 一次构建里同一订阅只拉一次 TMDB。
    let mut local: HashMap<String, Vec<Value>> = HashMap::new();
    let mut out = Vec::new();
    for task in tasks {
        let key = s(task, "id");
        if key.is_empty() {
            continue;
        }
        let rows = if let Some(rows) = local.get(&key) {
            rows.clone()
        } else {
            let rows = cached_rows(cfg, task, today).await;
            local.insert(key.clone(), rows.clone());
            rows
        };
        for item in rows {
            if !month.is_empty() && !s(&item, "scheduled_date").starts_with(month) {
                continue;
            }
            out.push(item);
        }
    }
    out.sort_by(|a, b| {
        s(a, "scheduled_date")
            .cmp(&s(b, "scheduled_date"))
            .then(s(a, "title").cmp(&s(b, "title")))
            .then(num(a, "episode_number").cmp(&num(b, "episode_number")))
    });
    let _ = year_of("");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Value {
        let text = std::fs::read_to_string("config/config.yaml").unwrap_or_default();
        serde_yaml::from_str(&text).unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn live_calendar_has_rows() {
        // 真实 TMDB 查询，默认跳过；要跑就 `SYMEDIA_LIVE_TESTS=1 cargo test`。
        if std::env::var("SYMEDIA_LIVE_TESTS").ok().as_deref() != Some("1") {
            return;
        }
        let cfg = cfg();
        if cfg.is_null() {
            return;
        }
        let tasks = cfg
            .get("telegram_subscribe_tasks")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if tasks.is_empty() {
            return;
        }
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
        let rows = build(&cfg, &tasks, "", &today).await;
        eprintln!("rows={} sample={:?}", rows.len(), rows.first());
        assert!(!rows.is_empty(), "订阅日历不应为空");
    }
}

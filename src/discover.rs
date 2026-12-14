//! 发现页数据源：TMDB、豆瓣、豆瓣榜单、豆瓣片单。
//!
//! 前端发现页直接消费响应体本身（`Array.isArray(res)`），所以这里的接口
//! 返回的是**裸数组**，而不是 `{success, data}` 包装。
//!
//! 条目字段与前端 `q(item)` 的去重键保持一致：
//! `metadata_source~type~tmdbid~imdb_id~tvdb_id~douban_id~title~year`

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::integrations::{
    douban_collection, douban_doulist, douban_doulist_items, douban_recommend, http, image_url,
    tmdb_get,
};

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(|x| match x {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn pick(v: &Value, a: &str, b: &str) -> String {
    let x = s(v, a);
    if x.is_empty() {
        s(v, b)
    } else {
        x
    }
}

fn param(q: &HashMap<String, String>, key: &str) -> String {
    q.get(key).cloned().unwrap_or_default().trim().to_string()
}

fn param_i(q: &HashMap<String, String>, key: &str, default: i64) -> i64 {
    q.get(key)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

fn param_f(q: &HashMap<String, String>, key: &str) -> f64 {
    q.get(key)
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// 前端去重键：与前端 `q(item)` 完全一致的拼法。
pub fn item_key(item: &Value) -> String {
    const FIELDS: [&str; 8] = [
        "metadata_source",
        "type",
        "tmdbid",
        "imdb_id",
        "tvdb_id",
        "douban_id",
        "title",
        "year",
    ];
    FIELDS
        .iter()
        .map(|f| js_string(item.get(*f)))
        .collect::<Vec<String>>()
        .join("~")
}

/// 模拟 JS 的 `String(v ?? "")`：数字不带小数点，其余为空串。
fn js_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                n.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

fn year_of(date: &str) -> String {
    date.chars().take(4).collect::<String>()
}

/// TMDB 条目投影。
fn tmdb_item(cfg: &Value, raw: &Value, kind: &str) -> Value {
    let date = pick(raw, "release_date", "first_air_date");
    let poster = raw.get("poster_path").and_then(|v| v.as_str()).unwrap_or("");
    let backdrop = raw.get("backdrop_path").and_then(|v| v.as_str()).unwrap_or("");
    json!({
        "type": kind,
        "metadata_source": "tmdb",
        "tmdbid": raw.get("id").cloned().unwrap_or(Value::Null),
        "douban_id": "",
        "imdb_id": "",
        "tvdb_id": "",
        "title": pick(raw, "title", "name"),
        "year": year_of(&date),
        "poster_path": image_url(cfg, poster),
        "backdrop_path": image_url(cfg, backdrop),
        "overview": raw.get("overview").cloned().unwrap_or(Value::String(String::new())),
        "release_date": raw.get("release_date").cloned().unwrap_or(Value::String(String::new())),
        "first_air_date": raw.get("first_air_date").cloned().unwrap_or(Value::String(String::new())),
        "vote_average": raw.get("vote_average").cloned().unwrap_or(Value::Null),
        "popularity": raw.get("popularity").cloned().unwrap_or(Value::Null),
    })
}

/// 豆瓣条目里的封面地址（v2 用 `pic.normal/large`，合集用 `cover_url`，
/// 旧版 `j/search_subjects` 用 `cover`）。
fn douban_cover(raw: &Value) -> String {
    if let Some(pic) = raw.get("pic") {
        let large = pic.get("large").and_then(|v| v.as_str()).unwrap_or("");
        if !large.is_empty() {
            return large.to_string();
        }
        let normal = pic.get("normal").and_then(|v| v.as_str()).unwrap_or("");
        if !normal.is_empty() {
            return normal.to_string();
        }
    }
    // 「热门电影 / 正在上映」这类合集里 `cover` 是对象 `{url, width, height, shape}`。
    if let Some(cover) = raw.get("cover") {
        if let Some(url) = cover.get("url").and_then(|v| v.as_str()) {
            if !url.is_empty() {
                return url.to_string();
            }
        }
    }
    for key in ["cover_url", "cover", "poster"] {
        if let Some(v) = raw.get(key).and_then(|v| v.as_str()) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    String::new()
}

/// 从 `card_subtitle`（发现列表）或 `subtitle`（片单条目）里取年份。
///
/// 两者格式相同：`"2018 / 中国大陆 / 剧情 喜剧 / 文牧野 / 徐峥 王传君"`。
fn year_from_subtitle(raw: &Value) -> String {
    let direct = raw
        .get("year")
        .and_then(|v| v.as_str())
        .map(|y| y.trim().to_string())
        .unwrap_or_default();
    if !direct.is_empty() {
        return direct;
    }
    let sub = raw
        .get("card_subtitle")
        .or_else(|| raw.get("subtitle"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    sub.split('/')
        .next()
        .map(|head| {
            head.chars()
                .filter(|c| c.is_ascii_digit())
                .take(4)
                .collect::<String>()
        })
        .filter(|y| y.len() == 4)
        .unwrap_or_default()
}

/// 豆瓣条目投影。
///
/// 同时兼容三类来源：
/// * 发现列表 `/movie|tv/recommend`（`pic` + `rating.value` + `card_subtitle`）
/// * 合集 `/subject_collection/*/items`（`cover_url` + `rating.value` + `year`）
/// * 片单 `/doulist/*/items`（`cover_url` + `rating.value` + `subtitle`）
fn douban_item(raw: &Value, kind: &str) -> Value {
    let item_kind = raw
        .get("type")
        .and_then(|v| v.as_str())
        .filter(|t| *t == "movie" || *t == "tv")
        .unwrap_or(kind);
    let cover = douban_cover(raw);
    let year = year_from_subtitle(raw);
    let rate = raw
        .get("rating")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.as_f64())
        .or_else(|| {
            raw.get("rate").and_then(|v| match v {
                Value::String(s) => s.parse::<f64>().ok(),
                Value::Number(n) => n.as_f64(),
                _ => None,
            })
        })
        .unwrap_or(0.0);
    // 片单条目用 `target_id` 指向正片，`id` 是豆列条目自己的 id。
    let douban_id = raw
        .get("target_id")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .or_else(|| raw.get("id").and_then(|v| v.as_str()))
        .unwrap_or("");
    let overview = raw
        .get("overview")
        .or_else(|| raw.get("description"))
        .or_else(|| raw.get("intro"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    json!({
        "type": item_kind,
        "metadata_source": "douban",
        "tmdbid": "",
        "douban_id": douban_id,
        "imdb_id": "",
        "tvdb_id": "",
        "title": pick(raw, "title", "name"),
        "year": year,
        "poster_path": cover,
        "backdrop_path": cover,
        "overview": overview,
        "release_date": year,
        "vote_average": rate,
        "popularity": Value::Null,
    })
}

/// 只保留下载得到正片的卡片（`chart` / `doulist` 卡片没有 `id`）。
fn is_subject_card(raw: &Value) -> bool {
    raw.get("card")
        .and_then(|v| v.as_str())
        .map(|c| c == "subject")
        .unwrap_or(true)
        && raw.get("id").and_then(|v| v.as_str()).is_some()
}

/// `/discover/tmdb_movies`、`/discover/tmdb_tvs`：TMDB 列表。
pub async fn tmdb_items(cfg: &Value, q: &HashMap<String, String>, kind: &str) -> Value {
    let page = param_i(q, "page", 1).max(1);
    let trend = param(q, "trend_window");
    let mut params: Vec<(&str, String)> = vec![("page", page.to_string())];
    let path = if trend == "day" || trend == "week" {
        format!("/trending/{trend}/{kind}")
    } else {
        let sort_by = param(q, "sort_by");
        let sort_by = if sort_by.is_empty() {
            "popularity.desc".to_string()
        } else {
            sort_by
        };
        params.push(("sort_by", sort_by));
        format!("/discover/{kind}")
    };
    let genres = param(q, "with_genres");
    if !genres.is_empty() {
        params.push(("with_genres", genres));
    }
    let lang = param(q, "with_original_language");
    if !lang.is_empty() {
        params.push(("with_original_language", lang));
    }
    let vote = param_f(q, "vote_average");
    if vote > 0.0 {
        params.push(("vote_average.gte", vote.to_string()));
    }
    let year = param(q, "year");
    if !year.is_empty() {
        if kind == "tv" {
            params.push(("first_air_date_year", year));
        } else {
            params.push(("primary_release_year", year));
        }
    }
    match tmdb_get(cfg, &path, &params).await {
        Ok(v) => {
            let items: Vec<Value> = v
                .get("results")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|raw| tmdb_item(cfg, raw, kind))
                .collect();
            Value::Array(items)
        }
        Err(_e) => Value::Array(Vec::new()),
    }
}

/// 前端 `Ol` 排序枚举 → 豆瓣 v2 的 `sort` 字母。
///
/// `U` 综合排序、`R` 最新上映（首映时间）、`T` 近期热门、`S` 高分优先。
/// 前端偶尔会传中文标签或旧值（`recommend`/`rank`/`time`），一并兜住。
fn douban_sort(value: &str) -> String {
    match value.trim() {
        "U" | "u" | "recommend" | "综合排序" | "" => "U",
        "R" | "r" | "time" | "最新上映" | "首映时间" => "R",
        "S" | "s" | "rank" | "rate" | "高分优先" => "S",
        "T" | "t" => "T",
        _ => "U",
    }
    .to_string()
}

/// `/discover/douban_movies`、`/discover/douban_tvs`：豆瓣探索列表。
///
/// 前端 `Ft()` 传的是 `{page, count, sort, tags}`，`tags` 由
/// 「风格 + 地区 + 年代」拼成逗号串。豆瓣要求标签不带电影/电视剧前缀，
/// 类型由路径区分。
pub async fn douban_items(q: &HashMap<String, String>, kind: &str) -> Value {
    let page = param_i(q, "page", 1).max(1);
    let count = param_i(q, "count", 20).clamp(1, 50);
    let sort = douban_sort(&param(q, "sort"));
    let tags = param(q, "tags")
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "热门" && *t != "电影" && *t != "电视剧")
        .collect::<Vec<_>>()
        .join(",");
    match douban_recommend(kind, &sort, &tags, page, count).await {
        Ok(v) => {
            let items: Vec<Value> = v
                .get("items")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter(|raw| is_subject_card(raw))
                .map(|raw| douban_item(raw, kind))
                .filter(|it| !s(it, "poster_path").is_empty())
                .collect();
            Value::Array(items)
        }
        Err(_) => Value::Array(Vec::new()),
    }
}

/// 前端榜单 id（`$l` / `Ml`）→ 豆瓣合集 id。
///
/// 两套 id 都接受：前端那套（`movie_hot`、`tv_domestic`…）直接当成合集 id，
/// 少数几个名字和豆瓣实际的合集 id 不一致，在这里做映射。
fn douban_collection_id(rank: &str) -> String {
    match rank {
        // 前端 `Ml` 里有「高分剧集 / 全球剧榜」两个入口，豆瓣现存的合集
        // 只有 `tv_global_best_weekly`（每周三更新的全球口碑榜）。
        "tv_best" | "tv_weekly_global" => "tv_global_best_weekly",
        "tv_animation" => "tv_animation",
        "" => "movie_hot",
        other => other,
    }
    .to_string()
}

/// 前端 `Al` / `Cl` 的本地排序键：`vote_average.desc|asc`、`year.desc|asc`。
///
/// 豆瓣的合集 / 片单接口本身不接受排序参数，这里在返回前对**当前页**重排。
/// 空串（默认排序）保持豆瓣原始顺序——那才是「综合/热度」的真实排序。
fn sort_items(items: &mut [Value], sort_by: &str) {
    let key = sort_by.trim();
    if key.is_empty() {
        return;
    }
    let by_rate = key.starts_with("vote_average");
    let desc = key.ends_with(".desc");
    let value = |it: &Value| -> f64 {
        if by_rate {
            it.get("vote_average").and_then(|v| v.as_f64()).unwrap_or(0.0)
        } else {
            it.get("year")
                .and_then(|v| v.as_str())
                .and_then(|y| y.parse::<f64>().ok())
                .unwrap_or(0.0)
        }
    };
    items.sort_by(|a, b| {
        let (x, y) = (value(a), value(b));
        if desc {
            y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal)
        } else {
            x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
        }
    });
}

/// `/discover/douban_rankings`：豆瓣榜单（热门电影 / Top250 / 各分区剧榜）。
///
/// 前端 `Ft()` 传 `{page, count, rank, sort_by, category, zone}`。合集接口
/// 本身不带排序参数，`sort_by` 只影响前端的展示顺序，这里忽略。
pub async fn douban_rankings(q: &HashMap<String, String>) -> Value {
    let rank = param(q, "rank");
    let collection = douban_collection_id(&rank);
    let kind = if collection.starts_with("tv_") { "tv" } else { "movie" };
    let page = param_i(q, "page", 1).max(1);
    let count = param_i(q, "count", 20).clamp(1, 50);
    let sort_by = param(q, "sort_by");
    match douban_collection(&collection, page, count).await {
        Ok(v) => {
            let mut items: Vec<Value> = v
                .get("subject_collection_items")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter(|raw| raw.get("id").and_then(|v| v.as_str()).is_some())
                .map(|raw| douban_item(raw, kind))
                .filter(|it| !s(it, "poster_path").is_empty())
                .collect();
            sort_items(&mut items, &sort_by);
            Value::Array(items)
        }
        Err(_) => Value::Array(Vec::new()),
    }
}

/// `/discover/doulist_items`：已导入豆瓣片单里的条目。
///
/// 优先实时向豆瓣拉当前页（片单是「活」的，用户可能在豆瓣端改过）；
/// 只有豆瓣不可达时才回落到导入时缓存的 `subjects`。
pub async fn doulist_items(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let doulist_id = param(q, "doulist_id");
    if doulist_id.is_empty() {
        return Value::Array(Vec::new());
    }
    let page = param_i(q, "page", 1).max(1);
    let count = param_i(q, "count", 20).clamp(1, 50);
    let sort_by = param(q, "sort_by");
    if let Ok(v) = douban_doulist_items(&doulist_id, page, count).await {
        let mut items: Vec<Value> = v
            .get("items")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter(|raw| raw.get("target_id").and_then(|v| v.as_str()).is_some())
            .map(|raw| douban_item(raw, "movie"))
            .filter(|it| !s(it, "poster_path").is_empty())
            .collect();
        sort_items(&mut items, &sort_by);
        if !items.is_empty() {
            return Value::Array(items);
        }
    }
    // 回落：用导入时缓存的条目列表。
    let imports = cfg
        .get("discover_doulist_imports")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let entry = imports
        .iter()
        .find(|it| s(it, "id") == doulist_id)
        .cloned()
        .unwrap_or_default();
    let mut cached: Vec<Value> = entry
        .get("subjects")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|raw| douban_item(raw, "movie"))
        .collect();
    sort_items(&mut cached, &sort_by);
    Value::Array(cached)
}

// ---------------------------------------------------------------- 豆瓣片单导入

/// 从各种写法里抽出豆瓣片单 id：
/// `https://www.douban.com/doulist/41584724/`、`41584724`、
/// `douban://douban.com/doulist/41584724`、`…?id=41584724`。
pub fn parse_doulist_id(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return String::new();
    }
    if text.chars().all(|c| c.is_ascii_digit()) {
        return text.to_string();
    }
    let re = regex::Regex::new(r"doulist[/=:]?(\d{5,12})").ok();
    if let Some(re) = re {
        if let Some(cap) = re.captures(text) {
            return cap[1].to_string();
        }
    }
    let re = regex::Regex::new(r"(\d{5,12})").ok();
    re.and_then(|re| re.captures(text))
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

fn now_text() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 拉取一个豆瓣片单：元信息 + 全部条目（每页 50 条），组装成配置项。
///
/// 配置项字段与前端片单下拉/简介卡片对齐：
/// `id / title / intro / cover_url / subject_count / subjects / updated_at`。
pub async fn fetch_doulist(id: &str) -> Result<Value, String> {
    let meta = douban_doulist(id).await?;
    let title = meta
        .get("title")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .unwrap_or_else(|| format!("豆瓣片单 {id}"));
    let intro = meta
        .get("desc")
        .or_else(|| meta.get("intro"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let cover = meta
        .get("cover_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut subjects: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // 豆瓣单页上限 50；片单最多翻 40 页，防止异常数据把请求打成死循环。
    for page in 1..=40 {
        let v = douban_doulist_items(id, page, 50).await?;
        let batch = v
            .get("items")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default();
        if batch.is_empty() {
            break;
        }
        for raw in batch {
            let target = raw
                .get("target_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if target.is_empty() || !seen.insert(target.clone()) {
                continue;
            }
            subjects.push(json!({
                "id": target,
                "type": raw.get("type").cloned().unwrap_or(Value::String("movie".into())),
                "title": raw.get("title").cloned().unwrap_or(Value::Null),
                "cover_url": raw.get("cover_url").cloned().unwrap_or(Value::Null),
                "subtitle": raw.get("subtitle").cloned().unwrap_or(Value::Null),
                "rating": raw.get("rating").cloned().unwrap_or(Value::Null),
                "url": raw.get("url").cloned().unwrap_or(Value::Null),
            }));
        }
        let total = v.get("total").and_then(|t| t.as_i64()).unwrap_or(0);
        if total > 0 && (page * 50) >= total {
            break;
        }
    }
    Ok(json!({
        "id": id,
        "title": title,
        "intro": intro,
        "cover_url": cover,
        "subject_count": subjects.len(),
        "subjects": subjects,
        "updated_at": now_text(),
    }))
}

/// 读取当前已导入片单（配置顺序即前端展示顺序）。
pub fn doulist_imports(cfg: &Value) -> Vec<Value> {
    cfg.get("discover_doulist_imports")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// 对外暴露的片单摘要：去掉体积较大的 `subjects`，但保留条数。
pub fn doulist_summary(item: &Value) -> Value {
    let mut out = item.clone();
    if let Some(obj) = out.as_object_mut() {
        let count = obj
            .get("subjects")
            .and_then(|s| s.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        if obj.get("subject_count").and_then(|c| c.as_i64()).unwrap_or(0) <= 0 {
            obj.insert("subject_count".into(), json!(count));
        }
        obj.remove("subjects");
    }
    out
}

/// 全部片单摘要（配置顺序即展示顺序）。
pub fn doulist_summaries(cfg: &Value) -> Vec<Value> {
    doulist_imports(cfg).iter().map(doulist_summary).collect()
}

/// 导入 / 刷新单个片单。已存在则原位替换，保持列表顺序。
pub async fn import_doulist(
    config: &crate::config::ConfigStore,
    input: &str,
) -> Result<Value, String> {
    let id = parse_doulist_id(input);
    if id.is_empty() {
        return Err("无法解析片单 ID，请粘贴 https://www.douban.com/doulist/xxx/ 或纯数字 ID".into());
    }
    let fetched = fetch_doulist(&id).await?;
    let mut list = doulist_imports(&config.raw());
    if let Some(pos) = list.iter().position(|v| s(v, "id") == id) {
        list[pos] = fetched.clone();
    } else {
        list.push(fetched.clone());
    }
    config.set("discover_doulist_imports", Value::Array(list.clone()))?;
    Ok(json!({
        "items": list.iter().map(doulist_summary).collect::<Vec<_>>(),
        "last_imported_id": id,
        "success_count": 1,
        "skipped_count": 0,
        "failed_count": 0,
        "doulist_count": list.len(),
        "subject_count": fetched.get("subject_count").cloned().unwrap_or(json!(0)),
    }))
}

/// 批量导入：`items` 里可以是 JSON 对象（已导出的配置）、片单链接或纯数字 ID。
///
/// 返回结构与前端 `pt()` 的消费口径一致：`items/success_count/skipped_count/
/// failed_count/doulist_count/last_imported_id`。
pub async fn import_doulists_batch(
    config: &crate::config::ConfigStore,
    items: &[Value],
) -> Result<Value, String> {
    let mut list = doulist_imports(&config.raw());
    let before: std::collections::HashSet<String> =
        list.iter().map(|v| s(v, "id")).collect();
    let mut success = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut last_imported = String::new();
    for item in items {
        let (id, payload) = if item.is_object() {
            let id = parse_doulist_id(&s(item, "id"));
            if id.is_empty() {
                failed += 1;
                continue;
            }
            // 导出数据里已经带了条目缓存：直接用，不再请求豆瓣。
            if item.get("subjects").and_then(|v| v.as_array()).is_some() {
                (id, Some(item.clone()))
            } else {
                (id, None)
            }
        } else {
            let id = parse_doulist_id(item.as_str().unwrap_or(""));
            if id.is_empty() {
                failed += 1;
                continue;
            }
            (id, None)
        };
        if before.contains(&id) {
            skipped += 1;
            continue;
        }
        let fetched = match payload {
            Some(p) => Ok(p),
            None => fetch_doulist(&id).await,
        };
        match fetched {
            Ok(mut p) => {
                if p.get("id").and_then(|v| v.as_str()).is_none() {
                    p["id"] = json!(id);
                }
                if p.get("updated_at").is_none() {
                    p["updated_at"] = json!(now_text());
                }
                list.push(p);
                success += 1;
                last_imported = id;
            }
            Err(_) => failed += 1,
        }
    }
    config.set("discover_doulist_imports", Value::Array(list.clone()))?;
    Ok(json!({
        "items": list.iter().map(doulist_summary).collect::<Vec<_>>(),
        "last_imported_id": last_imported,
        "success_count": success,
        "skipped_count": skipped,
        "failed_count": failed,
        "doulist_count": list.len(),
    }))
}

/// 批量删除片单。
pub fn remove_doulists(
    config: &crate::config::ConfigStore,
    ids: &[String],
) -> Result<Value, String> {
    let list: Vec<Value> = doulist_imports(&config.raw())
        .into_iter()
        .filter(|v| !ids.iter().any(|id| id == &s(v, "id")))
        .collect();
    config.set("discover_doulist_imports", Value::Array(list.clone()))?;
    Ok(Value::Array(list.iter().map(doulist_summary).collect()))
}

/// 保存片单顺序：`ids` 里的顺序优先，未列出的按原顺序追加在末尾。
pub fn sort_doulists(
    config: &crate::config::ConfigStore,
    ids: &[String],
) -> Result<Value, String> {
    let original = doulist_imports(&config.raw());
    let mut ordered: Vec<Value> = Vec::new();
    for id in ids {
        if let Some(pos) = original.iter().position(|v| &s(v, "id") == id) {
            ordered.push(original[pos].clone());
        }
    }
    for item in &original {
        if !ordered.iter().any(|v| s(v, "id") == s(item, "id")) {
            ordered.push(item.clone());
        }
    }
    config.set("discover_doulist_imports", Value::Array(ordered.clone()))?;
    Ok(Value::Array(ordered.iter().map(doulist_summary).collect()))
}

/// 本地媒体库里是否存在同名影片。
pub fn library_index(cfg: &Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    if let Some(items) = cfg.get("transfer_list").and_then(|v| v.as_array()) {
        for item in items {
            let dest = item.get("dest_dir").and_then(|v| v.as_str()).unwrap_or("");
            if dest.is_empty() || !std::path::Path::new(dest).is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(dest).ok().into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let info = crate::media::parse_media(&name);
                out.push((info.title, info.year, info.media_type));
            }
        }
    }
    out
}

/// `/discover/library_items`（POST）：批量查询条目是否已在库，并给出 Emby 链接。
pub async fn library_status(cfg: &Value, items: &Value) -> Value {
    let index = library_index(cfg);
    let mut out = serde_json::Map::new();
    let list = items.as_array().cloned().unwrap_or_default();
    for item in list {
        let key = item_key(&item);
        if key.is_empty() {
            continue;
        }
        let title = s(&item, "title");
        let year = s(&item, "year");
        let kind = s(&item, "type");
        let exists = index.iter().any(|(t, y, k)| {
            t.eq_ignore_ascii_case(&title)
                && (year.is_empty() || y.is_empty() || *y == year)
                && (kind.is_empty() || k.is_empty() || *k == kind)
        });
        let link = if exists {
            emby_link(cfg, &item).await
        } else {
            String::new()
        };
        out.insert(key, json!({"exists": exists, "link": link}));
    }
    Value::Object(out)
}

/// Emby 命中条目时给出可跳转链接。
async fn emby_link(cfg: &Value, item: &Value) -> String {
    let servers = cfg
        .get("emby_server")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for server in servers {
        if !server.get("switch").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let host = s(&server, "host");
        let key = s(&server, "api_key");
        let public_host = s(&server, "public_host");
        if host.is_empty() || key.is_empty() {
            continue;
        }
        let tmdbid = s(item, "tmdbid");
        if tmdbid.is_empty() {
            continue;
        }
        let url = format!(
            "{}/emby/Items?api_key={}&AnyProviderIdEquals=Tmdb.{}&Recursive=true&Fields=Path",
            host.trim_end_matches('/'),
            key,
            tmdbid
        );
        let found = match http().get(&url).send().await {
            Ok(resp) if resp.status().is_success() => resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("Items").and_then(|i| i.as_array()).and_then(|a| a.first()).cloned())
                .unwrap_or_default(),
            _ => Value::Null,
        };
        if let Some(id) = found.get("Id").and_then(|v| v.as_str()) {
            let base = if public_host.is_empty() {
                host.clone()
            } else {
                public_host
            };
            return format!("{}/web/index.html#!/item?id={}", base.trim_end_matches('/'), id);
        }
    }
    String::new()
}

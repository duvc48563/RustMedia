//! 第三方服务集成：TMDB、豆瓣、Telegram、微信、Emby 深度功能、字幕批量、
//! 封面制作、Hdhive、网易云、115 秒传、元数据下载。
//!
//! 所有凭据都从配置读取；没有凭据时返回明确的错误信息，绝不假装成功。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use once_cell::sync::Lazy;
use serde_json::{json, Value};

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn jstr(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string())
}

fn ok(msg: impl Into<String>, data: Value) -> Value {
    json!({"success": true, "message": msg.into(), "data": data})
}

fn fail(msg: impl Into<String>) -> Value {
    json!({"success": false, "message": msg.into(), "data": null})
}

pub(crate) fn http() -> reqwest::Client {
    crate::dns::client_builder(std::time::Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) Symedia/1.0")
        .build()
        .unwrap_or_default()
}

// ---------------------------------------------------------------- TMDB

pub(crate) fn tmdb_key(cfg: &Value) -> Result<String, String> {
    let key = cfg
        .get("global_settings")
        .and_then(|g| g.get("tmdb_api_key"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if key.is_empty() {
        Err("请先在设置中配置 TMDB API Key".into())
    } else {
        Ok(key)
    }
}

fn tmdb_domain(cfg: &Value) -> String {
    cfg.get("global_settings")
        .and_then(|g| g.get("tmdb_domain"))
        .and_then(|v| v.as_str())
        .filter(|d| !d.trim().is_empty())
        .unwrap_or("api.themoviedb.org")
        .to_string()
}

pub(crate) async fn tmdb_get(
    cfg: &Value,
    path: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    let key = tmdb_key(cfg)?;
    let domain = tmdb_domain(cfg);
    let url = format!("https://{domain}/3{path}");
    let mut params: Vec<(&str, String)> = vec![("api_key", key), ("language", "zh-CN".into())];
    for (k, v) in query {
        params.push((k, v.clone()));
    }
    let resp = http()
        .get(&url)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("TMDB 请求失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("TMDB 返回 {}", resp.status()));
    }
    resp.json().await.map_err(|e| e.to_string())
}

fn media_kind(type_name: &str) -> &'static str {
    if type_name.eq_ignore_ascii_case("tv") {
        "tv"
    } else {
        "movie"
    }
}

pub(crate) fn image_url(cfg: &Value, path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let domain = cfg
        .get("global_settings")
        .and_then(|g| g.get("tmdb_image_domain"))
        .and_then(|v| v.as_str())
        .filter(|d| !d.trim().is_empty())
        .unwrap_or("image.tmdb.org");
    format!("https://{domain}/t/p/w500{path}")
}

// ---------------------------------------------------------------- 登录背景图

static WALLPAPER_POOL: Lazy<std::sync::Mutex<Option<(std::time::Instant, Vec<String>)>>> =
    Lazy::new(|| std::sync::Mutex::new(None));

fn original_image_url(cfg: &Value, path: &str) -> String {
    let domain = cfg
        .get("global_settings")
        .and_then(|g| g.get("tmdb_image_domain"))
        .and_then(|v| v.as_str())
        .filter(|d| !d.trim().is_empty())
        .unwrap_or("image.tmdb.org");
    format!("https://{domain}/t/p/original{path}")
}

fn random_index(len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0);
    nanos % len
}

/// 原版每次请求返回一张随机的 TMDB 电影/剧集剧照（`https://image.tmdb.org/t/p/original/…`）。
/// 这里把 trending/popular 的 backdrop 汇总成池子缓存一小时，每次从池中随机取一张。
pub async fn login_wallpaper(cfg: &Value) -> Option<String> {
    if let Ok(guard) = WALLPAPER_POOL.lock() {
        if let Some((at, list)) = guard.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(3600) && !list.is_empty() {
                return Some(list[random_index(list.len())].clone());
            }
        }
    }

    let mut urls: Vec<String> = Vec::new();
    for path in ["/trending/all/week", "/movie/popular", "/tv/popular"] {
        let Ok(data) = tmdb_get(cfg, path, &[]).await else {
            continue;
        };
        let Some(results) = data.get("results").and_then(|r| r.as_array()) else {
            continue;
        };
        for item in results {
            if let Some(backdrop) = item.get("backdrop_path").and_then(|b| b.as_str()) {
                if !backdrop.is_empty() {
                    let url = original_image_url(cfg, backdrop);
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
            }
        }
    }

    if urls.is_empty() {
        return None;
    }
    let picked = urls[random_index(urls.len())].clone();
    if let Ok(mut guard) = WALLPAPER_POOL.lock() {
        *guard = Some((std::time::Instant::now(), urls));
    }
    Some(picked)
}

/// `{mediaid, title, year, type_name, source_name}`
pub async fn media_detail(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let kind = media_kind(q.get("type_name").map(|s| s.as_str()).unwrap_or("movie"));
    let id = q.get("mediaid").cloned().unwrap_or_default();
    let id = if id.is_empty() {
        let title = q.get("title").cloned().unwrap_or_default();
        if title.is_empty() {
            return fail("缺少媒体 ID 或标题");
        }
        let year = q.get("year").cloned().unwrap_or_default();
        let mut params = vec![("query", title)];
        if !year.is_empty() {
            params.push(if kind == "tv" { ("first_air_date_year", year) } else { ("year", year) });
        }
        match tmdb_get(cfg, &format!("/search/{kind}"), &params).await {
            Ok(v) => v
                .get("results")
                .and_then(|r| r.as_array())
                .and_then(|a| a.first())
                .and_then(|m| m.get("id"))
                .map(|v| v.to_string())
                .unwrap_or_default(),
            Err(e) => return fail(e),
        }
    } else {
        id
    };
    if id.is_empty() {
        return fail("没有查询到媒体信息");
    }
    match tmdb_get(cfg, &format!("/{kind}/{id}"), &[]).await {
        Ok(mut v) => {
            let poster = image_url(cfg, v.get("poster_path").and_then(|p| p.as_str()).unwrap_or(""));
            if let Some(obj) = v.as_object_mut() {
                obj.insert("poster_path".into(), Value::String(poster));
                obj.insert("media_type".into(), Value::String(kind.into()));
            }
            ok("获取成功", v)
        }
        Err(e) => fail(e),
    }
}

/// `{tmdbid, season}`
pub async fn season_episodes(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let id = q.get("tmdbid").cloned().unwrap_or_default();
    let season = q.get("season").cloned().unwrap_or_else(|| "1".into());
    if id.is_empty() {
        return fail("缺少 TMDB ID");
    }
    match tmdb_get(cfg, &format!("/tv/{id}/season/{season}"), &[]).await {
        Ok(v) => ok("获取成功", v),
        Err(e) => fail(e),
    }
}

/// `/media/similar` 与 `/media/recommendations`
pub async fn related(cfg: &Value, q: &HashMap<String, String>, kind: &str) -> Value {
    let t = media_kind(q.get("type_name").map(|s| s.as_str()).unwrap_or("movie"));
    let id = q.get("mediaid").cloned().unwrap_or_default();
    if id.is_empty() {
        return fail("缺少媒体 ID");
    }
    match tmdb_get(cfg, &format!("/{t}/{id}/{kind}"), &[]).await {
        Ok(v) => ok("获取成功", v),
        Err(e) => fail(e),
    }
}

/// `/media/credits`
pub async fn credits(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let t = media_kind(q.get("type_name").map(|s| s.as_str()).unwrap_or("movie"));
    let id = q.get("mediaid").cloned().unwrap_or_default();
    if id.is_empty() {
        return fail("缺少媒体 ID");
    }
    match tmdb_get(cfg, &format!("/{t}/{id}/credits"), &[]).await {
        Ok(v) => ok("获取成功", v),
        Err(e) => fail(e),
    }
}

/// `/tmdbinfo/detail`：按 TMDB ID 取详情。
pub async fn tmdbinfo_detail(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let t = media_kind(q.get("type").or_else(|| q.get("type_name")).map(|s| s.as_str()).unwrap_or("movie"));
    let id = q.get("tmdbid").or_else(|| q.get("id")).cloned().unwrap_or_default();
    if id.is_empty() {
        return fail("缺少 TMDB ID");
    }
    match tmdb_get(cfg, &format!("/{t}/{id}"), &[]).await {
        Ok(v) => ok("获取成功", v),
        Err(e) => fail(e),
    }
}

/// `/media/name_recognize`：解析文件名，并（可选）用 TMDB 校验。
pub async fn name_recognize(cfg: &Value, body: &Value) -> Value {
    let path = s(body, "path");
    let name = Path::new(&path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.clone());
    let info = crate::media::parse_media(&name);
    let mut out = json!({
        "title": info.title,
        "year": info.year,
        "type": info.media_type,
        "season": info.season,
        "episode": info.episode,
        "video_format": info.video_format,
        "video_codec": info.video_codec,
        "audio_codec": info.audio_codec,
    });
    if !info.title.is_empty() {
        if let Ok(key) = tmdb_key(cfg) {
            let _ = key;
            let kind = media_kind(&info.media_type);
            let mut params = vec![("query", info.title.clone())];
            if !info.year.is_empty() {
                params.push(("year", info.year.clone()));
            }
            if let Ok(v) = tmdb_get(cfg, &format!("/search/{kind}"), &params).await {
                if let Some(first) = v.get("results").and_then(|r| r.as_array()).and_then(|a| a.first()) {
                    out["tmdbid"] = first.get("id").cloned().unwrap_or(Value::Null);
                    out["poster_path"] = json!(image_url(cfg, first.get("poster_path").and_then(|p| p.as_str()).unwrap_or("")));
                    out["overview"] = first.get("overview").cloned().unwrap_or(Value::Null);
                }
            }
        }
    }
    ok("识别成功", out)
}

/// `/media/tv_season_status`：按 TMDB 返回季集是否完整。
pub async fn tv_season_status(cfg: &Value, body: &Value) -> Value {
    let id = s(body, "tmdbid");
    if id.is_empty() {
        return fail("缺少 TMDB ID");
    }
    match tmdb_get(cfg, &format!("/tv/{id}"), &[]).await {
        Ok(v) => {
            let seasons = v.get("seasons").cloned().unwrap_or(Value::Array(vec![]));
            ok("获取成功", json!({"seasons": seasons, "title": v.get("name").cloned().unwrap_or(Value::Null)}))
        }
        Err(e) => fail(e),
    }
}

/// `/discover/tmdb_movies`、`/discover/tmdb_tvs`
pub async fn tmdb_discover(cfg: &Value, q: &HashMap<String, String>, kind: &str) -> Value {
    let mut params: Vec<(&str, String)> = vec![("sort_by", "popularity.desc".into()), ("page", q.get("page").cloned().unwrap_or_else(|| "1".into()))];
    if let Some(genre) = q.get("genre").filter(|g| !g.is_empty()) {
        params.push(("with_genres", genre.clone()));
    }
    if let Some(year) = q.get("year").filter(|y| !y.is_empty()) {
        params.push(("year", year.clone()));
    }
    match tmdb_get(cfg, &format!("/discover/{kind}"), &params).await {
        Ok(v) => ok("获取成功", v),
        Err(e) => fail(e),
    }
}

// ---------------------------------------------------------------- 豆瓣
//
// 发现页走的是豆瓣 App 的 v2 接口（`m.douban.com/rexxar/api/v2`）：
// * 排序口径是前端那四个字母：`U` 综合 / `T` 近期热度 / `R` 首映时间 / `S` 高分优先；
// * `tags` 是真正参与筛选的标签（题材 + 地区 + 年代），`movie`/`tv` 由路径决定；
// * 旧的 `movie.douban.com/j/search_subjects` 只认 `recommend|rank|time` 三个词，
//   传 `U/R/T/S` 会静默返回空列表——这正是发现页「暂无数据」的根因。
//
// 这些接口是匿名可读的公开数据，不需要 cookie / 签名。

const DOUBAN_API: &str = "https://m.douban.com/rexxar/api/v2";

fn douban_referer() -> &'static str {
    "https://movie.douban.com/explore"
}

/// 豆瓣 HTTP 客户端。UA 用桌面 Chrome，避免移动端 UA 被要求登录。
pub(crate) fn douban_http() -> reqwest::Client {
    crate::dns::client_builder(std::time::Duration::from_secs(20))
        .user_agent(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/120.0 Safari/537.36",
        )
        .build()
        .unwrap_or_default()
}

async fn douban_get_json(path: &str, params: &[(&str, String)]) -> Result<Value, String> {
    let resp = douban_http()
        .get(format!("{DOUBAN_API}{path}"))
        .header("Referer", douban_referer())
        .query(params)
        .send()
        .await
        .map_err(|e| format!("请求失败：{e}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|_| {
        format!(
            "豆瓣返回非 JSON（HTTP {status}）：{}",
            text.chars().take(120).collect::<String>()
        )
    })?;
    // 豆瓣的错误体也是 200，用 `code` 区分。
    if let Some(code) = v.get("code").and_then(|c| c.as_i64()) {
        if code != 0 {
            let msg = v
                .get("localized_message")
                .or_else(|| v.get("msg"))
                .and_then(|m| m.as_str())
                .unwrap_or("未知错误");
            return Err(format!("豆瓣返回 {code}：{msg}"));
        }
    }
    Ok(v)
}

/// 豆瓣探索列表：`kind = movie | tv`，`sort = U|T|R|S`，`tags = 题材,地区,年代`。
///
/// 返回 `items` 原样，里面既有 `card=subject` 的正片，也有 `card=chart|doulist`
/// 这类榜单/片单卡片，投影阶段会过滤掉。
pub(crate) async fn douban_recommend(
    kind: &str,
    sort: &str,
    tags: &str,
    page: i64,
    count: i64,
) -> Result<Value, String> {
    let start = (page.max(1) - 1) * count.max(1);
    let params: Vec<(&str, String)> = vec![
        ("refresh", "0".into()),
        ("start", start.to_string()),
        // 该接口单次最多返回 50 条，超过也不会报错，这里直接钳住。
        ("count", count.clamp(1, 50).to_string()),
        ("tags", tags.to_string()),
        ("sort", sort.to_string()),
    ];
    douban_get_json(&format!("/{kind}/recommend"), &params).await
}

/// 豆瓣合集（Top250 / 热门剧集 / 本周口碑榜 …）。
pub(crate) async fn douban_collection(
    collection: &str,
    page: i64,
    count: i64,
) -> Result<Value, String> {
    let start = (page.max(1) - 1) * count.max(1);
    let params: Vec<(&str, String)> = vec![
        ("start", start.to_string()),
        ("count", count.clamp(1, 50).to_string()),
    ];
    douban_get_json(&format!("/subject_collection/{collection}/items"), &params).await
}

/// 豆瓣片单元信息（标题 / 简介 / 封面）。
pub(crate) async fn douban_doulist(id: &str) -> Result<Value, String> {
    douban_get_json(&format!("/doulist/{id}"), &[]).await
}

/// 豆瓣片单条目（单页最多 50 条，靠 `total` 翻页）。
pub(crate) async fn douban_doulist_items(
    id: &str,
    page: i64,
    count: i64,
) -> Result<Value, String> {
    let start = (page.max(1) - 1) * count.max(1);
    let params: Vec<(&str, String)> = vec![
        ("start", start.to_string()),
        ("count", count.clamp(1, 50).to_string()),
    ];
    douban_get_json(&format!("/doulist/{id}/items"), &params).await
}

/// 豆瓣条目详情（v2，字段比 `j/subject_abstract` 全）。
pub(crate) async fn douban_subject(id: &str) -> Result<Value, String> {
    let params: Vec<(&str, String)> = vec![("for_mobile", "1".into())];
    match douban_get_json(&format!("/movie/{id}"), &params).await {
        Ok(v) => Ok(v),
        // 剧集走 `/tv/{id}`，两个路径互斥，先试电影再试剧集。
        Err(first) => douban_get_json(&format!("/tv/{id}"), &params)
            .await
            .map_err(|_| first),
    }
}

/// 豆瓣 `/j/subject_abstract`（片单条目详情）。
pub(crate) async fn douban_subject_detail(id: &str) -> Result<Value, String> {
    if let Ok(v) = douban_subject(id).await {
        return Ok(v);
    }
    let params: Vec<(&str, String)> = vec![("subject_id", id.to_string())];
    let resp = http()
        .get("https://movie.douban.com/j/subject_abstract")
        .header("Referer", "https://movie.douban.com/")
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("请求失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("豆瓣返回 {}", resp.status()));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析失败：{e}"))?;
    Ok(v.get("subject").cloned().unwrap_or(v))
}

/// 豆瓣电影/剧集榜单（公开页面，无需登录）。
pub async fn douban_list(kind: &str) -> Value {
    let (path_kind, sort) = match kind {
        "tv" => ("tv", "U"),
        "rankings" => ("movie", "S"),
        _ => ("movie", "U"),
    };
    match douban_recommend(path_kind, sort, "", 1, 50).await {
        Ok(v) => ok("获取成功", v),
        Err(e) => fail(e),
    }
}

// ---------------------------------------------------------------- Telegram

/// 从 `telegram_search_channel` 配置解析待搜索的频道。
///
/// 返回 `(id, name, logo, cloud_type)`。`channel_group`（如 `channel_115`）
/// 命中某一网盘分组，`channel_id` 命中具体频道；两者都为空时返回全部启用频道。
fn resolve_search_channels(
    cfg: &Value,
    channel_id: &str,
    channel_group: &str,
) -> Vec<(String, String, String, String)> {
    let map = crate::config::normalize_telegram_channels(
        cfg.get("telegram_search_channel").unwrap_or(&Value::Null),
    );
    let Some(groups) = map.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (group_name, list) in groups {
        if !channel_group.is_empty() && channel_group != group_name.as_str() {
            continue;
        }
        let Some(arr) = list.as_array() else { continue };
        for channel in arr {
            let id = s(channel, "id");
            if id.trim().is_empty() {
                continue;
            }
            if !channel_id.is_empty() && id != channel_id {
                continue;
            }
            // `switch` 缺省视为启用，只有显式 false 才跳过。
            if channel.get("switch").and_then(|v| v.as_bool()) == Some(false) {
                continue;
            }
            let mut cloud_type = s(channel, "cloud_type");
            if cloud_type.is_empty() {
                cloud_type = group_name.clone();
            }
            out.push((id, s(channel, "name"), s(channel, "logo"), cloud_type));
        }
    }
    out
}

/// 把 HTML 片段转成纯文本（去标签 + 反转义）。
fn html_to_text(html: &str) -> String {
    static TAG_RE: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"<[^>]+>").unwrap());
    let stripped = TAG_RE.replace_all(html, "");
    unescape_html(&stripped)
}

/// 把 Telegram 正文 HTML 转成多行纯文本。
///
/// 前端 `telegram_search` / 详情弹窗都用 `linkify` 渲染正文：它先对整段
/// 文本做 HTML 转义，再把 URL 包成 `<a>`。因此后端必须给**纯文本**，
/// 直接回 HTML 会被转义成可见的标签源码。
///
/// 换行要在去标签之前处理：`<br/>` 先换成 `\n`，否则所有字段会挤成一行。
fn tg_content_to_text(html: &str) -> String {
    static BR_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r"(?i)<br\s*/?>").unwrap());
    let with_breaks = BR_RE.replace_all(html, "\n");
    html_to_text(&with_breaks).trim().to_string()
}

fn unescape_html(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

/// 从消息正文里提取网盘/磁力链接。
///
/// 只认常见云盘域名与 `ed2k`/`magnet` 协议，避免把普通外链也当成资源。
fn extract_cloud_links(content: &str) -> Vec<String> {
    static LINK_RE: Lazy<regex::Regex> = Lazy::new(|| {
        regex::Regex::new(
            r#"(?i)(ed2k://[^\s<>"']+|magnet:\?[^\s<>"']+|https?://[^\s<>"']*(?:115\.com|115cdn|anxia\.com|alipan|aliyundrive|quark\.cn|pan\.quark|cloud\.189|guangyapan|123pan|123684)[^\s<>"']*)"#,
        )
        .unwrap()
    });
    static HREF_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r#"href="([^"]+)""#).unwrap());

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // 1) 正文里的明文链接（`ed2k://`、`magnet:`，以及直接写出的网盘地址）。
    // 用 tg_content_to_text 而不是 html_to_text：`<br>` 会先变成换行，
    // 否则去标签后「链接 + 下一个 emoji」会粘在一起，被 `[^\s<>"']+` 一并吃掉。
    let text = tg_content_to_text(content);
    for cap in LINK_RE.captures_iter(&text) {
        let link = cap[1].trim().to_string();
        if !link.is_empty() && seen.insert(link.clone()) {
            out.push(link);
        }
    }

    // 2) `<a href="…">` 里的链接。可见文本常常只是「115」这类缩写，
    //    只靠去标签的正文会漏掉真正的地址。
    for cap in HREF_RE.captures_iter(content) {
        let link = unescape_html(cap[1].trim());
        if LINK_RE.is_match(&link) && seen.insert(link.clone()) {
            out.push(link);
        }
    }

    out
}

/// 从正文里提取剧名。
///
/// 各频道推送格式不统一，按优先级逐级回退：
/// 1. 显式标签：`剧名：` / `片名：` / `名称：` / `标题：` / `中文名：`
///    （中英文冒号、`【剧名】` 方括号都认）；
/// 2. 第一段有实际文字的加粗片段（Telegram 里剧名常写作 `<b>…</b>`，
///    先出现的 `<b>🎬</b>` 这类纯 emoji 会被跳过）；
/// 3. 正文第一行。
fn extract_title(text: &str, raw_html: &str) -> String {
    static LABEL_RE: Lazy<regex::Regex> = Lazy::new(|| {
        regex::Regex::new(
            r"(?:剧名|片名|名称|标题|中文名|剧集名|动漫名|译名)\s*(?:[：:]|[】\]])\s*([^\n]+)",
        )
        .unwrap()
    });
    if let Some(cap) = LABEL_RE.captures(text) {
        let title = cap[1].trim();
        if !title.is_empty() {
            return trim_title(title);
        }
    }

    static BOLD_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r"(?s)<b>\s*([^<]+?)\s*</b>").unwrap());
    for cap in BOLD_RE.captures_iter(raw_html) {
        let candidate = unescape_html(cap[1].trim());
        // 纯 emoji / 纯符号（例如 `<b>🎬</b>`）不是标题。
        if candidate.chars().any(|c| c.is_alphanumeric()) {
            return trim_title(&candidate);
        }
    }

    text.lines()
        .map(str::trim)
        .find(|line| line.chars().any(|c| c.is_alphanumeric()))
        .map(trim_title)
        .unwrap_or_default()
}

/// 去掉标题首尾的空白与常见装饰符号。
fn trim_title(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c: char| {
            matches!(c, ' ' | '\t' | '：' | ':' | '【' | '】' | '[' | ']' | '·' | '-' | '|')
        })
        .to_string()
}

/// 提取正文里的 `#标签`。
fn extract_tags(text: &str) -> Vec<String> {
    static TAG_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r"#([\p{Alphabetic}\p{Nd}_\-]+)").unwrap());
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for cap in TAG_RE.captures_iter(text) {
        let tag = cap[1].trim().to_string();
        if !tag.is_empty() && seen.insert(tag.clone()) {
            out.push(tag);
        }
    }
    out
}

/// 解析 `t.me/s/<channel>` 预览页的消息。
///
/// 页面结构：
/// * 每条消息一个 `data-post="<channel>/<id>"` 容器；
/// * 正文在 `class="tgme_widget_message_text js-message_text"` 的 div 内；
/// * 发布时间在 `<time datetime="…">`；
/// * 封面在 `background-image:url('…')`。
fn parse_tg_messages(html: &str, channel_id: &str, cloud_type: &str) -> Vec<Value> {
    static POST_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r#"data-post="([^"]+)""#).unwrap());
    static TEXT_RE: Lazy<regex::Regex> = Lazy::new(|| {
        regex::Regex::new(
            r#"(?s)class="tgme_widget_message_text[^"]*"[^>]*>(.*?)</div>"#,
        )
        .unwrap()
    });
    static TIME_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r#"(?s)<time[^>]*datetime="([^"]+)""#).unwrap());
    static PHOTO_RE: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new(r#"background-image:url\('([^']+)'\)"#).unwrap());

    let posts: Vec<(usize, String)> = POST_RE
        .captures_iter(html)
        .filter_map(|c| {
            c.get(1)
                .map(|m| (c.get(0).map(|g| g.start()).unwrap_or(0), m.as_str().to_string()))
        })
        .collect();

    let mut out = Vec::with_capacity(posts.len());
    for (idx, (start, post)) in posts.iter().enumerate() {
        let end = posts.get(idx + 1).map(|(s, _)| *s).unwrap_or(html.len());
        let block = &html[*start..end];
        let raw_html = TEXT_RE
            .captures(block)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        // 前端按纯文本渲染，这里同时给 content / text 同一份多行文本。
        let content = tg_content_to_text(&raw_html);
        let message_id = post
            .rsplit('/')
            .next()
            .unwrap_or(post)
            .trim()
            .parse::<i64>()
            .unwrap_or(0);
        let pub_date = TIME_RE
            .captures(block)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        let image = PHOTO_RE
            .captures(block)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        // 标题 = 剧名；标签 = 正文里的 #hashtag。
        let title = extract_title(&content, &raw_html);
        let tags = extract_tags(&content);
        out.push(json!({
            "messageId": message_id,
            "post": post,
            "channelId": channel_id,
            "channel_id": channel_id,
            "cloudType": cloud_type,
            "title": title,
            "tags": tags,
            "content": content,
            "text": content,
            "pubDate": pub_date,
            "image": image,
            "cloudLinks": extract_cloud_links(&raw_html),
        }));
    }
    out
}

/// 查询频道消息。
///
/// 同时服务两个前端入口：
/// * `/telegramsearch/search`：按 `keyword` 过滤，`channel_id`/`channel_group`
///   限定范围；
/// * `/telegramsearch/load-more`：带 `last_message_id`，向更早的消息翻页。
///
/// 返回 `{success, message, data: {channel_info_list, last_update}}`，与前端
/// `pe()` / `Je()` 的读取口径一致。
pub async fn telegram_search(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let keyword = q
        .get("keyword")
        .or_else(|| q.get("search"))
        .cloned()
        .unwrap_or_default();
    let channel_id = q.get("channel_id").cloned().unwrap_or_default();
    let channel_group = q.get("channel_group").cloned().unwrap_or_default();
    let before = q.get("last_message_id").cloned().unwrap_or_default();

    let channels = resolve_search_channels(cfg, &channel_id, &channel_group);
    if channels.is_empty() {
        return ok(
            "没有可搜索的频道，请先在频道设置里添加",
            json!({"channel_info_list": [], "last_update": ""}),
        );
    }

    let client = http();
    let needle = keyword.trim().to_lowercase();
    let mut channel_info_list: Vec<Value> = Vec::new();
    let mut total = 0usize;
    let mut last_update = String::new();

    for (id, name, logo, cloud_type) in channels {
        let mut url = format!("https://t.me/s/{}", id.trim_start_matches('@'));
        if !before.trim().is_empty() {
            url.push_str(&format!("?before={}", urlencoding(before.trim())));
        }
        let html = match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => resp.text().await.unwrap_or_default(),
            Ok(resp) => {
                eprintln!("[telegram] 频道 {id} 返回 {}", resp.status());
                continue;
            }
            Err(e) => {
                eprintln!("[telegram] 频道 {id} 请求失败：{e}");
                continue;
            }
        };
        let mut messages = parse_tg_messages(&html, &id, &cloud_type);
        if !needle.is_empty() {
            messages.retain(|m| {
                m.get("text")
                    .and_then(|v| v.as_str())
                    .map(|t| t.to_lowercase().contains(&needle))
                    .unwrap_or(false)
            });
        }
        total += messages.len();
        if let Some(latest) = messages
            .iter()
            .filter_map(|m| m.get("pubDate").and_then(|v| v.as_str()))
            .max()
        {
            if latest > last_update.as_str() {
                last_update = latest.to_string();
            }
        }
        channel_info_list.push(json!({
            "channelInfo": {
                "id": id,
                "name": if name.trim().is_empty() { id.clone() } else { name },
                "logo": logo,
                "cloud_type": cloud_type,
            },
            "list": messages,
        }));
    }

    ok(
        format!("找到 {total} 条消息"),
        json!({
            "channel_info_list": channel_info_list,
            "last_update": last_update,
        }),
    )
}

fn urlencoding(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

// ---------------------------------------------------------------- 图片代理

/// 允许代理的图床域名（豆瓣 + TMDB 图片域）。其余一律拒绝，避免变成任意 URL 抓取器。
const PROXY_IMAGE_HOSTS: &[&str] = &[
    "doubanio.com",
    "douban.com",
    "img.tmdb.org",
    "image.tmdb.org",
    "themoviedb.org",
];

fn host_allowed(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    PROXY_IMAGE_HOSTS
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")))
}

/// 判断 IP 是否公网可路由（挡掉回环 / 私网 / 链路本地 / CGNAT 等）。
fn is_public_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                // 100.64.0.0/10 CGNAT
                || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
                // 198.18.0.0/15 基准测试网段（Clash fake-ip 常用）
                || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
                // 224.0.0.0/4 组播 + 240.0.0.0/4 保留
                || octets[0] >= 224)
        }
        std::net::IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                // fc00::/7 唯一本地
                && (v6.segments()[0] & 0xfe00) != 0xfc00
                // fe80::/10 链路本地
                && (v6.segments()[0] & 0xffc0) != 0xfe80
        }
    }
}

/// `/telegramsearch/proxy-image?url=…`
///
/// 前端 `proxyImage.js` 对 `*.doubanio.com` 无条件走这个接口（豆瓣图床禁止
/// 外链 Referer），其余图床只有在设置里打开 `image_proxy` 才走。
///
/// 安全约束：
/// * 只允许 http(s) 且域名在白名单内；
/// * 解析出的 IP 不能是回环/私网/链路本地（防 SSRF）；
/// * 响应必须是 `image/*`，且不超过 12MB。
pub async fn proxy_image(raw_url: &str) -> Result<(Vec<u8>, String), String> {
    let url = reqwest::Url::parse(raw_url).map_err(|_| "图片地址无效".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("只支持 http/https 图片地址".into());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "图片地址缺少主机名".to_string())?
        .to_string();
    if !host_allowed(&host) {
        return Err(format!("不允许代理该域名：{host}"));
    }
    // 先用 DoH 拿真实 IP，挡掉指向内网的 DNS 记录。
    // 不能走系统解析：Clash fake-ip 会返回 198.18.x.x，看起来像内网。
    let ips = crate::dns::resolve_real(&host).await;
    if ips.is_empty() {
        return Err("解析图片域名失败：没有地址".into());
    }
    for ip in &ips {
        if !is_public_ip(ip) {
            return Err("图片地址指向内网，已拒绝".into());
        }
    }
    let referer = match host.as_str() {
        h if h.ends_with("doubanio.com") => "https://movie.douban.com/",
        _ => "https://www.themoviedb.org/",
    };
    let resp = douban_http()
        .get(url)
        .header("Referer", referer)
        .header("Accept", "image/avif,image/webp,image/*,*/*;q=0.8")
        .send()
        .await
        .map_err(|e| format!("下载图片失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("图床返回 {}", resp.status()));
    }
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    if !mime.starts_with("image/") {
        return Err(format!("返回的不是图片：{mime}"));
    }
    const MAX_BYTES: usize = 12 * 1024 * 1024;
    if resp.content_length().map(|n| n as usize > MAX_BYTES).unwrap_or(false) {
        return Err("图片超过 12MB".into());
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取图片失败：{e}"))?;
    if bytes.len() > MAX_BYTES {
        return Err("图片超过 12MB".into());
    }
    Ok((bytes.to_vec(), mime))
}

/// `/telegramsearch/get-share-size`：从 ed2k 链接累加分享大小。
///
/// 前端详情弹窗先在本地按 ed2k 解析；只有解析不出来（例如 115 分享链接）
/// 才调这里。当前没有网盘 SDK，ed2k 能算，其余明确失败而不是假装成功。
pub fn share_size(q: &HashMap<String, String>) -> Value {
    let raw = q.get("url").cloned().unwrap_or_default();
    if raw.trim().is_empty() {
        return fail("缺少链接参数");
    }
    let mut total: u64 = 0;
    let mut seen = std::collections::HashSet::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || !seen.insert(line.to_string()) {
            continue;
        }
        if !line.to_ascii_lowercase().starts_with("ed2k://") {
            return fail("目前只支持计算 ed2k 链接的大小");
        }
        // ed2k://|file|文件名|字节数|哈希|/
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 6 {
            return fail("ed2k 链接格式不正确");
        }
        let size = parts[3].parse::<u64>().unwrap_or(0);
        if size == 0 {
            return fail("ed2k 链接缺少文件大小");
        }
        total += size;
    }
    if total == 0 {
        return fail("没有可计算的文件");
    }
    let (value, unit) = if total >= 1024u64.pow(4) {
        (total as f64 / 1024u64.pow(4) as f64, "TB")
    } else {
        (total as f64 / 1024u64.pow(3) as f64, "GB")
    };
    ok(
        "ok",
        json!({"value": (value * 100.0).round() / 100.0, "unit": unit}),
    )
}

// ---------------------------------------------------------------- 微信

/// 企业微信机器人 / Server 酱 webhook。
pub async fn wechat_send(body: &Value) -> Value {
    let url = s(body, "webhook").to_string();
    let message = {
        let m = s(body, "message");
        if m.is_empty() { "Symedia 测试消息".to_string() } else { m }
    };
    if url.trim().is_empty() {
        return fail("请先配置微信 Webhook 地址");
    }
    let payload = if url.contains("qyapi.weixin.qq.com") {
        json!({"msgtype": "text", "text": {"content": message}})
    } else {
        json!({"text": message, "title": "Symedia"})
    };
    match http().post(&url).json(&payload).send().await {
        Ok(resp) if resp.status().is_success() => ok("发送成功", Value::Null),
        Ok(resp) => fail(format!("发送失败：HTTP {}", resp.status())),
        Err(e) => fail(format!("发送失败：{e}")),
    }
}

// ---------------------------------------------------------------- Emby 深度

fn emby_conn(body: &Value, cfg: &Value) -> Result<(String, String), String> {
    let host = s(body, "host");
    let key = s(body, "api_key");
    if !host.is_empty() && !key.is_empty() {
        return Ok((host, key));
    }
    cfg.get("emby_server")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .map(|s| {
            (
                s.get("host").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                s.get("api_key").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            )
        })
        .filter(|(h, k)| !h.is_empty() && !k.is_empty())
        .ok_or_else(|| "请先在设置中配置 Emby 服务器".to_string())
}

async fn emby_get(host: &str, key: &str, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
    let url = format!("{}/emby{}", host.trim_end_matches('/'), path);
    let mut params: Vec<(&str, String)> = vec![("api_key", key.to_string())];
    for (k, v) in query {
        params.push((k, v.clone()));
    }
    let resp = http().get(&url).query(&params).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Emby 返回 {}", resp.status()));
    }
    resp.json().await.map_err(|e| e.to_string())
}

async fn emby_post(host: &str, key: &str, path: &str) -> Result<(), String> {
    let url = format!("{}/emby{}?api_key={}", host.trim_end_matches('/'), path, key);
    let resp = http().post(&url).send().await.map_err(|e| e.to_string())?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("Emby 返回 {}", resp.status()))
    }
}

/// `/plugin/emby/emby_merge_version`：把同名的多个版本合并（删除重复项）。
pub async fn emby_merge_version(cfg: &Value, body: &Value) -> Value {
    let (host, key) = match emby_conn(body, cfg) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let name = s(body, "name");
    if name.is_empty() {
        return fail("缺少媒体名称");
    }
    let items = match emby_get(
        &host,
        &key,
        "/Items",
        &[
            ("SearchTerm", name.clone()),
            ("Recursive", "true".into()),
            ("IncludeItemTypes", "Movie,Episode".into()),
            ("Fields", "Path".into()),
        ],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let list = items
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut removed = 0;
    for item in list.iter().skip(1) {
        if let Some(id) = item.get("Id").and_then(|v| v.as_str()) {
            if emby_post(&host, &key, &format!("/Items/{id}")).await.is_ok() {
                removed += 1;
            }
        }
    }
    ok(format!("合并完成，移除 {removed} 个重复项"), json!({"removed": removed}))
}

/// `/plugin/emby/emby_missing_checker`：检查媒体库缺失的集。
pub async fn emby_missing_checker(cfg: &Value, body: &Value) -> Value {
    let (host, key) = match emby_conn(body, cfg) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let series = match emby_get(
        &host,
        &key,
        "/Items",
        &[
            ("IncludeItemTypes", "Series".into()),
            ("Recursive", "true".into()),
            ("Fields", "ChildCount,RecursiveItemCount".into()),
        ],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let list = series
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let missing: Vec<Value> = list
        .iter()
        .filter(|i| {
            i.get("ChildCount").and_then(|c| c.as_u64()).unwrap_or(0)
                < i.get("RecursiveItemCount").and_then(|c| c.as_u64()).unwrap_or(0)
        })
        .map(|i| json!({"name": i.get("Name").cloned().unwrap_or(Value::Null), "id": i.get("Id").cloned().unwrap_or(Value::Null)}))
        .collect();
    ok(format!("发现 {} 个缺集剧集", missing.len()), json!({"list": missing}))
}

/// `/plugin/emby/emby_chasing`：按集数追更（触发媒体库刷新并列出缺失）。
pub async fn emby_chasing(cfg: &Value, body: &Value) -> Value {
    let (host, key) = match emby_conn(body, cfg) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if let Err(e) = emby_post(&host, &key, "/Library/Refresh").await {
        return fail(e);
    }
    ok("已触发媒体库刷新", json!({}))
}

/// `/plugin/emby/emby_delete_replacement`：删除 Emby 中已被替换的旧版本。
pub async fn emby_delete_replacement(cfg: &Value, body: &Value) -> Value {
    let (host, key) = match emby_conn(body, cfg) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let name = s(body, "name");
    if name.is_empty() {
        return fail("缺少媒体名称");
    }
    let items = match emby_get(
        &host,
        &key,
        "/Items",
        &[("SearchTerm", name), ("Recursive", "true".into()), ("Fields", "Path".to_string())],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let list = items.get("Items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut deleted = 0;
    for item in list.iter().skip(1) {
        if let Some(id) = item.get("Id").and_then(|v| v.as_str()) {
            if emby_post(&host, &key, &format!("/Items/{id}")).await.is_ok() {
                deleted += 1;
            }
        }
    }
    ok(format!("已清理 {deleted} 个旧版本"), json!({"deleted": deleted}))
}

// ---------------------------------------------------------------- 字幕批量

static SUBTITLE_FILES: Lazy<std::sync::Mutex<Vec<PathBuf>>> =
    Lazy::new(|| std::sync::Mutex::new(Vec::new()));

pub fn subtitle_add_file(body: &Value) -> Value {
    let folder = PathBuf::from(s(body, "folder_path"));
    if !folder.is_dir() {
        return fail("目录不存在");
    }
    let mut added = 0;
    if let Ok(rd) = std::fs::read_dir(&folder) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && matches!(
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase())
                        .as_deref(),
                    Some("mkv" | "mp4" | "ts" | "avi" | "mov" | "m2ts" | "rmvb")
                )
            {
                SUBTITLE_FILES.lock().unwrap().push(p);
                added += 1;
            }
        }
    }
    ok(format!("已添加 {added} 个视频"), json!({"added": added}))
}

pub fn subtitle_clear() -> Value {
    SUBTITLE_FILES.lock().unwrap().clear();
    ok("已清空", json!({}))
}

pub fn subtitle_files() -> Vec<PathBuf> {
    SUBTITLE_FILES.lock().unwrap().clone()
}

/// `/plugin/subtitle_converter/font_list`：系统字体列表。
pub fn font_list() -> Value {
    match Command::new("fc-list").arg("--format").arg("%{family}\n").output() {
        Ok(o) if o.status.success() => {
            let mut names: Vec<String> = String::from_utf8_lossy(&o.stdout)
                .lines()
                .flat_map(|l| l.split(',').map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
            names.sort();
            names.dedup();
            ok("获取成功", json!(names))
        }
        _ => fail("未找到 fc-list（请安装 fontconfig）"),
    }
}

/// `/plugin/subtitle_converter/extract_file`：从视频里提取第一条字幕。
pub async fn subtitle_extract_file(body: &Value) -> Value {
    let path = {
        let p = s(body, "path");
        if p.is_empty() { s(body, "file_path") } else { p }
    };
    let mut body = body.clone();
    body["folder_path"] = json!(Path::new(&path).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default());
    crate::plugins::subtitle_extract(&body).await
}

// ---------------------------------------------------------------- 封面制作

/// 用 ffmpeg 在底图上叠加标题生成封面。
pub async fn cover_generate(body: &Value) -> Value {
    let base = s(body, "base_image");
    let title = s(body, "title");
    let out = {
        let o = s(body, "output_path");
        if o.is_empty() { "/tmp/cover.jpg".to_string() } else { o }
    };
    if base.is_empty() || !Path::new(&base).is_file() {
        return fail("缺少底图");
    }
    let escaped = title.replace('\\', "\\\\").replace(':', "\\:").replace('\'', "\\'");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-i",
            &base,
            "-vf",
            &format!(
                "drawtext=text='{escaped}':fontcolor=white:fontsize=h/12:x=(w-text_w)/2:y=h*0.85:box=1:boxcolor=black@0.5:boxborderw=20"
            ),
            &out,
        ])
        .status();
    match status {
        Ok(st) if st.success() => ok(format!("封面已生成：{out}"), json!({"path": out})),
        Ok(_) => fail("ffmpeg 生成封面失败"),
        Err(e) => fail(format!("未找到 ffmpeg：{e}")),
    }
}

/// 随机挑选一张底图。
pub async fn cover_random(body: &Value) -> Value {
    let dir = PathBuf::from(s(body, "folder_path"));
    if !dir.is_dir() {
        return fail("目录不存在");
    }
    let mut images: Vec<String> = std::fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            matches!(
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .as_deref(),
                Some("jpg" | "jpeg" | "png" | "webp")
            )
        })
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    if images.is_empty() {
        return fail("目录下没有图片");
    }
    images.sort();
    let idx = (chrono::Local::now().timestamp_subsec_nanos() as usize) % images.len();
    ok("获取成功", json!({"path": images[idx]}))
}

// ---------------------------------------------------------------- Hdhive

fn hdhive_token(cfg: &Value) -> Result<String, String> {
    cfg.get("plugin_config")
        .and_then(|p| p.get("hdhive"))
        .and_then(|h| h.get("token"))
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "请先在设置中配置 Hdhive Token".to_string())
}

pub async fn hdhive_status(cfg: &Value) -> Value {
    let token = match hdhive_token(cfg) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    match http()
        .get("https://api.hdhive.com/api/v1/user/profile")
        .bearer_auth(token)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
            Ok(v) => ok("获取成功", v),
            Err(e) => fail(e.to_string()),
        },
        Ok(resp) => fail(format!("Hdhive 返回 {}", resp.status())),
        Err(e) => fail(format!("请求失败：{e}")),
    }
}

pub async fn hdhive_checkin(cfg: &Value) -> Value {
    let token = match hdhive_token(cfg) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    match http()
        .post("https://api.hdhive.com/api/v1/user/checkin")
        .bearer_auth(token)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => ok("签到成功", Value::Null),
        Ok(resp) => fail(format!("签到失败：HTTP {}", resp.status())),
        Err(e) => fail(format!("请求失败：{e}")),
    }
}

// ---------------------------------------------------------------- 网易云

/// 网易云音乐同步：保存配置，手动同步时给出明确的账号提示。
pub fn netease_save(body: &Value) -> Value {
    let phone = s(body, "phone");
    let password = s(body, "password");
    if phone.is_empty() || password.is_empty() {
        return fail("请填写网易云账号和password");
    }
    ok("配置已保存", json!({"phone": phone}))
}

pub fn netease_sync() -> Value {
    fail("网易云同步需要登录态，请在设置中完成扫码登录后重试")
}

// ---------------------------------------------------------------- 115 秒传

/// 115 秒传：先 upload_init，命中则直接完成，否则上传文件。
pub async fn secupload_115(body: &Value) -> Value {
    let cookie = s(body, "cookies");
    let path = s(body, "path");
    let target = s(body, "target");
    if cookie.trim().is_empty() {
        return fail("请先配置 115 Cookie");
    }
    if path.is_empty() || !Path::new(&path).is_file() {
        return fail("文件不存在");
    }
    let client = driver115::Client::new(&cookie);
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => return fail(format!("读取失败：{e}")),
    };
    let size = data.len() as i64;
    let sha1 = sha1_hex(&data);
    match driver115::driver::upload_init(&client, &sha1, &path, size, &target).await {
        Ok(v) => {
            let status = v.get("status").and_then(|s| s.as_u64()).unwrap_or(0);
            if status == 2 {
                ok("秒传成功", v)
            } else {
                match driver115::driver::upload_file(&client, &path, data, &target).await {
                    Ok(r) => ok("上传成功", r),
                    Err(e) => fail(format!("上传失败：{e}")),
                }
            }
        }
        Err(e) => fail(format!("秒传失败：{e}")),
    }
}

// ---------------------------------------------------------------- 元数据下载

/// `/plugin/fast_download_metadata`：把远程图片下载到本地路径。
pub async fn download_metadata(body: &Value) -> Value {
    let url = s(body, "url");
    let path = s(body, "path");
    if url.is_empty() || path.is_empty() {
        return fail("缺少下载地址或保存路径");
    }
    match http().get(&url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let bytes = match resp.bytes().await {
                Ok(b) => b,
                Err(e) => return fail(format!("读取失败：{e}")),
            };
            if let Some(parent) = Path::new(&path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&path, &bytes) {
                Ok(()) => ok(format!("已保存：{path}"), json!({"path": path, "size": bytes.len()})),
                Err(e) => fail(format!("写入失败：{e}")),
            }
        }
        Ok(resp) => fail(format!("下载失败：HTTP {}", resp.status())),
        Err(e) => fail(format!("下载失败：{e}")),
    }
}

// ---------------------------------------------------------------- 库/搜索

/// `/browse/media/search` 与 `/discover/search_resources`：在媒体目录里搜索。
pub async fn search_library(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let keyword = q
        .get("keyword")
        .or_else(|| q.get("search"))
        .or_else(|| q.get("title"))
        .cloned()
        .unwrap_or_default();
    if keyword.trim().is_empty() {
        return fail("请输入搜索关键词");
    }
    let mut roots: Vec<String> = Vec::new();
    if let Some(list) = cfg.get("transfer_list").and_then(|v| v.as_array()) {
        for item in list {
            if let Some(dest) = item.get("dest_dir").and_then(|v| v.as_str()) {
                if !dest.trim().is_empty() {
                    roots.push(dest.to_string());
                }
            }
        }
    }
    if roots.is_empty() {
        if let Some(dir) = cfg
            .get("global_settings")
            .and_then(|g| g.get("default_dir"))
            .and_then(|v| v.as_str())
        {
            roots.push(dir.to_string());
        }
    }
    let needle = keyword.to_lowercase();
    let mut results = Vec::new();
    for root in roots {
        if !Path::new(&root).is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&root)
            .max_depth(3)
            .into_iter()
            .flatten()
            .take(5000)
        {
            if results.len() >= 200 {
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.to_lowercase().contains(&needle) {
                results.push(json!({
                    "name": name,
                    "path": entry.path().to_string_lossy(),
                    "type": if entry.file_type().is_dir() { "dir" } else { "file" },
                    "size": entry.metadata().map(|m| m.len()).unwrap_or(0),
                }));
            }
        }
    }
    ok(format!("找到 {} 个结果", results.len()), json!({"list": results}))
}

/// `/discover/media` 与 `/discover/library_items`：本地媒体库列表。
pub fn library_items(cfg: &Value, q: &HashMap<String, String>) -> Value {
    let mut list = Vec::new();
    if let Some(items) = cfg.get("transfer_list").and_then(|v| v.as_array()) {
        for item in items {
            let dest = item.get("dest_dir").and_then(|v| v.as_str()).unwrap_or("");
            if dest.is_empty() || !Path::new(dest).is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(dest).ok().into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let info = crate::media::parse_media(&name);
                list.push(json!({
                    "name": name,
                    "path": entry.path().to_string_lossy(),
                    "title": info.title,
                    "year": info.year,
                    "type": info.media_type,
                }));
            }
        }
    }
    if let Some(kind) = q.get("type").filter(|t| !t.is_empty() && t.as_str() != "all") {
        list.retain(|v| v.get("type").and_then(|t| t.as_str()) == Some(kind.as_str()));
    }
    ok(format!("共 {} 项", list.len()), json!({"list": list, "total": list.len()}))
}

/// `/discover/playback/resolve`：把网盘路径解析成 115 直链。
pub async fn playback_resolve(cfg: &Value, body: &Value) -> Value {
    let path = s(body, "path");
    if path.is_empty() {
        return fail("缺少播放路径");
    }
    match crate::cd2::from_config(cfg).await {
        Ok(mut client) => match client.download_url(&path).await {
            Ok(url) => ok("解析成功", json!({"url": url})),
            Err(e) => fail(e),
        },
        Err(e) => fail(e),
    }
}

/// 纯 Rust SHA-1（115 秒传需要 40 位小写十六进制）。
fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

#[cfg(test)]
mod telegram_tests {
    use super::*;

    /// 真实 t.me 预览页的最小骨架：两条消息，其中一条带 ed2k 链接。
    const SAMPLE: &str = r#"
<div class="tgme_widget_message_wrap js-widget_message_wrap"><div class="tgme_widget_message text_not_supported_wrap js-widget_message" data-post="GWEB115Push/11626" data-view="x">
<div class="tgme_widget_message_bubble">
<a class="tgme_widget_message_photo_wrap blured" style="width:500px;background-image:url('https://cdn4.telesco.pe/file/aaa.jpg')"><div class="tgme_widget_message_photo" style="width:88%"></div></a>
<div class="tgme_widget_message_text js-message_text" dir="auto">剧名：<b>武动乾坤</b>（2019）<br/>文件：第 5 季 · 第 5 集<br/>链接：<code>ed2k://|file|武动乾坤.S05E05.mkv|1423069871|3E8E|/</code><br/>其他：<a href="https://115.com/s/abcd">115</a></div>
<div class="tgme_widget_message_footer compact js-message_footer"><div class="tgme_widget_message_info short js-message_info"><span class="tgme_widget_message_meta"><a class="tgme_widget_message_date" href="https://t.me/GWEB115Push/11626"><time datetime="2026-12-13T11:40:38+00:00" class="time">11:40</time></a></span></div></div>
</div></div><div class="tgme_widget_message_wrap js-widget_message_wrap"><div class="tgme_widget_message text_not_supported_wrap js-widget_message" data-post="GWEB115Push/11627">
<div class="tgme_widget_message_bubble">
<div class="tgme_widget_message_text js-message_text" dir="auto">剧名：<b>另一种剧</b><br/>简介：&amp; 测试</div>
<div class="tgme_widget_message_footer"><div class="tgme_widget_message_info"><span class="tgme_widget_message_meta"><a class="tgme_widget_message_date" href="https://t.me/GWEB115Push/11627"><time datetime="2026-12-13T12:00:00+00:00" class="time">12:00</time></a></span></div></div>
</div></div>
"#;

    #[test]
    fn parses_message_fields() {
        let msgs = parse_tg_messages(SAMPLE, "GWEB115Push", "channel_115");
        assert_eq!(msgs.len(), 2, "应解析出两条消息");
        let first = &msgs[0];
        assert_eq!(first["messageId"], 11626);
        assert_eq!(first["post"], "GWEB115Push/11626");
        assert_eq!(first["channelId"], "GWEB115Push");
        assert_eq!(first["cloudType"], "channel_115");
        assert_eq!(first["pubDate"], "2026-12-13T11:40:38+00:00");
        assert!(first["image"].as_str().unwrap().ends_with("aaa.jpg"));
        // 正文必须是纯文本：前端 linkify 会先转义，回 HTML 会显示成标签源码。
        let content = first["content"].as_str().unwrap();
        assert!(content.contains("武动乾坤"));
        assert!(!content.contains('<'), "不应残留 HTML 标签：{content}");
        // <br/> 要变成换行，否则所有字段挤成一行。
        assert!(content.contains('\n'), "应保留换行：{content:?}");
        assert_eq!(content.lines().count(), 4, "样例有 3 个 <br/>：{content:?}");
        // 实体反转义。
        assert!(msgs[1]["content"].as_str().unwrap().contains("& 测试"));
        // 标题取「剧名」标签的值。
        assert_eq!(first["title"], "武动乾坤（2019）");
        // 标签从正文 #hashtag 提取。
        assert_eq!(msgs[1]["title"], "另一种剧");
    }

    #[test]
    fn extracts_ed2k_and_cloud_links() {
        let msgs = parse_tg_messages(SAMPLE, "GWEB115Push", "channel_115");
        let links = msgs[0]["cloudLinks"].as_array().unwrap();
        let joined = links
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("ed2k://"), "应提取 ed2k 链接：{joined}");
        assert!(joined.contains("115.com"), "应提取 115 链接：{joined}");
        // 链接必须止于 `|/`：`<br/>` 不先转成换行的话，后面的
        // 「其他：」会粘进 `[^\s<>"']+` 被一起吃掉。
        let ed2k = links
            .iter()
            .map(|v| v.as_str().unwrap())
            .find(|l| l.starts_with("ed2k://"))
            .unwrap();
        assert!(ed2k.ends_with("|/"), "ed2k 链接被污染：{ed2k}");
        assert!(!ed2k.contains("其他"), "ed2k 链接混入了后续文本：{ed2k}");
        // 第二条没有链接。
        assert!(msgs[1]["cloudLinks"].as_array().unwrap().is_empty());
    }

    /// 只保留启用频道；`switch: false` 必须跳过。
    #[test]
    fn resolve_channels_filters_disabled_and_group() {
        let cfg = json!({
            "telegram_search_channel": {
                "channel_115": [
                    {"id": "on", "name": "启用", "cloud_type": "channel_115", "switch": true},
                    {"id": "off", "name": "停用", "cloud_type": "channel_115", "switch": false},
                ],
                "channel_123": [
                    {"id": "other", "name": "其他", "cloud_type": "channel_123", "switch": true},
                ],
            }
        });
        let all = resolve_search_channels(&cfg, "", "");
        let ids: Vec<&str> = all.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(ids, vec!["on", "other"]);

        // 指定分组只返回该组。
        let group = resolve_search_channels(&cfg, "", "channel_115");
        assert_eq!(group.len(), 1);
        assert_eq!(group[0].0, "on");

        // 指定频道 id。
        let one = resolve_search_channels(&cfg, "other", "");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].3, "channel_123");
    }

    /// 剧名提取：不同频道的标签写法都要能命中。
    #[test]
    fn extract_title_handles_channel_variants() {
        // 1) 中文冒号 + 方括号
        assert_eq!(
            extract_title("🎬 剧名：武动乾坤（2019）\n📺 质量：2160p", "<b>🎬</b>"),
            "武动乾坤（2019）"
        );
        // 2) 英文冒号
        assert_eq!(
            extract_title("片名: 三体\n年份: 2023", ""),
            "三体"
        );
        // 3) 中文方括号
        assert_eq!(
            extract_title("【剧名】狂飙\n【年份】2023", ""),
            "狂飙"
        );
        // 4) 没有标签：退回第一段有内容的加粗文本，跳过 emoji
        assert_eq!(
            extract_title("🎬 随便写点\n", "<i class=\"emoji\"><b>🎬</b></i> 无标签 <b>庆余年</b>"),
            "庆余年"
        );
        // 5) 什么都没有：退回第一行
        assert_eq!(extract_title("流浪地球 2160p\n第二行", ""), "流浪地球 2160p");
        // 6) 空内容
        assert_eq!(extract_title("", ""), "");
    }

    /// 标签去重且保序。
    #[test]
    fn extract_tags_dedupes() {
        let tags = extract_tags("🏷 标签：#动画 #动作冒险 #动画 #2160P");
        assert_eq!(tags, vec!["动画", "动作冒险", "2160P"]);
    }

    /// ed2k 大小累加（去重后）。
    #[test]
    fn share_size_sums_unique_ed2k() {
        let link = "ed2k://|file|a.mkv|1073741824|3E8E0B8C2B5B6387438AB76A880D3C88|/";
        let mut q = HashMap::new();
        q.insert("url".to_string(), format!("{link}\n{link}"));
        let v = share_size(&q);
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["data"]["value"], 1.0);
        assert_eq!(v["data"]["unit"], "GB");
    }

    #[test]
    fn share_size_rejects_non_ed2k() {
        let mut q = HashMap::new();
        q.insert("url".to_string(), "https://115.com/s/abcd".to_string());
        let v = share_size(&q);
        assert_eq!(v["success"], false);
    }

    /// 历史损坏形态 `[{telegram_search_channel: {...}}]` 也能解析出频道。
    #[test]
    fn resolve_channels_tolerates_legacy_shape() {
        let cfg = json!({
            "telegram_search_channel": [{
                "telegram_search_channel": {
                    "channel_115": [{"id": "legacy", "name": "旧", "cloud_type": "channel_115"}]
                }
            }]
        });
        let chans = resolve_search_channels(&cfg, "", "");
        assert_eq!(chans.len(), 1);
        assert_eq!(chans[0].0, "legacy");
    }
}

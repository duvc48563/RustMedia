//! 统一刮削层。
//!
//! 对齐 MoviePilot（https://github.com/jxxghp/MoviePilot）的分层：
//! - `app/domain/context.py` 的 `MediaInfo` 统一模型 → 本模块 [`MediaInfo`]；
//! - `app/modules/themoviedb`、`app/modules/douban` 的数据源刮削器 → [`tmdb`]、[`douban`]；
//! - `app/chain/scraping.py` 的刮削调度与缓存 → [`ScraperHub`]。
//!
//! 刮削器只负责把数据源响应投影成统一模型，NFO 与图片清单由 `crate::nfo` 生成，
//! 归档引擎（`crate::archive`）只依赖本模块的 [`MediaInfo`]。

pub mod douban;
pub mod tmdb;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Value};

use crate::config::ConfigStore;
use crate::logging::LogHub;

/// 媒体类型。对齐 MoviePilot `app/schemas/types.py` 的 `MediaType`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaType {
    Movie,
    Tv,
}

impl MediaType {
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaType::Movie => "movie",
            MediaType::Tv => "tv",
        }
    }

    /// 解析媒体类型，接受 MoviePilot 的英文值与中文值。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "movie" | "电影" => Some(MediaType::Movie),
            "tv" | "电视剧" | "series" => Some(MediaType::Tv),
            _ => None,
        }
    }

    /// 该类型是否使用剧集季/集结构。
    pub fn is_tv(&self) -> bool {
        matches!(self, MediaType::Tv)
    }
}

/// 演职人员。对齐 MoviePilot `MediaInfo.credits` 的元素结构。
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub id: i64,
    pub name: String,
    /// 演员角色；导演为空。
    pub role: String,
    /// 头像地址。
    pub thumb: Option<String>,
    /// 人物主页地址。
    pub profile: Option<String>,
    /// 部门，用于区分导演与演员。
    pub department: String,
}

/// 单集信息。对齐 MoviePilot `MediaInfo.season_info[].episodes[]`。
#[derive(Clone, Debug, Default)]
pub struct EpisodeDetail {
    pub id: Option<i64>,
    pub episode_number: i64,
    pub name: String,
    pub overview: String,
    pub air_date: String,
    pub still_path: Option<String>,
    pub vote_average: f64,
    pub directors: Vec<Person>,
    pub actors: Vec<Person>,
}

/// 季信息。对齐 MoviePilot `MediaInfo.season_info[]`。
#[derive(Clone, Debug, Default)]
pub struct SeasonDetail {
    pub season_number: i64,
    pub name: String,
    pub overview: String,
    pub air_date: String,
    pub poster_path: Option<String>,
    pub episodes: Vec<EpisodeDetail>,
}

/// 统一媒体信息。
///
/// 字段口径与 MoviePilot `app/domain/context.py` 的 `MediaInfo` 保持一致，
/// 只保留归档与 NFO 生成需要的子集。
#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    /// 产出该信息的数据源名称（`tmdb` / `douban`）。
    pub source: String,
    pub media_type: Option<MediaType>,
    pub title: String,
    /// 原名（TMDB `original_title` / `original_name`）。
    pub original_title: String,
    pub year: String,
    /// 发行日期或首播日期。
    pub release_date: String,
    pub overview: String,
    pub tagline: String,
    pub vote_average: f64,
    pub genres: Vec<String>,
    /// 影片时长，单位为分钟。
    pub runtime: i64,
    /// 内容分级。
    pub content_rating: String,
    pub original_language: String,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub tvdb_id: Option<i64>,
    pub douban_id: Option<i64>,
    /// 主海报完整地址。
    pub poster_path: Option<String>,
    /// 背景图完整地址。
    pub backdrop_path: Option<String>,
    pub logo_path: Option<String>,
    pub banner_path: Option<String>,
    pub thumb_path: Option<String>,
    pub disc_path: Option<String>,
    pub clearart_path: Option<String>,
    pub landscape_path: Option<String>,
    pub directors: Vec<Person>,
    pub actors: Vec<Person>,
    pub production_companies: Vec<String>,
    pub production_countries: Vec<String>,
    /// 各季详情；只有电视剧才会有。
    pub season_info: Vec<SeasonDetail>,
}

impl MediaInfo {
    /// 媒体的唯一标识，`tmdb-<id>` / `douban-<id>` 形式，用于缓存键与日志。
    pub fn identity(&self) -> String {
        if let Some(id) = self.tmdb_id {
            return format!("tmdb-{id}");
        }
        if let Some(id) = self.douban_id {
            return format!("douban-{id}");
        }
        self.title.clone()
    }

    /// 供命名模板使用的 `tmdbid`（Symedia 规则里的 `{{tmdbid}}`）。
    pub fn tmdbid(&self) -> String {
        self.tmdb_id.map(|v| v.to_string()).unwrap_or_default()
    }

    /// 查找指定季的详情。
    pub fn season(&self, number: i64) -> Option<&SeasonDetail> {
        self.season_info.iter().find(|s| s.season_number == number)
    }

    /// 写入某季详情，覆盖同季号的既有条目。
    pub fn put_season(&mut self, detail: SeasonDetail) {
        match self
            .season_info
            .iter_mut()
            .find(|s| s.season_number == detail.season_number)
        {
            Some(target) => *target = detail,
            None => self.season_info.push(detail),
        }
    }

    /// JSON 投影，供 API 与历史记录使用。
    pub fn to_json(&self) -> Value {
        json!({
            "source": self.source,
            "media_type": self.media_type.map(|t| t.as_str()),
            "title": self.title,
            "original_title": self.original_title,
            "year": self.year,
            "release_date": self.release_date,
            "overview": self.overview,
            "tagline": self.tagline,
            "vote_average": self.vote_average,
            "genres": self.genres,
            "runtime": self.runtime,
            "content_rating": self.content_rating,
            "original_language": self.original_language,
            "tmdb_id": self.tmdb_id,
            "imdb_id": self.imdb_id,
            "tvdb_id": self.tvdb_id,
            "douban_id": self.douban_id,
            "poster_path": self.poster_path,
            "backdrop_path": self.backdrop_path,
            "logo_path": self.logo_path,
            "banner_path": self.banner_path,
            "thumb_path": self.thumb_path,
            "disc_path": self.disc_path,
            "clearart_path": self.clearart_path,
            "landscape_path": self.landscape_path,
            "directors": self.directors.iter().map(person_json).collect::<Vec<_>>(),
            "actors": self.actors.iter().map(person_json).collect::<Vec<_>>(),
            "production_companies": self.production_companies,
            "production_countries": self.production_countries,
            "seasons": self.season_info.len(),
        })
    }

    /// 永久缓存用的完整序列化，带上分季与分集信息。
    ///
    /// [`MediaInfo::to_json`] 只给前端看，缺 `season_info`；
    /// 缓存命中后要能直接生成单集 NFO，所以这里必须无损。
    pub fn to_cache_json(&self) -> Value {
        let mut value = self.to_json();
        if let Some(obj) = value.as_object_mut() {
            obj.insert(
                "season_info".to_string(),
                Value::Array(self.season_info.iter().map(season_json).collect()),
            );
        }
        value
    }

    /// 从 [`MediaInfo::to_cache_json`] 的结果还原。
    pub fn from_cache_json(value: &Value) -> Option<Self> {
        let media_type = match value.get("media_type").and_then(|v| v.as_str()) {
            Some("tv") => Some(MediaType::Tv),
            Some("movie") => Some(MediaType::Movie),
            _ => None,
        };
        Some(Self {
            source: str_of(value, "source"),
            media_type,
            title: str_of(value, "title"),
            original_title: str_of(value, "original_title"),
            year: str_of(value, "year"),
            release_date: str_of(value, "release_date"),
            overview: str_of(value, "overview"),
            tagline: str_of(value, "tagline"),
            vote_average: value.get("vote_average").and_then(|v| v.as_f64()).unwrap_or(0.0),
            genres: str_list(value, "genres"),
            runtime: value.get("runtime").and_then(|v| v.as_i64()).unwrap_or(0),
            content_rating: str_of(value, "content_rating"),
            original_language: str_of(value, "original_language"),
            tmdb_id: value.get("tmdb_id").and_then(|v| v.as_i64()),
            imdb_id: value.get("imdb_id").and_then(|v| v.as_str()).map(String::from),
            tvdb_id: value.get("tvdb_id").and_then(|v| v.as_i64()),
            douban_id: value.get("douban_id").and_then(|v| v.as_i64()),
            poster_path: opt_str(value, "poster_path"),
            backdrop_path: opt_str(value, "backdrop_path"),
            logo_path: opt_str(value, "logo_path"),
            banner_path: opt_str(value, "banner_path"),
            thumb_path: opt_str(value, "thumb_path"),
            disc_path: opt_str(value, "disc_path"),
            clearart_path: opt_str(value, "clearart_path"),
            landscape_path: opt_str(value, "landscape_path"),
            directors: person_list(value, "directors"),
            actors: person_list(value, "actors"),
            production_companies: str_list(value, "production_companies"),
            production_countries: str_list(value, "production_countries"),
            season_info: value
                .get("season_info")
                .and_then(|v| v.as_array())
                .map(|items| items.iter().filter_map(season_from_json).collect())
                .unwrap_or_default(),
        })
    }
}

fn person_json(person: &Person) -> Value {
    json!({
        "id": person.id,
        "name": person.name,
        "role": person.role,
        "thumb": person.thumb,
        "profile": person.profile,
        "department": person.department,
    })
}

fn season_json(season: &SeasonDetail) -> Value {
    json!({
        "season_number": season.season_number,
        "name": season.name,
        "overview": season.overview,
        "air_date": season.air_date,
        "poster_path": season.poster_path,
        "episodes": season.episodes.iter().map(episode_json).collect::<Vec<_>>(),
    })
}

fn episode_json(episode: &EpisodeDetail) -> Value {
    json!({
        "id": episode.id,
        "episode_number": episode.episode_number,
        "name": episode.name,
        "overview": episode.overview,
        "air_date": episode.air_date,
        "still_path": episode.still_path,
        "vote_average": episode.vote_average,
        "directors": episode.directors.iter().map(person_json).collect::<Vec<_>>(),
        "actors": episode.actors.iter().map(person_json).collect::<Vec<_>>(),
    })
}

fn season_from_json(value: &Value) -> Option<SeasonDetail> {
    Some(SeasonDetail {
        season_number: value.get("season_number").and_then(|v| v.as_i64()).unwrap_or(1),
        name: str_of(value, "name"),
        overview: str_of(value, "overview"),
        air_date: str_of(value, "air_date"),
        poster_path: opt_str(value, "poster_path"),
        episodes: value
            .get("episodes")
            .and_then(|v| v.as_array())
            .map(|items| items.iter().filter_map(episode_from_json).collect())
            .unwrap_or_default(),
    })
}

fn episode_from_json(value: &Value) -> Option<EpisodeDetail> {
    Some(EpisodeDetail {
        id: value.get("id").and_then(|v| v.as_i64()),
        episode_number: value.get("episode_number").and_then(|v| v.as_i64()).unwrap_or(0),
        name: str_of(value, "name"),
        overview: str_of(value, "overview"),
        air_date: str_of(value, "air_date"),
        still_path: opt_str(value, "still_path"),
        vote_average: value.get("vote_average").and_then(|v| v.as_f64()).unwrap_or(0.0),
        directors: person_list(value, "directors"),
        actors: person_list(value, "actors"),
    })
}

fn person_from_json(value: &Value) -> Option<Person> {
    Some(Person {
        id: value.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
        name: str_of(value, "name"),
        role: str_of(value, "role"),
        thumb: opt_str(value, "thumb"),
        profile: opt_str(value, "profile"),
        department: str_of(value, "department"),
    })
}

fn person_list(value: &Value, key: &str) -> Vec<Person> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(person_from_json).collect())
        .unwrap_or_default()
}

fn str_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn str_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// 数据源刮削器。
///
/// 对齐 MoviePilot `app/modules/*` 的模块接口：只负责搜索与详情，
/// NFO/图片生成由 `crate::nfo` 统一负责。
pub trait Scraper: Send + Sync {
    /// 数据源名称，用于日志与展示。
    fn source(&self) -> &'static str;
    /// 优先级，数值越小越优先（对齐 MoviePilot `get_priority`）。
    fn priority(&self) -> i32 {
        0
    }
    /// 按关键词搜索候选媒体。
    fn search<'a>(
        &'a self,
        keyword: &'a str,
        media_type: MediaType,
    ) -> BoxFuture<'a, Result<Vec<MediaInfo>, String>>;
    /// 按数据源原生 ID 取详情。
    fn detail<'a>(
        &'a self,
        media_type: MediaType,
        id: &'a str,
    ) -> BoxFuture<'a, Result<MediaInfo, String>>;
    /// 按数据源原生 ID 取某一季的详情（含分集清单）。
    ///
    /// MoviePilot 只在需要时查询单季，这里保持同样的按需行为。
    fn season_detail<'a>(
        &'a self,
        _id: &'a str,
        _season: i64,
    ) -> BoxFuture<'a, Result<Option<SeasonDetail>, String>> {
        async { Ok(None) }.boxed()
    }
}

/// 刮削调度器：按优先级依次尝试数据源，并缓存命中结果。
pub struct ScraperHub {
    scrapers: Vec<Box<dyn Scraper>>,
    cache: Mutex<HashMap<String, (Instant, MediaInfo)>>,
    cache_ttl: Duration,
    logs: Arc<LogHub>,
}

impl ScraperHub {
    /// 用指定数据源构造调度器，供测试与插件注入使用。
    pub fn with_scrapers(scrapers: Vec<Box<dyn Scraper>>, logs: Arc<LogHub>) -> Self {
        let mut hub = Self {
            scrapers,
            cache: Mutex::new(HashMap::new()),
            cache_ttl: Duration::from_secs(24 * 3600),
            logs,
        };
        hub.sort_scrapers();
        hub
    }

    /// 按 `global_settings` 构建调度器。
    ///
    /// TMDB 需要 `tmdb_api_key`；豆瓣需要 `douban_cookie`。
    /// 两者都缺失时返回空调度器，归档退回到纯本地整理。
    pub fn from_config(store: &ConfigStore, logs: Arc<LogHub>) -> Self {
        let cfg = store.raw();
        let settings = cfg.get("global_settings").cloned().unwrap_or(Value::Null);
        let get = |key: &str| -> String {
            settings
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string()
        };

        let mut scrapers: Vec<Box<dyn Scraper>> = Vec::new();
        let tmdb_key = get("tmdb_api_key");
        if !tmdb_key.is_empty() {
            scrapers.push(Box::new(tmdb::TmdbClient::new(
                &tmdb_key,
                &get("tmdb_domain"),
                &get("tmdb_image_domain"),
                "zh-CN",
            )));
        }
        let douban_cookie = get("douban_cookie");
        if !douban_cookie.is_empty() {
            scrapers.push(Box::new(douban::DoubanClient::new(
                &douban_cookie,
                logs.clone(),
            )));
        }

        let ttl_hours = cfg
            .get("archive_config")
            .and_then(|v| v.get("cache_expire_time"))
            .and_then(|v| v.as_i64())
            .unwrap_or(24)
            .max(1);
        let mut hub = Self::with_scrapers(scrapers, logs);
        hub.cache_ttl = Duration::from_secs(ttl_hours as u64 * 3600);
        hub
    }

    fn sort_scrapers(&mut self) {
        self.scrapers.sort_by_key(|s| s.priority());
    }

    /// 重新读取配置里的数据源设置，保留已缓存的识别结果。
    pub fn reload(&mut self, store: &ConfigStore) {
        let fresh = ScraperHub::from_config(store, self.logs.clone());
        self.scrapers = fresh.scrapers;
        self.cache_ttl = fresh.cache_ttl;
    }

    /// 是否存在可用数据源。
    pub fn is_available(&self) -> bool {
        !self.scrapers.is_empty()
    }

    /// 已配置的数据源名称。
    pub fn sources(&self) -> Vec<&'static str> {
        self.scrapers.iter().map(|s| s.source()).collect()
    }

    /// 跨数据源、跨媒体类型搜索候选，用于「媒体选择器」与「媒体搜索」页。
    ///
    /// 与 [`ScraperHub::scrape`] 的区别：这里不做相似度择优，只把各数据源
    /// 的候选按数据源优先级拼在一起返回。
    ///
    /// 「媒体搜索」页不区分电影与电视剧，前端把 `media_type` 传成 `media`
    /// （或 `all`）。这里按数据源优先级、再按 `types` 的顺序拼接结果，
    /// 调用方拿到的是电影与剧集混排的完整候选集。
    pub async fn search_types(
        &self,
        keyword: &str,
        types: &[MediaType],
        limit: usize,
    ) -> Vec<MediaInfo> {
        let keyword = keyword.trim();
        if keyword.is_empty() || types.is_empty() {
            return Vec::new();
        }
        // 每种媒体类型各取一份候选。先按数据源优先级分组，再在组内交替取用，
        // 这样 `limit` 截断时不会出现「电影占满、剧集被整体丢掉」。
        let mut groups: Vec<Vec<MediaInfo>> = Vec::new();
        for scraper in &self.scrapers {
            for media_type in types {
                match scraper.search(keyword, *media_type).await {
                    Ok(list) if !list.is_empty() => {
                        let mut group: Vec<MediaInfo> = Vec::with_capacity(list.len());
                        for mut item in list {
                            if item.source.is_empty() {
                                item.source = scraper.source().to_string();
                            }
                            group.push(item);
                        }
                        groups.push(group);
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        self.logs
                            .warn("archive.log", format!("{} 搜索失败：{e}", scraper.source()));
                    }
                }
            }
        }
        // 交替合并：第 1 轮取每个分组的第 1 条，第 2 轮取每组的第 2 条……
        let mut out: Vec<MediaInfo> = Vec::new();
        let mut cursor = 0usize;
        loop {
            let mut advanced = false;
            for group in &groups {
                if let Some(item) = group.get(cursor) {
                    out.push(item.clone());
                    advanced = true;
                }
            }
            if !advanced {
                break;
            }
            cursor += 1;
            if limit > 0 && out.len() >= limit {
                break;
            }
        }
        if limit > 0 && out.len() > limit {
            out.truncate(limit);
        }
        out
    }

    /// 按数据源原生 ID 取详情，依次尝试各数据源。
    ///
    /// ID 形如 `603`（TMDB）或 `douban-1292052`，前者按数字来源依次尝试，
    /// 后者只查指定来源。
    pub async fn detail(&self, media_type: MediaType, id: &str) -> Result<MediaInfo, String> {
        let id = id.trim();
        if id.is_empty() {
            return Err("缺少媒体 ID".to_string());
        }
        let (source, native_id) = match id.split_once('-') {
            Some((source, rest)) if source == "douban" => (Some("douban"), rest.to_string()),
            Some((source, rest)) if source == "tmdb" => (Some("tmdb"), rest.to_string()),
            _ => (None, id.to_string()),
        };
        let mut last_error = "没有可用的数据源".to_string();
        for scraper in &self.scrapers {
            if let Some(want) = source {
                if scraper.source() != want {
                    continue;
                }
            }
            match scraper.detail(media_type, &native_id).await {
                Ok(info) => return Ok(info),
                Err(e) => last_error = e,
            }
        }
        Err(last_error)
    }

    /// 清空识别缓存。
    pub fn clear_cache(&self) {
        self.cache.lock().unwrap().clear();
    }

    fn cache_key(source: &str, media_type: MediaType, keyword: &str, year: &str) -> String {
        format!("{source}:{media_type:?}:{keyword}:{year}")
    }

    /// 刮削媒体信息。
    ///
    /// 依次尝试各数据源：先搜索取候选，按标题相似度与年份择优，再取详情补齐字段。
    /// 相似度阈值来自 `archive_config.similarity_threshold`。
    pub async fn scrape(
        &self,
        keyword: &str,
        year: &str,
        media_type: MediaType,
        threshold: f64,
    ) -> Option<MediaInfo> {
        // 单类型刮削必须返回该类型的结果，否则调用方会拿到身份不符的
        // media_type（归档按它决定电影/剧集分支）。
        self.scrape_one(&[media_type], keyword, year, threshold)
            .await
            .map(|(info, _)| info)
    }

    /// 跨媒体类型刮削：先按类型顺序逐个择优，命中即返回。
    ///
    /// 用于无法确定条目是电影还是电视剧的入口（例如媒体搜索页点进来的
    /// 预览），返回结果里同时带出实际命中的类型。
    pub async fn scrape_any(
        &self,
        keyword: &str,
        year: &str,
        types: &[MediaType],
        threshold: f64,
    ) -> Option<(MediaInfo, MediaType)> {
        self.scrape_one(types, keyword, year, threshold).await
    }

    /// 按给定类型顺序依次刮削，返回首个命中的结果及其类型。
    async fn scrape_one(
        &self,
        types: &[MediaType],
        keyword: &str,
        year: &str,
        threshold: f64,
    ) -> Option<(MediaInfo, MediaType)> {
        let keyword = keyword.trim();
        if keyword.is_empty() || types.is_empty() {
            return None;
        }
        for media_type in types {
            for scraper in &self.scrapers {
                let cache_key = Self::cache_key(scraper.source(), *media_type, keyword, year);
                if let Some(cached) = self.cache_get(&cache_key) {
                    return Some((cached, *media_type));
                }
                let candidates = match scraper.search(keyword, *media_type).await {
                    Ok(list) if !list.is_empty() => list,
                    Ok(_) => continue,
                    Err(e) => {
                        self.logs
                            .warn("archive.log", format!("{} 搜索失败：{e}", scraper.source()));
                        continue;
                    }
                };
                let Some(best) = pick_best(&candidates, keyword, year, threshold) else {
                    continue;
                };
                let native = native_id(&best);
                let detail = match scraper.detail(*media_type, &native).await {
                    Ok(info) => info,
                    Err(e) => {
                        self.logs
                            .warn("archive.log", format!("{} 详情获取失败：{e}", scraper.source()));
                        best
                    }
                };
                self.cache_put(cache_key, detail.clone());
                return Some((detail, *media_type));
            }
        }
        None
    }

    /// 按需补齐某一季的详情（含分集清单）。
    ///
    /// 只向产出该媒体信息的数据源请求，其他数据源没有对应身份。
    pub async fn season_detail(&self, info: &MediaInfo, season: i64) -> Option<SeasonDetail> {
        for scraper in &self.scrapers {
            if scraper.source() != info.source {
                continue;
            }
            let native = native_id(info);
            return match scraper.season_detail(&native, season).await {
                Ok(detail) => detail,
                Err(e) => {
                    self.logs.warn(
                        "archive.log",
                        format!("{} 第 {season} 季详情获取失败：{e}", scraper.source()),
                    );
                    None
                }
            };
        }
        None
    }

    fn cache_get(&self, key: &str) -> Option<MediaInfo> {
        let mut cache = self.cache.lock().unwrap();
        match cache.get(key) {
            Some((at, info)) if at.elapsed() < self.cache_ttl => Some(info.clone()),
            Some(_) => {
                cache.remove(key);
                None
            }
            None => None,
        }
    }

    fn cache_put(&self, key: String, info: MediaInfo) {
        let mut cache = self.cache.lock().unwrap();
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(key, (Instant::now(), info));
    }
}

/// 取候选媒体的数据源原生 ID。
pub fn native_id(info: &MediaInfo) -> String {
    if let Some(id) = info.tmdb_id {
        return id.to_string();
    }
    if let Some(id) = info.douban_id {
        return id.to_string();
    }
    info.title.clone()
}

/// 从候选列表里挑出与关键词最匹配的一条。
pub fn pick_best(
    candidates: &[MediaInfo],
    keyword: &str,
    year: &str,
    threshold: f64,
) -> Option<MediaInfo> {
    let mut best: Option<(f64, &MediaInfo)> = None;
    for candidate in candidates {
        let mut score = title_similarity(keyword, &candidate.title);
        // 候选标题是英文而关键词是中文时，用原名再比一次，避免直接漏判。
        if score < threshold {
            score = score.max(title_similarity(keyword, &candidate.original_title));
        }
        if !year.is_empty() && !candidate.year.is_empty() {
            if candidate.year == year {
                score += 0.1;
            } else {
                // 年份相差过大时降权而不是直接淘汰，保留同名重映片的匹配能力。
                let left_year = candidate.year.parse::<i64>().unwrap_or(0);
                let right_year = year.parse::<i64>().unwrap_or(0);
                if (left_year - right_year).abs() > 1 {
                    score -= 0.15;
                }
            }
        }
        if best.map(|(top, _)| score > top).unwrap_or(true) {
            best = Some((score, candidate));
        }
    }
    let (score, candidate) = best?;
    if score < threshold {
        return None;
    }
    Some(candidate.clone())
}

/// 归一化标题：仅保留字母与数字并转小写，便于跨语言比较。
pub fn normalize_title(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 标题相似度，取归一化标题与候选标题的最大值。
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let left = normalize_title(a);
    let right = normalize_title(b);
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        return 1.0;
    }
    similarity(&left, &right)
}

/// `difflib.SequenceMatcher(None, a, b).ratio()` 的等价实现。
///
/// MoviePilot 用它做标题匹配，这里用最长公共子序列长度近似，
/// 对短标题（影视名）而言结果与 Python 实现一致。
pub fn similarity(a: &str, b: &str) -> f64 {
    let left: Vec<char> = a.chars().collect();
    let right: Vec<char> = b.chars().collect();
    if left.is_empty() && right.is_empty() {
        return 1.0;
    }
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let matches = lcs_length(&left, &right);
    (2.0 * matches as f64) / (left.len() + right.len()) as f64
}

fn lcs_length(a: &[char], b: &[char]) -> usize {
    let mut prev = vec![0usize; b.len() + 1];
    let mut curr = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            curr[j] = if a[i - 1] == b[j - 1] {
                prev[j - 1] + 1
            } else {
                prev[j].max(curr[j - 1])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
        for v in curr.iter_mut() {
            *v = 0;
        }
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_matches_expected_ratio() {
        assert!((similarity("abc", "abc") - 1.0).abs() < 1e-6);
        assert!((similarity("abc", "abd") - 0.666666).abs() < 1e-4);
        assert_eq!(similarity("", ""), 1.0);
        assert_eq!(similarity("abc", ""), 0.0);
    }

    #[test]
    fn normalize_title_drops_separators() {
        assert_eq!(normalize_title("The.Matrix (1999)"), "thematrix1999");
        assert_eq!(normalize_title("无间道"), "无间道");
    }

    #[test]
    fn title_similarity_is_case_insensitive() {
        assert!((title_similarity("Breaking Bad", "breaking bad") - 1.0).abs() < 1e-6);
        assert!(title_similarity("Breaking Bad", "Better Call Saul") < 0.6);
    }

    /// 交替合并：`limit` 截断时电影不能把剧集挤掉。
    #[tokio::test]
    async fn search_types_interleaves_groups_before_truncating() {
        let logs = Arc::new(LogHub::new());
        let hub = ScraperHub::with_scrapers(
            vec![Box::new(FakeScraper {
                source: "tmdb",
                movie: vec!["m1", "m2", "m3"],
                tv: vec!["t1", "t2"],
            })],
            logs,
        );

        let all = hub
            .search_types("x", &[MediaType::Movie, MediaType::Tv], 0)
            .await;
        let titles: Vec<&str> = all.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, vec!["m1", "t1", "m2", "t2", "m3"]);

        // 截断到 2 条时仍应各出一条，而不是两条都来自电影。
        let two = hub
            .search_types("x", &[MediaType::Movie, MediaType::Tv], 2)
            .await;
        let titles: Vec<&str> = two.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, vec!["m1", "t1"]);
    }

    /// 测试替身：按类型返回预置标题，详情直接回传候选本身。
    struct FakeScraper {
        source: &'static str,
        movie: Vec<&'static str>,
        tv: Vec<&'static str>,
    }

    impl Scraper for FakeScraper {
        fn source(&self) -> &'static str {
            self.source
        }

        fn search<'a>(
            &'a self,
            _keyword: &'a str,
            media_type: MediaType,
        ) -> BoxFuture<'a, Result<Vec<MediaInfo>, String>> {
            let names = match media_type {
                MediaType::Movie => self.movie.clone(),
                MediaType::Tv => self.tv.clone(),
            };
            let source = self.source;
            async move {
                Ok(names
                    .into_iter()
                    .map(|title| MediaInfo {
                        source: source.to_string(),
                        media_type: Some(media_type),
                        title: title.to_string(),
                        ..Default::default()
                    })
                    .collect())
            }
            .boxed()
        }

        fn detail<'a>(
            &'a self,
            media_type: MediaType,
            id: &'a str,
        ) -> BoxFuture<'a, Result<MediaInfo, String>> {
            // 搜索候选没有原生 ID，`native_id` 会退回标题，这里按标题回填。
            let source = self.source;
            let id = id.to_string();
            async move {
                Ok(MediaInfo {
                    source: source.to_string(),
                    media_type: Some(media_type),
                    title: id,
                    ..Default::default()
                })
            }
            .boxed()
        }
    }

    /// 关键词只命中剧集时，`scrape_any` 必须跨类型把它找出来。
    ///
    /// 原 `/scrape/preview` 把它当电影查，于是永远报「未匹配到媒体信息」。
    #[tokio::test]
    async fn scrape_any_finds_tv_when_movie_misses() {
        let hub = ScraperHub::with_scrapers(
            vec![Box::new(FakeScraper {
                source: "tmdb",
                movie: vec!["无关电影"],
                tv: vec!["庆余年"],
            })],
            Arc::new(LogHub::new()),
        );
        let found = hub
            .scrape_any("庆余年", "", &[MediaType::Movie, MediaType::Tv], 0.85)
            .await;
        let (info, hit) = found.expect("剧集应被找到");
        assert_eq!(hit, MediaType::Tv);
        assert_eq!(info.title, "庆余年");
    }

    /// 精确类型刮削不能被别的类型的结果污染。
    #[tokio::test]
    async fn scrape_keeps_requested_type() {
        let hub = ScraperHub::with_scrapers(
            vec![Box::new(FakeScraper {
                source: "tmdb",
                movie: vec!["庆余年"],
                tv: vec!["庆余年"],
            })],
            Arc::new(LogHub::new()),
        );
        let info = hub
            .scrape("庆余年", "", MediaType::Tv, 0.85)
            .await
            .expect("应命中剧集");
        assert_eq!(info.media_type, Some(MediaType::Tv));
    }

    #[test]
    fn cache_json_roundtrip_keeps_seasons_and_episodes() {
        let info = MediaInfo {
            source: "tmdb".to_string(),
            media_type: Some(MediaType::Tv),
            title: "庆余年".to_string(),
            original_title: "Joy of Life".to_string(),
            year: "2019".to_string(),
            release_date: "2019-11-26".to_string(),
            overview: "剧集简介".to_string(),
            vote_average: 7.6,
            tmdb_id: Some(95842),
            imdb_id: Some("tt11273352".to_string()),
            tvdb_id: Some(372881),
            poster_path: Some("https://image.tmdb.org/p.jpg".to_string()),
            directors: vec![Person {
                id: 1912963,
                name: "孙皓".to_string(),
                department: "Directing".to_string(),
                ..Default::default()
            }],
            season_info: vec![SeasonDetail {
                season_number: 1,
                name: "第一季".to_string(),
                overview: "季简介".to_string(),
                air_date: "2019-11-26".to_string(),
                poster_path: Some("https://image.tmdb.org/s.jpg".to_string()),
                episodes: vec![EpisodeDetail {
                    id: Some(1997003),
                    episode_number: 5,
                    name: "范闲滕梓荆惺惺相惜".to_string(),
                    overview: "单集简介".to_string(),
                    air_date: "2019-12-02".to_string(),
                    still_path: Some("https://image.tmdb.org/e.jpg".to_string()),
                    vote_average: 8.1,
                    directors: Vec::new(),
                    actors: vec![Person {
                        id: 2083564,
                        name: "王阳".to_string(),
                        role: "Teng Zijing".to_string(),
                        ..Default::default()
                    }],
                }],
            }],
            ..Default::default()
        };

        let payload = info.to_cache_json();
        let back = MediaInfo::from_cache_json(&payload).expect("应能还原");
        assert_eq!(back.title, info.title);
        assert_eq!(back.tmdb_id, info.tmdb_id);
        assert_eq!(back.imdb_id, info.imdb_id);
        assert_eq!(back.tvdb_id, info.tvdb_id);
        assert_eq!(back.media_type, info.media_type);
        assert_eq!(back.directors[0].name, "孙皓");
        assert_eq!(back.season_info.len(), 1);
        assert_eq!(back.season_info[0].season_number, 1);
        assert_eq!(back.season_info[0].episodes.len(), 1);
        assert_eq!(back.season_info[0].episodes[0].episode_number, 5);
        assert_eq!(back.season_info[0].episodes[0].actors[0].name, "王阳");
    }
}

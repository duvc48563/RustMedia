//! TMDB 刮削器。
//!
//! 对齐 MoviePilot `app/modules/themoviedb/tmdbapi.py` 与
//! `app/modules/themoviedb/scraper.py`：
//! - 搜索：`/search/movie`、`/search/tv`；
//! - 详情：`append_to_response=credits,images,...` 一次取回演职员与图片；
//! - 图片：按投票评分与票数挑选最佳图片（`__pick_best_image_path`）。

use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::Value;

use super::{EpisodeDetail, MediaInfo, MediaType, Person, Scraper, SeasonDetail};

const DEFAULT_DOMAIN: &str = "api.themoviedb.org";
const DEFAULT_IMAGE_DOMAIN: &str = "image.tmdb.org";

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn num(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(|x| x.as_i64()).unwrap_or(0)
}

fn rate(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn opt_s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|x| x.to_string())
}

fn arr(v: &Value, key: &str) -> Vec<Value> {
    v.get(key).and_then(|x| x.as_array()).cloned().unwrap_or_default()
}

/// TMDB 客户端。
pub struct TmdbClient {
    http: reqwest::Client,
    api_key: String,
    /// 形如 `https://api.themoviedb.org/3`。
    api_base: String,
    /// 形如 `https://image.tmdb.org/t/p/original`。
    image_base: String,
    /// 查询语言。
    language: String,
}

impl TmdbClient {
    /// 创建客户端。域名与图片域名留空时使用 TMDB 官方地址。
    pub fn new(
        api_key: &str,
        domain: &str,
        image_domain: &str,
        language: &str,
    ) -> Self {
        let domain = if domain.trim().is_empty() {
            DEFAULT_DOMAIN.to_string()
        } else {
            domain.trim().to_string()
        };
        let image_domain = if image_domain.trim().is_empty() {
            DEFAULT_IMAGE_DOMAIN.to_string()
        } else {
            image_domain.trim().to_string()
        };
        let http = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Symedia)")
            .timeout(std::time::Duration::from_secs(20))
            .dns_resolver(std::sync::Arc::new(crate::dns::SmartResolver::new()))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            api_key: api_key.trim().to_string(),
            api_base: format!("https://{domain}/3"),
            image_base: format!("https://{image_domain}/t/p/original"),
            language: if language.trim().is_empty() {
                "zh-CN".to_string()
            } else {
                language.trim().to_string()
            },
        }
    }

    /// 把 TMDB 的相对图片路径拼成完整地址。
    fn image_url(&self, path: &str) -> Option<String> {
        let path = path.trim();
        if path.is_empty() {
            return None;
        }
        if path.starts_with("http://") || path.starts_with("https://") {
            return Some(path.to_string());
        }
        Some(format!("{}{}", self.image_base, path))
    }

    async fn get_json(&self, path: &str, extra: &[(&str, String)]) -> Result<Value, String> {
        let mut query: Vec<(&str, String)> = vec![
            ("api_key", self.api_key.clone()),
            ("language", self.language.clone()),
        ];
        query.extend_from_slice(extra);
        let url = format!("{}{}", self.api_base, path);
        let resp = self
            .http
            .get(&url)
            .query(&query)
            .send()
            .await
            .map_err(|e| format!("请求 {url} 失败：{e}"))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| format!("读取响应失败：{e}"))?;
        if !status.is_success() {
            return Err(format!("TMDB 返回 {status}：{text}"));
        }
        serde_json::from_str(&text).map_err(|e| format!("解析 TMDB 响应失败：{e}"))
    }

    /// 电影详情。
    async fn movie_detail(&self, id: &str) -> Result<Value, String> {
        let extra = vec![(
            "append_to_response",
            "credits,images,release_dates,external_ids".to_string(),
        )];
        self.get_json(&format!("/movie/{id}"), &extra).await
    }

    /// 电视剧详情。
    async fn tv_detail(&self, id: &str) -> Result<Value, String> {
        let extra = vec![(
            "append_to_response",
            "credits,images,content_ratings,external_ids".to_string(),
        )];
        self.get_json(&format!("/tv/{id}"), &extra).await
    }

    /// 季详情，含分集清单与剧照。
    async fn season_detail(&self, id: &str, season: i64) -> Result<Value, String> {
        self.get_json(&format!("/tv/{id}/season/{season}"), &[]).await
    }

    /// 搜索结果的投影，只需要用于择优的字段。
    fn map_search_item(&self, raw: &Value, media_type: MediaType) -> MediaInfo {
        let (title, original_title, date) = match media_type {
            MediaType::Movie => (s(raw, "title"), s(raw, "original_title"), s(raw, "release_date")),
            MediaType::Tv => (s(raw, "name"), s(raw, "original_name"), s(raw, "first_air_date")),
        };
        MediaInfo {
            source: "tmdb".to_string(),
            media_type: Some(media_type),
            title,
            original_title,
            year: year_of(&date),
            release_date: date,
            overview: s(raw, "overview"),
            vote_average: rate(raw, "vote_average"),
            tmdb_id: raw.get("id").and_then(|v| v.as_i64()),
            poster_path: opt_s(raw, "poster_path").and_then(|p| self.image_url(&p)),
            ..Default::default()
        }
    }

    /// 电影详情投影。
    fn map_movie(&self, raw: &Value) -> MediaInfo {
        let release_date = s(raw, "release_date");
        let images = raw.get("images").cloned().unwrap_or(Value::Null);
        let external = raw.get("external_ids").cloned().unwrap_or(Value::Null);
        let (directors, actors) = self.map_credits(raw.get("credits").unwrap_or(&Value::Null));
        MediaInfo {
            source: "tmdb".to_string(),
            media_type: Some(MediaType::Movie),
            title: s(raw, "title"),
            original_title: s(raw, "original_title"),
            year: year_of(&release_date),
            release_date,
            overview: s(raw, "overview"),
            tagline: s(raw, "tagline"),
            vote_average: rate(raw, "vote_average"),
            genres: name_list(raw.get("genres")),
            runtime: num(raw, "runtime"),
            content_rating: movie_content_rating(raw),
            original_language: s(raw, "original_language"),
            tmdb_id: raw.get("id").and_then(|v| v.as_i64()),
            imdb_id: opt_s(&external, "imdb_id"),
            poster_path: opt_s(raw, "poster_path")
                .and_then(|p| self.image_url(&p))
                .or_else(|| self.pick_image(&images, "posters")),
            backdrop_path: opt_s(raw, "backdrop_path")
                .and_then(|p| self.image_url(&p))
                .or_else(|| self.pick_image(&images, "backdrops")),
            logo_path: self.pick_image(&images, "logos"),
            directors,
            actors,
            production_companies: name_list(raw.get("production_companies")),
            production_countries: name_list(raw.get("production_countries")),
            ..Default::default()
        }
    }

    /// 电视剧详情投影。
    fn map_tv(&self, raw: &Value) -> MediaInfo {
        let first_air_date = s(raw, "first_air_date");
        let images = raw.get("images").cloned().unwrap_or(Value::Null);
        let external = raw.get("external_ids").cloned().unwrap_or(Value::Null);
        let (directors, actors) = self.map_credits(raw.get("credits").unwrap_or(&Value::Null));
        let mut season_info = Vec::new();
        for season in arr(raw, "seasons") {
            let air_date = s(&season, "air_date");
            season_info.push(SeasonDetail {
                season_number: num(&season, "season_number"),
                name: s(&season, "name"),
                overview: s(&season, "overview"),
                air_date,
                poster_path: opt_s(&season, "poster_path").and_then(|p| self.image_url(&p)),
                episodes: Vec::new(),
            });
        }
        let runtime = arr(raw, "episode_run_time")
            .first()
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        MediaInfo {
            source: "tmdb".to_string(),
            media_type: Some(MediaType::Tv),
            title: s(raw, "name"),
            original_title: s(raw, "original_name"),
            year: year_of(&first_air_date),
            release_date: first_air_date,
            overview: s(raw, "overview"),
            vote_average: rate(raw, "vote_average"),
            genres: name_list(raw.get("genres")),
            runtime,
            content_rating: tv_content_rating(raw),
            original_language: s(raw, "original_language"),
            tmdb_id: raw.get("id").and_then(|v| v.as_i64()),
            imdb_id: opt_s(&external, "imdb_id"),
            tvdb_id: external.get("tvdb_id").and_then(|v| v.as_i64()),
            poster_path: opt_s(raw, "poster_path")
                .and_then(|p| self.image_url(&p))
                .or_else(|| self.pick_image(&images, "posters")),
            backdrop_path: opt_s(raw, "backdrop_path")
                .and_then(|p| self.image_url(&p))
                .or_else(|| self.pick_image(&images, "backdrops")),
            logo_path: self.pick_image(&images, "logos"),
            directors,
            actors,
            production_companies: name_list(raw.get("production_companies")),
            production_countries: name_list(raw.get("origin_country")),
            season_info,
            ..Default::default()
        }
    }

    /// 演职人员投影。
    fn map_credits(&self, credits: &Value) -> (Vec<Person>, Vec<Person>) {
        let mut directors = Vec::new();
        let mut actors = Vec::new();
        for crew in arr(credits, "crew") {
            if s(&crew, "job") != "Director" {
                continue;
            }
            let id = num(&crew, "id");
            directors.push(Person {
                id,
                name: s(&crew, "name"),
                department: "Directing".to_string(),
                profile: Some(format!("https://www.themoviedb.org/person/{id}")),
                ..Default::default()
            });
        }
        for cast in arr(credits, "cast") {
            let id = num(&cast, "id");
            actors.push(Person {
                id,
                name: s(&cast, "name"),
                role: s(&cast, "character"),
                thumb: opt_s(&cast, "profile_path").and_then(|p| self.image_url(&p)),
                profile: Some(format!("https://www.themoviedb.org/person/{id}")),
                department: "Acting".to_string(),
            });
        }
        (directors, actors)
    }

    /// 分集清单投影。
    fn map_episodes(&self, raw: &Value) -> Vec<EpisodeDetail> {
        let mut episodes = Vec::new();
        for item in arr(raw, "episodes") {
            let mut directors = Vec::new();
            let mut actors = Vec::new();
            for crew in arr(&item, "crew") {
                if s(&crew, "known_for_department") != "Directing" {
                    continue;
                }
                directors.push(Person {
                    id: num(&crew, "id"),
                    name: s(&crew, "name"),
                    department: "Directing".to_string(),
                    ..Default::default()
                });
            }
            for guest in arr(&item, "guest_stars") {
                if s(&guest, "known_for_department") != "Acting" {
                    continue;
                }
                actors.push(Person {
                    id: num(&guest, "id"),
                    name: s(&guest, "name"),
                    role: s(&guest, "character"),
                    thumb: opt_s(&guest, "profile_path").and_then(|p| self.image_url(&p)),
                    department: "Acting".to_string(),
                    ..Default::default()
                });
            }
            episodes.push(EpisodeDetail {
                id: item.get("id").and_then(|v| v.as_i64()),
                episode_number: num(&item, "episode_number"),
                name: s(&item, "name"),
                overview: s(&item, "overview"),
                air_date: s(&item, "air_date"),
                still_path: opt_s(&item, "still_path").and_then(|p| self.image_url(&p)),
                vote_average: rate(&item, "vote_average"),
                directors,
                actors,
            });
        }
        episodes
    }

    /// 从图片列表里挑选最佳一张。
    ///
    /// 对齐 MoviePilot `TmdbScraper.__pick_best_image_path`：按评分与票数排序取第一。
    fn pick_image(&self, images: &Value, key: &str) -> Option<String> {
        let mut best: Option<(f64, i64, String)> = None;
        for item in arr(images, key) {
            let path = match opt_s(&item, "file_path") {
                Some(p) if !p.is_empty() => p,
                _ => continue,
            };
            let score = rate(&item, "vote_average");
            let count = num(&item, "vote_count");
            let better = match &best {
                Some((s, c, _)) => (score, count) > (*s, *c),
                None => true,
            };
            if better {
                best = Some((score, count, path));
            }
        }
        best.and_then(|(_, _, path)| self.image_url(&path))
    }
}

impl Scraper for TmdbClient {
    fn source(&self) -> &'static str {
        "tmdb"
    }

    fn priority(&self) -> i32 {
        10
    }

    fn search<'a>(
        &'a self,
        keyword: &'a str,
        media_type: MediaType,
    ) -> BoxFuture<'a, Result<Vec<MediaInfo>, String>> {
        async move {
            let path = match media_type {
                MediaType::Movie => "/search/movie",
                MediaType::Tv => "/search/tv",
            };
            let extra = vec![("query", keyword.to_string())];
            let raw = self.get_json(path, &extra).await?;
            let mut out = Vec::new();
            for item in arr(&raw, "results") {
                out.push(self.map_search_item(&item, media_type));
            }
            Ok(out)
        }
        .boxed()
    }

    fn detail<'a>(
        &'a self,
        media_type: MediaType,
        id: &'a str,
    ) -> BoxFuture<'a, Result<MediaInfo, String>> {
        async move {
            match media_type {
                MediaType::Movie => {
                    let raw = self.movie_detail(id).await?;
                    Ok(self.map_movie(&raw))
                }
                MediaType::Tv => {
                    let raw = self.tv_detail(id).await?;
                    // 分集清单按需再取，避免为不需要的季逐个请求。
                    Ok(self.map_tv(&raw))
                }
            }
        }
        .boxed()
    }

    fn season_detail<'a>(
        &'a self,
        id: &'a str,
        season: i64,
    ) -> BoxFuture<'a, Result<Option<SeasonDetail>, String>> {
        async move {
            let raw = self.season_detail(id, season).await?;
            let air_date = s(&raw, "air_date");
            let poster = opt_s(&raw, "poster_path").and_then(|p| self.image_url(&p));
            let name = s(&raw, "name");
            let overview = s(&raw, "overview");
            let episodes = self.map_episodes(&raw);
            Ok(Some(SeasonDetail {
                season_number: if num(&raw, "season_number") > 0 {
                    num(&raw, "season_number")
                } else {
                    season
                },
                name,
                overview,
                air_date,
                poster_path: poster,
                episodes,
            }))
        }
        .boxed()
    }
}

/// 从日期字符串取年份。
fn year_of(date: &str) -> String {
    if date.len() >= 4 && date[..4].chars().all(|c| c.is_ascii_digit()) {
        date[..4].to_string()
    } else {
        String::new()
    }
}

/// 取数组中对象的 `name` 字段。
fn name_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match item {
                    Value::String(text) => Some(text.clone()),
                    other => opt_s(other, "name"),
                })
                .filter(|text| !text.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 电影分级：优先中国，其次美国。
fn movie_content_rating(raw: &Value) -> String {
    let mut ratings: Vec<(String, String)> = Vec::new();
    let results = raw
        .get("release_dates")
        .map(|v| arr(v, "results"))
        .unwrap_or_default();
    for item in results {
        let iso = s(&item, "iso_3166_1");
        let dates = arr(&item, "release_dates");
        let certification = dates
            .first()
            .map(|d| s(d, "certification"))
            .unwrap_or_default();
        if !iso.is_empty() && !certification.is_empty() {
            ratings.push((iso, certification));
        }
    }
    pick_rating(&ratings)
}

/// 剧集分级：优先中国，其次美国。
fn tv_content_rating(raw: &Value) -> String {
    let mut ratings: Vec<(String, String)> = Vec::new();
    let results = raw
        .get("content_ratings")
        .map(|v| arr(v, "results"))
        .unwrap_or_default();
    for item in results {
        let iso = s(&item, "iso_3166_1");
        let rating = s(&item, "rating");
        if !iso.is_empty() && !rating.is_empty() {
            ratings.push((iso, rating));
        }
    }
    pick_rating(&ratings)
}

fn pick_rating(ratings: &[(String, String)]) -> String {
    ratings
        .iter()
        .find(|(iso, _)| iso == "CN")
        .or_else(|| ratings.iter().find(|(iso, _)| iso == "US"))
        .map(|(_, rating)| rating.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_of_extracts_year() {
        assert_eq!(year_of("1999-03-31"), "1999");
        assert_eq!(year_of(""), "");
        assert_eq!(year_of("unknown"), "");
    }

    #[test]
    fn pick_rating_prefers_cn_then_us() {
        let ratings = vec![
            ("US".to_string(), "R".to_string()),
            ("CN".to_string(), "PG-13".to_string()),
        ];
        assert_eq!(pick_rating(&ratings), "PG-13");
        let only_us = vec![("US".to_string(), "R".to_string())];
        assert_eq!(pick_rating(&only_us), "R");
    }

    #[test]
    fn image_url_builds_absolute_url() {
        let client = TmdbClient::new("key", "api.themoviedb.org", "image.tmdb.org", "zh-CN");
        assert_eq!(
            client.image_url("/abc.jpg").as_deref(),
            Some("https://image.tmdb.org/t/p/original/abc.jpg")
        );
        assert_eq!(client.image_url(""), None);
        assert_eq!(
            client.image_url("https://img.example/x.jpg").as_deref(),
            Some("https://img.example/x.jpg")
        );
    }
}

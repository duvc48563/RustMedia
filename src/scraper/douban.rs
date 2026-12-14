//! 豆瓣刮削器。
//!
//! 对齐 MoviePilot `app/modules/douban/scraper.py` 的输出口径：
//! 影片标题、评分、简介、演职员与主海报/背景图。
//!
//! MoviePilot 走的是需要签名的 Frodo 接口，这里改用豆瓣公开的 JSON 接口，
//! 并复用 `global_settings.douban_cookie` 降低被限流的概率：
//! - 搜索：`/j/subject_suggest`；
//! - 详情：`/j/subject_abstract`。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::Value;

use super::{MediaInfo, MediaType, Person, Scraper};
use crate::logging::LogHub;

const SEARCH_URL: &str = "https://movie.douban.com/j/subject_suggest";
const DETAIL_URL: &str = "https://movie.douban.com/j/subject_abstract";

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn opt_s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|x| x.to_string())
}

fn arr(v: &Value, key: &str) -> Vec<Value> {
    v.get(key).and_then(|x| x.as_array()).cloned().unwrap_or_default()
}

fn rate(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

/// 豆瓣客户端。
pub struct DoubanClient {
    http: reqwest::Client,
    cookie: String,
    logs: Arc<LogHub>,
}

impl DoubanClient {
    /// 创建客户端。
    pub fn new(cookie: &str, logs: Arc<LogHub>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Symedia)")
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            cookie: cookie.trim().to_string(),
            logs,
        }
    }

    async fn request(&self, url: &str, params: &[(&str, String)]) -> Result<Value, String> {
        let mut req = self.http.get(url).query(params);
        if !self.cookie.is_empty() {
            req = req.header("Cookie", &self.cookie);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("请求 {url} 失败：{e}"))?
            .text()
            .await
            .map_err(|e| format!("读取响应失败：{e}"))?;
        serde_json::from_str(&resp).map_err(|e| format!("解析豆瓣响应失败：{e}"))
    }

    /// 从豆瓣的类型标记判断是电影还是剧集。
    fn media_type_of(raw: &Value) -> MediaType {
        let marker = s(raw, "type");
        let types: Vec<String> = arr(raw, "types").iter().map(|t| s(t, "name")).collect();
        let joined = format!("{marker} {}", types.join(" "));
        if joined.contains("剧") || joined.contains("tv") {
            return MediaType::Tv;
        }
        MediaType::Movie
    }

    /// 搜索结果投影。
    fn map_search_item(&self, raw: &Value) -> MediaInfo {
        let year = s(raw, "year");
        let media_type = Self::media_type_of(raw);
        MediaInfo {
            source: "douban".to_string(),
            media_type: Some(media_type),
            title: s(raw, "title"),
            year: year.clone(),
            release_date: year,
            overview: s(raw, "sub_title"),
            douban_id: raw.get("id").and_then(|v| v.as_i64()),
            poster_path: opt_s(raw, "img"),
            ..Default::default()
        }
    }

    /// 详情投影。
    fn map_detail(&self, raw: &Value) -> MediaInfo {
        let media_type = Self::media_type_of(raw);
        let mut directors = Vec::new();
        for item in arr(raw, "directors") {
            directors.push(Person {
                id: item.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                name: s(&item, "name"),
                profile: opt_s(&item, "url"),
                department: "Directing".to_string(),
                ..Default::default()
            });
        }
        let mut actors = Vec::new();
        for item in arr(raw, "casts") {
            actors.push(Person {
                id: item.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                name: s(&item, "name"),
                role: s(&item, "character"),
                thumb: opt_s(&item, "avatar"),
                profile: opt_s(&item, "url"),
                department: "Acting".to_string(),
            });
        }
        let genres: Vec<String> = arr(raw, "genres")
            .iter()
            .map(|g| s(g, "name"))
            .filter(|g| !g.is_empty())
            .collect();
        let year = s(raw, "year");
        let (poster, backdrop) = Self::pick_images(raw);
        MediaInfo {
            source: "douban".to_string(),
            media_type: Some(media_type),
            title: s(raw, "title"),
            original_title: s(raw, "title_original"),
            year: year.clone(),
            release_date: year,
            overview: opt_s(raw, "intro")
                .or_else(|| opt_s(raw, "summary"))
                .unwrap_or_default(),
            vote_average: rate(raw, "rating"),
            genres,
            douban_id: raw.get("id").and_then(|v| v.as_i64()),
            poster_path: poster,
            backdrop_path: backdrop,
            directors,
            actors,
            ..Default::default()
        }
    }

    /// 挑选主海报与背景图。
    ///
    /// 豆瓣详情返回的 `posters` 里第一张通常是竖版海报，
    /// `images` 里的横版图作为背景图。
    fn pick_images(raw: &Value) -> (Option<String>, Option<String>) {
        let mut poster = None;
        let mut backdrop = None;
        for item in arr(raw, "posters") {
            let url = opt_s(&item, "image").or_else(|| opt_s(&item, "cover_url"));
            if url.is_some() && poster.is_none() {
                poster = url;
            }
        }
        for item in arr(raw, "images") {
            let url = opt_s(&item, "image").or_else(|| opt_s(&item, "cover_url"));
            if url.is_some() && backdrop.is_none() {
                backdrop = url;
            }
        }
        if poster.is_none() {
            poster = opt_s(raw, "cover_url");
        }
        (poster, backdrop)
    }
}

impl Scraper for DoubanClient {
    fn source(&self) -> &'static str {
        "douban"
    }

    /// 豆瓣排在 TMDB 之后：TMDB 的分集与图片信息更完整。
    fn priority(&self) -> i32 {
        20
    }

    fn search<'a>(
        &'a self,
        keyword: &'a str,
        media_type: MediaType,
    ) -> BoxFuture<'a, Result<Vec<MediaInfo>, String>> {
        async move {
            let params = vec![("q", keyword.to_string())];
            let raw = self.request(SEARCH_URL, &params).await?;
            let mut out = Vec::new();
            for item in raw.as_array().cloned().unwrap_or_default() {
                let info = self.map_search_item(&item);
                if info.media_type != Some(media_type) {
                    continue;
                }
                out.push(info);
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
            let params = vec![("subject_id", id.to_string())];
            let raw = self.request(DETAIL_URL, &params).await?;
            let mut info = self.map_detail(&raw);
            if info.media_type.is_none() {
                info.media_type = Some(media_type);
            }
            if info.title.is_empty() {
                self.logs
                    .warn("archive.log", format!("豆瓣详情 {id} 没有标题"));
            }
            Ok(info)
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_type_detection_prefers_series() {
        let raw = serde_json::json!({"type": "tv"});
        assert_eq!(DoubanClient::media_type_of(&raw), MediaType::Tv);
        let raw = serde_json::json!({"types": [{"name": "电影"}]});
        assert_eq!(DoubanClient::media_type_of(&raw), MediaType::Movie);
        let raw = serde_json::json!({"types": [{"name": "电视剧"}]});
        assert_eq!(DoubanClient::media_type_of(&raw), MediaType::Tv);
    }

    #[test]
    fn pick_images_falls_back_to_cover() {
        let raw = serde_json::json!({"cover_url": "https://img/x.jpg"});
        let (poster, _backdrop) = DoubanClient::pick_images(&raw);
        assert_eq!(poster.as_deref(), Some("https://img/x.jpg"));
    }
}

//! 永久缓存（TMDB 信息持久化）。
//!
//! 对应原版 Symedia 的「永久缓存」页面：把刮削到的 TMDB 媒体信息落盘，
//! 归档时优先命中缓存，避免重复请求 TMDB。
//!
//! MoviePilot 侧对应 `app/chain/scraping.py` 的识别缓存；原版 Symedia 把它做成
//! 用户可管理的持久化表格（`archive_config.enable_tmdbinfo_persist` 控制是否
//! 在归档时写入）。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::config;

/// 一条缓存记录，字段名与前端「永久缓存」页面的卡片字段一致。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TmdbInfoEntry {
    #[serde(default)]
    pub tmdbid: i64,
    /// 媒体类型：`movie` / `tv`。
    #[serde(default, alias = "media_type")]
    pub media_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub year: i64,
    /// 海报地址。
    #[serde(default)]
    pub poster: String,
    #[serde(default)]
    pub overview: String,
    /// ISO 8601 时间戳，前端用 `new Date()` 解析。
    #[serde(default)]
    pub updated_at: String,
    /// 完整的刮削结果，缓存命中时直接复用，避免再请求 TMDB。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_info: Option<Value>,
}

impl TmdbInfoEntry {
    /// 前端列表项的 JSON 形态：用 `type` 而不是 `media_type`。
    pub fn to_json(&self) -> Value {
        json!({
            "tmdbid": self.tmdbid,
            "type": self.media_type,
            "title": self.title,
            "year": self.year,
            "poster": self.poster,
            "overview": self.overview,
            "updated_at": self.updated_at,
            "media_info": self.media_info,
        })
    }

    fn sort_key(&self, sort_by: &str) -> (i64, String) {
        match sort_by {
            "title" => (0, self.title.clone()),
            "year" => (self.year, String::new()),
            "media_type" | "type" => (0, self.media_type.clone()),
            _ => (0, self.updated_at.clone()),
        }
    }
}

/// 缓存文件内容。
#[derive(Default, Serialize, Deserialize)]
struct TmdbInfoFile {
    #[serde(default)]
    items: Vec<TmdbInfoEntry>,
}

/// 永久缓存存储。
pub struct TmdbInfoStore {
    path: PathBuf,
    inner: Mutex<TmdbInfoFile>,
}

impl TmdbInfoStore {
    pub fn load() -> Self {
        let dir = config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        Self::load_from(dir.join("tmdbinfo.json"))
    }

    /// 从指定文件加载，便于测试。
    pub fn load_from(path: PathBuf) -> Self {
        let inner = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<TmdbInfoFile>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            inner: Mutex::new(inner),
        }
    }

    fn save_locked(&self, data: &TmdbInfoFile) {
        if let Ok(text) = serde_json::to_string_pretty(data) {
            let _ = config::atomic_write(&self.path, text.as_bytes());
        }
    }

    /// 分页查询；`title` 非空时按标题模糊匹配。
    pub fn list(
        &self,
        title: &str,
        media_type: &str,
        page: usize,
        count: i64,
        sort_by: &str,
        sort_order: &str,
    ) -> (Vec<TmdbInfoEntry>, usize) {
        let guard = self.inner.lock().unwrap();
        let keyword = title.trim().to_lowercase();
        let mut items: Vec<TmdbInfoEntry> = guard
            .items
            .iter()
            .filter(|e| {
                if !media_type.trim().is_empty() && e.media_type != media_type.trim() {
                    return false;
                }
                if keyword.is_empty() {
                    return true;
                }
                e.title.to_lowercase().contains(&keyword)
            })
            .cloned()
            .collect();

        let ascending = sort_order.eq_ignore_ascii_case("asc");
        items.sort_by(|a, b| {
            let ka = a.sort_key(sort_by);
            let kb = b.sort_key(sort_by);
            if ascending {
                ka.cmp(&kb)
            } else {
                kb.cmp(&ka)
            }
        });

        let total = items.len();
        let count = if count <= 0 {
            total
        } else {
            count as usize
        };
        let page = page.max(1);
        let start = (page - 1) * count;
        let slice = if start >= total {
            Vec::new()
        } else {
            items
                .into_iter()
                .skip(start)
                .take(count)
                .collect::<Vec<_>>()
        };
        (slice, total)
    }

    /// 取一条记录；`media_type` 为空时不区分类型。
    pub fn get(&self, tmdbid: i64, media_type: &str) -> Option<TmdbInfoEntry> {
        let guard = self.inner.lock().unwrap();
        guard
            .items
            .iter()
            .find(|e| {
                e.tmdbid == tmdbid
                    && (media_type.trim().is_empty() || e.media_type == media_type.trim())
            })
            .cloned()
    }

    /// 按标题 + 年份找一条记录，归档时用作缓存命中。
    ///
    /// 年份只作优先条件，不作硬条件：剧集文件名里的年份常常是单集年份
    /// （`庆余年.S01E05.2023…`），和剧集本身的年份（2019）对不上。
    pub fn find_by_title(
        &self,
        title: &str,
        year: &str,
        media_type: &str,
    ) -> Option<TmdbInfoEntry> {
        let guard = self.inner.lock().unwrap();
        let want_year: i64 = year.trim().parse().unwrap_or(0);
        let candidates: Vec<&TmdbInfoEntry> = guard
            .items
            .iter()
            .filter(|e| {
                (media_type.trim().is_empty() || e.media_type == media_type.trim())
                    && e.title.eq_ignore_ascii_case(title.trim())
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }
        // 年份完全相同优先；其次取年份最接近的一条。
        if let Some(hit) = candidates.iter().find(|e| want_year != 0 && e.year == want_year) {
            return Some((*hit).clone());
        }
        let mut best = (*candidates[0]).clone();
        for entry in candidates.iter().skip(1) {
            let d_best = (best.year - want_year).abs();
            let d_cur = (entry.year - want_year).abs();
            if d_cur < d_best {
                best = (*entry).clone();
            }
        }
        Some(best)
    }

    /// 取一条记录的完整刮削结果。
    pub fn cached_media_info(
        &self,
        title: &str,
        year: &str,
        media_type: &str,
    ) -> Option<crate::scraper::MediaInfo> {
        let entry = self.find_by_title(title, year, media_type)?;
        let payload = entry.media_info?;
        crate::scraper::MediaInfo::from_cache_json(&payload)
    }

    /// 落盘一条刮削结果，同时补齐列表页需要的摘要字段。
    pub fn persist(&self, info: &crate::scraper::MediaInfo) {
        let tmdbid = match info.tmdb_id {
            Some(id) => id,
            None => return,
        };
        let media_type = info
            .media_type
            .map(|t| t.as_str().to_string())
            .unwrap_or_else(|| "movie".to_string());
        self.save(TmdbInfoEntry {
            tmdbid,
            media_type,
            title: info.title.clone(),
            year: info.year.trim().parse::<i64>().unwrap_or(0),
            poster: info.poster_path.clone().unwrap_or_default(),
            overview: info.overview.clone(),
            updated_at: String::new(),
            media_info: Some(info.to_cache_json()),
        });
    }

    /// 新增或更新一条记录。
    pub fn save(&self, entry: TmdbInfoEntry) {
        let mut guard = self.inner.lock().unwrap();
        let mut entry = entry;
        if entry.updated_at.trim().is_empty() {
            entry.updated_at = chrono::Utc::now().to_rfc3339();
        }
        match guard
            .items
            .iter_mut()
            .find(|e| e.tmdbid == entry.tmdbid && e.media_type == entry.media_type)
        {
            Some(slot) => *slot = entry,
            None => guard.items.push(entry),
        }
        self.save_locked(&guard);
    }

    /// 删除一条记录，返回是否命中。
    pub fn delete(&self, tmdbid: i64, media_type: &str) -> bool {
        let mut guard = self.inner.lock().unwrap();
        let before = guard.items.len();
        guard.items.retain(|e| {
            !(e.tmdbid == tmdbid
                && (media_type.trim().is_empty() || e.media_type == media_type.trim()))
        });
        let removed = guard.items.len() != before;
        if removed {
            self.save_locked(&guard);
        }
        removed
    }

    /// 批量删除；`items` 为 `{"tmdbid":…, "media_type":…}` 列表。
    pub fn batch_delete(&self, items: &Value) -> usize {
        let list = items.as_array().cloned().unwrap_or_default();
        let mut guard = self.inner.lock().unwrap();
        let before = guard.items.len();
        guard.items.retain(|e| {
            !list.iter().any(|item| {
                let id = item
                    .get("tmdbid")
                    .and_then(|v| {
                        v.as_i64().or_else(|| {
                            v.as_str()
                                .and_then(|s| s.trim().parse::<i64>().ok())
                        })
                    })
                    .unwrap_or(0);
                let mt = item
                    .get("media_type")
                    .or_else(|| item.get("type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                e.tmdbid == id && (mt.trim().is_empty() || e.media_type == mt.trim())
            })
        });
        let removed = before - guard.items.len();
        if removed > 0 {
            self.save_locked(&guard);
        }
        removed
    }

    /// 清空全部记录，返回清掉的条数。
    pub fn clear(&self) -> usize {
        let mut guard = self.inner.lock().unwrap();
        let removed = guard.items.len();
        guard.items.clear();
        if removed > 0 {
            self.save_locked(&guard);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("symedia-{tag}-{}", uuid::Uuid::new_v4()))
    }

    fn entry(id: i64, kind: &str, title: &str, year: i64) -> TmdbInfoEntry {
        TmdbInfoEntry {
            tmdbid: id,
            media_type: kind.to_string(),
            title: title.to_string(),
            year,
            poster: format!("https://image.tmdb.org/{id}.jpg"),
            overview: "简介".to_string(),
            // 用 id 派生的时间戳，保证排序稳定可断言。
            updated_at: format!("2026-12-{:02}T00:00:00Z", id % 28 + 1),
            media_info: None,
        }
    }

    #[test]
    fn save_and_list_roundtrip() {
        let path = temp_path("tmdbinfo");
        let store = TmdbInfoStore::load_from(path.clone());
        store.save(entry(603, "movie", "黑客帝国", 1999));
        store.save(entry(95842, "tv", "庆余年", 2019));

        let (list, total) = store.list("", "", 1, 25, "updated_at", "desc");
        assert_eq!(total, 2);
        assert_eq!(list.len(), 2);
        // 列表项的 JSON 用 `type` 字段。
        assert_eq!(list[0].to_json()["type"], "tv");

        let (movies, total) = store.list("", "movie", 1, 25, "updated_at", "desc");
        assert_eq!(total, 1);
        assert_eq!(movies[0].title, "黑客帝国");

        let (searched, total) = store.list("帝国", "", 1, 25, "updated_at", "desc");
        assert_eq!(total, 1);
        assert_eq!(searched[0].tmdbid, 603);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn delete_and_clear() {
        let path = temp_path("tmdbinfo-del");
        let store = TmdbInfoStore::load_from(path.clone());
        store.save(entry(1, "movie", "A", 2000));
        store.save(entry(2, "movie", "B", 2001));

        assert!(store.delete(1, "movie"));
        assert!(!store.delete(99, "movie"));
        assert_eq!(store.list("", "", 1, 25, "updated_at", "desc").1, 1);

        let removed = store.batch_delete(&json!([{"tmdbid": 2, "media_type": "movie"}]));
        assert_eq!(removed, 1);
        assert_eq!(store.list("", "", 1, 25, "updated_at", "desc").1, 0);

        store.save(entry(3, "tv", "C", 2002));
        assert_eq!(store.clear(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn find_by_title_hits_cache() {
        let path = temp_path("tmdbinfo-find");
        let store = TmdbInfoStore::load_from(path.clone());
        store.save(entry(603, "movie", "黑客帝国", 1999));
        assert!(store.find_by_title("黑客帝国", "1999", "movie").is_some());
        assert!(store.find_by_title("黑客帝国", "1999", "tv").is_none());
        // 年份不一致时不放弃命中：剧集文件名里的年份常是单集年份。
        assert!(store.find_by_title("黑客帝国", "2023", "movie").is_some());
        assert!(store.find_by_title("黑客帝国", "", "movie").is_some());
        assert!(store.find_by_title("黑客帝国", "1999", "movie").unwrap().year == 1999);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn find_by_title_prefers_closest_year() {
        let path = temp_path("tmdbinfo-year");
        let store = TmdbInfoStore::load_from(path.clone());
        store.save(entry(1, "tv", "庆余年", 2019));
        store.save(entry(2, "tv", "庆余年", 2024));
        assert_eq!(store.find_by_title("庆余年", "2023", "tv").unwrap().year, 2024);
        assert_eq!(store.find_by_title("庆余年", "2019", "tv").unwrap().year, 2019);
        let _ = std::fs::remove_file(&path);
    }
}

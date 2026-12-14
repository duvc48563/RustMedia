use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::config;

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct DailyCounts {
    #[serde(default)]
    pub strm: BTreeMap<String, u64>,
    #[serde(default)]
    pub symlink: BTreeMap<String, u64>,
    #[serde(default)]
    pub movie: BTreeMap<String, u64>,
    #[serde(default)]
    pub tv: BTreeMap<String, u64>,
}

/// 归档历史记录，字段名与原版 api 返回一致（原版 `status` 为布尔、`type` 为
/// movie/tv、`errmsg` 为失败原因、`files` 与 `extra_info` 为 JSON 字符串）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TransferHistoryEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default, alias = "source")]
    pub src: String,
    #[serde(default)]
    pub dest: String,
    #[serde(default)]
    pub dest_dir: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub rule_id: String,
    #[serde(rename = "type", default, alias = "media_type")]
    pub media_type: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub year: String,
    #[serde(default)]
    pub tmdbid: Option<i64>,
    #[serde(default)]
    pub imdbid: Option<String>,
    #[serde(default)]
    pub tvdbid: Option<i64>,
    #[serde(default)]
    pub doubanid: Option<i64>,
    #[serde(default)]
    pub season: i64,
    #[serde(default)]
    pub episode: i64,
    #[serde(default)]
    pub season_episode: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(
        rename = "status",
        default,
        alias = "result",
        deserialize_with = "de_history_status"
    )]
    pub status: bool,
    #[serde(default, alias = "message")]
    pub errmsg: Option<String>,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub files: String,
    #[serde(default)]
    pub file_size: i64,
    #[serde(default = "empty_object", alias = "extra_info")]
    pub extra_info: String,
}

fn empty_object() -> String {
    "{}".to_string()
}

/// 兼容旧版 stats.json 里的 `"result": "success" | "failed"` 与布尔值。
fn de_history_status<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Bool(b)) => b,
        Some(Value::String(s)) => s == "success" || s == "true" || s == "completed",
        _ => false,
    })
}

#[derive(Serialize, Deserialize, Default)]
struct StatsFile {
    #[serde(default)]
    daily: DailyCounts,
    #[serde(default)]
    history: Vec<TransferHistoryEntry>,
}

pub struct StatsStore {
    path: PathBuf,
    inner: Mutex<StatsFile>,
}

impl StatsStore {
    pub fn load() -> Self {
        let dir = config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("stats.json");
        Self::load_from(path)
    }

    /// 从指定文件加载统计数据，便于测试。
    pub fn load_from(path: PathBuf) -> Self {
        let inner = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<StatsFile>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            inner: Mutex::new(inner),
        }
    }

    fn save_locked(&self, data: &StatsFile) {
        if let Ok(text) = serde_json::to_string_pretty(data) {
            let _ = config::atomic_write(&self.path, text.as_bytes());
        }
    }

    pub fn add_sync(&self, strm: u64, symlink: u64) {
        let mut guard = self.inner.lock().unwrap();
        let day = chrono::Local::now().format("%Y-%m-%d").to_string();
        if strm > 0 {
            *guard.daily.strm.entry(day.clone()).or_insert(0) += strm;
        }
        if symlink > 0 {
            *guard.daily.symlink.entry(day).or_insert(0) += symlink;
        }
        self.save_locked(&guard);
    }

    pub fn add_archive(&self, movie: u64, tv: u64) {
        let mut guard = self.inner.lock().unwrap();
        let day = chrono::Local::now().format("%Y-%m-%d").to_string();
        if movie > 0 {
            *guard.daily.movie.entry(day.clone()).or_insert(0) += movie;
        }
        if tv > 0 {
            *guard.daily.tv.entry(day).or_insert(0) += tv;
        }
        self.save_locked(&guard);
    }

    pub fn record_history(&self, entry: TransferHistoryEntry) {
        let mut guard = self.inner.lock().unwrap();
        guard.history.insert(0, entry);
        if guard.history.len() > 5000 {
            guard.history.truncate(5000);
        }
        self.save_locked(&guard);
    }

    pub fn history(&self) -> Vec<TransferHistoryEntry> {
        self.inner.lock().unwrap().history.clone()
    }

    pub fn clear_history(&self) {
        let mut guard = self.inner.lock().unwrap();
        guard.history.clear();
        self.save_locked(&guard);
    }

    pub fn delete_history(&self, ids: &[String], delete_src: bool, delete_dest: bool) {
        let mut guard = self.inner.lock().unwrap();
        let removed: Vec<TransferHistoryEntry> = guard
            .history
            .iter()
            .filter(|e| ids.iter().any(|id| id == &e.id))
            .cloned()
            .collect();
        guard.history.retain(|e| !ids.iter().any(|id| id == &e.id));
        drop(guard);
        for e in removed {
            if delete_src && !e.src.is_empty() {
                let _ = std::fs::remove_file(&e.src);
            }
            if delete_dest && !e.dest.is_empty() {
                let _ = std::fs::remove_file(&e.dest);
            }
        }
        let guard = self.inner.lock().unwrap();
        self.save_locked(&guard);
    }

    fn series(map: &BTreeMap<String, u64>, days: u32) -> Vec<Value> {
        let today = chrono::Local::now().date_naive();
        (0..days)
            .rev()
            .map(|back| {
                let d = today - chrono::Duration::days(back as i64);
                let key = d.format("%Y-%m-%d").to_string();
                json!({"date": key, "count": map.get(&key).copied().unwrap_or(0)})
            })
            .collect()
    }

    pub fn sync_stats(&self, days: u32) -> Value {
        let guard = self.inner.lock().unwrap();
        json!({
            "strm": Self::series(&guard.daily.strm, days),
            "symlink": Self::series(&guard.daily.symlink, days)
        })
    }

    pub fn archive_stats(&self, days: u32) -> Value {
        let guard = self.inner.lock().unwrap();
        json!({
            "movie": Self::series(&guard.daily.movie, days),
            "tv": Self::series(&guard.daily.tv, days)
        })
    }
}

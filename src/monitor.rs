//! 归档监控：把「实时监控 / 定时扫描」开关真正跑起来。
//!
//! 原前端（归档刮削 → 新建任务）提供两个开关：
//!   * `switch`          —— 实时监控，源目录出现新文件立即归档
//!   * `schedule_switch` —— 定时扫描，按 `scan_interval` 秒轮询源目录
//!
//! 两者都以 `source_dir` 为扫描根目录，命中 `ignore_keywords` /
//! `ignore_suffix` / `min_filesize` 的文件会被跳过。已处理过的文件按
//! 「路径 + 大小 + 修改时间」记��，重复轮询不会重复归档。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::archive::ArchiveManager;
use crate::config::ConfigStore;
use crate::logging::LogHub;
use crate::media;

/// 轮询节拍：每 10 秒检查一次各任务是否到点。
const TICK: Duration = Duration::from_secs(10);
/// 实时监控的最小间隔。
const REALTIME_MIN_INTERVAL: Duration = Duration::from_secs(30);
/// 定时扫描的最小间隔。
const SCHEDULE_MIN_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
struct TaskState {
    /// 上次真正发起归档的时间。
    last_run: Option<Instant>,
    /// 已处理文件：路径 -> (大小, 修改时间)。
    seen: HashMap<String, (u64, u64)>,
}

pub struct Monitor {
    cfg: Arc<ConfigStore>,
    archive: ArchiveManager,
    logs: Arc<LogHub>,
    states: Mutex<HashMap<String, TaskState>>,
}

impl Monitor {
    pub fn new(cfg: Arc<ConfigStore>, archive: ArchiveManager, logs: Arc<LogHub>) -> Self {
        Self {
            cfg,
            archive,
            logs,
            states: Mutex::new(HashMap::new()),
        }
    }

    /// 启动后台监控循环。
    pub fn spawn(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                self.tick().await;
            }
        });
    }

    async fn tick(&self) {
        let tasks = self
            .cfg
            .get("transfer_list")
            .as_array()
            .cloned()
            .unwrap_or_default();
        for task in tasks {
            if let Err(e) = self.run_task(&task) {
                // 单个任务失败不影响其它任务。
                self.logs
                    .warn("archive.log", format!("监控任务执行失败：{e}"));
            }
        }
    }

    /// 处理单个归档任务，返回该任务被发起的文件数。
    pub fn run_task(&self, task: &Value) -> Result<usize, String> {
        if !task_enabled(task) {
            return Ok(0);
        }
        let source = s(task, "source_dir");
        if source.trim().is_empty() {
            return Ok(0);
        }
        let source_path = PathBuf::from(&source);
        if !source_path.is_dir() {
            return Ok(0);
        }

        let task_id = s(task, "id");
        let task_id = if task_id.trim().is_empty() {
            format!("task_{}", s(task, "name"))
        } else {
            task_id
        };

        // 到点了吗？
        let interval = scan_interval(task);
        {
            let mut states = self.states.lock().unwrap();
            let state = states.entry(task_id.clone()).or_default();
            if let Some(last) = state.last_run {
                if last.elapsed() < interval {
                    return Ok(0);
                }
            }
        }

        let candidates = collect_videos(&source_path, task);
        if candidates.is_empty() {
            return Ok(0);
        }

        // 只挑出没处理过（或已变化）的文件。
        let mut fresh: Vec<PathBuf> = Vec::new();
        {
            let mut states = self.states.lock().unwrap();
            let state = states.entry(task_id.clone()).or_default();
            for path in candidates {
                let sig = signature(&path);
                let key = path.to_string_lossy().to_string();
                if state.seen.get(&key) != Some(&sig) {
                    fresh.push(path);
                }
            }
        }
        if fresh.is_empty() {
            return Ok(0);
        }

        let mut payload = task.clone();
        if let Some(obj) = payload.as_object_mut() {
            let items: Vec<String> = fresh
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            obj.insert("items".to_string(), json!(items));
            obj.insert("source_dir".to_string(), json!(source));
            obj.insert("monitor_trigger".to_string(), json!("monitor"));
        }
        self.archive.start(payload)?;

        {
            let mut states = self.states.lock().unwrap();
            let state = states.entry(task_id).or_default();
            for path in &fresh {
                state
                    .seen
                    .insert(path.to_string_lossy().to_string(), signature(path));
            }
            state.last_run = Some(Instant::now());
        }
        Ok(fresh.len())
    }
}

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn flag(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(t)) => t == "true" || t == "1",
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

/// 实时监控或定时扫描任一开启即视为启用。
fn task_enabled(task: &Value) -> bool {
    flag(task, "switch") || flag(task, "schedule_switch")
}

/// 本轮扫描间隔：定时扫描用任务自带的 `scan_interval`，实时监控用较短间隔。
fn scan_interval(task: &Value) -> Duration {
    if flag(task, "schedule_switch") {
        let secs = task
            .get("scan_interval")
            .and_then(|v| v.as_i64())
            .unwrap_or(300)
            .max(1) as u64;
        Duration::from_secs(secs).max(SCHEDULE_MIN_INTERVAL)
    } else {
        REALTIME_MIN_INTERVAL
    }
}

fn signature(path: &Path) -> (u64, u64) {
    let meta = std::fs::metadata(path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (size, mtime)
}

/// 收集源目录下符合条件的视频文件。
fn collect_videos(source: &Path, task: &Value) -> Vec<PathBuf> {
    let keywords: Vec<String> = task
        .get("ignore_keywords")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|x| x.trim().to_ascii_lowercase())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let suffixes: Vec<String> = task
        .get("ignore_suffix")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|x| x.trim().to_ascii_lowercase())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let min_size = task
        .get("min_filesize")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .max(0) as u64
        * 1024
        * 1024;

    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
 {
        let path = entry.into_path();
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        if keywords.iter().any(|k| lower.contains(k)) {
            continue;
        }
        let ext = media::extension_with_dot(&name);
        if suffixes.iter().any(|x| *x == ext) {
            continue;
        }
        if !media::is_video(&path.to_string_lossy()) {
            continue;
        }
        if min_size > 0 {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if size < min_size {
                continue;
            }
        }
        out.push(path);
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_flags_are_read_from_both_switches() {
        let mut task = json!({});
        assert!(!task_enabled(&task));
        task["switch"] = json!(true);
        assert!(task_enabled(&task));
        task = json!({"schedule_switch": true});
        assert!(task_enabled(&task));
    }

    #[test]
    fn scan_interval_respects_schedule_setting() {
        let task = json!({"schedule_switch": true, "scan_interval": 600});
        assert_eq!(scan_interval(&task), Duration::from_secs(600));
        let realtime = json!({"switch": true});
        assert_eq!(scan_interval(&realtime), REALTIME_MIN_INTERVAL);
    }

    #[test]
    fn collect_videos_skips_ignored_names() {
        let root = std::env::temp_dir().join(format!("monitor-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Movie.2020.1080p.mkv"), b"x").unwrap();
        std::fs::write(root.join("sample.2020.1080p.mkv"), b"x").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        let task = json!({"ignore_keywords": ["sample"]});
        let files = collect_videos(&root, &task);
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("Movie.2020.1080p.mkv"));
        let _ = std::fs::remove_dir_all(&root);
    }
}

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use percent_encoding::{utf8_percent_encode, AsciiSet};
use tokio::sync::{broadcast, Semaphore};

use chrono::{Datelike, Timelike};

use crate::config::{self, ConfigStore};
use crate::logging::LogHub;
use crate::stats::StatsStore;

const PATH_SET: &AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn b(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

fn i(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(|x| x.as_i64()).unwrap_or(0)
}

/// 与原名 `_read_int_env(name, default)` 一致：空值或非法值回落默认，最小 1。
fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|v| v.max(1))
        .unwrap_or(default)
}

pub struct Progress {
    pub processed: AtomicU64,
    pub total: AtomicU64,
    pub created: AtomicU64,
}

impl Progress {
    fn new() -> Self {
        Self {
            processed: AtomicU64::new(0),
            total: AtomicU64::new(0),
            created: AtomicU64::new(0),
        }
    }
}

#[derive(Clone)]
pub struct RunningInfo {
    pub task_id: String,
    pub task_name: String,
    pub progress: Arc<Progress>,
    pub status: Arc<Mutex<String>>,
    pub started_at: String,
}

struct Inner {
    waiting: Mutex<Vec<Value>>,
    running: Mutex<Option<RunningInfo>>,
    stop: Mutex<Option<Arc<AtomicBool>>>,
    tx: broadcast::Sender<String>,
    sem: Arc<Semaphore>,
    /// 队列上限，来自 SYMEDIA_TASK_QUEUE_MAXSIZE（原 QueueManager._read_max_size，默认 1024）
    maxsize: usize,
    cfg: Arc<ConfigStore>,
    logs: Arc<LogHub>,
    stats: Arc<StatsStore>,
    last_run: Mutex<std::collections::HashMap<String, i64>>,
    /// 最近一次完成的任务，用于仪表盘 recent_tasks（原 TaskManager 的任务结果表）
    last_result: Mutex<Option<Value>>,
}

/// 原版 `TaskManager._format_time_ago`（task_manager.pyc 0x562ba50aa700:84）：
/// 天/周/月按整数向下取整，小时以上再拼分钟。
pub fn format_time_ago(seconds: i64) -> String {
    let secs = seconds.max(0);
    let days = secs / 86_400;
    let hours = secs % 86_400 / 3_600;
    let minutes = secs % 3_600 / 60;
    if days >= 30 {
        format!("{}个月前", days / 30)
    } else if days >= 7 {
        format!("{}周前", days / 7)
    } else if days >= 1 {
        format!("{}天前", days)
    } else if hours >= 1 {
        if minutes > 0 {
            format!("{}小时{}分钟前", hours, minutes)
        } else {
            format!("{}小时前", hours)
        }
    } else if minutes >= 1 {
        format!("{}分钟前", minutes)
    } else {
        format!("{}秒前", secs)
    }
}

/// 把一条任务结果转成仪表盘 `recent_tasks.*` 需要的结构。
pub fn recent_task_json(result: &Option<Value>) -> Value {
    let Some(r) = result else {
        return json!({
            "name": "", "date": "", "task_id": "",
            "status": "", "success": false, "message": ""
        });
    };
    let finished = r.get("finished_at").and_then(|v| v.as_i64()).unwrap_or(0);
    let now = chrono::Local::now().timestamp();
    let ago = if finished > 0 { now - finished } else { 0 };
    json!({
        "name": r.get("name").cloned().unwrap_or(Value::Null),
        "date": format_time_ago(ago),
        "task_id": r.get("task_id").cloned().unwrap_or(Value::Null),
        "status": r.get("status").cloned().unwrap_or(Value::Null),
        "success": r.get("success").cloned().unwrap_or(Value::Bool(false)),
        "message": r.get("message").cloned().unwrap_or(Value::Null),
    })
}

#[derive(Clone)]
pub struct SyncManager {
    inner: Arc<Inner>,
}

#[derive(Default, Debug)]
pub struct SyncOutcome {
    pub strm: u64,
    pub symlink: u64,
    pub metadata: u64,
    pub errors: u64,
    pub stopped: bool,
    pub message: String,
}

impl SyncManager {
    pub fn new(cfg: Arc<ConfigStore>, logs: Arc<LogHub>, stats: Arc<StatsStore>) -> Self {
        let (tx, _) = broadcast::channel(256);
        let me = Self {
            inner: Arc::new(Inner {
                waiting: Mutex::new(Vec::new()),
                running: Mutex::new(None),
                stop: Mutex::new(None),
                tx,
                // 原版 sync_thread 默认 1 个并发（SYMEDIA_SYNC_THREAD_MAX_WORKERS）
                sem: Arc::new(Semaphore::new(env_usize(
                    "SYMEDIA_SYNC_THREAD_MAX_WORKERS",
                    1,
                ))),
                maxsize: env_usize("SYMEDIA_TASK_QUEUE_MAXSIZE", 1024),
                cfg,
                logs,
                stats,
                last_run: Mutex::new(Default::default()),
                last_result: Mutex::new(None),
            }),
        };
        let ticker = me.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                if ticker.running_info().is_some() {
                    ticker.emit();
                }
            }
        });
        let scheduler = me.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                scheduler.check_schedules();
            }
        });
        me
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.inner.tx.subscribe()
    }

    pub fn running_info(&self) -> Option<RunningInfo> {
        self.inner.running.lock().unwrap().clone()
    }

    /// 最近一次完成的任务（供 /system/status 的 recent_tasks 使用）。
    pub fn last_result_json(&self) -> Value {
        recent_task_json(&self.inner.last_result.lock().unwrap().clone())
    }

    pub fn status_json(&self) -> Value {
        let running = self.inner.running.lock().unwrap().clone();
        let waiting = self.inner.waiting.lock().unwrap().clone();
        let running_json = running.map(|r| {
            let processed = r.progress.processed.load(Ordering::Relaxed);
            let total = r.progress.total.load(Ordering::Relaxed);
            json!({
                "task_id": r.task_id,
                "task_name": r.task_name,
                "name": r.task_name,
                "processed": processed,
                "total": total,
                "created": r.progress.created.load(Ordering::Relaxed),
                "progress": if total > 0 { (processed as f64 / total as f64 * 100.0).round() } else { 0.0 },
                "status": r.status.lock().unwrap().clone(),
                "started_at": r.started_at
            })
        });
        let waiting_json: Vec<Value> = waiting
            .iter()
            .map(|w| {
                json!({
                    "task_id": s(w, "id"),
                    "task_name": s(w, "name"),
                    "name": s(w, "name")
                })
            })
            .collect();
        json!({
            "running": running_json,
            "waiting": waiting_json,
            "total": waiting.len() + if self.inner.running.lock().unwrap().is_some() { 1 } else { 0 }
        })
    }

    pub fn emit(&self) {
        let _ = self.inner.tx.send(self.status_json().to_string());
    }

    pub fn start(&self, cfg_value: Value) -> Result<String, String> {
        let mut value = cfg_value;
        if let Some(obj) = value.as_object_mut() {
            if obj
                .get("id")
                .and_then(|v| v.as_str())
                .map(|v| v.trim().is_empty())
                .unwrap_or(true)
            {
                obj.insert(
                    "id".to_string(),
                    Value::String(uuid::Uuid::new_v4().to_string()),
                );
            }
        }
        let id = s(&value, "id");
        // 原 TaskManager.add_task：name 缺失时依次取 title、Task_{id}
        let mut name = s(&value, "name");
        if name.trim().is_empty() {
            name = s(&value, "title");
        }
        if name.trim().is_empty() {
            name = format!("Task_{id}");
        }
        if self
            .running_info()
            .map(|r| r.task_id == id)
            .unwrap_or(false)
        {
            return Err(format!("任务 '{name}' 已在运行或等待中，本次提交已跳过"));
        }
        {
            let mut waiting = self.inner.waiting.lock().unwrap();
            if waiting.iter().any(|w| s(w, "id") == id) {
                return Err(format!("任务 '{name}' 已在运行或等待中，本次提交已跳过"));
            }
            if waiting.len() >= self.inner.maxsize {
                return Err(format!("任务 '{name}' 队列已满，未入队"));
            }
            waiting.push(value.clone());
        }
        self.emit();
        let me = self.clone();
        tokio::spawn(async move {
            me.run_one(value).await;
        });
        Ok(format!("任务 '{name}' 已添加到队列"))
    }

    async fn run_one(&self, value: Value) {
        let permit = self.inner.sem.clone().acquire_owned().await;
        let Ok(_permit) = permit else { return };
        let id = s(&value, "id");
        let name = s(&value, "name");
        {
            let mut waiting = self.inner.waiting.lock().unwrap();
            waiting.retain(|w| s(w, "id") != id);
        }
        let progress = Arc::new(Progress::new());
        let status = Arc::new(Mutex::new("正在准备".to_string()));
        let stop = Arc::new(AtomicBool::new(false));
        {
            *self.inner.running.lock().unwrap() = Some(RunningInfo {
                task_id: id.clone(),
                task_name: name.clone(),
                progress: progress.clone(),
                status: status.clone(),
                started_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            });
            *self.inner.stop.lock().unwrap() = Some(stop.clone());
        }
        self.emit();
        self.inner
            .logs
            .log_task("autosymlink.log", &id, "INFO", format!("开始同步任务：{name}"));

        let result = run_sync(
            &self.inner.cfg,
            &value,
            &progress,
            &status,
            &stop,
            &self.inner.logs,
        )
        .await;

        {
            let mut running = self.inner.running.lock().unwrap();
            if running.as_ref().map(|r| r.task_id == id).unwrap_or(false) {
                *running = None;
            }
            *self.inner.stop.lock().unwrap() = None;
        }
        match &result {
            Ok(out) => {
                self.inner.stats.add_sync(out.strm, out.symlink);
                self.inner.logs.log_task(
                    "autosymlink.log",
                    &id,
                    "INFO",
                    format!(
                        "同步任务 {name} 完成：Strm {}，软链接 {}，元数据 {}，错误 {}{}",
                        out.strm,
                        out.symlink,
                        out.metadata,
                        out.errors,
                        if out.stopped { "（已停止）" } else { "" }
                    ),
                );
                if out.errors > 0 {
                    self.inner.logs.log_task(
                        "autosymlink.log",
                        &id,
                        "WARNING",
                        format!("同步任务 {name} 有 {} 个文件处理失败", out.errors),
                    );
                }
            }
            Err(e) => {
                self.inner.logs.log_task(
                    "autosymlink.log",
                    &id,
                    "ERROR",
                    format!("同步任务 {name} 失败：{e}"),
                );
            }
        }
        let finished = chrono::Local::now().timestamp();
        let record = match &result {
            Ok(out) if out.stopped => json!({
                "name": name, "task_id": id, "status": "stopped",
                "success": true, "message": "同步已停止", "finished_at": finished
            }),
            Ok(out) if out.errors > 0 => json!({
                "name": name, "task_id": id, "status": "completed",
                "success": false,
                "message": format!("同步完成，错误 {} 个", out.errors),
                "finished_at": finished
            }),
            Ok(out) => json!({
                "name": name, "task_id": id, "status": "completed",
                "success": true,
                "message": if out.message.is_empty() { "同步完成".to_string() } else { out.message.clone() },
                "finished_at": finished
            }),
            Err(e) => json!({
                "name": name, "task_id": id, "status": "failed",
                "success": false, "message": e.clone(), "finished_at": finished
            }),
        };
        *self.inner.last_result.lock().unwrap() = Some(record);
        self.emit();
        let now = chrono::Local::now().timestamp();
        self.inner
            .last_run
            .lock()
            .unwrap()
            .insert(id.clone(), now);
    }

    pub fn stop_all(&self) -> bool {
        let mut stopped = false;
        if let Some(flag) = self.inner.stop.lock().unwrap().as_ref() {
            flag.store(true, Ordering::SeqCst);
            stopped = true;
        }
        self.inner.waiting.lock().unwrap().clear();
        if stopped {
            self.inner.logs.warn("autosymlink.log", "正在停止同步任务");
        }
        self.emit();
        stopped
    }

    fn check_schedules(&self) {
        let cfg = self.inner.cfg.raw();
        let list = cfg
            .get("sync_list")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let now = chrono::Local::now();
        let minute_key = now.format("%Y-%m-%d %H:%M").to_string();
        for item in list {
            if !b(&item, "sync_scheduled") {
                continue;
            }
            let id = s(&item, "id");
            let last = self
                .inner
                .last_run
                .lock()
                .unwrap()
                .get(&id)
                .copied()
                .unwrap_or(0);
            if last > 0 && now.timestamp() - last < 60 {
                continue;
            }
            let due = schedule_due(&s(&item, "sync_time"), &now, last);
            if due {
                self.inner
                    .last_run
                    .lock()
                    .unwrap()
                    .insert(id.clone(), now.timestamp());
                self.inner.logs.info(
                    "autosymlink.log",
                    format!("定时任务触发：{} ({})", s(&item, "name"), minute_key),
                );
                let _ = self.start(item);
            }
        }
    }
}

fn schedule_due(expr: &str, now: &chrono::DateTime<chrono::Local>, last: i64) -> bool {
    let expr = expr.trim();
    if let Ok(minutes) = expr.parse::<i64>() {
        if minutes <= 0 {
            return false;
        }
        return last == 0 || now.timestamp() - last >= minutes * 60;
    }
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return false;
    }
    let minute = now.minute() as i64;
    let hour = now.hour() as i64;
    let dom = now.day() as i64;
    let month = now.month() as i64;
    let dow = now.weekday().num_days_from_sunday() as i64;
    field_matches(fields[0], minute)
        && field_matches(fields[1], hour)
        && field_matches(fields[2], dom)
        && field_matches(fields[3], month)
        && field_matches(fields[4], dow)
        && last != now.timestamp()
}

fn field_matches(field: &str, value: i64) -> bool {
    if field == "*" {
        return true;
    }
    for part in field.split(',') {
        if let Some((start, step)) = part.split_once('/') {
            let step: i64 = step.parse().unwrap_or(1);
            if step <= 0 {
                continue;
            }
            let start = if start == "*" {
                0
            } else {
                start.parse().unwrap_or(-1)
            };
            if start >= 0 && value >= start && (value - start) % step == 0 {
                return true;
            }
        } else if let Some((a, b)) = part.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<i64>(), b.parse::<i64>()) {
                if value >= a && value <= b {
                    return true;
                }
            }
        } else if let Ok(v) = part.parse::<i64>() {
            if v == value {
                return true;
            }
        }
    }
    false
}

pub fn strm_link(cfg: &Value, source_file: &str) -> String {
    let mut target = source_file.replace('\\', "/");
    let prefix = s(cfg, "strm_prefix");
    if !prefix.is_empty() && target.starts_with(&prefix) {
        target = target[prefix.len()..].to_string();
    }
    // 原版 SyncConfig.cloud_type 默认 "cd2"：未设置时同样整段百分号转义
    let cloud_type = s(cfg, "cloud_type");
    if cloud_type.is_empty() || cloud_type == "cd2" {
        target = utf8_percent_encode(&target, PATH_SET).to_string();
    }
    format!(
        "{}{}{}",
        s(cfg, "cloud_url"),
        s(cfg, "cloud_url_suffix"),
        target
    )
}

fn exts(cfg: &Value, key: &str) -> Vec<String> {
    crate::media::split_exts(&s(cfg, key))
}

fn excluded(cfg: &Value, path: &str) -> bool {
    crate::media::split_words(&s(cfg, "exclude_words"))
        .iter()
        .any(|w| path.contains(w))
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn make_symlink(src: &Path, dst: &Path) -> Result<(), String> {
    ensure_parent(dst)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        std::fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string())
    }
}

fn write_strm_at(dst: &Path, content: &str) -> Result<(), String> {
    ensure_parent(dst)?;
    std::fs::write(dst, content).map_err(|e| e.to_string())
}

struct Ctx<'a> {
    cfg: &'a Value,
    strm_ext: Vec<String>,
    symlink_ext: Vec<String>,
    metadata_ext: Vec<String>,
    force_strm: bool,
    force_symlink: bool,
    metadata_copyer: bool,
    metadata_covered: bool,
    dest_root: PathBuf,
    media_root: PathBuf,
    strm_mode: String,
    symlink_size: i64,
    progress: &'a Progress,
    stop: &'a AtomicBool,
}

async fn process_file(ctx: &Ctx<'_>, source: &Path, rel: &Path, logs: &LogHub) -> Result<(bool, bool, bool), String> {
    let ext = crate::media::extension_with_dot(&source.to_string_lossy());
    let dest = ctx.dest_root.join(rel);
    let mut did_strm = false;
    let mut did_link = false;
    let mut did_meta = false;

    if ctx.strm_ext.iter().any(|e| e == &ext) {
        let dst = dest.with_extension("strm");
        let exists = dst.exists();
        if ctx.force_strm && exists {
            let _ = std::fs::remove_file(&dst);
        }
        if ctx.force_strm || !dst.exists() {
            let content = if ctx.strm_mode == "cloud" {
                strm_link(ctx.cfg, &source.to_string_lossy())
            } else {
                source.to_string_lossy().to_string()
            };
            write_strm_at(&dst, &content)?;
            did_strm = true;
        }
        if exists {
            logs.debug("autosymlink.log", format!("Strm 已存在，跳过：{}", dst.display()));
        }
    }

    if ctx.symlink_ext.iter().any(|e| e == &ext) {
        let exists = dest.exists();
        if ctx.force_symlink && exists {
            let _ = std::fs::remove_file(&dest);
        }
        if ctx.force_symlink || !dest.exists() {
            let size_mb = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0) / (1024 * 1024);
            if ctx.symlink_size > 0 && (size_mb as i64) < ctx.symlink_size {
                ensure_parent(&dest)?;
                std::fs::copy(source, &dest).map_err(|e| e.to_string())?;
            } else {
                make_symlink(source, &dest)?;
            }
            did_link = true;
        }
    }

    if ctx.metadata_copyer && ctx.metadata_ext.iter().any(|e| e == &ext) {
        if ctx.metadata_covered || !dest.exists() {
            ensure_parent(&dest)?;
            if s(ctx.cfg, "metadata_copyer_mode") == "下载模式" && !ctx.cfg.get("cloud_url").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                let url = strm_link(ctx.cfg, &source.to_string_lossy());
                match reqwest::get(&url).await {
                    Ok(resp) if resp.status().is_success() => {
                        if let Ok(bytes) = resp.bytes().await {
                            std::fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
                            did_meta = true;
                        }
                    }
                    other => {
                        logs.debug(
                            "autosymlink.log",
                            format!("下载元数据失败 {:?}：{}", other.map(|r| r.status()), url),
                        );
                    }
                }
            } else if source.exists() {
                std::fs::copy(source, &dest).map_err(|e| e.to_string())?;
                did_meta = true;
            }
        }
    }

    ctx.progress.processed.fetch_add(1, Ordering::Relaxed);
    if did_strm || did_link || did_meta {
        ctx.progress.created.fetch_add(1, Ordering::Relaxed);
    }
    Ok((did_strm, did_link, did_meta))
}

async fn run_sync(
    store: &ConfigStore,
    cfg: &Value,
    progress: &Progress,
    status: &Mutex<String>,
    stop: &AtomicBool,
    logs: &LogHub,
) -> Result<SyncOutcome, String> {
    let media_dir = s(cfg, "media_dir");
    let symlink_dir = s(cfg, "symlink_dir");
    if media_dir.is_empty() || symlink_dir.is_empty() {
        return Err("媒体目录或链接目录为空".into());
    }
    let sync_mode = s(cfg, "sync_mode");
    let mut outcome = SyncOutcome::default();
    *status.lock().unwrap() = "正在扫描文件".to_string();

    let ctx = Ctx {
        cfg,
        strm_ext: exts(cfg, "strm_ext"),
        symlink_ext: exts(cfg, "symlink_ext"),
        metadata_ext: exts(cfg, "metadata_ext"),
        force_strm: b(cfg, "force_strm"),
        force_symlink: b(cfg, "force_symlink"),
        metadata_copyer: b(cfg, "metadata_copyer"),
        metadata_covered: b(cfg, "metadata_covered"),
        dest_root: PathBuf::from(&symlink_dir),
        media_root: PathBuf::from(&media_dir),
        strm_mode: s(cfg, "strm_mode"),
        symlink_size: i(cfg, "symlink_size"),
        progress,
        stop,
    };

    if sync_mode == "快速同步(115)" || sync_mode == "目录树同步" {
        run_tree(store, cfg, &ctx, progress, stop, logs, &mut outcome).await?;
    } else if sync_mode == "目录树同步(123)" {
        return Err("此 Rust 版本仅支持 115，123 目录树同步未启用".into());
    } else {
        run_local(&ctx, stop, logs, &mut outcome).await?;
    }

    *status.lock().unwrap() = if outcome.stopped {
        "已停止".to_string()
    } else {
        "已完成".to_string()
    };
    Ok(outcome)
}

async fn run_local(
    ctx: &Ctx<'_>,
    stop: &AtomicBool,
    logs: &LogHub,
    outcome: &mut SyncOutcome,
) -> Result<(), String> {
    if !ctx.media_root.exists() {
        return Err(format!("媒体目录不存在：{}", ctx.media_root.display()));
    }
    let entries: Vec<PathBuf> = walkdir::WalkDir::new(&ctx.media_root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();
    ctx.progress.total.store(entries.len() as u64, Ordering::Relaxed);
    for src in entries {
        if stop.load(Ordering::SeqCst) {
            outcome.stopped = true;
            break;
        }
        let Ok(rel) = src.strip_prefix(&ctx.media_root) else {
            continue;
        };
        if excluded(ctx.cfg, &src.to_string_lossy()) {
            continue;
        }
        match process_file(ctx, &src, rel, logs).await {
            Ok((a, b, c)) => {
                outcome.strm += a as u64;
                outcome.symlink += b as u64;
                outcome.metadata += c as u64;
            }
            Err(e) => {
                outcome.errors += 1;
                logs.error("autosymlink.log", format!("处理失败 {}：{e}", src.display()));
            }
        }
    }
    Ok(())
}

async fn run_tree(
    store: &ConfigStore,
    cfg: &Value,
    ctx: &Ctx<'_>,
    progress: &Progress,
    stop: &AtomicBool,
    logs: &LogHub,
    outcome: &mut SyncOutcome,
) -> Result<(), String> {
    let media_dir = s(cfg, "media_dir");
    let account_id = s(cfg, "settings_115");
    let account = config::find_115_account(&store.raw(), &account_id)
        .ok_or_else(|| "未配置 115 账号，请先在设置中填写 Cookies".to_string())?;
    let cookie = account
        .get("cookies")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if cookie.is_empty() {
        return Err("所选 115 账号没有 Cookies".into());
    }
    if account.get("status").and_then(|v| v.as_bool()) == Some(false) {
        return Err("所选 115 账号已停用".into());
    }
    let client = driver115::Client::new(&cookie);
    logs.info("autosymlink.log", format!("正在读取 115 目录：{media_dir}"));
    let root_cid = resolve_dir(&client, &media_dir).await?;
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut stack = vec![(root_cid, media_dir.trim_end_matches('/').to_string())];
    while let Some((cid, base)) = stack.pop() {
        if stop.load(Ordering::SeqCst) {
            outcome.stopped = true;
            break;
        }
        let items = driver115::driver::list_files(&client, &cid)
            .await
            .map_err(|e| format!("115 列目录失败：{e}"))?;
        for item in items {
            let path = format!("{}/{}", base, item.name);
            if item.is_dir {
                if !excluded(cfg, &path) {
                    stack.push((item.id, path));
                }
            } else {
                files.push((path, item.size));
            }
        }
    }
    progress.total.store(files.len() as u64, Ordering::Relaxed);
    let cloud_root = s(cfg, "cloud_root_path");
    let cloud_name = s(cfg, "cloud_name");
    let mount_prefix = format!(
        "{}/{}",
        cloud_root.trim_end_matches('/'),
        cloud_name.trim_matches('/')
    )
    .replace("//", "/");

    for (cloud_path, _size) in files {
        if stop.load(Ordering::SeqCst) {
            outcome.stopped = true;
            break;
        }
        if excluded(cfg, &cloud_path) {
            continue;
        }
        let rel = cloud_path
            .strip_prefix(media_dir.trim_end_matches('/'))
            .unwrap_or(&cloud_path)
            .trim_start_matches('/');
        let mount = format!("{}/{}", mount_prefix.trim_end_matches('/'), cloud_path.trim_start_matches('/'));
        let src = PathBuf::from(&mount);
        match process_file(ctx, &src, Path::new(rel), logs).await {
            Ok((a, b, c)) => {
                outcome.strm += a as u64;
                outcome.symlink += b as u64;
                outcome.metadata += c as u64;
            }
            Err(e) => {
                outcome.errors += 1;
                logs.error("autosymlink.log", format!("处理失败 {cloud_path}：{e}"));
            }
        }
    }
    Ok(())
}

async fn resolve_dir(client: &driver115::Client, path: &str) -> Result<String, String> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let mut cid = "0".to_string();
    for part in parts {
        let items = driver115::driver::list_files(client, &cid).await?;
        cid = items
            .iter()
            .find(|item| item.is_dir && item.name == part)
            .map(|item| item.id.clone())
            .ok_or_else(|| format!("115 里没有目录：{part}"))?;
    }
    Ok(cid)
}

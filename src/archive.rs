//! 归档（整理 + 刮削）引擎。
//!
//! 流程对齐 MoviePilot 的「识别 → 匹配 → 刮削 → 整理 → 元数据」链路：
//! 1. 扫描源目录，用 `crate::metaparse` 识别文件名（与 MoviePilot 的
//!    `app/domain/meta/metavideo.py` 同口径）；
//! 2. 用 `crate::scraper` 匹配 TMDB/豆瓣，补齐标题、年份与 `tmdbid`；
//! 3. 按 `media_rule_config` 的命名规则规划目标路径（`crate::media`）；
//! 4. 搬运文件（移动/复制/硬链接/软链接），并带走字幕等附属文件；
//! 5. 用 `crate::nfo` 写 NFO、下载图片；
//! 6. 清理空目录并记录归档历史。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::sync::{broadcast, Semaphore};

use crate::config::ConfigStore;
use crate::logging::LogHub;
use crate::media;
use crate::nfo::{self, ScrapeFile, ScrapeTarget};
use crate::scraper::{MediaInfo as ScrapedInfo, MediaType, ScraperHub};
use crate::stats::{StatsStore, TransferHistoryEntry};

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .map(|x| match x {
            Value::String(text) => text.clone(),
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

/// 随视频文件一起搬运的字幕后缀（对齐原版 `SUBTITLEEXT`）。
const SUBTITLE_EXTS: &[&str] = &[".srt", ".ass", ".ssa", ".sup", ".sub", ".idx"];

/// 随视频文件一起搬运的元数据后缀（对齐原版 `METADATAEXT`）。
const METADATA_EXTS: &[&str] = &[".nfo", ".jpg", ".jpeg", ".png", ".webp"];

#[derive(Clone, Default)]
pub struct ArchiveProgress {
    pub processed: u64,
    pub total: u64,
    pub ok: u64,
}

struct Inner {
    waiting: Mutex<Vec<Value>>,
    running: Mutex<Option<(String, String, Arc<Mutex<ArchiveProgress>>)>>,
    stop: Mutex<Option<Arc<AtomicBool>>>,
    sem: Arc<Semaphore>,
    tx: broadcast::Sender<String>,
    cfg: Arc<ConfigStore>,
    logs: Arc<LogHub>,
    stats: Arc<StatsStore>,
    /// 永久缓存，命中时不再请求 TMDB。
    tmdbinfo: Arc<crate::tmdbinfo::TmdbInfoStore>,
    last_message: Mutex<String>,
    /// 最近一次完成的任务，用于仪表盘 recent_tasks
    last_result: Mutex<Option<Value>>,
    /// 刮削调度器；配置变更后可以重新加载数据源。
    scrapers: Mutex<Arc<ScraperHub>>,
}

#[derive(Clone)]
pub struct ArchiveManager {
    inner: Arc<Inner>,
}

impl ArchiveManager {
    pub fn new(
        cfg: Arc<ConfigStore>,
        logs: Arc<LogHub>,
        stats: Arc<StatsStore>,
        tmdbinfo: Arc<crate::tmdbinfo::TmdbInfoStore>,
    ) -> Self {
        let (tx, _) = broadcast::channel(128);
        let scrapers = ScraperHub::from_config(&cfg, logs.clone());
        let me = Self {
            inner: Arc::new(Inner {
                waiting: Mutex::new(Vec::new()),
                running: Mutex::new(None),
                stop: Mutex::new(None),
                sem: Arc::new(Semaphore::new(1)),
                tx,
                cfg,
                logs,
                stats,
                tmdbinfo,
                last_message: Mutex::new(String::new()),
                last_result: Mutex::new(None),
                scrapers: Mutex::new(Arc::new(scrapers)),
            }),
        };
        let ticker = me.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                ticker.emit();
            }
        });
        me
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.inner.tx.subscribe()
    }

    /// 刮削调度器，供手动刮削接口使用。
    pub fn scrapers(&self) -> Arc<ScraperHub> {
        self.inner.scrapers.lock().unwrap().clone()
    }

    /// 配置变更后重新加载数据源。
    pub fn reload_scrapers(&self) {
        let mut guard = self.inner.scrapers.lock().unwrap();
        let mut hub = ScraperHub::from_config(&self.inner.cfg, self.inner.logs.clone());
        hub.reload(&self.inner.cfg);
        *guard = Arc::new(hub);
    }

    /// 刮削能力状态。
    pub fn scraper_status(&self) -> Value {
        let hub = self.scrapers();
        json!({
            "available": hub.is_available(),
            "sources": hub.sources(),
        })
    }

    /// 最近一次完成的任务（供 /system/status 的 recent_tasks 使用）。
    pub fn last_result_json(&self) -> Value {
        crate::sync::recent_task_json(&self.inner.last_result.lock().unwrap().clone())
    }

    pub fn status_json(&self) -> Value {
        let running = self.inner.running.lock().unwrap().clone();
        let waiting = self.inner.waiting.lock().unwrap().len();
        let running_json = running.map(|(id, name, progress)| {
            let p = progress.lock().unwrap().clone();
            json!({
                "task_id": id,
                "task_name": name,
                "name": name,
                "processed": p.processed,
                "total": p.total,
                "progress": if p.total > 0 { (p.processed as f64 / p.total as f64 * 100.0).round() } else { 0.0 },
                "status": self.inner.last_message.lock().unwrap().clone(),
                "created": p.ok
            })
        });
        json!({
            "running": running_json,
            "waiting": waiting,
            "total": waiting + if self.inner.running.lock().unwrap().is_some() { 1 } else { 0 }
        })
    }

    pub fn emit(&self) {
        let _ = self.inner.tx.send(self.status_json().to_string());
    }

    pub fn start(&self, task: Value) -> Result<String, String> {
        let mut task = task;
        if let Some(obj) = task.as_object_mut() {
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
        let id = s(&task, "id");
        let mut name = s(&task, "name");
        if name.trim().is_empty() {
            name = s(&task, "title");
        }
        if name.trim().is_empty() {
            name = format!("Task_{id}");
        }
        if s(&task, "source_dir").is_empty() || s(&task, "dest_dir").is_empty() {
            return Err("源目录或目标目录为空".into());
        }
        {
            let mut waiting = self.inner.waiting.lock().unwrap();
            // 原 QueueManager._read_max_size：SYMEDIA_TASK_QUEUE_MAXSIZE，默认 1024
            let maxsize = std::env::var("SYMEDIA_TASK_QUEUE_MAXSIZE")
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .map(|v| v.max(1))
                .unwrap_or(1024);
            if waiting.len() >= maxsize {
                return Err(format!("任务 '{name}' 队列已满，未入队"));
            }
            waiting.push(task.clone());
        }
        self.emit();
        let me = self.clone();
        tokio::spawn(async move {
            me.run_one(task).await;
        });
        Ok(format!("任务 '{name}' 已添加到队列"))
    }

    async fn run_one(&self, task: Value) {
        let Ok(permit) = self.inner.sem.clone().acquire_owned().await else {
            return;
        };
        let id = s(&task, "id");
        let name = s(&task, "name");
        {
            let mut waiting = self.inner.waiting.lock().unwrap();
            if let Some(pos) = waiting.iter().position(|w| s(w, "id") == id) {
                waiting.remove(pos);
            }
        }
        let progress = Arc::new(Mutex::new(ArchiveProgress::default()));
        let stop = Arc::new(AtomicBool::new(false));
        {
            *self.inner.running.lock().unwrap() =
                Some((id.clone(), name.clone(), progress.clone()));
            *self.inner.stop.lock().unwrap() = Some(stop.clone());
        }
        *self.inner.last_message.lock().unwrap() = "正在扫描".to_string();
        self.emit();
        self.inner
            .logs
            .log_task("archive.log", &id, "INFO", format!("开始归档任务：{name}"));
        let scrapers = self.scrapers();
        let result = run_archive(
            &self.inner.cfg,
            &self.inner.stats,
            &task,
            &progress,
            &stop,
            &self.inner.logs,
            &scrapers,
            &self.inner.tmdbinfo,
        )
        .await;
        {
            *self.inner.running.lock().unwrap() = None;
            *self.inner.stop.lock().unwrap() = None;
        }
        let finished = chrono::Local::now().timestamp();
        let record = match &result {
            Ok(()) => {
                let p = progress.lock().unwrap().clone();
                let (status, success, message) = if p.ok == 0 {
                    ("skipped", true, "没有需要归档的文件".to_string())
                } else {
                    ("completed", true, format!("归档完成，成功 {} 个文件", p.ok))
                };
                json!({
                    "name": name, "task_id": id, "status": status,
                    "success": success, "message": message, "finished_at": finished
                })
            }
            Err(e) => json!({
                "name": name, "task_id": id, "status": "failed",
                "success": false, "message": e.clone(), "finished_at": finished
            }),
        };
        *self.inner.last_result.lock().unwrap() = Some(record);
        match result {
            Ok(()) => {
                let p = progress.lock().unwrap().clone();
                self.inner.logs.log_task(
                    "archive.log",
                    &id,
                    "INFO",
                    format!("归档任务 {name} 完成，成功 {} 个文件", p.ok),
                );
                let _ = self.inner.tx.send(json!({"running": null}).to_string());
            }
            Err(e) => {
                self.inner.logs.log_task(
                    "archive.log",
                    &id,
                    "ERROR",
                    format!("归档任务 {name} 失败：{e}"),
                );
                *self.inner.last_message.lock().unwrap() = e;
            }
        }
        drop(permit);
        self.emit();
    }

    pub fn stop_all(&self) -> bool {
        let mut stopped = false;
        if let Some(flag) = self.inner.stop.lock().unwrap().as_ref() {
            flag.store(true, Ordering::SeqCst);
            stopped = true;
        }
        self.inner.waiting.lock().unwrap().clear();
        if stopped {
            self.inner.logs.warn("archive.log", "正在停止归档任务");
        }
        self.emit();
        stopped
    }
}

// ---------------------------------------------------------------- 任务配置

/// 元数据写入策略，对齐 MoviePilot `ScrapingPolicy`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MetadataMode {
    /// 仅在目标缺失时写入。
    MissingOnly,
    /// 始终写入。
    Overwrite,
    /// 已存在则整项跳过。
    SkipExisting,
    /// 质量升级：缺失时写入，已有内容更差时用新内容替换。
    Upgrade,
}

impl MetadataMode {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "overwrite" | "覆盖" => MetadataMode::Overwrite,
            "skip" | "skipexisting" | "跳过" => MetadataMode::SkipExisting,
            "upgrade" | "质量升级" => MetadataMode::Upgrade,
            _ => MetadataMode::MissingOnly,
        }
    }
}

/// 归档任务配置。
struct ArchiveOptions {
    source: PathBuf,
    dest: String,
    rule: Value,
    rule_id: String,
    transfer_type: String,
    min_mb: i64,
    ignore_keywords: Vec<String>,
    ignore_suffix: Vec<String>,
    metadata_mode: MetadataMode,
    download_nfo: bool,
    download_image: bool,
    /// 各类 NFO 的写入开关。
    nfo_opts: nfo::NfoOptions,
    delete_dir: bool,
    scrape: bool,
    force: bool,
    /// 刮削成功后写入永久缓存。
    persist_tmdbinfo: bool,
    /// 前端指定要归档的具体条目；为空时按源目录扫描。
    items: Vec<String>,
    /// 相似度阈值，来自 `archive_config.similarity_threshold`。
    similarity_threshold: f64,
}

impl ArchiveOptions {
    /// 解析任务配置。任务里的字段优先于 `scraping_config` 的全局默认值。
    fn from_task(store: &ConfigStore, task: &Value) -> Result<Self, String> {
        let cfg = store.raw();
        let scraping = cfg.get("scraping_config").cloned().unwrap_or(Value::Null);
        let pick_bool = |key: &str, fallback: bool| -> bool {
            task.get(key)
                .and_then(|v| v.as_bool())
                .or_else(|| scraping.get(key).and_then(|v| v.as_bool()))
                .unwrap_or(fallback)
        };
        let pick_str = |key: &str, fallback: &str| -> String {
            let value = task
                .get(key)
                .and_then(|v| v.as_str())
                .or_else(|| scraping.get(key).and_then(|v| v.as_str()))
                .unwrap_or(fallback)
                .trim()
                .to_string();
            if value.is_empty() {
                fallback.to_string()
            } else {
                value
            }
        };
        let rule_id = s(task, "rule_id");
        let rule = media::rule_for(&cfg, &rule_id);
        let similarity_threshold = cfg
            .get("archive_config")
            .and_then(|v| v.get("similarity_threshold"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.85);
        let ignore_suffix = task
            .get("ignore_suffix")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .map(|text| media::split_exts(text))
                    .flatten()
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            source: PathBuf::from(s(task, "source_dir")),
            dest: s(task, "dest_dir"),
            rule,
            rule_id,
            transfer_type: pick_str("transfer_type", "move"),
            min_mb: i(task, "min_filesize"),
            ignore_keywords: task
                .get("ignore_keywords")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str())
                        .map(|text| text.to_string())
                        .collect()
                })
                .unwrap_or_default(),
            ignore_suffix,
            metadata_mode: MetadataMode::parse(&pick_str("metadata_mode", "missingOnly")),
            download_nfo: pick_bool("download_nfo", true),
            download_image: pick_bool("download_image", true),
            nfo_opts: nfo::NfoOptions {
                movie: true,
                tvshow: pick_bool("write_tvshow_nfo", true),
                season: pick_bool("write_season_nfo", true),
                episode: pick_bool("write_episode_nfo", true),
            },
            delete_dir: task
                .get("delete_dir")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            scrape: pick_bool("scrape", true),
            force: b(task, "force"),
            persist_tmdbinfo: cfg
                .get("archive_config")
                .and_then(|v| v.get("enable_tmdbinfo_persist"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            items: task
                .get("items")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            similarity_threshold,
        })
    }

    /// 是否启用刮削：任务开启、并且至少配置了一个数据源。
    fn scrape_enabled(&self, scrapers: &ScraperHub) -> bool {
        self.scrape && scrapers.is_available()
    }
}

// ---------------------------------------------------------------- 流水线

async fn run_archive(
    store: &ConfigStore,
    stats: &StatsStore,
    task: &Value,
    progress: &Arc<Mutex<ArchiveProgress>>,
    stop: &AtomicBool,
    logs: &LogHub,
    scrapers: &ScraperHub,
    tmdbinfo: &crate::tmdbinfo::TmdbInfoStore,
) -> Result<(), String> {
    let opts = ArchiveOptions::from_task(store, task)?;
    if !opts.source.exists() {
        return Err(format!("源目录不存在：{}", opts.source.display()));
    }
    std::fs::create_dir_all(&opts.dest).map_err(|e| e.to_string())?;

    let files: Vec<PathBuf> = walkdir::WalkDir::new(&opts.source)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| media::is_video(&p.to_string_lossy()))
        .collect();
    // 前端归档弹窗可以指定具体条目；指定后只处理这些文件（目录则展开）。
    let files: Vec<PathBuf> = if opts.items.is_empty() {
        files
    } else {
        let mut picked: Vec<PathBuf> = Vec::new();
        for item in &opts.items {
            let path = Path::new(item);
            if path.is_dir() {
                for entry in walkdir::WalkDir::new(path)
                    .follow_links(false)
                    .into_iter()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().is_file())
                {
                    let p = entry.into_path();
                    if media::is_video(&p.to_string_lossy()) {
                        picked.push(p);
                    }
                }
            } else if path.is_file() && media::is_video(&path.to_string_lossy()) {
                picked.push(path.to_path_buf());
            }
        }
        picked
    };
    progress.lock().unwrap().total = files.len() as u64;
    let mut movie = 0u64;
    let mut tv = 0u64;

    let http = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Symedia)")
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    // 已经写过 NFO 的剧集根目录与季目录，避免重复写入。
    let mut scraped_roots: HashSet<String> = HashSet::new();
    let mut scraped_seasons: HashSet<String> = HashSet::new();

    for path in files {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let name = path
            .file_name()
            .map(|text| text.to_string_lossy().to_string())
            .unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        if opts
            .ignore_keywords
            .iter()
            .any(|k| !k.trim().is_empty() && lower.contains(&k.to_ascii_lowercase()))
        {
            continue;
        }
        let ext = media::extension_with_dot(&name);
        if opts.ignore_suffix.iter().any(|e| e == &ext) {
            continue;
        }
        if opts.min_mb > 0 {
            let size_mb = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) / (1024 * 1024);
            if (size_mb as i64) < opts.min_mb {
                continue;
            }
        }
        let mut info = media::parse_media(&name);
        if info.title.trim().is_empty() {
            continue;
        }

        // ---- 刮削：补齐标题、年份与 tmdbid ----
        let scraped = if opts.scrape_enabled(scrapers) {
            let media_type = if info.media_type == "tv" {
                MediaType::Tv
            } else {
                MediaType::Movie
            };
            // 永久缓存命中时直接复用，不再请求 TMDB。
            let cached = tmdbinfo.cached_media_info(
                &info.title,
                &info.year,
                media_type.as_str(),
            );
            let found = match cached {
                Some(hit) => {
                    logs.info(
                        "archive.log",
                        format!("命中永久缓存：{} ({})", info.title, hit.identity()),
                    );
                    Some(hit)
                }
                None => scrapers
                    .scrape(
                        &info.title,
                        &info.year,
                        media_type,
                        opts.similarity_threshold,
                    )
                    .await,
            };
            match found {
                Some(found) => {
                    logs.info(
                        "archive.log",
                        format!(
                            "刮削成功：{} -> {} ({})",
                            info.title,
                            found.title,
                            found.identity()
                        ),
                    );
                    // 刮削成功后写入永久缓存。
                    if opts.persist_tmdbinfo {
                        tmdbinfo.persist(&found);
                    }
                    Some(found)
                }
                None => {
                    logs.warn("archive.log", format!("未匹配到媒体信息：{}", info.title));
                    None
                }
            }
        } else {
            None
        };

        if let Some(found) = &scraped {
            info.title = found.title.clone();
            if !found.year.is_empty() {
                info.year = found.year.clone();
            }
            info.tmdbid = found.tmdbid();
            info.imdbid = found.imdb_id.clone().unwrap_or_default();
        }

        // ---- 规划目标路径 ----
        let (dest_dir, dest_file) =
            media::build_archive_destination(&opts.rule, &opts.dest, &info);
        let dest = Path::new(&dest_dir).join(&dest_file);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if dest.exists() && !opts.force {
            logs.info(
                "archive.log",
                format!("目标已存在，跳过：{}", dest.display()),
            );
            let mut p = progress.lock().unwrap();
            p.processed += 1;
            continue;
        }
        if dest.exists() && opts.force {
            let _ = std::fs::remove_file(&dest);
        }

        // ---- 搬运 ----
        let result = transfer_file(&path, &dest, &opts.transfer_type);
        match result {
            Ok(()) => {
                {
                    let mut p = progress.lock().unwrap();
                    p.ok += 1;
                }
                if info.media_type == "tv" {
                    tv += 1;
                } else {
                    movie += 1;
                }
                logs.info(
                    "archive.log",
                    format!("归档 {} -> {}", path.display(), dest.display()),
                );

                // 字幕与已有元数据跟随视频一起搬走。
                move_sidecars(&path, &dest, &opts.transfer_type);

                // ---- 刮削落盘 ----
                if let Some(found) = &scraped {
                    let mut found = found.clone();
                    let stem = Path::new(&dest_file)
                        .file_stem()
                        .map(|text| text.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if info.media_type == "tv" {
                        let season_dir = dest_dir.clone();
                        let show_root = Path::new(&dest_dir)
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|| dest_dir.clone());
                        ensure_season(scrapers, &mut found, info.season).await;
                        if scraped_roots.insert(show_root.clone()) {
                            write_scrape_files(
                                &opts,
                                &http,
                                nfo::plan_files(
                                    ScrapeTarget::Tv,
                                    &found,
                                    &show_root,
                                    "",
                                    None,
                                    None,
                                    opts.nfo_opts,
                                ),
                                logs,
                            )
                            .await;
                        }
                        if scraped_seasons.insert(season_dir.clone()) {
                            write_scrape_files(
                                &opts,
                                &http,
                                nfo::plan_files(
                                    ScrapeTarget::Season,
                                    &found,
                                    &season_dir,
                                    "",
                                    Some(info.season),
                                    None,
                                    opts.nfo_opts,
                                ),
                                logs,
                            )
                            .await;
                        }
                        write_scrape_files(
                            &opts,
                            &http,
                            nfo::plan_files(
                                ScrapeTarget::Episode,
                                &found,
                                &season_dir,
                                &stem,
                                Some(info.season),
                                Some(info.episode),
                                opts.nfo_opts,
                            ),
                            logs,
                        )
                        .await;
                    } else {
                        write_scrape_files(
                            &opts,
                            &http,
                            nfo::plan_files(
                                ScrapeTarget::Movie,
                                &found,
                                &dest_dir,
                                &stem,
                                None,
                                None,
                                opts.nfo_opts,
                            ),
                            logs,
                        )
                        .await;
                    }
                }

                stats.record_history(history_entry(
                    &opts,
                    &info,
                    &path,
                    &dest,
                    scraped.as_ref(),
                    true,
                    None,
                ));
            }
            Err(e) => {
                logs.error("archive.log", format!("归档失败 {}：{e}", path.display()));
                // 原版也会把失败记录写进历史（status=false + errmsg）
                stats.record_history(history_entry(
                    &opts,
                    &info,
                    &path,
                    Path::new(""),
                    scraped.as_ref(),
                    false,
                    Some(format!("文件转移错误: {}，{e}", path.display())),
                ));
            }
        }
        let mut p = progress.lock().unwrap();
        p.processed += 1;
    }

    if opts.delete_dir {
        remove_empty_dirs(&opts.source, logs);
    }
    if movie > 0 || tv > 0 {
        stats.add_archive(movie, tv);
    }
    Ok(())
}

/// 组装一条归档历史记录。
fn history_entry(
    opts: &ArchiveOptions,
    info: &media::MediaInfo,
    src: &Path,
    dest: &Path,
    scraped: Option<&ScrapedInfo>,
    ok: bool,
    errmsg: Option<String>,
) -> TransferHistoryEntry {
    let src_text = src.to_string_lossy().to_string();
    let dest_text = if dest.as_os_str().is_empty() {
        String::new()
    } else {
        dest.to_string_lossy().to_string()
    };
    TransferHistoryEntry {
        id: uuid::Uuid::new_v4().to_string(),
        src: src_text.clone(),
        dest: dest_text,
        dest_dir: opts.dest.clone(),
        mode: opts.transfer_type.clone(),
        rule_id: opts.rule_id.clone(),
        media_type: info.media_type.clone(),
        category: rule_category(&opts.rule, &info.media_type),
        title: info.title.clone(),
        year: info.year.clone(),
        tmdbid: scraped.and_then(|s| s.tmdb_id),
        imdbid: scraped.and_then(|s| s.imdb_id.clone()),
        tvdbid: scraped.and_then(|s| s.tvdb_id),
        doubanid: scraped.and_then(|s| s.douban_id),
        season: if info.media_type == "tv" { info.season } else { 0 },
        episode: if info.media_type == "tv" { info.episode } else { 0 },
        season_episode: if info.media_type == "tv" {
            format!("S{:02}E{:02}", info.season, info.episode)
        } else {
            String::new()
        },
        image: scraped.and_then(|s| s.poster_path.clone()),
        status: ok,
        errmsg,
        date: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        files: serde_json::to_string(&[src_text]).unwrap_or_else(|_| "[]".to_string()),
        file_size: std::fs::metadata(src).map(|m| m.len() as i64).unwrap_or(0),
        extra_info: scraped
            .map(|s| serde_json::to_string(&s.to_json()).unwrap_or_else(|_| "{}".to_string()))
            .unwrap_or_else(|| "{}".to_string()),
        ..Default::default()
    }
}

/// 按需补齐季详情（含分集清单）。
async fn ensure_season(scrapers: &ScraperHub, info: &mut ScrapedInfo, season: i64) {
    if let Some(detail) = info.season(season) {
        if !detail.episodes.is_empty() {
            return;
        }
    }
    if let Some(detail) = scrapers.season_detail(info, season).await {
        info.put_season(detail);
    }
}

/// 取规则里配置的第一个分类名称。
fn rule_category(rule: &Value, media_type: &str) -> String {
    let key = if media_type == "tv" {
        "tv_config"
    } else {
        "movie_config"
    };
    rule.get(key)
        .and_then(|c| c.get("categories"))
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .map(|v| {
            v.get("name")
                .and_then(|n| n.as_str())
                .unwrap_or_else(|| v.as_str().unwrap_or(""))
                .to_string()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- 搬运

/// 按传输方式搬运文件。
fn transfer_file(src: &Path, dest: &Path, mode: &str) -> Result<(), String> {
    match mode {
        "copy" => std::fs::copy(src, dest).map(|_| ()).map_err(|e| e.to_string()),
        "hardlink" => std::fs::hard_link(src, dest).map_err(|e| e.to_string()),
        "symlink" | "softlink" | "link" => {
            std::os::unix::fs::symlink(src, dest).map_err(|e| e.to_string())
        }
        _ => match std::fs::rename(src, dest) {
            Ok(()) => Ok(()),
            Err(_) => std::fs::copy(src, dest)
                .map(|_| ())
                .map_err(|e| e.to_string()),
        },
    }
}

/// 把同名字幕与元数据文件搬到目标目录，并按新文件名重命名。
fn move_sidecars(src: &Path, dest: &Path, mode: &str) -> Vec<PathBuf> {
    let mut moved = Vec::new();
    let Some(parent) = src.parent() else { return moved };
    let Some(stem) = src.file_stem().map(|text| text.to_string_lossy().to_string()) else {
        return moved;
    };
    let Some(dest_dir) = dest.parent() else { return moved };
    let Some(dest_stem) = dest.file_stem().map(|text| text.to_string_lossy().to_string()) else {
        return moved;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return moved;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_stem = path
            .file_stem()
            .map(|text| text.to_string_lossy().to_string())
            .unwrap_or_default();
        if file_stem != stem {
            continue;
        }
        let ext = media::extension_with_dot(&path.to_string_lossy());
        if !SUBTITLE_EXTS.contains(&ext.as_str()) && !METADATA_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let target = dest_dir.join(format!("{dest_stem}{ext}"));
        if target.exists() {
            continue;
        }
        let result = match mode {
            "copy" => std::fs::copy(&path, &target).map(|_| ()),
            "hardlink" => std::fs::hard_link(&path, &target),
            "symlink" | "softlink" | "link" => std::os::unix::fs::symlink(&path, &target),
            _ => std::fs::rename(&path, &target),
        };
        if result.is_ok() {
            moved.push(target);
        }
    }
    moved
}

/// 递归删除源目录下的空目录。
fn remove_empty_dirs(root: &Path, logs: &LogHub) {
    let mut dirs: Vec<PathBuf> = walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.into_path())
        .collect();
    // 从深到浅删除，保证父目录在子目录清空后也能被删除。
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs {
        if dir == root {
            continue;
        }
        let empty = std::fs::read_dir(&dir)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if empty && std::fs::remove_dir(&dir).is_ok() {
            logs.info(
                "archive.log",
                format!("已删除空目录：{}", dir.display()),
            );
        }
    }
}

// ---------------------------------------------------------------- 刮削落盘

/// 写入 NFO 与图片。
async fn write_scrape_files(
    opts: &ArchiveOptions,
    http: &reqwest::Client,
    files: Vec<ScrapeFile>,
    logs: &LogHub,
) {
    if files.is_empty() {
        return;
    }
    // `skipExisting` 语义：主 NFO 已存在就整项跳过。
    if opts.metadata_mode == MetadataMode::SkipExisting {
        if let Some(primary) = files.iter().find(|f| f.content.is_some()) {
            if Path::new(&primary.path).exists() {
                return;
            }
        }
    }
    for file in files {
        let path = Path::new(&file.path);
        if let Some(parent) = path.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        if let Some(content) = &file.content {
            if !opts.download_nfo {
                continue;
            }
            if path.exists() {
                match opts.metadata_mode {
                    MetadataMode::Overwrite => {}
                    MetadataMode::Upgrade => {
                        // NFO 内容有变化才算升级。
                        let same = std::fs::read_to_string(path)
                            .map(|old| old == *content)
                            .unwrap_or(false);
                        if same {
                            continue;
                        }
                    }
                    _ => continue,
                }
            }
            match std::fs::write(path, content) {
                Ok(()) => logs.info("archive.log", format!("已写入 NFO：{}", file.path)),
                Err(e) => logs.error("archive.log", format!("写入 NFO 失败 {}：{e}", file.path)),
            }
            continue;
        }
        let Some(url) = &file.url else { continue };
        if !opts.download_image {
            continue;
        }
        match download_image(http, url).await {
            Ok(bytes) => {
                if path.exists() {
                    match opts.metadata_mode {
                        MetadataMode::Overwrite => {}
                        MetadataMode::Upgrade => {
                            // 新图更大视为更高质量。
                            let old_size = std::fs::metadata(path)
                                .map(|m| m.len() as usize)
                                .unwrap_or(0);
                            if bytes.len() <= old_size {
                                continue;
                            }
                        }
                        _ => continue,
                    }
                }
                match std::fs::write(path, bytes) {
                    Ok(()) => logs.info("archive.log", format!("已下载图片：{}", file.path)),
                    Err(e) => logs
                        .error("archive.log", format!("保存图片失败 {}：{e}", file.path)),
                }
            }
            Err(e) => logs
                .error("archive.log", format!("下载图片失败 {}：{e}", file.path)),
        }
    }
}

/// 下载图片内容。
async fn download_image(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let resp = http.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 手动刮削

/// 判断目录名是否是季目录（`Season 01` / `Season 1` / `Specials`）。
fn is_season_dir(name: &str) -> Option<i64> {
    let lowered = name.trim().to_ascii_lowercase();
    if lowered == "specials" || lowered == "season specials" {
        return Some(0);
    }
    let rest = lowered.strip_prefix("season")?.trim();
    rest.parse::<i64>().ok()
}

/// 手动刮削一个条目：识别 → 刮削 → 写入 NFO 与图片。
///
/// 条目字段：
/// - `path`：要刮削的文件或目录，必填；
/// - `title` / `year`：留空时从文件名识别；
/// - `media_type`：`movie` / `tv`，留空时从文件名判断；
/// - `overwrite`：是否覆盖已存在的元数据文件。
pub async fn manual_scrape(
    scrapers: &ScraperHub,
    logs: &LogHub,
    item: &Value,
    overwrite: bool,
) -> Result<Value, String> {
    let path = s(item, "path");
    if path.trim().is_empty() {
        return Err("缺少刮削路径".to_string());
    }
    let target = Path::new(&path);
    if !target.exists() {
        return Err(format!("路径不存在：{path}"));
    }
    if !scrapers.is_available() {
        return Err("未配置 TMDB API Key 或豆瓣 Cookie，无法刮削".to_string());
    }

    let is_dir = target.is_dir();
    let name = target
        .file_name()
        .map(|text| text.to_string_lossy().to_string())
        .unwrap_or_default();
    let local = media::parse_media(&name);

    let mut title = s(item, "title");
    if title.trim().is_empty() {
        title = local.title.clone();
    }
    let mut year = s(item, "year");
    if year.trim().is_empty() {
        year = local.year.clone();
    }
    let requested = s(item, "media_type");
    let media_type = MediaType::parse(&requested).unwrap_or_else(|| {
        if local.media_type == "tv" {
            MediaType::Tv
        } else {
            MediaType::Movie
        }
    });

    let threshold = 0.85;
    let Some(mut found) = scrapers.scrape(&title, &year, media_type, threshold).await else {
        return Err(format!("未匹配到媒体信息：{title}"));
    };

    // 目标目录：文件取其所在目录，目录本身即为目标。
    let dir = if is_dir {
        path.clone()
    } else {
        target
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone())
    };
    let stem = Path::new(&name)
        .file_stem()
        .map(|text| text.to_string_lossy().to_string())
        .unwrap_or_else(|| name.clone());

    let mut files: Vec<ScrapeFile> = Vec::new();
    if media_type.is_tv() {
        files.extend(nfo::plan_files(
            ScrapeTarget::Tv,
            &found,
            &dir,
            "",
            None,
            None,
            nfo::NfoOptions::default(),
        ));
        if let Some(season) = is_season_dir(&name) {
            ensure_season(scrapers, &mut found, season).await;
            files.extend(nfo::plan_files(
                ScrapeTarget::Season,
                &found,
                &dir,
                "",
                Some(season),
                None,
                nfo::NfoOptions::default(),
            ));
        }
    } else {
        files.extend(nfo::plan_files(
            ScrapeTarget::Movie,
            &found,
            &dir,
            &stem,
            None,
            None,
            nfo::NfoOptions::default(),
        ));
    }

    let mode = if overwrite {
        MetadataMode::Overwrite
    } else {
        MetadataMode::MissingOnly
    };
    let opts = ArchiveOptions {
        source: PathBuf::from(&path),
        dest: dir.clone(),
        rule: Value::Null,
        rule_id: String::new(),
        transfer_type: "move".to_string(),
        min_mb: 0,
        ignore_keywords: Vec::new(),
        ignore_suffix: Vec::new(),
        metadata_mode: mode,
        download_nfo: true,
        download_image: true,
        nfo_opts: nfo::NfoOptions::default(),
        delete_dir: false,
        scrape: true,
        force: false,
        persist_tmdbinfo: false,
        items: Vec::new(),
        similarity_threshold: threshold,
    };
    let http = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Symedia)")
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    write_scrape_files(&opts, &http, files.clone(), logs).await;

    Ok(json!({
        "success": true,
        "message": format!("{} 刮削完成", found.title),
        "data": found.to_json(),
        "files": files
            .iter()
            .map(|f| json!({"path": f.path, "content": f.content.is_some(), "url": f.url}))
            .collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::Scraper;
    use futures_util::future::BoxFuture;
    use futures_util::FutureExt;

    #[test]
    fn metadata_mode_parses_known_values() {
        assert_eq!(MetadataMode::parse("overwrite"), MetadataMode::Overwrite);
        assert_eq!(
            MetadataMode::parse("skipExisting"),
            MetadataMode::SkipExisting
        );
        assert_eq!(
            MetadataMode::parse("missingOnly"),
            MetadataMode::MissingOnly
        );
        assert_eq!(MetadataMode::parse("skip"), MetadataMode::SkipExisting);
        assert_eq!(MetadataMode::parse("质量升级"), MetadataMode::Upgrade);
        assert_eq!(MetadataMode::parse("upgrade"), MetadataMode::Upgrade);
        assert_eq!(MetadataMode::parse("覆盖"), MetadataMode::Overwrite);
        assert_eq!(MetadataMode::parse(""), MetadataMode::MissingOnly);
    }

    #[test]
    fn sidecar_moves_follow_video_rename() {
        let dir = std::env::temp_dir().join(format!("symedia-sidecar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("Show.S01E01.1080p.mkv");
        let subtitle = dir.join("Show.S01E01.1080p.srt");
        let nfo = dir.join("Show.S01E01.1080p.nfo");
        std::fs::write(&video, b"v").unwrap();
        std::fs::write(&subtitle, b"s").unwrap();
        std::fs::write(&nfo, b"n").unwrap();
        let dest_dir = dir.join("out");
        std::fs::create_dir_all(&dest_dir).unwrap();
        let dest = dest_dir.join("Show - S01E01.mkv");
        std::fs::write(&dest, b"v").unwrap();

        let moved = move_sidecars(&video, &dest, "move");
        assert_eq!(moved.len(), 2);
        assert!(dest_dir.join("Show - S01E01.srt").exists());
        assert!(dest_dir.join("Show - S01E01.nfo").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 只返回固定结果的假数据源，用于验证整条归档链路。
    struct FakeScraper {
        info: ScrapedInfo,
    }

    impl Scraper for FakeScraper {
        fn source(&self) -> &'static str {
            "fake"
        }

        fn search<'a>(
            &'a self,
            keyword: &'a str,
            _media_type: MediaType,
        ) -> BoxFuture<'a, Result<Vec<ScrapedInfo>, String>> {
            let info = self.info.clone();
            async move {
                if info.title.contains(keyword) {
                    Ok(vec![info])
                } else {
                    Ok(Vec::new())
                }
            }
            .boxed()
        }

        fn detail<'a>(
            &'a self,
            _media_type: MediaType,
            _id: &'a str,
        ) -> BoxFuture<'a, Result<ScrapedInfo, String>> {
            let info = self.info.clone();
            async move { Ok(info) }.boxed()
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("symedia-{tag}-{}", uuid::Uuid::new_v4()))
    }

    /// 收集目录下所有文件的相对路径，便于断言目标结构。
    fn collect_files(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .to_string();
            out.push(rel);
        }
        out.sort();
        out
    }

    #[tokio::test]
    async fn archive_pipeline_moves_file_and_applies_scraped_title() {
        let root = temp_root("archive");
        let source = root.join("in");
        let dest = root.join("out");
        std::fs::create_dir_all(&source).unwrap();
        let video = source.join("黑客帝国.1999.2160p.BluRay.x265.mkv");
        std::fs::write(&video, b"video").unwrap();

        let logs = Arc::new(LogHub::new());
        let store = Arc::new(ConfigStore::load_from(root.join("home/config.yaml")).unwrap());
        let stats = Arc::new(StatsStore::load_from(root.join("stats.json")));
        let tmdbinfo = Arc::new(crate::tmdbinfo::TmdbInfoStore::load_from(root.join("tmdbinfo.json")));
        let scraped = ScrapedInfo {
            source: "fake".to_string(),
            media_type: Some(MediaType::Movie),
            title: "黑客帝国".to_string(),
            original_title: "The Matrix".to_string(),
            year: "1999".to_string(),
            release_date: "1999-03-31".to_string(),
            overview: "简介".to_string(),
            tmdb_id: Some(603),
            ..Default::default()
        };
        let scrapers = Arc::new(ScraperHub::with_scrapers(
            vec![Box::new(FakeScraper { info: scraped })],
            logs.clone(),
        ));

        let task = json!({
            "id": "t1",
            "name": "整理",
            "source_dir": source.to_string_lossy(),
            "dest_dir": dest.to_string_lossy(),
            "transfer_type": "move",
            "scrape": true,
            "download_nfo": true,
            "download_image": false,
            "delete_dir": false,
        });
        let progress = Arc::new(Mutex::new(ArchiveProgress::default()));
        let stop = AtomicBool::new(false);
        run_archive(
            &store,
            &stats,
            &task,
            &progress,
            &stop,
            &logs,
            &scrapers,
            &tmdbinfo,
        )
        .await
        .expect("归档应成功");

        assert_eq!(progress.lock().unwrap().ok, 1);
        assert!(!video.exists(), "源文件应被搬走");
        let files = collect_files(&dest);
        // 规则里的 `tmdb-{{tmdbid}}` 应该用刮削到的 TMDB 标识。
        assert!(
            files.iter().any(|f| f.contains("tmdb-603")),
            "目标目录应带上 tmdb 标识：{files:?}"
        );
        let video_rel = files
            .iter()
            .find(|f| f.ends_with(".mkv"))
            .expect("应存在搬过去的视频");
        assert!(video_rel.contains("黑客帝国 (1999)"));
        let nfo_rel = files
            .iter()
            .find(|f| f.ends_with(".nfo"))
            .expect("应写入 NFO");
        let body = std::fs::read_to_string(dest.join(nfo_rel)).unwrap();
        assert!(body.contains("<tmdbid>603</tmdbid>"));
        assert!(body.contains("<title>黑客帝国</title>"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn archive_pipeline_skips_existing_destination() {
        let root = temp_root("archive-skip");
        let source = root.join("in");
        let dest = root.join("out");
        std::fs::create_dir_all(&source).unwrap();
        let video = source.join("Movie.2020.1080p.mkv");
        std::fs::write(&video, b"video").unwrap();
        // 用与流水线相同的规则算出目标路径，保证断言对准真实产物。
        let info = media::parse_media("Movie.2020.1080p.mkv");
        let (dest_dir, dest_file) = media::build_archive_destination(
            &crate::config::default_media_rule(),
            dest.to_string_lossy().as_ref(),
            &info,
        );
        let existing = Path::new(&dest_dir).join(&dest_file);
        std::fs::create_dir_all(existing.parent().unwrap()).unwrap();
        std::fs::write(&existing, b"old").unwrap();

        let logs = Arc::new(LogHub::new());
        let store = Arc::new(ConfigStore::load_from(root.join("home/config.yaml")).unwrap());
        let stats = Arc::new(StatsStore::load_from(root.join("stats.json")));
        let tmdbinfo = Arc::new(crate::tmdbinfo::TmdbInfoStore::load_from(root.join("tmdbinfo.json")));
        let scrapers = Arc::new(ScraperHub::with_scrapers(Vec::new(), logs.clone()));

        let task = json!({
            "id": "t2",
            "name": "整理",
            "source_dir": source.to_string_lossy(),
            "dest_dir": dest.to_string_lossy(),
            "transfer_type": "move",
            "scrape": false,
            "download_nfo": false,
            "download_image": false,
            "delete_dir": false,
        });
        let progress = Arc::new(Mutex::new(ArchiveProgress::default()));
        let stop = AtomicBool::new(false);
        run_archive(
            &store,
            &stats,
            &task,
            &progress,
            &stop,
            &logs,
            &scrapers,
            &tmdbinfo,
        )
        .await
        .expect("归档应正常结束");

        assert_eq!(progress.lock().unwrap().ok, 0, "目标已存在时不应搬运");
        assert!(video.exists(), "源文件应保留");
        assert_eq!(std::fs::read(&existing).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn archive_pipeline_writes_tvshow_and_season_nfo() {
        let root = temp_root("archive-tv");
        let source = root.join("in");
        let dest = root.join("out");
        std::fs::create_dir_all(&source).unwrap();
        let video = source.join("庆余年.S01E05.2023.1080p.WEB-DL.H.264.AAC.mkv");
        std::fs::write(&video, b"video").unwrap();

        let logs = Arc::new(LogHub::new());
        let store = Arc::new(ConfigStore::load_from(root.join("home/config.yaml")).unwrap());
        let stats = Arc::new(StatsStore::load_from(root.join("stats.json")));
        let tmdbinfo = Arc::new(crate::tmdbinfo::TmdbInfoStore::load_from(root.join("tmdbinfo.json")));
        let scraped = ScrapedInfo {
            source: "fake".to_string(),
            media_type: Some(MediaType::Tv),
            title: "庆余年".to_string(),
            year: "2023".to_string(),
            release_date: "2023-01-01".to_string(),
            overview: "剧集简介".to_string(),
            tmdb_id: Some(96491),
            season_info: vec![crate::scraper::SeasonDetail {
                season_number: 1,
                name: "第一季".to_string(),
                overview: "季简介".to_string(),
                air_date: "2023-01-01".to_string(),
                poster_path: None,
                episodes: Vec::new(),
            }],
            ..Default::default()
        };
        let scrapers = Arc::new(ScraperHub::with_scrapers(
            vec![Box::new(FakeScraper { info: scraped })],
            logs.clone(),
        ));

        let task = json!({
            "id": "t3",
            "name": "整理剧集",
            "source_dir": source.to_string_lossy(),
            "dest_dir": dest.to_string_lossy(),
            "transfer_type": "move",
            "scrape": true,
            "download_nfo": true,
            "download_image": false,
            "delete_dir": false,
        });
        let progress = Arc::new(Mutex::new(ArchiveProgress::default()));
        let stop = AtomicBool::new(false);
        run_archive(
            &store,
            &stats,
            &task,
            &progress,
            &stop,
            &logs,
            &scrapers,
            &tmdbinfo,
        )
        .await
        .expect("归档应成功");

        let files = collect_files(&dest);
        assert!(
            files.iter().any(|f| f.ends_with("tvshow.nfo")),
            "剧集根目录应有 tvshow.nfo：{files:?}"
        );
        assert!(
            files.iter().any(|f| f.ends_with("season.nfo")),
            "季目录应有 season.nfo：{files:?}"
        );
        let episode_nfo = files
            .iter()
            .find(|f| f.ends_with(".nfo") && !f.ends_with("tvshow.nfo") && !f.ends_with("season.nfo"))
            .expect("应有单集 NFO");
        let body = std::fs::read_to_string(dest.join(episode_nfo)).unwrap();
        assert!(body.contains("<episodedetails>"));
        assert!(body.contains("<season>1</season>"));
        assert!(body.contains("<episode>5</episode>"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 构造一个只含 NFO 条目的写盘选项。
    fn nfo_only_opts(root: &Path, mode: MetadataMode) -> ArchiveOptions {
        ArchiveOptions {
            source: root.to_path_buf(),
            dest: root.to_string_lossy().to_string(),
            rule: Value::Null,
            rule_id: String::new(),
            transfer_type: "copy".to_string(),
            min_mb: 0,
            ignore_keywords: Vec::new(),
            ignore_suffix: Vec::new(),
            metadata_mode: mode,
            download_nfo: true,
            download_image: false,
            nfo_opts: nfo::NfoOptions::default(),
            delete_dir: false,
            scrape: true,
            force: false,
            persist_tmdbinfo: false,
            items: Vec::new(),
            similarity_threshold: 0.85,
        }
    }

    #[tokio::test]
    async fn metadata_policies_control_nfo_overwrite() {
        let root = temp_root("archive-policy");
        std::fs::create_dir_all(&root).unwrap();
        let nfo_path = root.join("movie.nfo");
        std::fs::write(&nfo_path, b"<movie>old</movie>").unwrap();
        let files = vec![ScrapeFile {
            path: nfo_path.to_string_lossy().to_string(),
            content: Some("<movie>new</movie>".to_string()),
            url: None,
        }];
        let logs = Arc::new(LogHub::new());
        let http = reqwest::Client::new();

        // 仅缺失：已有文件不覆盖。
        write_scrape_files(
            &nfo_only_opts(&root, MetadataMode::MissingOnly),
            &http,
            files.clone(),
            &logs,
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(&nfo_path).unwrap(),
            "<movie>old</movie>"
        );

        // 覆盖：始终写入。
        write_scrape_files(
            &nfo_only_opts(&root, MetadataMode::Overwrite),
            &http,
            files.clone(),
            &logs,
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(&nfo_path).unwrap(),
            "<movie>new</movie>"
        );

        // 质量升级：内容有变化才算升级。
        write_scrape_files(
            &nfo_only_opts(&root, MetadataMode::Upgrade),
            &http,
            files.clone(),
            &logs,
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(&nfo_path).unwrap(),
            "<movie>new</movie>"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

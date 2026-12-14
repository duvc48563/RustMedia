use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

/// Configuration keys that the original app stores as a list of items.
pub const LIST_CONFIGS: &[&str] = &[
    "sync_list",
    "cloud_watcher",
    "cloud_status",
    "settings_115",
    "settings_123",
    "secupload_115",
    "secupload_123",
    "emby_chasing",
    "delete_empty_folder_config",
    "emby_server",
    "emby_favourite_symlink",
    "plex_server",
    "media_rule_config",
    "telegram_subscribe_rule",
    "transfer_list",
    "favorite_directory",
    "rss_proxy",
    "fast_delete_115_dirs",
    "clean_115",
    "discover_doulist_imports",
];

pub fn is_list_config(name: &str) -> bool {
    LIST_CONFIGS.contains(&name)
}

pub fn home_dir() -> PathBuf {
    if let Ok(v) = std::env::var("SYMEDIA_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(".")
}

pub fn config_file() -> PathBuf {
    home_dir().join("config").join("config.yaml")
}

pub fn logs_dir() -> PathBuf {
    home_dir().join("logs")
}

pub fn data_dir() -> PathBuf {
    home_dir().join("data")
}

pub fn default_sync_config() -> Value {
    json!({
        "name": "任务名",
        "media_dir": "",
        "symlink_dir": "",
        "exclude_words": "",
        "sync_mode": "常规同步",
        "settings_115": "",
        "settings_123": "",
        "sync_scheduled": false,
        "sync_time": "30 2 * * *",
        "symlink_creator": false,
        "force_symlink": false,
        "force_strm": false,
        "strm_prefix": "",
        "metadata_copyer": false,
        "metadata_covered": false,
        "metadata_copyer_mode": "下载模式",
        "num_threads": 2,
        "symlink_dir_checker": false,
        "symlink_checker": false,
        "metadata_checker": false,
        "observer_enabled": false,
        "observer_mode": "事件通知",
        "observer_delay": 1,
        "observer_symlink_creator": false,
        "observer_metadata_copyer": false,
        "observer_symlink_checker": false,
        "observer_metadata_checker": false,
        "restart_observer_on_mounted": false,
        "delete_delay_confirm": true,
        "strm_mode": "cloud",
        "symlink_size": 0,
        "cloud_type": "cd2",
        "cloud_url": "",
        "cloud_url_suffix": "",
        "cloud_root_path": "",
        "cloud_name": "",
        "symlink_ext": "",
        "strm_ext": "",
        "metadata_ext": ".nfo;.jpg;jpeg;.png;.svg;.ass;.srt;.sup;.mp3;.flac;.wav;.aac",
        "id": "",
        "cloud_status_enabled": false,
        "cloud_status_group": ""
    })
}

pub fn default_transfer_task() -> Value {
    json!({
        "name": "归档任务",
        "source_dir": "",
        "dest_dir": "",
        "failed_dir": "",
        "transfer_type": "move",
        "rule_id": "",
        "download_nfo": true,
        "download_image": true,
        "metadata_mode": "missingOnly",
        "metadata_types": {},
        "min_filesize": 0,
        "switch": false,
        "schedule_switch": false,
        "watch_mode": "事件通知",
        "restart_observer_on_mounted": false,
        "scan_interval": 60,
        "ignore_keywords": [],
        "ignore_suffix": [],
        "delete_dir": true,
        "cover_mode": "normal",
        "covered": false,
        "cover_rule": "size",
        "follow_update": false,
        "category": true,
        "metadata_delete": false,
        "id": "",
        "force": false,
        "chatgpt_recognize": false,
        "extract_metadata": false,
        "force_extract_metadata": false,
        "cache_metadata": false,
        "movie_meta_weight_switch": false,
        "tv_meta_weight_switch": false,
        "movie_meta_weight_rule_id": "",
        "tv_meta_weight_rule_id": "",
        "fill_missing": false,
        "symlink_sync_switch": false,
        "symlink_sync_download_nfo": false,
        "symlink_sync_download_image": false
    })
}

pub fn default_media_rule() -> Value {
    json!({
        "name": "默认规则",
        "id": "",
        "dest_dir": "",
        "movie_enabled": false,
        "tv_enabled": false,
        "movie_config": {
            "folder_naming_rule": "{{title}} ({{year}}) {tmdb-{{tmdbid}}}",
            "file_naming_rule": "{{title}} ({{year}}) - {{videoFormat}}.{{edition}}.{{videoCodec}}.{{audioCodec}}-{{releaseGroup}}{{fileExt}}",
            "categories": []
        },
        "tv_config": {
            "folder_naming_rule": "{{title}} ({{year}}) {tmdb-{{tmdbid}}}/Season {{season}}",
            "file_naming_rule": "{{title}}.{{year}}.{{season_episode}}.第{{episode}}集.{{videoFormat}}.{{edition}}.{{videoCodec}}-{{releaseGroup}}{{fileExt}}",
            "categories": []
        }
    })
}

fn default_archive_config() -> Value {
    json!({
        "enable_word_search": false,
        "enable_similarity_match": true,
        "similarity_threshold": 0.85,
        "enable_tmdbinfo_persist": false,
        "custom_keywords": [],
        "custom_release_groups": [],
        "custom_render_words": [],
        "custom_capturing_groups": [],
        "keyword_links": [],
        "release_group_links": [],
        "render_word_links": [],
        "capturing_group_links": [],
        "custom_words_update_time": "30 2 * * *",
        "cache_expire_time": 24,
        "transfer_history_cleanup_switch": false,
        "transfer_history_cleanup_days": 30,
        "transfer_history_cleanup_cron": "0 3 * * *"
    })
}

/// 刮削（归档整理时的元数据抓取）默认配置。
///
/// 字段口径对齐 MoviePilot `app/chain/scraping.py` 的刮削策略：
/// `metadata_mode` 对应 `ScrapingPolicy`（仅缺失/覆盖/跳过），
/// `download_nfo` 与 `download_image` 对应 NFO 与图片两类元数据。
fn default_scraping_config() -> Value {
    json!({
        "enabled": true,
        "source": "",
        "metadata_mode": "missingOnly",
        "download_nfo": true,
        "download_image": true,
        "write_tvshow_nfo": true,
        "write_season_nfo": true,
        "write_episode_nfo": true,
        "image_proxy": false
    })
}

fn cover_maker_template(
    template_name: &str,
    display_name: &str,
    total_frames: u32,
    search_range: u32,
    required_images: u32,
    chinese_enabled: bool,
    english_enabled: bool,
    background_color_enabled: bool,
    font_color_enabled: bool,
    needs_background_image: bool,
    variant: &str,
    chinese_font_size: u32,
    english_font_size: u32,
) -> Value {
    json!({
        "template_name": template_name,
        "display_name": display_name,
        "total_frames": total_frames,
        "search_range": search_range,
        "required_images": required_images,
        "chinese_enabled": chinese_enabled,
        "english_enabled": english_enabled,
        "background_color_enabled": background_color_enabled,
        "font_color_enabled": font_color_enabled,
        "needs_background_image": needs_background_image,
        "variant": variant,
        "name": display_name,
        "chinese_font": "思源黑体-粗",
        "english_font": "Melete-Bold",
        "chinese_font_size": chinese_font_size,
        "english_font_size": english_font_size
    })
}

fn default_cover_maker_templates() -> Value {
    json!([
        cover_maker_template("diagonal_carousel", "斜向轮播", 230, 100, 9, true, true, true, false, false, "color", 60, 25),
        cover_maker_template("horizontal_carousel", "横向轮播", 360, 150, 5, false, false, false, false, false, "plain", 60, 25),
        cover_maker_template("background_carousel", "背景轮播", 400, 150, 7, true, true, false, true, true, "background", 60, 25),
        cover_maker_template("background_carousel_2", "背景轮播2", 400, 150, 6, true, true, false, true, true, "background", 60, 25),
        cover_maker_template("spotlight_rail", "聚光轮播", 360, 150, 10, true, true, false, false, false, "plain", 70, 20)
    ])
}

fn default_config() -> Value {
    json!({
        "global_settings": {
            "start_delay": 0,
            "debug_mode": false,
            "backup_dir": home_dir().join("backup").to_string_lossy(),
            "default_dir": "/",
            "tmdb_domain": "api.themoviedb.org",
            "tmdb_image_domain": "image.tmdb.org",
            "tmdb_api_key": "",
            "douban_cookie": "",
            "username": "admin",
            "password": "admin",
            "guest_enabled": false,
            "guest_password": "",
            "http_proxy": "",
            "public_address": "",
            "api_token": "symedia",
            "image_proxy": false
        },
        "notify_config": {
            "telegram": {
                "switch": false,
                "bot_token": "",
                "chat_id": "",
                "user_id": "",
                "admin_ids": "",
                "api_url": "https://api.telegram.org",
                "filter_words": "",
                "symlink_watcher": false,
                "sync_task": false,
                "backup_task": false,
                "telegram_subscribe": false,
                "transfer_watcher": false,
                "transfer_observer": false,
                "cloud_watcher": false,
                "cloud_status": false,
                "transfer_task": false,
                "crack_captcha": false,
                "mediaserver": false,
                "cover_maker": false,
                "dc_helper": false,
                "sec_upload": false
            },
            "wechat": {
                "switch": false,
                "corpid": "",
                "appsecret": "",
                "touser": "",
                "agentid": "",
                "access_token": null,
                "appid": null,
                "proxy_url": "https://qyapi.weixin.qq.com",
                "encoding_aeskey": null,
                "user_id": "",
                "symlink_watcher": false,
                "cloud_watcher": false,
                "sync_task": false,
                "backup_task": false,
                "telegram_subscribe": false,
                "transfer_watcher": false,
                "transfer_observer": false,
                "transfer_task": false,
                "crack_captcha": false,
                "mediaserver": false,
                "cover_maker": false,
                "filter_words": "",
                "dc_helper": false,
                "sec_upload": false
            }
        },
        "theme": "light",
        "license": "",
        "prefessor": false,
        "pain": "",
        "pain_archive": false,
        "sync_list": [],
        "transfer_list": [],
        "media_rule_config": [],
        "settings_115": [],
        "settings_123": [],
        "emby_server": [],
        "plex_server": [],
        "cloud_status": [],
        "cloud_watcher": [],
        "favorite_directory": [],
        "emby_favourite_symlink": [],
        "fast_delete_115_dirs": [],
        "clean_115": [],
        "delete_empty_folder_config": [],
        "emby_chasing": [],
        "cloud_mount_watcher": {"switch": false, "cloud_dir": "", "observer_type": "Observer"},
        "cloud_drive_transfer_refresh_dir": {"cloud_115": [], "cloud_123": [], "cloud_alipan": [], "cloud_quark": [], "cloud_189": [], "cloud_guangya": []},
        "telegram_subscribe_config": {
            "schedule_time": "*/30 * * * *",
            "search_on_add": false,
            "delete_movie_on_completed": true,
            "delete_tv_on_completed": false,
            "results_limit": {"channel_115": 1, "channel_alipan": 1, "channel_quark": 1, "channel_123": 2, "channel_189": 1, "channel_guangya": 1}
        },
        "hdhive_config": {
            "hdhive_highest_score": 20,
            "hdhive_unlock_rate_limit_per_minute": 3,
            "hdhive_userid": "",
            "hdhive_refresh_expires_at": "",
            "hdhive_accounts": [],
            "hdhive_resource_account_id": "",
            "hdhive_expiry_reminder_enabled": true,
            "hdhive_expiry_reminder_interval_hours": 6,
            "last_expiry_reminder_at": null,
            "hdhive_openapi_checkin_enabled": true,
            "hdhive_openapi_checkin_is_gambler": false,
            "hdhive_openapi_checkin_notify": true,
            "hdhive_openapi_checkin_next_run_at": "",
            "hdhive_only_official": false,
            "hdhive_pan_types_filter": "115"
        },
        "hdhive_subscribe": {
            "enable_fallback_search": false,
            "force_unlock_official": false,
            "tv_filter_keywords": null,
            "movie_filter_keywords": null,
            "only_free": false,
            "max_points": 6
        },
        "emby_delete": {"filepath_mapping": []},
        "docker_copilot_helper": {
            "enabled": true,
            "onlyonce": false,
            "host": "",
            "secret_key": "",
            "update_cron": "",
            "updatable_list": [],
            "updatable_notify": true,
            "auto_update_cron": "",
            "auto_update_list": [],
            "auto_update_notify": true,
            "manual_update_list": [],
            "container_name_mapping": "",
            "schedule_report": false,
            "delete_images": false,
            "backup_cron": "",
            "backups_notify": false,
            "interval": 10,
            "interval_limit": 6
        },
        "self_update": {"container_name": ""},
        "media_search_history": {"items": []},
        "discover_file_tags": {"tags": []},
        "discover_playback_state": {"items": []},
        "telegram_search_history": [],
        "cover_maker": default_cover_maker_templates(),
        "custom_background_color": {},
        "custom_font_color": {},
        "cover_maker_scheduled": "",
        "emby_ranking": {"movie_dirs": [], "tv_dirs": [], "library_dir": "", "filter_groups": []},
        "music_sync": {
            "netease": {
                "playlist_api": "",
                "playlist_detail_api": "",
                "lyric_api": "",
                "download_api": "",
                "url_workers": 2,
                "download_workers": 2,
                "music_quality": "lossless",
                "cookie": "",
                "sync_ids": [],
                "schedule_switch": false,
                "schedule_time": "",
                "emby_host": "",
                "emby_api_key": "",
                "library_name": "",
                "match_directories": [],
                "m3u_filepath_mapping": "",
                "match_exclude_words": "",
                "watch_source_dir": "",
                "watch_dest_dir": "",
                "watch_switch": false
            }
        },
        "secupload_115": [],
        "secupload_123": [],
        "rss_proxy": [],
        "discover_doulist_imports": [],
        "telegram_subscribe_rule": [],
        "archive_config": default_archive_config(),
        "scraping_config": default_scraping_config(),
        "cloud_drive_config": {"host": "localhost", "port": 19798, "username": "", "password": "", "api_token": "", "cloud_drive_root_dir": "", "message_listener_enabled": false, "message_listener_dir": ""},
        "helper_115": {"id": "", "share_cids": "", "offline_cids": ""},
        "helper_123": {"cookie": "", "parent_ids": ""},
        "helper_alipan": {"refresh_token": "", "parent_ids": ""},
        "helper_quark": {"cookie": "", "parent_ids": ""},
        "helper_189": {"username": "", "password": "", "parent_ids": ""},
        "helper_guangya": {"parent_ids": "根目录:0"},
        "telegram_search_channel": {},
        "telegram_search_channel_library": {},
        "mask": "",
        "custom_words": {},
        "backup": {},
        "meta_weight_rules": [],
        "app_version": env!("CARGO_PKG_VERSION")
    })
}

pub struct ConfigStore {
    path: PathBuf,
    data: RwLock<Value>,
}

impl ConfigStore {
    pub fn load() -> Result<Self, String> {
        Self::load_from(config_file())
    }

    /// 从指定文件加载配置，便于测试与自定义部署路径。
    pub fn load_from(path: PathBuf) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut data = if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            match serde_yaml::from_str::<Value>(&text) {
                Ok(v) if v.is_object() => v,
                _ => default_config(),
            }
        } else {
            default_config()
        };
        merge_defaults(&mut data, &default_config());
        let store = Self {
            path,
            data: RwLock::new(data),
        };
        store.save()?;
        Ok(store)
    }

    pub fn raw(&self) -> Value {
        self.data.read().unwrap().clone()
    }

    pub fn get(&self, name: &str) -> Value {
        self.data
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or(Value::Null)
    }

    pub fn set(&self, name: &str, value: Value) -> Result<(), String> {
        {
            let mut guard = self.data.write().unwrap();
            let obj = guard
                .as_object_mut()
                .ok_or_else(|| "config root is not an object".to_string())?;
            obj.insert(name.to_string(), value);
        }
        self.save()
    }

    pub fn save(&self) -> Result<(), String> {
        let data = self.data.read().unwrap().clone();
        let text = serde_yaml::to_string(&data).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("yaml.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn global(&self) -> Value {
        self.get("global_settings")
    }
}

fn merge_defaults(target: &mut Value, defaults: &Value) {
    match (target, defaults) {
        (Value::Object(t), Value::Object(d)) => {
            for (k, v) in d {
                match t.get_mut(k) {
                    Some(existing) => merge_defaults(existing, v),
                    None => {
                        t.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn ensure_item_id(item: &mut Value) {
    let needs = item
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);
    if needs {
        if let Some(obj) = item.as_object_mut() {
            obj.insert(
                "id".to_string(),
                Value::String(uuid::Uuid::new_v4().to_string()),
            );
        }
    }
}

pub fn normalize_settings_115(list: &mut Value) {
    if let Some(arr) = list.as_array_mut() {
        for item in arr.iter_mut() {
            ensure_item_id(item);
            if let Some(obj) = item.as_object_mut() {
                obj.entry("name".to_string())
                    .or_insert_with(|| Value::String(String::new()));
                obj.entry("cookies".to_string())
                    .or_insert_with(|| Value::String(String::new()));
                obj.entry("status".to_string())
                    .or_insert(Value::Bool(true));
            }
        }
    }
}

/// 把 `telegram_search_channel` 归一化成映射
/// `{channel_115: [频道...], channel_123: [...]}`。
///
/// 该配置的正确形态是「网盘类型 → 频道数组」的映射，前端两处消费都按
/// 这个口径写：
/// * `telegramRuleStore` 用 `Object.entries(...).map` 取频道；
/// * `telegram_search` 的频道下拉直接展开 `[...data]`。
///
/// 早期保存接口把它当列表写入，产出
/// `[{telegram_search_channel: {…}}]`，两处消费都会抛
/// `s.map is not a function` / `o.data is not iterable`。这里兼容历史上的
/// 包裹形态，保证任何存量数据读出来都是映射。
pub fn normalize_telegram_channels(raw: &Value) -> Value {
    // 正常形态：映射。单层包裹 `{telegram_search_channel: {…}}` 也解开。
    if let Some(obj) = raw.as_object() {
        if let Some(inner) = obj.get("telegram_search_channel") {
            if inner.is_object() {
                return inner.clone();
            }
        }
        return raw.clone();
    }
    // 历史形态：`[{…}]`。逐个尝试，取第一个能解出映射的元素。
    if let Some(arr) = raw.as_array() {
        for item in arr {
            let normalized = normalize_telegram_channels(item);
            if normalized.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                return normalized;
            }
        }
    }
    Value::Object(Default::default())
}

pub fn find_115_account(cfg: &Value, id_or_name: &str) -> Option<Value> {
    let list = cfg.get("settings_115")?.as_array()?;
    if id_or_name.trim().is_empty() {
        return list.first().cloned();
    }
    list.iter()
        .find(|it| {
            it.get("id").and_then(|v| v.as_str()) == Some(id_or_name)
                || it.get("name").and_then(|v| v.as_str()) == Some(id_or_name)
        })
        .cloned()
}

pub fn path_is_within(base: &Path, candidate: &Path) -> bool {
    let base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    let cand = candidate
        .canonicalize()
        .unwrap_or_else(|_| candidate.to_path_buf());
    cand.starts_with(&base)
}

pub fn atomic_write(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn json_mutex<T>(v: T) -> Mutex<T> {
    Mutex::new(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 正常形态：映射原样返回。
    #[test]
    fn normalize_telegram_channels_keeps_map() {
        let raw = json!({
            "channel_115": [{"id": "a", "name": "频道A"}],
            "channel_123": [],
        });
        let out = normalize_telegram_channels(&raw);
        assert_eq!(out, raw);
    }

    /// 历史形态：保存接口写出的 `[{telegram_search_channel: {…}}]`。
    ///
    /// 这是本次两个前端异常的根因：`Object.entries` 后对非数组值调
    /// `.map` 抛 `s.map is not a function`，展开时抛
    /// `o.data is not iterable`。
    #[test]
    fn normalize_telegram_channels_unwraps_legacy_wrapper() {
        let raw = json!([{
            "telegram_search_channel": {
                "channel_115": [{"id": "a", "name": "频道A"}],
                "channel_123": [],
            }
        }]);
        let out = normalize_telegram_channels(&raw);
        assert!(out.is_object(), "必须归一化成映射，实际：{out}");
        assert_eq!(out["channel_115"][0]["id"], "a");
    }

    /// 另一种历史形态：列表里直接放频道映射。
    #[test]
    fn normalize_telegram_channels_unwraps_list_of_maps() {
        let raw = json!([{
            "channel_115": [{"id": "b", "name": "频道B"}],
        }]);
        let out = normalize_telegram_channels(&raw);
        assert_eq!(out["channel_115"][0]["id"], "b");
    }

    /// 空值 / 空列表 / 标量都必须收敛成空映射，前端才能安全遍历。
    #[test]
    fn normalize_telegram_channels_defaults_to_empty_map() {
        for raw in [Value::Null, json!([]), json!("oops"), json!(0)] {
            let out = normalize_telegram_channels(&raw);
            assert_eq!(out, json!({}), "输入 {raw} 应归一化为空映射");
        }
    }
}

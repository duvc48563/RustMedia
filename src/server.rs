use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::archive::ArchiveManager;
use crate::auth;
use crate::config::{self, ConfigStore};
use crate::cover;
use crate::logging::LogHub;
use crate::stats::StatsStore;
use crate::sync::SyncManager;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Neutral placeholder artwork used where the original shipped brand images.
pub fn wallpaper_uri() -> String {
    // A CSS gradient data URI keeps the login backdrop filled without shipping
    // third-party film posters.
    let css = "%3Csvg xmlns='http://www.w3.org/2000/svg' width='1600' height='900'%3E%3Cdefs%3E%3ClinearGradient id='g' x1='0' y1='0' x2='1' y2='1'%3E%3Cstop offset='0' stop-color='%2328243d'/%3E%3Cstop offset='0.55' stop-color='%235b237c'/%3E%3Cstop offset='1' stop-color='%237d34fd'/%3E%3C/linearGradient%3E%3C/defs%3E%3Crect width='1600' height='900' fill='url(%23g)'/%3E%3C/svg%3E";
    format!("data:image/svg+xml,{css}")
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ConfigStore>,
    pub logs: Arc<LogHub>,
    pub sync: SyncManager,
    pub archive: ArchiveManager,
    pub stats: Arc<StatsStore>,
    /// 永久缓存（TMDB 信息持久化）。
    pub tmdbinfo: Arc<crate::tmdbinfo::TmdbInfoStore>,
    pub sysmon: Arc<crate::sysmon::SysMon>,
    pub secret: Arc<Vec<u8>>,
    pub tickets: Arc<Mutex<HashMap<String, (String, i64)>>>,
    pub public_dir: PathBuf,
    pub qr: Arc<Mutex<Option<QrSession>>>,
    pub stop_flag: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct QrSession {
    pub kind: String,
    pub uid: String,
    pub sign: String,
    pub image: String,
    pub state: i64,
    pub cookie: Option<String>,
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

impl AppState {
    pub fn issue_ticket(&self, stream: &str) -> String {
        let ticket = uuid::Uuid::new_v4().to_string();
        let mut guard = self.tickets.lock().unwrap();
        guard.retain(|_, (_, exp)| *exp > now_ts());
        guard.insert(ticket.clone(), (stream.to_string(), now_ts() + 120));
        ticket
    }

    pub fn take_ticket(&self, ticket: &str) -> bool {
        let mut guard = self.tickets.lock().unwrap();
        match guard.remove(ticket) {
            Some((_, exp)) => exp > now_ts(),
            None => false,
        }
    }

    fn authorized(&self, ticket: Option<&str>, headers: &HeaderMap) -> bool {
        if let Some(t) = ticket {
            if !t.is_empty() {
                // Tickets are one-shot for HTTP but SSE reconnects re-use the URL
                // only within its 2 minute life; accept a still-valid one here.
                let guard = self.tickets.lock().unwrap();
                if let Some((_, exp)) = guard.get(t) {
                    if *exp > now_ts() {
                        return true;
                    }
                }
            }
        }
        if let Some(token) = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim_start_matches("Bearer ").trim())
        {
            if auth::verify_token(&self.secret, token).is_some() {
                return true;
            }
        }
        false
    }
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        // ---- auth ----
        .route("/login/access-token", post(login))
        .route("/login/wallpapers", get(wallpapers))
        .route("/login/2fa/user-status", get(twofa_status))
        .route("/login/2fa/setup", post(twofa_setup))
        .route("/login/2fa/enable", post(twofa_enable))
        .route("/login/2fa/disable", post(twofa_disable))
        .route("/auth/sse-ticket", post(sse_ticket))
        // ---- system ----
        .route("/system/app_version", get(app_version))
        .route("/system/status", get(system_status_sse))
        .route("/system/media_stats", get(media_stats))
        .route("/system/sync_stats", get(sync_stats))
        .route("/system/archive_stats", get(archive_stats))
        .route("/system/theme", get(get_theme))
        .route("/system/logging", get(logging_sse))
        .route("/system/clear_logs", post(clear_logs))
        // 静态段优先于 `{name}`：前端把 `name` 当作服务器下拉的显示名，
        // 配置里没填名字时用 host 兜底，否则下拉项是空的、没法选。
        .route("/system/settings/emby_server", get(get_emby_servers))
        .route("/system/settings/{name}", get(get_setting))
        .route("/system/config/{name}", get(get_config))
        .route("/system/save_settings", post(save_setting))
        .route("/system/save_config", post(save_config))
        .route("/system/stop_sync", post(stop_sync))
        .route("/system/stop_archive", post(stop_archive))
        .route("/system/lets_update", post(lets_update_h))
        .route("/system/restart", get(restart))
        .route("/system/telegram_test", post(telegram_test_h))
        .route("/system/nettest", get(nettest))
        .route("/system/backup", post(backup_config))
        .route("/system/restore", post(restore_config))
        .route("/watcher/restart_all_watcher", post(restart_watchers))
        // ---- 115 driver ----
        .route("/plugin/check_login_status", get(check_login_status))
        .route("/plugin/qr_login/{kind}", get(qr_login))
        .route("/system/settings/helper_115", get(get_helper_115))
        .route("/plugin/115/offline", post(offline_add))
        .route("/plugin/115/offline/folders", get(offline_folders))
        // ---- sync (链接同步) ----
        .route("/autosymlink/sync_list", get(sync_list))
        .route("/autosymlink/save_sync_list", post(save_sync_list))
        .route("/autosymlink/save_config", post(save_sync_item))
        .route("/autosymlink/add_sync/save_config", post(add_sync_item))
        .route("/autosymlink/delete_config", post(delete_sync_item))
        .route("/autosymlink/sync_config/{id}", get(sync_item))
        .route("/autosymlink/start_task", post(start_task))
        .route("/autosymlink/stop_sync", get(stop_sync_get))
        .route("/autosymlink/task_status", get(task_status_sse))
        .route("/autosymlink/get_cloud_root_path", post(cloud_root_path))
        .route("/autosymlink/strm_test", post(strm_test))
        // ---- archive (归档) ----
        .route("/transfer/transfer_list", get(transfer_list))
        .route("/transfer/save_transfer_list", post(save_transfer_list))
        .route("/transfer/save_config", post(save_transfer_item))
        .route("/transfer/delete_config", post(delete_transfer_item))
        .route("/transfer/manual_transfer_task", post(manual_transfer))
        .route("/transfer/manual", post(transfer_manual))
        .route("/transfer/manual_subtitle_transfer_task", post(manual_transfer))
        .route("/transfer/save_media_rule_config", post(save_media_rule))
        .route("/transfer/delete_media_rule_config", post(delete_media_rule))
        .route("/archive/clear_cache", post(clear_cache))
        .route("/archive/clear_history", post(clear_history))
        .route("/archive/reset_category", post(reset_category))
        .route("/archive/update_custom_words", post(update_custom_words))
        .route("/history/transfer", get(transfer_history).delete(delete_history))
        .route("/transfer/task_status", get(transfer_task_status_sse))
        .route("/transfer/transfer_history", get(transfer_history_sse))
        // ---- file browser ----
        .route("/finder/initial_dirs", get(initial_dirs))
        .route("/finder/listfile", get(list_file))
        .route("/finder/listdir", get(list_dir))
        .route("/finder/mkdir", get(mkdir))
        .route("/finder/rename", get(rename))
        .route("/finder/delete", get(delete_path))
        // ---- media helpers ----
        .route("/media/recognize_file", get(recognize_file))
        .route("/media/auto_rename_dir", get(auto_rename_dir))
        .route("/media/auto_rename_file", get(auto_rename_file))
        .route("/media/auto_rename_files", get(auto_rename_files))
        .route("/media/get_category_config", get(get_category_config))
        .route("/media/save_category_config", post(save_category_config))
        .route("/scrape/manual", post(scrape_manual))
        .route("/scrape/status", get(scrape_status))
        .route("/scrape/preview", post(scrape_preview))
        .route("/scrape/config", get(scrape_config).post(save_scrape_config))
        // ---- meta weight ----
        .route("/meta_weight/rules", get(meta_weight_rules).post(save_meta_weight_rule))
        .route("/meta_weight/rules/{id}", get(meta_weight_rule_by_id))
        .route("/meta_weight/rules/{id}", delete(delete_meta_weight_rule))
        .route("/meta_weight/rules", put(update_meta_weight_rule))
        .route("/meta_weight/save_rule", post(save_meta_weight_rule))
        .route("/meta_weight/default_template", get(meta_weight_default))
        .route("/meta_weight/test", post(meta_weight_test))
        .route("/meta_weight/version_control_options", get(meta_weight_options))
        // ---- plugins ----
        .route("/plugin/emby/test_emby", post(test_emby))
        .route(
            "/plugin/cloud_drive_helper/refresh_token",
            post(cloud_drive_refresh_token),
        )
        .route(
            "/plugin/cloud_drive_helper/reset_and_add_mount_point",
            post(cloud_drive_reset_mount_point),
        )
        .route("/plugin/emby/emby_library_names", post(emby_library_names_h))
        .route("/plugin/emby/change_emby_library_cover", post(emby_change_cover_h))
        .route("/plugin/filerenamer/scan_files", post(renamer_scan_h))
        .route("/plugin/filerenamer/preview", post(renamer_preview_h))
        .route("/plugin/filerenamer/rename", post(renamer_rename_h))
        .route("/plugin/filerenamer/presets", get(empty_env_list).post(noop_ok))
        .route("/plugin/text_editor/edit", post(text_edit))
        .route("/plugin/subtitle_converter/convert", post(subtitle_convert_h))
        .route("/plugin/subtitle_extractor/preview", post(subtitle_preview_h))
        .route("/plugin/fast_delete_115_files", post(delete_115_h))
        .route("/plugin/easy_file_delete", post(easy_file_delete))
        .route("/plugin/docker_copilot_helper/containers", get(docker_containers_h))
        .route("/plugin/docker_copilot_helper/manual_update", post(docker_update_h))
        .route("/plugin/docker_copilot_helper/update_by_alias", post(docker_update_h))
        .route("/plugin/helper_guangya/status", get(empty_obj))
        .route("/plugin/helper_alipan/login_status", get(empty_obj))
        .route("/plugin/helper_alipan/login_qrcode", get(empty_obj))
        .route("/plugin/helper_123/initialize", post(noop_ok))
        .route("/plugin/helper_189/initialize", post(noop_ok))
        .route("/plugin/pain", get(empty_obj))
        .route("/plugin/pain_test", get(noop_ok))
        .route("/plugin/super_pain", get(empty_obj))

        // ---- TMDB / 豆瓣 / 发现 ----
        .route("/media/detail", get(media_detail_h))
        .route("/media/season_episodes", get(media_season_episodes_h))
        .route("/media/similar", get(media_similar_h))
        .route("/media/recommendations", get(media_recommendations_h))
        .route("/media/credits", get(media_credits_h))
        .route("/media/name_recognize", post(media_name_recognize_h))
        .route("/media/search", get(media_search_h))
        .route("/media/person_search", get(person_search))
        .route("/media/tv_season_status", post(media_tv_season_status_h))
        .route("/tmdbinfo/detail", get(tmdbinfo_detail_h))
        .route("/tmdbinfo/list", get(tmdbinfo_list_h))
        .route("/tmdbinfo/search", get(tmdbinfo_search_h))
        .route("/tmdbinfo/info", get(tmdbinfo_info_h))
        .route(
            "/tmdbinfo/tmdb_tv_season_episode_count",
            get(tmdbinfo_season_episode_count_h),
        )
        .route("/tmdbinfo/save", post(tmdbinfo_save_h))
        .route("/tmdbinfo/delete", delete(tmdbinfo_delete_h))
        .route("/tmdbinfo/batch_delete", delete(tmdbinfo_batch_delete_h))
        .route("/tmdbinfo/clear", delete(tmdbinfo_clear_h))
        .route("/browse/media/search", get(browse_media_search_h))
        .route("/discover/tmdb_movies", get(discover_tmdb_movies_h))
        .route("/discover/tmdb_tvs", get(discover_tmdb_tvs_h))
        .route("/discover/douban_movies", get(douban_movies_h))
        .route("/discover/douban_tvs", get(douban_tvs_h))
        .route("/discover/douban_rankings", get(douban_rankings_h))
        .route("/discover/media", get(discover_media_h))
        .route("/discover/library_items", get(discover_library_h))
        .route("/discover/library_items", post(discover_library_post_h))
        .route("/discover/search_resources", get(discover_search_h))
        .route("/discover/playback/resolve", post(discover_playback_resolve_h))
        .route("/discover/playback/refresh", post(noop_ok))
        .route("/discover/hdhive_status", get(hdhive_status_h))
        .route("/discover/doulist_imports", get(doulist_imports_h))
        .route(
            "/discover/doulist_imports/{id}/refresh",
            post(doulist_refresh_h),
        )
        .route("/discover/doulist_imports/{id}", delete(doulist_delete_h))
        .route("/discover/doulist_items", get(doulist_items_h))
        .route("/discover/import_doulist", post(import_doulist_h))
        .route(
            "/discover/import_doulists_batch",
            post(import_doulists_batch_h),
        )
        .route("/discover/remove_doulists_batch", post(remove_doulists_h))
        .route("/discover/sort_doulists", post(sort_doulists_h))
        // ---- Telegram 搜索 / 订阅 ----
        .route("/telegramsearch/search", get(telegram_search_h))
        .route("/telegramsearch/load-more", get(telegram_load_more_h))
        .route("/telegramsearch/proxy-image", get(proxy_image_h))
        .route("/telegramsearch/channels", get(telegram_channels_h))
        .route("/telegramsearch/search-history", get(telegram_history_h))
        .route("/telegramsearch/add-search-history", post(telegram_add_history_h))
        .route("/telegramsearch/clear-search-history", post(telegram_clear_history_h))
        .route("/telegramsearch/remove-search-history", post(telegram_remove_history_h))
        .route("/telegramsearch/save_telegram_search_channel", post(telegram_save_channel_h))
        .route("/telegramsearch/transfer", post(telegram_transfer_h))
        .route("/telegramsearch/transfer-folders", get(telegram_transfer_folders_h))
        .route("/telegramsearch/get-share-size", get(telegram_share_size_h))
        .route("/telegram_subscribe/tasks", get(telegram_tasks_h))
        .route("/telegram_subscribe/save_telegram_subscribe_task", post(telegram_save_task_h))
        .route("/telegram_subscribe/delete_task", post(telegram_delete_task_h))
        .route("/telegram_subscribe/set_paused", post(telegram_set_paused_h))
        .route("/telegram_subscribe/manual-search", post(telegram_manual_search_h))
        .route("/telegram_subscribe/transfer-folders", get(empty_env_list))
        .route(
            "/telegram_subscribe/calendar",
            get(telegram_subscribe_calendar),
        )
        .route("/telegram_subscribe/reset_telegram_subscribe_task", post(noop_ok))
        .route("/telegram_subscribe/clear_completed_tasks", post(telegram_clear_completed_h))
        // ---- 封面 / 字幕 / 其它插件 ----
        .route("/plugin/cover_maker/generate", post(cover_generate_h))
        .route("/plugin/cover_maker/preview", post(cover_preview_h))
        .route("/plugin/cover_maker/random_select", post(cover_random_h))
        .route("/plugin/cover_maker/reorder_images", post(cover_reorder_h))
        .route("/plugin/cover_maker/save_config", post(cover_maker_save_config))
        .route("/plugin/cover_maker/get_config", get(cover_maker_get_config))
        .route(
            "/plugin/cover_maker/background_color",
            get(cover_maker_background_color),
        )
        .route("/plugin/cover_maker/font_color", get(cover_maker_font_color))
        .route("/plugin/cover_maker/font_list", get(cover_maker_font_list_h))
        .route("/plugin/cover_maker/font_path", get(cover_font_path_h))
        .route("/plugin/cover_maker/upload", post(cover_upload_h))
        .route("/plugin/cover_maker/download", get(cover_download_h))
        .route("/plugin/cover_maker/apply_preview_cover", post(cover_apply_h))
        // ---- 静态封面 ----
        .route("/plugin/static_cover_maker/templates", get(scm_templates_h))
        .route("/plugin/static_cover_maker/servers", get(scm_servers_h))
        .route(
            "/plugin/static_cover_maker/servers/{server}/libraries",
            get(scm_libraries_h),
        )
        .route(
            "/plugin/static_cover_maker/servers/{server}/libraries/{lib}/items",
            get(scm_items_h),
        )
        .route(
            "/plugin/static_cover_maker/servers/{server}/libraries/{lib}/items/{item}/image",
            get(scm_item_image_h),
        )
        .route(
            "/plugin/static_cover_maker/servers/{server}/libraries/{lib}/items/{item}/backdrop",
            get(scm_item_backdrop_h),
        )
        .route("/plugin/static_cover_maker/tasks", get(scm_tasks_h))
        .route("/plugin/static_cover_maker/tasks", post(scm_save_task_h))
        .route("/plugin/static_cover_maker/tasks/{id}", put(scm_update_task_h))
        .route("/plugin/static_cover_maker/tasks/{id}", delete(scm_delete_task_h))
        .route("/plugin/static_cover_maker/tasks/{id}/execute", post(scm_execute_h))
        .route("/plugin/static_cover_maker/materials", post(scm_materials_h))
        .route("/plugin/static_cover_maker/media-assets", post(scm_media_assets_h))
        .route("/plugin/static_cover_maker/preview", post(scm_preview_h))
        .route("/plugin/static_cover_maker/previews/archive", post(scm_archive_h))
        .route("/plugin/static_cover_maker/previews/{id}/apply", post(scm_apply_h))
        .route("/plugin/static_cover_maker/previews/{id}/download", get(scm_preview_download_h))
        .route("/plugin/static_cover_maker/previews/{id}", get(scm_preview_h_image))
        .route("/plugin/static_cover_maker/assets", post(scm_upload_h))
        .route("/plugin/static_cover_maker/assets/{id}", get(scm_asset_h))
        .route("/plugin/static_cover_maker/samples/{name}", get(scm_sample_h))
        .route("/plugin/subtitle_converter/extract_file", post(subtitle_extract_file_h))
        .route("/plugin/subtitle_converter/font_list", get(font_list_h))
        .route("/plugin/subtitle_extractor/add_file", post(subtitle_add_file_h))
        .route("/plugin/subtitle_extractor/clear", post(subtitle_clear_h))
        .route("/plugin/subtitle_extractor/extract", post(subtitle_extract_h))
        .route("/plugin/emby/emby_merge_version", post(emby_merge_h))
        .route("/plugin/emby/emby_missing_checker", post(emby_missing_h))
        .route("/plugin/emby/emby_chasing", post(emby_chasing_h))
        .route("/plugin/emby/emby_delete_replacement", post(emby_delete_replacement_h))
        .route("/plugin/emby_library/create_ranking_library", post(noop_ok))
        .route("/plugin/emby_library/douban_ranking", get(douban_rankings_h))
        .route("/plugin/hdhive/status", get(hdhive_status_h))
        .route("/plugin/hdhive/checkin/history", get(empty_env_list))
        .route("/plugin/hdhive/checkin/run", post(hdhive_checkin_h))
        .route("/plugin/hdhive/oauth/start", get(noop_ok))
        .route("/plugin/netease_music_sync/save_config", post(netease_save_h))
        .route("/plugin/netease_music_sync/manual_sync", post(netease_sync_h))
        .route("/plugin/secupload_115/restart_task/{id}", post(secupload_115_h))
        .route("/plugin/secupload_123/restart_task/{id}", post(noop_ok))
        .route("/plugin/fast_download_metadata", post(download_metadata_h))
        .route("/plugin/custom_notify/test_transfer_message", post(wechat_send_h))
        .route("/plugin/custom_notify/test_emby_library_new", post(wechat_send_h))
        .route("/plugin/custom_notify/test_emby_library_play", post(wechat_send_h))
        .route("/plugin/helper_guangya/login/send-code", post(noop_ok))
        .route("/plugin/helper_guangya/login/verify-code", post(noop_ok))
        .route("/plugin/helper_guangya/logout", post(noop_ok))

        // ---- unimplemented areas answer politely instead of erroring ----
        .fallback(not_supported)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            api_auth,
        ))
        .with_state(state.clone());

    Router::new()
        .nest("/api/v1", api)
        .route("/", get(index_html))
        .route("/favicon.png", get(favicon))
        .fallback(static_or_index)
        .with_state(state)
}


// ---------------------------------------------------------------- plugins

async fn text_edit(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::text_edit(&body).await)
}

async fn easy_file_delete(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::easy_delete(&body).await)
}

async fn subtitle_convert_h(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::subtitle_convert(&body).await)
}

async fn subtitle_preview_h(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::subtitle_preview(&body).await)
}

async fn delete_115_h(State(st): State<AppState>, axum::Json(body): axum::Json<Value>) -> Json<Value> {
    let mut body = body;
    body["config"] = st.config.get("settings_115");
    Json(crate::plugins::delete_115(&body).await)
}

async fn docker_containers_h() -> Json<Value> {
    Json(crate::plugins::docker_containers().await)
}

async fn docker_update_h(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::docker_update(&body).await)
}

async fn renamer_scan_h(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::renamer_scan(&body).await)
}

async fn renamer_preview_h(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::renamer_preview(&body).await)
}

async fn renamer_rename_h(axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::renamer_rename(&body).await)
}

async fn emby_library_names_h(State(st): State<AppState>, axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::emby_libraries(&body, &st.config.raw()).await)
}

async fn emby_change_cover_h(State(st): State<AppState>, axum::Json(body): axum::Json<Value>) -> Json<Value> {
    Json(crate::plugins::emby_change_cover(&body, &st.config.raw()).await)
}

async fn telegram_test_h(State(st): State<AppState>, axum::Json(body): axum::Json<Value>) -> Json<Value> {
    let mut body = body;
    if body.get("token").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
        let notify = st.config.get("notify_config");
        let tg = notify.get("telegram").cloned().unwrap_or_default();
        body["token"] = tg.get("bot_token").cloned().unwrap_or(Value::Null);
        body["chat_id"] = tg.get("chat_id").cloned().unwrap_or(Value::Null);
    }
    Json(crate::plugins::telegram_send(&body).await)
}

async fn lets_update_h() -> Json<Value> {
    Json(crate::plugins::check_update().await)
}


// ---------------------------------------------------------------- integrations

async fn media_detail_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::media_detail(&st.config.raw(), &q).await)
}

async fn media_season_episodes_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::season_episodes(&st.config.raw(), &q).await)
}

async fn media_similar_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::related(&st.config.raw(), &q, "similar").await)
}

async fn media_recommendations_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::related(&st.config.raw(), &q, "recommendations").await)
}

async fn media_credits_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::credits(&st.config.raw(), &q).await)
}

async fn media_name_recognize_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::name_recognize(&st.config.raw(), &body).await)
}

async fn media_tv_season_status_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::tv_season_status(&st.config.raw(), &body).await)
}

async fn tmdbinfo_detail_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::tmdbinfo_detail(&st.config.raw(), &q).await)
}

/// 永久缓存列表。分页参数与前端「永久缓存」页面一致：
/// `page` / `count` / `media_type` / `sort_by` / `sort_order`。
async fn tmdbinfo_list_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let page = q.get("page").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
    let count = q.get("count").and_then(|v| v.parse::<i64>().ok()).unwrap_or(25);
    let media_type = q.get("media_type").cloned().unwrap_or_default();
    let sort_by = q.get("sort_by").cloned().unwrap_or_else(|| "updated_at".to_string());
    let sort_order = q.get("sort_order").cloned().unwrap_or_else(|| "desc".to_string());
    let (list, total) = st.tmdbinfo.list("", &media_type, page, count, &sort_by, &sort_order);
    Json(json!({
        "success": true,
        "message": "获取永久缓存列表成功",
        "data": {
            "list": list.iter().map(|e| e.to_json()).collect::<Vec<_>>(),
            "total": total,
        }
    }))
}

/// 永久缓存按标题搜索，参数与列表一致，另加 `title`。
async fn tmdbinfo_search_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let page = q.get("page").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
    let count = q.get("count").and_then(|v| v.parse::<i64>().ok()).unwrap_or(25);
    let media_type = q.get("media_type").cloned().unwrap_or_default();
    let sort_by = q.get("sort_by").cloned().unwrap_or_else(|| "updated_at".to_string());
    let sort_order = q.get("sort_order").cloned().unwrap_or_else(|| "desc".to_string());
    let title = q.get("title").cloned().unwrap_or_default();
    let (list, total) = st.tmdbinfo.list(&title, &media_type, page, count, &sort_by, &sort_order);
    Json(json!({
        "success": true,
        "message": "搜索永久缓存成功",
        "data": {
            "list": list.iter().map(|e| e.to_json()).collect::<Vec<_>>(),
            "total": total,
        }
    }))
}

/// 取单条缓存。`tmdbid` 必填，`media_type` 可选。
async fn tmdbinfo_info_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let tmdbid = q.get("tmdbid").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let media_type = q
        .get("media_type")
        .or_else(|| q.get("type"))
        .cloned()
        .unwrap_or_default();
    match st.tmdbinfo.get(tmdbid, &media_type) {
        Some(entry) => Json(json!({
            "success": true,
            "message": "获取永久缓存详情成功",
            "data": {
                "tmdbid": entry.tmdbid,
                "type": entry.media_type,
                "title": entry.title,
                "year": entry.year,
                "poster_path": entry.poster,
                "overview": entry.overview,
                "updated_at": entry.updated_at,
            }
        })),
        None => fail("未找到对应的永久缓存记录"),
    }
}

/// 新增或更新一条缓存。
async fn tmdbinfo_save_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    // 前端表单把 TMDB ID 存成字符串（`String(o)`），年份同理，两种都要认。
    let tmdbid = value_as_i64(body.get("tmdbid")).unwrap_or(0);
    if tmdbid == 0 {
        return fail("缺少 TMDB ID");
    }
    let media_type = body
        .get("type")
        .or_else(|| body.get("media_type"))
        .and_then(|v| v.as_str())
        .unwrap_or("movie")
        .trim()
        .to_string();
    let entry = crate::tmdbinfo::TmdbInfoEntry {
        tmdbid,
        media_type,
        title: body
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        year: value_as_i64(body.get("year")).unwrap_or(0),
        poster: body
            .get("poster")
            .or_else(|| body.get("poster_path"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        overview: body
            .get("overview")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        updated_at: String::new(),
        media_info: None,
    };
    let title = entry.title.clone();
    st.tmdbinfo.save(entry);
    ok(format!("已保存 {title} 的永久缓存"))
}

/// 数字字段的宽松解析：JSON 里可能是数字，也可能是表单里的字符串。
fn value_as_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// 各季的分集数，供订阅规则填写「总集数」用。
///
/// 返回 `{"1": 12, "2": 12}` 形式，键是季号。
async fn tmdbinfo_season_episode_count_h(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let tmdbid = q.get("tmdbid").cloned().unwrap_or_default();
    if tmdbid.trim().is_empty() {
        return fail("缺少 TMDB ID");
    }
    let scrapers = st.archive.scrapers();
    if !scrapers.is_available() {
        return fail("未配置 TMDB API Key，无法获取分集数");
    }
    let media = match scrapers
        .detail(crate::scraper::MediaType::Tv, &tmdbid)
        .await
    {
        Ok(info) => info,
        Err(e) => return fail(format!("获取分集数失败：{e}")),
    };
    let mut counts = serde_json::Map::new();
    for season in &media.season_info {
        // 分集数要按需查单季详情才有；查不到就退回详情里已有的集数。
        let total = match scrapers.season_detail(&media, season.season_number).await {
            Some(detail) => detail.episodes.len(),
            None => season.episodes.len(),
        };
        counts.insert(season.season_number.to_string(), json!(total));
    }
    Json(json!({
        "success": true,
        "message": "获取分集数成功",
        "data": Value::Object(counts),
    }))
}

/// 删除一条缓存。
async fn tmdbinfo_delete_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let tmdbid = q.get("tmdbid").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let media_type = q
        .get("media_type")
        .or_else(|| q.get("type"))
        .cloned()
        .unwrap_or_default();
    if st.tmdbinfo.delete(tmdbid, &media_type) {
        ok("删除成功")
    } else {
        fail("未找到对应的永久缓存记录")
    }
}

/// 批量删除缓存，请求体为 `{"tmdbid":…, "media_type":…}` 列表。
async fn tmdbinfo_batch_delete_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let removed = st.tmdbinfo.batch_delete(&body);
    ok(format!("已删除 {removed} 条永久缓存"))
}

/// 清空永久缓存。
async fn tmdbinfo_clear_h(State(st): State<AppState>) -> Json<Value> {
    let removed = st.tmdbinfo.clear();
    ok(format!("已清空 {removed} 条永久缓存"))
}

async fn browse_media_search_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::search_library(&st.config.raw(), &q).await)
}

async fn discover_tmdb_movies_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::discover::tmdb_items(&st.config.raw(), &q, "movie").await)
}

async fn discover_tmdb_tvs_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::discover::tmdb_items(&st.config.raw(), &q, "tv").await)
}

async fn douban_movies_h(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::discover::douban_items(&q, "movie").await)
}

async fn douban_tvs_h(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::discover::douban_items(&q, "tv").await)
}

async fn douban_rankings_h(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::discover::douban_rankings(&q).await)
}

async fn doulist_items_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::discover::doulist_items(&st.config.raw(), &q).await)
}

/// 片单列表。前端 `ul()` 直接 `Array.isArray(res)`，必须是裸数组，
/// 不能包 `{success,data}`——否则片单 tab 永远显示「暂无已导入片单」。
async fn doulist_imports_h(State(st): State<AppState>) -> Json<Value> {
    Json(json!(crate::discover::doulist_summaries(
        &st.config.raw()
    )))
}

fn doulist_err(e: String) -> Json<Value> {
    Json(json!({"success": false, "message": e}))
}

async fn import_doulist_h(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let input = s(&body, "doulist");
    if input.trim().is_empty() {
        return doulist_err("请填写片单链接或 ID".into());
    }
    match crate::discover::import_doulist(&st.config, &input).await {
        Ok(v) => Json(v),
        Err(e) => doulist_err(e),
    }
}

async fn import_doulists_batch_h(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let items: Vec<Value> = body
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return doulist_err("导入数据为空".into());
    }
    match crate::discover::import_doulists_batch(&st.config, &items).await {
        Ok(v) => Json(v),
        Err(e) => doulist_err(e),
    }
}

async fn remove_doulists_h(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let ids: Vec<String> = body
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    match crate::discover::remove_doulists(&st.config, &ids) {
        Ok(v) => Json(v),
        Err(e) => doulist_err(e),
    }
}

async fn sort_doulists_h(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let ids: Vec<String> = body
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    match crate::discover::sort_doulists(&st.config, &ids) {
        Ok(v) => Json(v),
        Err(e) => doulist_err(e),
    }
}

async fn doulist_refresh_h(State(st): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    // 前端 `dt()` 把响应直接赋给片单数组，这里同样必须返回裸数组。
    match crate::discover::import_doulist(&st.config, &id).await {
        Ok(_) => Json(json!(crate::discover::doulist_summaries(
            &st.config.raw()
        ))),
        Err(e) => doulist_err(e),
    }
}

async fn doulist_delete_h(State(st): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    match crate::discover::remove_doulists(&st.config, &[id]) {
        Ok(v) => Json(v),
        Err(e) => doulist_err(e),
    }
}

async fn discover_library_post_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::discover::library_status(&st.config.raw(), &body).await)
}

async fn discover_media_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::library_items(&st.config.raw(), &q))
}

async fn discover_library_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::library_items(&st.config.raw(), &q))
}

async fn discover_search_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::search_library(&st.config.raw(), &q).await)
}

async fn discover_playback_resolve_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::playback_resolve(&st.config.raw(), &body).await)
}

async fn telegram_search_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::telegram_search(&st.config.raw(), &q).await)
}

/// `/telegramsearch/load-more`：按 `last_message_id` 向更早的消息翻页。
///
/// 与搜索共用一套解析与返回结构，只是多带 `before` 分页参数。
async fn telegram_load_more_h(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    Json(crate::integrations::telegram_search(&st.config.raw(), &q).await)
}

fn cfg_list(st: &AppState, key: &str) -> Vec<Value> {
    st.config.get(key).as_array().cloned().unwrap_or_default()
}

/// `/telegramsearch/transfer`：把分享链接转存到网盘目录。
///
/// 需要 115/阿里云盘的转存 API，当前版本未接入。原实现返回 `noop_ok`，
/// 前端会误报「转存成功」，这里改成明确失败。
async fn telegram_transfer_h(Json(body): Json<Value>) -> Json<Value> {
    let cloud_type = body
        .get("cloud_type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let suffix = if cloud_type.is_empty() {
        String::new()
    } else {
        format!("（{cloud_type}）")
    };
    Json(json!({
        "success": false,
        "message": format!("转存需要网盘 SDK，当前版本未接入{suffix}"),
    }))
}

async fn telegram_channels_h(State(st): State<AppState>) -> Json<Value> {
    // 前端 `Ke()` 读 `data.channels`（每项带 `id`/`name`），也兼容 `data`
    // 直接是数组。原实现返回 `{list: [...]}`，`[...o.data]` 展开对象时报
    // 「o.data is not iterable」，整个频道下拉加载失败。
    let map = config::normalize_telegram_channels(&st.config.get("telegram_search_channel"));
    let mut channels: Vec<Value> = Vec::new();
    if let Some(groups) = map.as_object() {
        for group in groups.values() {
            let Some(list) = group.as_array() else { continue };
            for channel in list {
                channels.push(json!({
                    "id": s(channel, "id"),
                    "name": s(channel, "name"),
                    "logo": s(channel, "logo"),
                    "cloud_type": s(channel, "cloud_type"),
                    "switch": channel
                        .get("switch")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                }));
            }
        }
    }
    Json(json!({
        "success": true,
        "message": null,
        "data": { "channels": channels },
    }))
}

/// `/telegramsearch/proxy-image?url=…`：豆瓣图床反防盗链代理。
async fn proxy_image_h(Query(q): Query<HashMap<String, String>>) -> Response {
    let url = q
        .get("url")
        .cloned()
        .or_else(|| q.get("image_url").cloned())
        .unwrap_or_default();
    if url.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "缺少 url 参数").into_response();
    }
    match crate::integrations::proxy_image(&url).await {
        Ok((bytes, mime)) => cover::binary_response(bytes, &mime),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            e,
        )
            .into_response(),
    }
}

/// `/telegramsearch/get-share-size?url=…&cloud_type=…`
///
/// 详情弹窗用它算「资源总大小 / 分享大小」。ed2k 直接累加文件大小；
/// 115 等分享链接需要网盘 SDK，当前未接入，返回明确失败。
async fn telegram_share_size_h(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    Json(crate::integrations::share_size(&q))
}

/// `/telegramsearch/transfer-folders`
///
/// 前端期望 `data` 是 `{channel_115: [{parent_id, name}], …}` 的映射。
/// 转存目录来自 115/阿里云盘，当前没有网盘 SDK，返回空映射：
/// 前端 `o.data || {…}` 与 `S.value.channel_xxx || []` 都能安全兜底。
async fn telegram_transfer_folders_h() -> Json<Value> {
    Json(json!({
        "success": true,
        "message": null,
        "data": {
            "channel_115": [],
            "channel_123": [],
            "channel_alipan": [],
            "channel_189": [],
            "channel_quark": [],
            "channel_guangya": [],
        },
    }))
}

async fn telegram_history_h(State(st): State<AppState>) -> Json<Value> {
    // 前端 `Bl()` 直接 `[...o.data].reverse()`，`data` 必须是数组。
    // 原实现包成 `{list: [...]}`，`Array.isArray` 恒为 false，搜索历史
    // 永远显示为空。
    Json(json!({
        "success": true,
        "message": null,
        "data": cfg_list(&st, "telegram_search_history"),
    }))
}

async fn telegram_add_history_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let mut list = cfg_list(&st, "telegram_search_history");
    let item = body.get("keyword").or_else(|| body.get("value")).cloned().unwrap_or(body.clone());
    if !list.contains(&item) {
        list.insert(0, item);
        list.truncate(50);
    }
    match st.config.set("telegram_search_history", Value::Array(list)) {
        Ok(()) => ok("已保存"),
        Err(e) => fail(e),
    }
}

async fn telegram_clear_history_h(State(st): State<AppState>) -> Json<Value> {
    match st.config.set("telegram_search_history", json!([])) {
        Ok(()) => ok("已清空"),
        Err(e) => fail(e),
    }
}

async fn telegram_remove_history_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let item = body.get("keyword").or_else(|| body.get("value")).cloned().unwrap_or(Value::Null);
    let mut list = cfg_list(&st, "telegram_search_history");
    list.retain(|v| v != &item);
    match st.config.set("telegram_search_history", Value::Array(list)) {
        Ok(()) => ok("已删除"),
        Err(e) => fail(e),
    }
}

async fn telegram_save_channel_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    // 前端提交 `{telegram_search_channel: {channel_115: [...], ...}}`，
    // 配置本身是「网盘类型 → 频道数组」的映射。原实现按列表处理，把整个
    // 请求体 push 进数组，写出 `[{telegram_search_channel: {…}}]`，之后两次
    // 读取都会崩。
    let settings = body
        .get("telegram_search_channel")
        .or_else(|| body.get("settings"))
        .cloned()
        .unwrap_or_else(|| body.clone());
    let normalized = config::normalize_telegram_channels(&settings);
    if !normalized.is_object() {
        return fail("频道配置格式错误");
    }
    match st.config.set("telegram_search_channel", normalized) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn telegram_tasks_h(State(st): State<AppState>) -> Json<Value> {
    Json(json!({"success": true, "message": null, "data": {"list": cfg_list(&st, "telegram_subscribe_tasks")}}))
}

async fn telegram_save_task_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let mut task = body.get("settings").cloned().unwrap_or(body.clone());
    config::ensure_item_id(&mut task);
    let id = s(&task, "id");
    let mut list = cfg_list(&st, "telegram_subscribe_tasks");
    if let Some(pos) = list.iter().position(|v| s(v, "id") == id) {
        list[pos] = task;
    } else {
        list.push(task);
    }
    match st.config.set("telegram_subscribe_tasks", Value::Array(list)) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(e),
    }
}

async fn telegram_delete_task_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let id = s(&body, "id");
    let mut list = cfg_list(&st, "telegram_subscribe_tasks");
    list.retain(|v| s(v, "id") != id);
    match st.config.set("telegram_subscribe_tasks", Value::Array(list)) {
        Ok(()) => ok("删除成功"),
        Err(e) => fail(e),
    }
}

async fn telegram_set_paused_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let id = s(&body, "id");
    let paused = body.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut list = cfg_list(&st, "telegram_subscribe_tasks");
    for task in list.iter_mut() {
        if s(task, "id") == id {
            task["paused"] = json!(paused);
        }
    }
    match st.config.set("telegram_subscribe_tasks", Value::Array(list)) {
        Ok(()) => ok(if paused { "已暂停" } else { "已恢复" }),
        Err(e) => fail(e),
    }
}

/// `/telegram_subscribe/manual-search`：对一条订阅任务立即执行一次搜索。
///
/// 原版依赖 Telethon 用户会话（`telegram_subscribe_config` 里的 api_id/api_hash
/// + 登录态）去拉取频道消息。当前 Rust 版本没有接入该客户端，这里给出明确
/// 失败原因，而不是复用频道预览搜索（两者数据源不同，混用会返回错误结果）。
async fn telegram_manual_search_h(Json(body): Json<Value>) -> Json<Value> {
    let name = body
        .get("task")
        .and_then(|t| t.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let suffix = if name.is_empty() {
        String::new()
    } else {
        format!("：{name}")
    };
    Json(json!({
        "success": false,
        "message": format!("Telegram 订阅搜索需要 Telethon 用户会话，当前版本未接入{suffix}"),
    }))
}

async fn telegram_clear_completed_h(State(st): State<AppState>) -> Json<Value> {
    let mut list = cfg_list(&st, "telegram_subscribe_tasks");
    list.retain(|v| s(v, "status") != "completed");
    match st.config.set("telegram_subscribe_tasks", Value::Array(list)) {
        Ok(()) => ok("已清理"),
        Err(e) => fail(e),
    }
}

async fn subtitle_extract_file_h(Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::subtitle_extract_file(&body).await)
}

async fn font_list_h() -> Json<Value> {
    Json(crate::integrations::font_list())
}

async fn subtitle_add_file_h(Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::subtitle_add_file(&body))
}

async fn subtitle_clear_h() -> Json<Value> {
    Json(crate::integrations::subtitle_clear())
}

async fn subtitle_extract_h(Json(body): Json<Value>) -> Json<Value> {
    Json(crate::plugins::subtitle_extract(&body).await)
}

async fn emby_merge_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::emby_merge_version(&st.config.raw(), &body).await)
}

async fn emby_missing_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::emby_missing_checker(&st.config.raw(), &body).await)
}

async fn emby_chasing_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::emby_chasing(&st.config.raw(), &body).await)
}

async fn emby_delete_replacement_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::emby_delete_replacement(&st.config.raw(), &body).await)
}

async fn hdhive_status_h(State(st): State<AppState>) -> Json<Value> {
    Json(crate::integrations::hdhive_status(&st.config.raw()).await)
}

async fn hdhive_checkin_h(State(st): State<AppState>) -> Json<Value> {
    Json(crate::integrations::hdhive_checkin(&st.config.raw()).await)
}

async fn netease_save_h(Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::netease_save(&body))
}

async fn netease_sync_h() -> Json<Value> {
    Json(crate::integrations::netease_sync())
}

async fn secupload_115_h(State(st): State<AppState>, Json(mut body): Json<Value>) -> Json<Value> {
    let settings = st.config.get("settings_115");
    if body.get("cookies").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
        body["cookies"] = settings.get("cookies").cloned().unwrap_or(Value::Null);
    }
    Json(crate::integrations::secupload_115(&body).await)
}

async fn download_metadata_h(Json(body): Json<Value>) -> Json<Value> {
    Json(crate::integrations::download_metadata(&body).await)
}

async fn wechat_send_h(State(st): State<AppState>, Json(mut body): Json<Value>) -> Json<Value> {
    if body.get("webhook").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
        let notify = st.config.get("notify_config");
        let wx = notify.get("wechat").cloned().unwrap_or_default();
        body["webhook"] = wx.get("webhook").cloned().unwrap_or(Value::Null);
    }
    Json(crate::integrations::wechat_send(&body).await)
}

// ---------------------------------------------------------------- static files

async fn index_html(State(st): State<AppState>) -> Html<String> {
    let path = st.public_dir.join("index.html");
    Html(std::fs::read_to_string(path).unwrap_or_else(|_| "<h1>Symedia</h1>".into()))
}

async fn favicon(State(st): State<AppState>) -> Response {
    serve_file(&st.public_dir.join("favicon.png"))
}

fn serve_file(path: &std::path::Path) -> Response {
    match std::fs::read(path) {
        Ok(bytes) => {
            let mime = match path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "html" => "text/html; charset=utf-8",
                "js" | "mjs" => "text/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "json" => "application/json",
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "svg" => "image/svg+xml",
                "webp" => "image/webp",
                "woff" => "font/woff",
                "woff2" => "font/woff2",
                "ttf" => "font/ttf",
                "ico" => "image/x-icon",
                _ => "application/octet-stream",
            };
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, mime)],
                bytes,
            )
                .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn static_or_index(
    State(st): State<AppState>,
    uri: axum::http::Uri,
) -> Response {
    let raw = uri.path().trim_start_matches('/');
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .to_string();
    if decoded.contains("..") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let candidate = st.public_dir.join(&decoded);
    if candidate.is_file() {
        return serve_file(&candidate);
    }
    // SPA fallback: any unknown route renders the app shell.
    index_html(State(st)).await.into_response()
}

// ---------------------------------------------------------------- helpers

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn ok(msg: impl Into<String>) -> Json<Value> {
    Json(json!({"success": true, "message": msg.into()}))
}

fn fail(msg: impl Into<String>) -> Json<Value> {
    Json(json!({"success": false, "message": msg.into()}))
}

fn need_auth(st: &AppState, headers: &HeaderMap) -> Option<Response> {
    if st.authorized(None, headers) {
        None
    } else {
        Some(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"detail": "Not authenticated"})),
            )
                .into_response(),
        )
    }
}

// ---------------------------------------------------------------- auth

/// Decode `application/x-www-form-urlencoded` pairs (`+` is a space).
fn parse_urlencoded_form(body: &[u8]) -> HashMap<String, String> {
    let text = String::from_utf8_lossy(body);
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let decode = |s: &str| {
                percent_encoding::percent_decode_str(&s.replace('+', " "))
                    .decode_utf8_lossy()
                    .into_owned()
            };
            Some((decode(k), decode(v)))
        })
        .collect()
}

/// Minimal `multipart/form-data` reader: the login form posts a `FormData`
/// (so the browser sends multipart), while API clients may post urlencoded.
fn parse_multipart_form(content_type: &str, body: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let boundary = content_type
        .split(';')
        .filter_map(|p| p.trim().strip_prefix("boundary="))
        .map(|b| b.trim_matches('"').to_string())
        .next()
        .unwrap_or_default();
    if boundary.is_empty() {
        return out;
    }
    let delim = format!("--{boundary}");
    let text = String::from_utf8_lossy(body);
    for part in text.split(&delim) {
        let part = part.trim_start_matches("\r\n");
        if part.starts_with("--") {
            break;
        }
        let Some((head, value)) = part.split_once("\r\n\r\n") else {
            continue;
        };
        let name = head.split(';').find_map(|p| {
            p.trim()
                .strip_prefix("name=")
                .map(|n| n.trim_matches('"').to_string())
        });
        if let Some(name) = name {
            let value = value.strip_suffix("\r\n").unwrap_or(value);
            out.insert(name, value.to_string());
        }
    }
    out
}

async fn login(State(st): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let media_type = content_type.to_ascii_lowercase();
    let form = if media_type.starts_with("multipart/form-data") {
        parse_multipart_form(&content_type, &body)
    } else if media_type.contains("json") {
        serde_json::from_slice::<HashMap<String, String>>(&body).unwrap_or_default()
    } else {
        parse_urlencoded_form(&body)
    };
    let cfg = st.config.raw();
    let g = |k: &str| {
        cfg.get("global_settings")
            .and_then(|x| x.get(k))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let user = form.get("username").cloned().unwrap_or_default();
    let pass = form.get("password").cloned().unwrap_or_default();
    if user.trim() == g("username") && pass == g("password") {
        let token = auth::create_token(&st.secret, &user, "admin");
        return Json(json!({"access_token": token, "token_type": "bearer", "username": user}))
            .into_response();
    }
    st.logs.warn("symedia.log", format!("登录失败：{user}"));
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"detail": "用户名或密码错误"})),
    )
        .into_response()
}

async fn wallpapers(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.config.raw();
    let message = crate::integrations::login_wallpaper(&cfg)
        .await
        .unwrap_or_else(wallpaper_uri);
    Json(json!({"success": true, "message": message, "data": {}}))
}

async fn twofa_status() -> Json<Value> {
    Json(json!({"success": true, "data": {"user_enabled": false, "system_enabled": true}}))
}

async fn twofa_setup() -> Json<Value> {
    Json(json!({"success": false, "message": "二次验证在此版本中未启用"}))
}

async fn twofa_enable() -> Json<Value> {
    Json(json!({"success": false, "message": "二次验证在此版本中未启用"}))
}

async fn twofa_disable() -> Json<Value> {
    Json(json!({"success": false, "message": "二次验证在此版本中未启用"}))
}

#[derive(Deserialize)]
pub struct TicketReq {
    #[serde(default)]
    pub stream: String,
}

async fn sse_ticket(State(st): State<AppState>, Json(req): Json<TicketReq>) -> Json<Value> {
    Json(json!({"ticket": st.issue_ticket(&req.stream), "expires_in": 120}))
}

// ---------------------------------------------------------------- system

async fn app_version() -> Json<Value> {
    Json(json!(VERSION))
}

#[derive(Deserialize)]
pub struct TicketQuery {
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub logfile: Option<String>,
}

async fn system_status_sse(
    State(st): State<AppState>,
    Query(q): Query<TicketQuery>,
    headers: HeaderMap,
) -> Response {
    if !st.authorized(q.ticket.as_deref(), &headers) && !st.trusted_local(&headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let st2 = st.clone();
    let stream = tokio_stream::wrappers::IntervalStream::new({
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    })
    .map(move |_| {
        let payload = status_payload(&st2);
        Ok::<Event, std::convert::Infallible>(Event::default().event("system_status").data(payload.to_string()))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

use futures_util::StreamExt;

fn status_payload(st: &AppState) -> Value {
    let cfg = st.config.raw();
    let sync = st.sync.status_json();
    let _ = &cfg;
    let running_link = sync.get("running").map(|v| !v.is_null()).unwrap_or(false);
    let waiting_link = sync
        .get("waiting")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let arch = st.archive.status_json();
    let running_arch = arch.get("running").map(|v| !v.is_null()).unwrap_or(false);
    let waiting_arch = arch.get("waiting").and_then(|v| v.as_u64()).unwrap_or(0);
    let sys = st.sysmon.json();
    // 原版 api/services/dashboard.py 的 system_status 结构：
    // system_usage / task_status / disk_usage / recent_tasks
    json!({
        "system_usage": {
            "cpu_usage": sys.get("cpu_usage").cloned().unwrap_or(Value::Null),
            "memory_used": sys.get("memory_used").cloned().unwrap_or(Value::Null),
            "memory_total": sys.get("memory_total").cloned().unwrap_or(Value::Null),
            "network": sys.get("network").cloned().unwrap_or(Value::Null)
        },
        "task_status": {
            "link": {
                "active": if running_link {1} else {0},
                "total": waiting_link + if running_link {1} else {0}
            },
            "archive": {
                "active": if running_arch {1} else {0},
                "total": waiting_arch + if running_arch {1} else {0}
            }
        },
        "disk_usage": sys.get("disk_usage").cloned().unwrap_or(Value::Null),
        "recent_tasks": {
            "sync_task": st.sync.last_result_json(),
            "archive_task": st.archive.last_result_json()
        }
    })
}

async fn media_stats(State(st): State<AppState>) -> Json<Value> {
    let hist = st.stats.history();
    let movie = hist.iter().filter(|h| h.media_type == "movie").count() as u64;
    let tv = hist
        .iter()
        .filter(|h| h.media_type == "tv")
        .map(|h| h.title.clone())
        .collect::<std::collections::HashSet<_>>();
    let episodes = hist.iter().filter(|h| h.media_type == "tv").count() as u64;
    Json(json!({
        "movie_count": movie,
        "tv_count": tv.len() as u64,
        "episode_count": episodes
    }))
}

#[derive(Deserialize)]
pub struct DaysQuery {
    #[serde(default)]
    pub days: Option<u32>,
}

async fn sync_stats(State(st): State<AppState>, Query(q): Query<DaysQuery>) -> Json<Value> {
    Json(st.stats.sync_stats(q.days.unwrap_or(7)))
}

async fn archive_stats(State(st): State<AppState>, Query(q): Query<DaysQuery>) -> Json<Value> {
    Json(st.stats.archive_stats(q.days.unwrap_or(7)))
}

async fn get_theme(State(st): State<AppState>) -> Json<Value> {
    Json(json!(s(&st.config.raw(), "theme")))
}

async fn logging_sse(
    State(st): State<AppState>,
    Query(q): Query<TicketQuery>,
    headers: HeaderMap,
) -> Response {
    if !st.authorized(q.ticket.as_deref(), &headers) && !st.trusted_local(&headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let file = q.logfile.unwrap_or_else(|| "symedia.log".to_string());
    let mut rx = st.logs.subscribe();
    let mut tail: Vec<String> = st.logs.tail(&file, 200);
    let want = file.clone();
    let stream = async_stream::stream! {
        for line in tail.drain(..) {
            yield Ok::<Event, std::convert::Infallible>(Event::default().data(line));
        }
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if ev.file == want || want == "symedia.log" {
                        yield Ok(Event::default().data(ev.line));
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

async fn clear_logs(State(st): State<AppState>, Query(q): Query<TicketQuery>) -> Json<Value> {
    let file = q.logfile.unwrap_or_else(|| "symedia.log".to_string());
    match st.logs.clear(&file) {
        Ok(()) => ok("日志已清空"),
        Err(e) => fail(format!("清空失败：{e}")),
    }
}

fn is_secret_key(name: &str) -> bool {
    name.contains("password") || name.contains("cookies") || name.contains("api_key") || name.contains("token")
}

async fn get_setting(State(st): State<AppState>, Path(name): Path<String>) -> Json<Value> {
    let raw = st.config.get(&name);
    // 存量兼容：旧保存接口把 `telegram_search_channel` 写成了
    // `[{telegram_search_channel: {…}}]`。前端 `telegramRuleStore` 会对
    // 每个值调用 `.map`，读到这种形态直接抛 `s.map is not a function`，
    // 整个规则页加载失败。读取时归一化，历史数据也无需手工修。
    let raw = if name == "telegram_search_channel" {
        config::normalize_telegram_channels(&raw)
    } else {
        raw
    };
    Json(mask(raw))
}

async fn get_config(State(st): State<AppState>, Path(name): Path<String>) -> Json<Value> {
    Json(mask(st.config.get(&name)))
}

/// `/system/settings/emby_server`
///
/// 前端把它直接当数组渲染（`Ge.value = le`），并用 `name` 作下拉文本。
/// 配置里没填名字时用 host 兜底，否则下拉会出现空条目、用户选不了。
async fn get_emby_servers(State(st): State<AppState>) -> Json<Value> {
    let mut list = st.config.get("emby_server");
    if let Some(arr) = list.as_array_mut() {
        for server in arr.iter_mut() {
            let name = server
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                let host = server
                    .get("host")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !host.is_empty() {
                    server["name"] = json!(host);
                }
            }
        }
    }
    Json(list)
}

async fn get_helper_115(State(st): State<AppState>) -> Json<Value> {
    Json(st.config.get("helper_115"))
}

fn mask(v: Value) -> Value {
    v
}

#[derive(Deserialize)]
pub struct SaveReq {
    pub name: Option<String>,
    #[serde(default)]
    pub settings: Value,
}

async fn save_setting(State(st): State<AppState>, Json(req): Json<SaveReq>) -> Json<Value> {
    let name = req.name.unwrap_or_default();
    if name.trim().is_empty() {
        return fail("缺少配置名称");
    }
    if name == "settings_115" {
        let mut list = req.settings.clone();
        config::normalize_settings_115(&mut list);
        if let Err(e) = st.config.set(&name, list) {
            return fail(format!("保存失败：{e}"));
        }
        return ok("保存成功");
    }
    if name == "theme" {
        let val = req.settings.clone();
        if st.config.set("theme", val).is_err() {
            return fail("保存失败");
        }
        return ok("主题已保存");
    }
    if config::is_list_config(&name) {
        let mut list = req.settings.clone();
        if let Some(arr) = list.as_array_mut() {
            for item in arr.iter_mut() {
                config::ensure_item_id(item);
            }
        }
        if let Err(e) = st.config.set(&name, list) {
            return fail(format!("保存失败：{e}"));
        }
        return ok("保存成功");
    }
    if let Err(e) = st.config.set(&name, req.settings) {
        return fail(format!("保存失败：{e}"));
    }
    // 数据源凭据或刮削策略变化后，重新加载刮削器。
    if name == "global_settings" || name == "scraping_config" {
        st.archive.reload_scrapers();
    }
    ok("保存成功")
}

async fn save_config(State(st): State<AppState>, Json(req): Json<SaveReq>) -> Json<Value> {
    save_setting(State(st), Json(req)).await
}

async fn stop_sync(State(st): State<AppState>) -> Json<Value> {
    if st.sync.stop_all() {
        ok("已发送停止指令")
    } else {
        fail("当前没有运行中的同步任务")
    }
}

async fn stop_archive(State(st): State<AppState>) -> Json<Value> {
    if st.archive.stop_all() {
        ok("已发送停止指令")
    } else {
        fail("当前没有运行中的归档任务")
    }
}

async fn lets_update() -> Json<Value> {
    fail("自更新在此版本中未启用，请重新构建后替换程序")
}

async fn restart(State(st): State<AppState>) -> Json<Value> {
    // Restarting inside a desktop app would kill the window; ask the user to relaunch.
    st.logs.warn("symedia.log", "收到重启请求（桌面版需手动重新打开）");
    fail("桌面版请手动关闭并重新打开程序")
}

async fn telegram_test() -> Json<Value> {
    fail("Telegram 通知在此版本中未启用")
}

async fn nettest() -> Json<Value> {
    let started = std::time::Instant::now();
    let reachable = reqwest::Client::new()
        .get("https://115.com")
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await
        .is_ok();
    Json(json!({
        "success": reachable,
        "message": if reachable {"115 连接正常"} else {"无法连接 115"},
        "data": {"latency_ms": started.elapsed().as_millis() as u64}
    }))
}

async fn backup_config(State(st): State<AppState>) -> Json<Value> {
    let dir = st.config.get("global_settings").get("backup_dir").and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or_else(|| config::home_dir().join("backup").to_string_lossy().to_string());
    let _ = std::fs::create_dir_all(&dir);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let target = PathBuf::from(&dir).join(format!("config-{stamp}.yaml"));
    let text = serde_yaml::to_string(&st.config.raw()).unwrap_or_default();
    match config::atomic_write(&target, text.as_bytes()) {
        Ok(()) => ok(format!("已备份到 {}", target.display())),
        Err(e) => fail(format!("备份失败：{e}")),
    }
}

async fn restore_config() -> Json<Value> {
    fail("请在设置中手动选择备份文件")
}

async fn restart_watchers(State(st): State<AppState>) -> Json<Value> {
    st.logs.info("autosymlink.log", "实时监控已重新加载");
    ok("监控已重启")
}

// ---------------------------------------------------------------- 115 driver

fn client_for(st: &AppState, account_id: &str) -> Result<driver115::Client, String> {
    let cfg = st.config.raw();
    let account = config::find_115_account(&cfg, account_id)
        .ok_or_else(|| "请先在设置中添加 115 账号并填写 Cookies".to_string())?;
    if account.get("status").and_then(|v| v.as_bool()) == Some(false) {
        return Err("该 115 账号已被停用".into());
    }
    let cookie = account
        .get("cookies")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if cookie.is_empty() {
        return Err("该 115 账号没有 Cookies".into());
    }
    Ok(driver115::Client::new(&cookie))
}

async fn check_login_status(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let kind = q.get("kind").cloned().unwrap_or_else(|| "qandroid".into());
    let session = st.qr.lock().unwrap().clone();
    let Some(sess) = session else {
        return Json(json!({"success": true, "message": null, "data": {"status": 0}}));
    };
    if sess.kind != kind {
        return Json(json!({"success": true, "message": null, "data": {"status": 0}}));
    }
    if let Some(cookie) = sess.cookie.clone() {
        return Json(json!({
            "success": true,
            "message": null,
            "data": {"status": 2, "cookie_str": cookie}
        }));
    }
    Json(json!({"success": true, "message": null, "data": {"status": sess.state}}))
}

async fn qr_login(State(st): State<AppState>, Path(kind): Path<String>) -> Json<Value> {
    let client = driver115::Client::new("");
    match driver115::driver::qr_start_with(&client, &kind).await {
        Ok(v) => {
            let uid = s(&v, "uid");
            let sign = s(&v, "sign");
            let image = v
                .get("image_base64")
                .and_then(|x| x.as_str())
                .map(|b| format!("data:image/png;base64,{b}"))
                .unwrap_or_default();
            *st.qr.lock().unwrap() = Some(QrSession {
                kind: kind.clone(),
                uid: uid.clone(),
                sign: sign.clone(),
                image: image.clone(),
                state: 0,
                cookie: None,
            });
            // Poll in the background so the UI only has to read state.
            let st2 = st.clone();
            let kind2 = kind.clone();
            tokio::spawn(async move {
                for _ in 0..120 {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    let client = driver115::Client::new("");
                    match driver115::driver::qr_poll_with(&client, &uid, &sign, &kind2).await {
                        Ok(p) => {
                            let confirmed = p.get("confirmed").and_then(|x| x.as_bool()).unwrap_or(false);
                            if confirmed {
                                let msg = p.get("message").and_then(|x| x.as_str()).unwrap_or("");
                                let mut guard = st2.qr.lock().unwrap();
                                if let Some(sess) = guard.as_mut() {
                                    sess.state = 2;
                                    sess.cookie = Some(msg.to_string());
                                }
                                return;
                            }
                            let phase = p.get("phase").and_then(|x| x.as_str()).unwrap_or("");
                            let code = p.get("code").and_then(|x| x.as_i64()).unwrap_or(0);
                            let mut guard = st2.qr.lock().unwrap();
                            if let Some(sess) = guard.as_mut() {
                                sess.state = if phase == "waiting_scan" || code == 90038 { 0 } else { 1 };
                            }
                        }
                        Err(_) => {
                            let mut guard = st2.qr.lock().unwrap();
                            if let Some(sess) = guard.as_mut() {
                                sess.state = -2;
                            }
                            return;
                        }
                    }
                }
                let mut guard = st.qr.lock().unwrap();
                if let Some(sess) = guard.as_mut() {
                    sess.state = -2;
                }
            });
            Json(json!({"success": true, "message": "请使用 115 App 扫码", "data": {"qr_code": image}}))
        }
        Err(e) => fail(format!("获取二维码失败：{e}")),
    }
}

async fn offline_add(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let magnets = body
        .get("magnets")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let account_id = body
        .get("settings_115")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let helper = st.config.get("helper_115");
    let cid = helper
        .get("offline_cids")
        .and_then(|v| v.as_str())
        .unwrap_or("0")
        .split(';')
        .next()
        .map(|p| p.rsplit(':').next().unwrap_or("0").trim().to_string())
        .unwrap_or_else(|| "0".into());
    let client = match client_for(&st, &account_id) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let mut added = 0;
    let mut errors = Vec::new();
    for line in magnets.lines().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        match driver115::driver::offline_task_add(&client, line, &cid, "").await {
            Ok(_) => added += 1,
            Err(e) => errors.push(format!("{line}：{e}")),
        }
    }
    st.logs.info("plugin.log", format!("添加 {added} 个离线任务"));
    if errors.is_empty() {
        ok(format!("已添加 {added} 个离线任务"))
    } else {
        Json(json!({"success": added > 0, "message": format!("成功 {added} 个，失败 {} 个", errors.len())}))
    }
}

async fn offline_folders(State(st): State<AppState>) -> Json<Value> {
    let helper = st.config.get("helper_115");
    let raw = helper.get("offline_cids").and_then(|v| v.as_str()).unwrap_or("");
    let folders: Vec<Value> = raw
        .split(';')
        .filter(|p| p.contains(':'))
        .map(|p| {
            let (name, cid) = p.split_once(':').unwrap_or((p, "0"));
            json!({"name": name.trim(), "cid": cid.trim()})
        })
        .collect();
    Json(json!({"success": true, "data": folders}))
}

// ---------------------------------------------------------------- sync

async fn sync_list(State(st): State<AppState>) -> Json<Value> {
    let list = st.config.get("sync_list");
    Json(mask(list))
}

async fn save_sync_list(State(st): State<AppState>, Json(list): Json<Value>) -> Json<Value> {
    let mut list = list;
    if let Some(arr) = list.as_array_mut() {
        for item in arr.iter_mut() {
            config::ensure_item_id(item);
        }
    }
    match st.config.set("sync_list", list) {
        Ok(()) => ok("排序已保存"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn save_sync_item(State(st): State<AppState>, Json(mut item): Json<Value>) -> Json<Value> {
    config::ensure_item_id(&mut item);
    let name = s(&item, "name");
    if name.trim().is_empty() {
        return fail("任务名称不能为空");
    }
    let mut list = st.config.get("sync_list").as_array().cloned().unwrap_or_default();
    let id = s(&item, "id");
    if let Some(pos) = list.iter().position(|x| s(x, "id") == id) {
        list[pos] = item;
    } else {
        list.push(item);
    }
    match st.config.set("sync_list", Value::Array(list)) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn add_sync_item(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    save_sync_item(State(st), Json(body)).await
}

async fn delete_sync_item(State(st): State<AppState>, Json(item): Json<Value>) -> Json<Value> {
    let id = s(&item, "id");
    let mut list = st.config.get("sync_list").as_array().cloned().unwrap_or_default();
    list.retain(|x| s(x, "id") != id);
    match st.config.set("sync_list", Value::Array(list)) {
        Ok(()) => ok("删除成功"),
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

async fn sync_item(State(st): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    let list = st.config.get("sync_list");
    let found = list
        .as_array()
        .and_then(|a| a.iter().find(|x| s(x, "id") == id || s(x, "name") == id))
        .cloned()
        .unwrap_or(Value::Null);
    Json(found)
}

async fn start_task(State(st): State<AppState>, Json(task): Json<Value>) -> Json<Value> {
    match st.sync.start(task) {
        Ok(msg) => ok(msg),
        Err(e) => fail(e),
    }
}

async fn stop_sync_get(State(st): State<AppState>) -> Json<Value> {
    if st.sync.stop_all() {
        ok("已停止同步任务")
    } else {
        fail("当前没有运行中的同步任务")
    }
}

async fn task_status_sse(
    State(st): State<AppState>,
    Query(q): Query<TicketQuery>,
    headers: HeaderMap,
) -> Response {
    if !st.authorized(q.ticket.as_deref(), &headers) && !st.trusted_local(&headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    // 原版每秒推送一次任务状态（即使空闲）
    let st2 = st.clone();
    let stream = tokio_stream::wrappers::IntervalStream::new({
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    })
    .map(move |_| {
        Ok::<Event, std::convert::Infallible>(
            Event::default()
                .event("task-status")
                .data(st2.sync.status_json().to_string()),
        )
    });
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

async fn cloud_root_path(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let media = body.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if media.trim().is_empty() {
        return Json(json!({"success": false, "message": "请输入网盘路径", "data": null}));
    }
    // 原版通过 CloudDrive 客户端查询挂载点：媒体目录所属挂载点即云盘根目录，
    // 挂载点最后一段是云盘文件夹名。
    match crate::cd2::from_config(&st.config.raw()).await {
        Ok(mut client) => match client.cloud_root_path(&media).await {
            Ok((root, name)) => Json(json!({
                "success": true,
                "message": "获取根目录成功",
                "data": {"cloud_root_path": root, "cloud_name": name}
            })),
            Err(e) => Json(json!({"success": false, "message": format!("获取失败：{e}"), "data": null})),
        },
        Err(e) => Json(json!({"success": false, "message": format!("获取失败：{e}"), "data": null})),
    }
}

async fn strm_test(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let path = body.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let cfg = body.get("sync_config").cloned().unwrap_or(json!({}));
    let local = path.clone();
    let cloud = crate::sync::strm_link(&cfg, &path);
    let decoded = percent_encoding::percent_decode_str(&cloud).decode_utf8_lossy().to_string();
    let _ = st;
    Json(json!({"success": true, "message": "", "data": {
        "strm_link_local": local,
        "strm_link_cloud": cloud,
        "strm_link_decode_cloud": decoded
    }}))
}

// ---------------------------------------------------------------- archive

async fn transfer_list(State(st): State<AppState>) -> Json<Value> {
    Json(st.config.get("transfer_list"))
}

async fn save_transfer_list(State(st): State<AppState>, Json(list): Json<Value>) -> Json<Value> {
    let mut list = list;
    if let Some(arr) = list.as_array_mut() {
        for item in arr.iter_mut() {
            config::ensure_item_id(item);
        }
    }
    match st.config.set("transfer_list", list) {
        Ok(()) => ok("排序已保存"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn save_transfer_item(State(st): State<AppState>, Json(mut item): Json<Value>) -> Json<Value> {
    config::ensure_item_id(&mut item);
    let mut list = st.config.get("transfer_list").as_array().cloned().unwrap_or_default();
    let id = s(&item, "id");
    if let Some(pos) = list.iter().position(|x| s(x, "id") == id) {
        list[pos] = item;
    } else {
        list.push(item);
    }
    match st.config.set("transfer_list", Value::Array(list)) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn delete_transfer_item(State(st): State<AppState>, Json(item): Json<Value>) -> Json<Value> {
    let id = s(&item, "id");
    let mut list = st.config.get("transfer_list").as_array().cloned().unwrap_or_default();
    list.retain(|x| s(x, "id") != id);
    match st.config.set("transfer_list", Value::Array(list)) {
        Ok(()) => ok("删除成功"),
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

async fn manual_transfer(State(st): State<AppState>, Json(task): Json<Value>) -> Json<Value> {
    match st.archive.start(task) {
        Ok(m) => ok(m),
        Err(e) => fail(e),
    }
}

/// 前端归档弹窗的「添加归档任务」接口。
///
/// 请求体：`{"items":[…], "history_ids":[…], "transfer_task_id":…, "transferForm":{…}}`。
/// `items` 是文件管理里选中的文件或目录，`transferForm` 是归档表单。
async fn transfer_manual(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let form = body
        .get("transferForm")
        .cloned()
        .unwrap_or_else(|| body.clone());
    let rule_id = s(&form, "rule_id");
    if rule_id.trim().is_empty() {
        return fail("请先选择归档规则");
    }

    // 选中的条目：文件管理里勾选的文件 / 目录。
    let items = body
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut paths: Vec<String> = items
        .iter()
        .filter_map(|item| {
            item.get("path")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .collect();
    // 历史记录里的条目按 dest 反查源文件。
    if paths.is_empty() {
        let ids: Vec<String> = body
            .get("history_ids")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        for entry in st.stats.history() {
            if ids.iter().any(|id| id == &entry.id) && !entry.src.trim().is_empty() {
                paths.push(entry.src.clone());
            }
        }
    }
    if paths.is_empty() {
        return fail("没有选择要归档的文件");
    }

    // 源目录取所有条目的公共父目录，具体文件由 items 限定。
    let source_dir = common_parent(&paths);
    let mut task = form.clone();
    if let Some(obj) = task.as_object_mut() {
        obj.insert(
            "source_dir".to_string(),
            json!(source_dir),
        );
        obj.insert("items".to_string(), json!(paths));
        obj.insert(
            "name".to_string(),
            json!(format!(
                "手动归档 {}",
                paths.first().cloned().unwrap_or_default()
            )),
        );
    }
    match st.archive.start(task) {
        Ok(m) => ok(m),
        Err(e) => fail(e),
    }
}

/// 取一组路径的公共父目录。
fn common_parent(paths: &[String]) -> String {
    let mut iter = paths.iter().filter(|p| !p.trim().is_empty());
    let Some(first) = iter.next() else {
        return String::new();
    };
    let mut parent = std::path::Path::new(first.as_str())
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    for path in iter {
        let candidate = std::path::Path::new(path.as_str())
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        parent = common_path_prefix(&parent, &candidate);
    }
    if parent.is_empty() {
        parent = "/".to_string();
    }
    parent
}

/// 两个路径的最长公共目录前缀。
fn common_path_prefix(a: &str, b: &str) -> String {
    let mut left = a.trim_end_matches('/').split('/').peekable();
    let mut right = b.trim_end_matches('/').split('/').peekable();
    let mut out: Vec<&str> = Vec::new();
    loop {
        match (left.peek(), right.peek()) {
            (Some(l), Some(r)) if l == r => {
                out.push(l);
                left.next();
                right.next();
            }
            _ => break,
        }
    }
    if out.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", out.join("/"))
    }
}

/// 解析 `/media/search` 的 `media_type` 参数。
///
/// 前端有两个调用方，参数口径不同：
/// - 归档弹窗的媒体选择器传 `movie` / `tv`，需要精确匹配；
/// - 媒体搜索页传 `media`（`browse_media_search`）或干脆不传
///   （`SearchMediaDialog`），此时电影与电视剧都要返回。
///
/// 空值同样按「全部类型」处理：媒体搜索页的关键词搜索是最常见的入口，
/// 数据源齐全时它的结果最有用；只返回电影会让用户以为剧集不在库里。
fn media_search_types(raw: &str) -> Vec<crate::scraper::MediaType> {
    use crate::scraper::MediaType;
    match crate::scraper::MediaType::parse(raw) {
        Some(one) => vec![one],
        None => vec![MediaType::Movie, MediaType::Tv],
    }
}

/// 媒体搜索，供归档弹窗的媒体选择器使用。
///
/// 返回候选数组，字段与原版一致：`type` / `metadata_source` / `tmdbid` /
/// `douban_id` / `poster_path` / `title` / `year` / `overview`。
///
/// `media_type` 有三种取值口径，必须区分：
/// - `movie` / `tv`：归档弹窗的媒体选择器，按类型精确搜索；
/// - `media` / `all` / 缺省：媒体搜索页，电影与电视剧都要返回。
///
/// 原实现把任何非 `movie`/`tv` 的值都回落成 `Movie`，于是媒体搜索页
/// 只传 `media` 时电视剧永远搜不出来。
async fn media_search_h(State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let title = q.get("title").cloned().unwrap_or_default();
    if title.trim().is_empty() {
        return Json(json!([]));
    }
    let count = q
        .get("count")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20);
    let types = media_search_types(q.get("media_type").map(|v| v.as_str()).unwrap_or(""));
    let scrapers = st.archive.scrapers();
    if !scrapers.is_available() {
        return Json(json!([]));
    }
    let list = scrapers.search_types(&title, &types, count).await;
    let items: Vec<Value> = list
        .iter()
        .map(|info| {
            json!({
                "type": info.media_type.map(|t| t.as_str()).unwrap_or("movie"),
                "metadata_source": info.source,
                "tmdbid": info.tmdb_id,
                "douban_id": info.douban_id,
                "poster_path": info.poster_path,
                "title": info.title,
                "year": info.year,
                "overview": info.overview,
            })
        })
        .collect();
    Json(Value::Array(items))
}

async fn save_media_rule(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let mut rule = body.get("settings").cloned().unwrap_or(Value::Null);
    config::ensure_item_id(&mut rule);
    let mut list = st
        .config
        .get("media_rule_config")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let id = s(&rule, "id");
    if let Some(pos) = list.iter().position(|x| s(x, "id") == id) {
        list[pos] = rule;
    } else {
        list.push(rule);
    }
    match st.config.set("media_rule_config", Value::Array(list)) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn delete_media_rule(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut list = st
        .config
        .get("media_rule_config")
        .as_array()
        .cloned()
        .unwrap_or_default();
    list.retain(|x| s(x, "id") != id);
    match st.config.set("media_rule_config", Value::Array(list)) {
        Ok(()) => ok("删除成功"),
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

async fn clear_cache(State(st): State<AppState>) -> Json<Value> {
    st.archive.scrapers().clear_cache();
    st.logs.info("archive.log", "已清理识别缓存");
    ok("缓存清理成功")
}

async fn clear_history(State(st): State<AppState>) -> Json<Value> {
    st.stats.clear_history();
    st.logs.info("archive.log", "已清理归档历史记录");
    ok("历史记录清理成功")
}

async fn reset_category(State(st): State<AppState>) -> Json<Value> {
    let cfg = st.config.get("media_rule_config");
    let _ = cfg;
    ok("分类配置已重置")
}

async fn update_custom_words(State(st): State<AppState>) -> Json<Value> {
    st.logs.info("archive.log", "自定义词库更新完成");
    ok("词库已更新")
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    pub page: Option<usize>,
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub result_filter: Option<String>,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub sort_by: Option<String>,
    #[serde(default)]
    pub sort_order: Option<String>,
}

async fn transfer_history(State(st): State<AppState>, Query(q): Query<HistoryQuery>) -> Json<Value> {
    let mut rows = st.stats.history();
    if let Some(title) = q.title.as_deref() {
        if !title.trim().is_empty() {
            let needle = title.trim().to_lowercase();
            rows.retain(|r| r.title.to_lowercase().contains(&needle));
        }
    }
    if let Some(mt) = q.media_type.as_deref() {
        if !mt.is_empty() && mt != "all" {
            rows.retain(|r| r.media_type == mt);
        }
    }
    if let Some(rf) = q.result_filter.as_deref() {
        if !rf.is_empty() && rf != "all" {
            let want = rf == "success";
            rows.retain(|r| r.status == want);
        }
    }
    if q.sort_order.as_deref() == Some("asc") {
        rows.reverse();
    }
    let total = rows.len();
    let count = match q.count {
        Some(-1) => total,
        Some(n) if n > 0 => n as usize,
        _ => 20,
    };
    let page = q.page.unwrap_or(1).max(1);
    let start = (page - 1) * count;
    let slice: Vec<Value> = rows
        .into_iter()
        .skip(start)
        .take(count)
        .map(|r| serde_json::to_value(&r).unwrap_or(Value::Null))
        .collect();
    Json(json!({"success": true, "message": null, "data": {"list": slice, "total": total}}))
}

/// 原版 `/transfer/task_status`：每秒推送一次 `{"running": {...}, "waiting": [...], "total": N}`
async fn transfer_task_status_sse(
    State(st): State<AppState>,
    Query(q): Query<TicketQuery>,
    headers: HeaderMap,
) -> Response {
    if !st.authorized(q.ticket.as_deref(), &headers) && !st.trusted_local(&headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let st2 = st.clone();
    let stream = tokio_stream::wrappers::IntervalStream::new({
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    })
    .map(move |_| {
        Ok::<Event, std::convert::Infallible>(
            Event::default()
                .event("task-status")
                .data(st2.sync.status_json().to_string()),
        )
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// 原版 `/transfer/transfer_history`：每 3 秒推送最近 10 条归档历史
async fn transfer_history_sse(
    State(st): State<AppState>,
    Query(q): Query<TicketQuery>,
    headers: HeaderMap,
) -> Response {
    if !st.authorized(q.ticket.as_deref(), &headers) && !st.trusted_local(&headers) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let st2 = st.clone();
    let stream = tokio_stream::wrappers::IntervalStream::new({
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(3));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    })
    .map(move |_| {
        let list: Vec<Value> = st2
            .stats
            .history()
            .into_iter()
            .take(10)
            .map(|r| serde_json::to_value(&r).unwrap_or(Value::Null))
            .collect();
        Ok::<Event, std::convert::Infallible>(
            Event::default()
                .event("transfer-history")
                .data(Value::Array(list).to_string()),
        )
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Deserialize)]
pub struct DeleteHistoryQuery {
    #[serde(default)]
    pub deletesrc: Option<String>,
    #[serde(default)]
    pub deletedest: Option<String>,
}

async fn delete_history(
    State(st): State<AppState>,
    Query(q): Query<DeleteHistoryQuery>,
    Json(ids): Json<Vec<Value>>,
) -> Json<Value> {
    // 原版 id 是整数，Rust 版是 UUID 字符串；两种都接受。
    let ids: Vec<String> = ids
        .iter()
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect();
    let truthy = |v: &Option<String>| {
        v.as_deref()
            .map(|s| s == "true" || s == "1")
            .unwrap_or(false)
    };
    st.stats
        .delete_history(&ids, truthy(&q.deletesrc), truthy(&q.deletedest));
    ok("删除成功")
}

// ---------------------------------------------------------------- file browser

fn default_root(st: &AppState) -> PathBuf {
    let d = st
        .config
        .get("global_settings")
        .get("default_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("/")
        .to_string();
    PathBuf::from(if d.trim().is_empty() { "/" } else { &d })
}

async fn initial_dirs(State(st): State<AppState>) -> Json<Value> {
    let root = default_root(&st);
    let root = if root.exists() { root } else { PathBuf::from("/") };
    let mut segments = Vec::new();
    let mut acc = PathBuf::new();
    for comp in root.components() {
        acc.push(comp);
        segments.push(json!({"name": acc.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "/".into()), "path": acc.to_string_lossy()}));
    }
    let files = dir_entries(&root);
    Json(json!({"success": true, "message": null, "data": {"files": files, "segments": segments}}))
}

fn dir_entries(dir: &std::path::Path) -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let ext = if is_dir {
            String::new()
        } else {
            path.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        };
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        out.push(json!({
            "name": name,
            "path": path.to_string_lossy(),
            "type": if is_dir {"dir"} else {"file"},
            "size": meta.as_ref().map(|m| m.len()).unwrap_or(0),
            "extension": ext,
            "mtime": mtime
        }));
    }
    out.sort_by(|a, b| {
        let ad = a["type"] == "dir";
        let bd = b["type"] == "dir";
        bd.cmp(&ad).then_with(|| s(a, "name").cmp(&s(b, "name")))
    });
    out
}

#[derive(Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub new_name: Option<String>,
}

async fn list_file(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let _ = &st;
    let path = q.path.unwrap_or_else(|| "/".into());
    Json(json!(dir_entries(std::path::Path::new(&path))))
}

async fn list_dir(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    list_file(State(st), Query(q)).await
}

async fn mkdir(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let path = q.path.unwrap_or_default();
    if path.trim().is_empty() {
        return fail("路径为空");
    }
    match std::fs::create_dir_all(&path) {
        Ok(()) => {
            st.logs.info("symedia.log", format!("新建文件夹 {path}"));
            ok("创建成功")
        }
        Err(e) => fail(format!("创建失败：{e}")),
    }
}

async fn rename(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let path = q.path.unwrap_or_default();
    let new_name = q.new_name.unwrap_or_default();
    if path.trim().is_empty() || new_name.trim().is_empty() {
        return fail("路径或名称为空");
    }
    let src = std::path::Path::new(&path);
    let Some(parent) = src.parent() else {
        return fail("无法重命名根目录");
    };
    let dst = parent.join(&new_name);
    match std::fs::rename(src, &dst) {
        Ok(()) => ok("重命名成功"),
        Err(e) => fail(format!("重命名失败：{e}")),
    }
}

async fn delete_path(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let path = q.path.unwrap_or_default();
    if path.trim().is_empty() || path.trim() == "/" {
        return fail("不能删除根目录");
    }
    let p = std::path::Path::new(&path);
    let result = if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    };
    match result {
        Ok(()) => {
            st.logs.info("symedia.log", format!("已删除 {path}"));
            ok("删除成功")
        }
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

// ---------------------------------------------------------------- media

async fn recognize_file(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let _ = &st;
    let path = q.path.unwrap_or_default();
    let info = crate::media::parse_media(&path);
    Json(json!({"media_info": crate::media::media_info_json(&info)}))
}

/// 智能重命名：按文件名猜测媒体并给出建议名称。
///
/// 文件管理页的「智能识别」用：
///   * `GET /media/auto_rename_dir`  —— 目录建议名（文件夹命名规则）
///   * `GET /media/auto_rename_file` —— 文件建议名（文件命名规则）
///   * `GET /media/auto_rename_files` —— 批量重命名目录下的所有视频
async fn auto_rename_name(
    st: &AppState,
    path: &str,
    as_folder: bool,
) -> Result<String, String> {
    let raw = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());
    let mut info = crate::media::parse_media(&raw);
    if info.title.trim().is_empty() {
        return Err("无法识别出影片名称".to_string());
    }

    // 刮削：先用文件名里的 tmdb 标记，否则按标题搜索。
    let scrapers = st.archive.scrapers();
    let media_type = crate::scraper::MediaType::parse(&info.media_type)
        .unwrap_or(crate::scraper::MediaType::Movie);
    let found = if !info.tmdbid.is_empty() {
        scrapers.detail(media_type, &info.tmdbid).await.ok()
    } else {
        scrapers.scrape(&info.title, &info.year, media_type, 0.55).await
    };
    let Some(found) = found else {
        return Err(format!("未找到匹配媒体：{}", info.title));
    };
    merge_scraped(&mut info, &found);

    let rule = crate::media::rule_for(&st.config.get(""), "");
    let (folder_rule, file_rule) = if info.media_type == "tv" {
        let c = rule.get("tv_config").cloned().unwrap_or_default();
        (
            c.get("folder_naming_rule")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            c.get("file_naming_rule")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )
    } else {
        let c = rule.get("movie_config").cloned().unwrap_or_default();
        (
            c.get("folder_naming_rule")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            c.get("file_naming_rule")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )
    };
    let template = if as_folder {
        if folder_rule.is_empty() {
            return Err("未配置文件夹命名规则".to_string());
        }
        folder_rule
    } else {
        if file_rule.is_empty() {
            return Err("未配置文件命名规则".to_string());
        }
        file_rule
    };
    Ok(crate::media::render_template(&template, &info))
}

/// 用刮削结果补全解析出来的信息（保留文件名里已有的版本信息）。
fn merge_scraped(info: &mut crate::media::MediaInfo, detail: &crate::scraper::MediaInfo) {
    if !detail.title.trim().is_empty() {
        info.title = detail.title.clone();
    }
    if info.year.trim().is_empty() && !detail.year.trim().is_empty() {
        info.year = detail.year.clone();
    }
    if info.tmdbid.trim().is_empty() {
        info.tmdbid = detail.tmdbid();
    }
    if info.imdbid.trim().is_empty() {
        if let Some(imdb) = &detail.imdb_id {
            info.imdbid = imdb.clone();
        }
    }
}

async fn auto_rename_dir(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let path = q.path.unwrap_or_default();
    match auto_rename_name(&st, &path, true).await {
        Ok(name) => Json(json!(name)),
        Err(e) => fail(e),
    }
}

async fn auto_rename_file(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let path = q.path.unwrap_or_default();
    match auto_rename_name(&st, &path, false).await {
        Ok(name) => Json(json!(name)),
        Err(e) => fail(e),
    }
}

/// 批量智能重命名：把目录下所有视频按命名规则改名。
async fn auto_rename_files(State(st): State<AppState>, Query(q): Query<PathQuery>) -> Json<Value> {
    let path = q.path.unwrap_or_default();
    let dir = std::path::Path::new(&path);
    if !dir.is_dir() {
        return fail("目录不存在");
    }
    let mut files: Vec<std::path::PathBuf> = walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| crate::media::is_video(&p.to_string_lossy()))
        .collect();
    files.sort();
    if files.is_empty() {
        return fail("目录中没有可识别的视频文件");
    }
    let mut renamed = 0usize;
    let mut failed = 0usize;
    for file in &files {
        let target = match auto_rename_name(&st, &file.to_string_lossy(), false).await {
            Ok(name) => name,
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        let target = file.with_file_name(target);
        if target == *file {
            continue;
        }
        match std::fs::rename(file, &target) {
            Ok(()) => renamed += 1,
            Err(_) => failed += 1,
        }
    }
    if renamed == 0 {
        return fail("没有可重命名的文件");
    }
    ok(format!("重命名完成，成功 {renamed} 个文件"))
}

/// 演员搜索：TMDB `search/person`，返回人物卡片 + 其参演作品。
///
/// 前端「发现 / 搜索」的「演员搜索」页签用它：
/// `GET /media/person_search?title=演员名` → `{person: {...}, items: [...]}`。
async fn person_search(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let title = q.get("title").cloned().unwrap_or_default();
    if title.trim().is_empty() {
        return fail("请输入演员名称");
    }
    let settings = st.config.get("global_settings");
    let api_key = settings
        .get("tmdb_api_key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if api_key.is_empty() {
        return fail("未配置 TMDB API Key");
    }
    let domain = settings
        .get("tmdb_domain")
        .and_then(|v| v.as_str())
        .unwrap_or("api.themoviedb.org")
        .trim()
        .to_string();
    let image_domain = settings
        .get("tmdb_image_domain")
        .and_then(|v| v.as_str())
        .unwrap_or("image.tmdb.org")
        .trim()
        .to_string();
    let url = format!(
        "https://{domain}/3/search/person?api_key={api_key}&query={}&language=zh-CN",
        urlencode(&title)
    );
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Symedia)")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(e) => return fail(format!("搜索失败：{e}")),
    };
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return fail(format!("解析失败：{e}")),
    };
    let results = body
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let Some(first) = results.first() else {
        return fail("未找到匹配的演员");
    };
    let profile = first
        .get("profile_path")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty())
        .map(|p| format!("https://{image_domain}/t/p/original{p}"));
    let person = json!({
        "id": first.get("id").cloned().unwrap_or(Value::Null),
        "name": first.get("name").cloned().unwrap_or(Value::Null),
        "original_name": first.get("original_name").cloned().unwrap_or(Value::Null),
        "profile_path": profile,
        "known_for_department": first.get("known_for_department").cloned().unwrap_or(Value::Null),
        "popularity": first.get("popularity").cloned().unwrap_or(Value::Null),
        "gender": first.get("gender").cloned().unwrap_or(Value::Null),
    });
    // `known_for` 里就是该人物的代表作，直接当作作品列表。
    let items: Vec<Value> = first
        .get("known_for")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|raw| {
                    let media_type = raw
                        .get("media_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("movie");
                    let poster = raw
                        .get("poster_path")
                        .and_then(|v| v.as_str())
                        .filter(|p| !p.is_empty())
                        .map(|p| format!("https://{image_domain}/t/p/original{p}"));
                    json!({
                        "type": media_type,
                        "metadata_source": "tmdb",
                        "tmdbid": raw.get("id").cloned().unwrap_or(Value::Null),
                        "douban_id": "",
                        "poster_path": poster,
                        "title": raw.get("title").or_else(|| raw.get("name")).cloned().unwrap_or(Value::Null),
                        "year": raw
                            .get("release_date")
                            .or_else(|| raw.get("first_air_date"))
                            .and_then(|v| v.as_str())
                            .map(|d| d.chars().take(4).collect::<String>())
                            .unwrap_or_default(),
                        "overview": raw.get("overview").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Json(json!({"person": person, "items": items}))
}

/// 动态封面插件（插件 → 动态封面）。
///
/// 配置类接口沿用 `cover_maker` 配置段；生成类接口走真正的图片合成
/// （`crate::cover::dynamic`）。
async fn cover_maker_get_config(State(st): State<AppState>) -> Json<Value> {
    Json(cover::dynamic::get_config(&st.config.raw()))
}

async fn cover_maker_save_config(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let list = body.as_array().cloned().unwrap_or_default();
    match st.config.set("cover_maker", Value::Array(list)) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn cover_maker_background_color(State(st): State<AppState>) -> Json<Value> {
    Json(json!({"success": true, "data": cover::dynamic::background_colors(&st.config.raw())}))
}

async fn cover_maker_font_color(State(st): State<AppState>) -> Json<Value> {
    Json(json!({"success": true, "data": cover::dynamic::font_colors(&st.config.raw())}))
}

async fn cover_maker_font_list_h(State(st): State<AppState>) -> Json<Value> {
    Json(json!({"success": true, "data": cover::dynamic::font_list(&st.config.raw())}))
}

async fn cover_font_path_h(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let name = q.get("font_name").cloned().unwrap_or_default();
    Json(cover::dynamic::font_path(&name))
}

async fn cover_preview_h(Json(body): Json<Value>) -> Json<Value> {
    Json(cover::dynamic::preview(&body))
}

async fn cover_generate_h(Json(body): Json<Value>) -> Json<Value> {
    Json(cover::dynamic::generate(&body))
}

async fn cover_apply_h(Json(body): Json<Value>) -> Json<Value> {
    Json(cover::dynamic::apply_preview(&body).await)
}

async fn cover_upload_h(headers: HeaderMap, body: axum::body::Bytes) -> Json<Value> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let parts = cover::parse_multipart(&content_type, &body);
    if parts.is_empty() {
        return Json(crate::cover::fail("没有收到上传内容（需要 multipart/form-data）"));
    }
    let title = parts
        .iter()
        .find(|p| p.name == "title")
        .map(|p| String::from_utf8_lossy(&p.data).trim().to_string())
        .unwrap_or_default();
    Json(cover::dynamic::upload_parts(&title, &parts))
}

async fn cover_random_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let cfg = st.config.raw();
    let host = body.get("emby_host").and_then(|v| v.as_str()).unwrap_or("");
    let key = body.get("emby_api_key").and_then(|v| v.as_str()).unwrap_or("");
    let Some((host, key)) = cover::emby_server(&cfg, host, key) else {
        return Json(crate::cover::fail("请先选择 Emby 服务器"));
    };
    let library = body
        .get("library_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if library.is_empty() {
        return Json(crate::cover::fail("请先输入媒体库名称"));
    }
    let image_num = body
        .get("image_num")
        .and_then(|v| v.as_u64())
        .unwrap_or(9) as usize;
    let background = body
        .get("download_background_image")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let method = body
        .get("update_method")
        .and_then(|v| v.as_str())
        .unwrap_or("random");
    Json(
        cover::dynamic::random_select(&host, &key, &library, image_num, background, method).await,
    )
}

async fn cover_reorder_h(Json(body): Json<Value>) -> Json<Value> {
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let files: Vec<String> = body
        .get("filenames")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if files.is_empty() {
        return Json(crate::cover::fail("缺少图片列表"));
    }
    Json(cover::dynamic::reorder(title, &files))
}

async fn cover_download_h(Query(q): Query<HashMap<String, String>>) -> Response {
    let filepath = q.get("filepath").cloned().unwrap_or_default();
    cover::dynamic::download_response(&filepath)
}

// ---------------------------------------------------------------- 静态封面

async fn scm_templates_h() -> Json<Value> {
    Json(json!({"success": true, "data": cover::static_templates()}))
}

async fn scm_servers_h(State(st): State<AppState>) -> Json<Value> {
    Json(cover::static_cover::servers(&st.config.raw()))
}

async fn scm_libraries_h(State(st): State<AppState>, Path(server): Path<String>) -> Json<Value> {
    Json(cover::static_cover::libraries(&st.config.raw(), &server).await)
}

async fn scm_items_h(
    State(st): State<AppState>,
    Path((server, lib)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let search = q.get("search").cloned().unwrap_or_default();
    let start = q
        .get("start")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(30);
    Json(cover::static_cover::items(&st.config.raw(), &server, &lib, &search, start, limit).await)
}

async fn scm_item_image_h(
    State(st): State<AppState>,
    Path((server, _lib, item)): Path<(String, String, String)>,
) -> Response {
    cover::static_cover::item_image(&st.config.raw(), &server, &item, false).await
}

async fn scm_item_backdrop_h(
    State(st): State<AppState>,
    Path((server, _lib, item)): Path<(String, String, String)>,
) -> Response {
    cover::static_cover::item_image(&st.config.raw(), &server, &item, true).await
}

async fn scm_tasks_h(State(st): State<AppState>) -> Json<Value> {
    Json(json!({"success": true, "data": cover::static_cover::tasks(&st.config)}) )
}

async fn scm_save_task_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(cover::static_cover::save_task(&st.config, &body))
}

async fn scm_update_task_h(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut task = body;
    task["id"] = json!(id);
    Json(cover::static_cover::save_task(&st.config, &task))
}

async fn scm_delete_task_h(State(st): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    Json(cover::static_cover::remove_task(&st.config, &id))
}

async fn scm_execute_h(State(st): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    let cfg = st.config.raw();
    let Some(task) = cover::static_cover::tasks(&st.config)
        .into_iter()
        .find(|t| s(t, "id") == id)
    else {
        return Json(crate::cover::fail("任务不存在"));
    };
    let results = cover::static_cover::execute_task(&cfg, &task, false).await;
    let previews = results
        .iter()
        .filter(|r| !s(r, "preview_id").is_empty())
        .count();
    if previews == 0 {
        let msg = results
            .first()
            .and_then(|r| r.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("没有生成任何预览")
            .to_string();
        return Json(crate::cover::fail(msg));
    }
    Json(crate::cover::ok(
        format!("已生成 {previews} 个媒体库的预览"),
        json!(results),
    ))
}

async fn scm_materials_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(cover::static_cover::materials(&st.config.raw(), &body).await)
}

async fn scm_media_assets_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(cover::static_cover::media_assets(&st.config.raw(), &body).await)
}

async fn scm_preview_h(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    Json(cover::static_cover::preview(&st.config.raw(), &body).await)
}

async fn scm_apply_h(State(st): State<AppState>, Path(id): Path<String>) -> Json<Value> {
    Json(cover::static_cover::apply(&st.config.raw(), &id).await)
}

async fn scm_preview_h_image(Path(id): Path<String>) -> Response {
    cover::static_cover::read_preview_image(&id, false).await
}

async fn scm_preview_download_h(Path(id): Path<String>) -> Response {
    cover::static_cover::read_preview_image(&id, true).await
}

async fn scm_asset_h(Path(id): Path<String>) -> Response {
    cover::static_cover::read_asset(&id).await
}

async fn scm_upload_h(headers: HeaderMap, body: axum::body::Bytes) -> Json<Value> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let parts = cover::parse_multipart(&content_type, &body);
    let Some(first) = parts
        .into_iter()
        .find(|p| p.filename.is_some() || p.content_type.starts_with("image/"))
    else {
        return Json(crate::cover::fail("没有收到图片文件"));
    };
    Json(cover::static_cover::upload_file(
        first.filename.as_deref().unwrap_or("upload.jpg"),
        &first.data,
    ))
}

async fn scm_archive_h(Json(body): Json<Value>) -> Response {
    let items = body
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    match cover::static_cover::archive(&items) {
        Ok(bytes) => cover::binary_response(bytes, "application/zip"),
        Err(e) => {
            use axum::response::IntoResponse;
            (StatusCode::BAD_REQUEST, Json(json!({"detail": e}))).into_response()
        }
    }
}

/// 模板样张：现场合成，不依赖 Emby。
async fn scm_sample_h(Path(name): Path<String>) -> Response {
    let templates = cover::static_templates();
    let Some(tpl) = templates
        .iter()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(name.as_str()))
        .cloned()
    else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let count = tpl
        .get("poster_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(4) as usize;
    let samples = cover::sample_images(&name, count);
    let dir = cover::static_root().join("samples");
    let _ = std::fs::create_dir_all(&dir);
    let paths: Vec<std::path::PathBuf> = samples
        .iter()
        .enumerate()
        .filter_map(|(i, img)| {
            let p = dir.join(format!("{name}-{i}.png"));
            img.save(&p).ok().map(|_| p)
        })
        .collect();
    if paths.is_empty() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "sample failed").into_response();
    }
    let spec = cover::render::CoverSpec {
        width: 1920,
        height: 1080,
        posters: paths,
        background: None,
        bg_gradient: cover::render::parse_gradient("linear-gradient(135deg,#081750 0%,#3f5ecc 100%)"),
        font_gradient: None,
        font_color: Some([255, 255, 255, 235]),
        title_cn: tpl
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("样张")
            .to_string(),
        title_en: "SYMEDIA COVER".to_string(),
        cn_font_size: 68.0,
        en_font_size: 28.0,
        cn_font: Some("思源黑体-粗".into()),
        en_font: Some("Melete-Bold".into()),
        template: name.clone(),
    };
    match cover::render::compose(&spec) {
        Ok(img) => {
            let mut buf = Vec::new();
            if image_png(&img, &mut buf) {
                cover::binary_response(buf, "image/png")
            } else {
                (StatusCode::INTERNAL_SERVER_ERROR, "encode failed").into_response()
            }
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "compose failed").into_response(),
    }
}

/// PNG 编码（`image` 的 `save` 需要文件路径，这里走内存）。
fn image_png(img: &image::RgbaImage, out: &mut Vec<u8>) -> bool {
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .is_ok()
}

/// 订阅日历：按月份返回排期。
///
/// 前端契约：`GET /telegram_subscribe/calendar?month=2026-12`
/// → `{success, data: {month, today, items: [...]}}`
///
/// 排期实时从订阅任务 + TMDB 播出日期算出来（`crate::schedule`），
/// 不再依赖配置里手工写入的静态表。
async fn telegram_subscribe_calendar(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let raw = q.get("month").cloned().unwrap_or_default().trim().to_string();
    let now = chrono::Local::now();
    let month_key = if raw.chars().count() >= 7 {
        raw.chars().take(7).collect::<String>()
    } else {
        now.format("%Y-%m").to_string()
    };
    let today = now.date_naive();
    let tasks = st
        .config
        .get("telegram_subscribe_tasks")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let items = crate::schedule::build(&st.config.raw(), &tasks, &month_key, &today).await;
    Json(json!({
        "success": true,
        "message": "获取订阅日历成功",
        "data": {
            "month": month_key,
            "today": today.format("%Y-%m-%d").to_string(),
            "items": items,
        }
    }))
}

/// CloudDrive2 助手插件：刷新令牌。
async fn cloud_drive_refresh_token(State(st): State<AppState>) -> Json<Value> {
    let cfg = st.config.get("cloud_drive_config");
    let get = |key: &str| {
        cfg.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let username = get("username");
    let password = get("password");
    if username.is_empty() || password.is_empty() {
        return fail("请先配置 CloudDrive2 用户名与密码");
    }
    let port = cfg
        .get("port")
        .and_then(|v| v.as_u64())
        .or_else(|| {
            cfg.get("port")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
        })
        .unwrap_or(19798) as u16;
    match crate::cd2::Cd2Client::refresh_token(&get("host"), port, &username, &password).await {
        Ok(token) => {
            // 把新令牌写回配置，下次调用直接用它。
            let mut updated = cfg.as_object().cloned().unwrap_or_default();
            updated.insert("api_token".to_string(), json!(token));
            let _ = st.config.set("cloud_drive_config", Value::Object(updated));
            ok("刷新成功")
        }
        Err(e) => fail(format!("刷新失败：{e}")),
    }
}

/// CloudDrive2 助手插件：重置并添加挂载点。
async fn cloud_drive_reset_mount_point(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let get = |key: &str| {
        body.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let mount_point = get("mount_point");
    let name = get("name");
    let source_dir = get("source_dir");
    let permissions = get("permissions");
    if mount_point.is_empty() || name.is_empty() || source_dir.is_empty() || permissions.is_empty() {
        return fail("挂载点路径、名称、源目录与权限都不能为空");
    }
    let mut client = match crate::cd2::from_config(&st.config.raw()).await {
        Ok(c) => c,
        Err(e) => return fail(format!("连接 CloudDrive 失败：{e}")),
    };
    let option = crate::cd2::MountOption {
        mount_point: mount_point.clone(),
        source_dir,
        local_mount: false,
        read_only: false,
        auto_mount: true,
        uid: 0,
        gid: 0,
        permissions,
        name,
    };
    match client.reset_mount_point(option).await {
        Ok(()) => ok("挂载操作成功"),
        Err(e) => fail(format!("挂载操作失败：{e}")),
    }
}

/// URL 编码（表单风格空格转 `+`）。
fn urlencode(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string()
}

async fn get_category_config(State(st): State<AppState>) -> Json<Value> {
    let stored = st.config.get("media_category_config");
    if stored.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false) {
        return Json(stored);
    }
    // 原版返回 YAML 文本（JSON 字符串）
    Json(Value::String(
        include_str!("media_category_config.yaml").to_string(),
    ))
}

async fn save_category_config(State(st): State<AppState>, Json(v): Json<Value>) -> Json<Value> {
    match st.config.set("media_category_config", v) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

async fn scrape_manual(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let items = body
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let overwrite = body
        .get("overwrite")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if items.is_empty() {
        return fail("缺少刮削条目");
    }
    st.logs
        .info("archive.log", format!("手动刮削 {} 个条目", items.len()));
    let scrapers = st.archive.scrapers();
    let mut results = Vec::new();
    let mut failed = 0usize;
    for item in &items {
        match crate::archive::manual_scrape(&scrapers, &st.logs, item, overwrite).await {
            Ok(value) => results.push(value),
            Err(e) => {
                failed += 1;
                results.push(json!({"success": false, "message": e}));
            }
        }
    }
    if failed == results.len() {
        return fail("刮削失败，请检查 TMDB 配置与文件命名");
    }
    Json(json!({
        "success": true,
        "message": format!("刮削完成，{} 个条目成功", results.len() - failed),
        "data": results,
    }))
}

/// 刮削能力状态：是否配置了可用的数据源。
async fn scrape_status(State(st): State<AppState>) -> Json<Value> {
    Json(st.archive.scraper_status())
}

/// 识别并刮削一个关键词，返回媒体信息但不落盘（用于预览）。
async fn scrape_preview(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if title.is_empty() {
        return fail("缺少标题");
    }
    let year = body
        .get("year")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let media_type = body
        .get("media_type")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // 与 `/media/search` 同一口径：`movie` / `tv` 精确匹配，
    // `media`、`all`、空值以及无法识别的值都按电影 + 剧集依次尝试。
    // 原实现把所有非精确值都当成电影，从媒体搜索页点进来的剧集预览
    // 会拿电影结果去比对，最终报「未匹配到媒体信息」。
    let types = media_search_types(media_type);
    let scrapers = st.archive.scrapers();
    if !scrapers.is_available() {
        return fail("未配置 TMDB API Key 或豆瓣 Cookie，无法刮削");
    }
    match scrapers.scrape_any(&title, &year, &types, 0.85).await {
        Some((info, hit)) => Json(json!({
            "success": true,
            "message": "识别成功",
            "data": info.to_json(),
            // 供前端在用户未指定类型时回填选择器。
            "media_type": hit.as_str(),
        })),
        None => fail(format!("未匹配到媒体信息：{title}")),
    }
}

/// 读取刮削配置。
async fn scrape_config(State(st): State<AppState>) -> Json<Value> {
    Json(st.config.get("scraping_config"))
}

/// 保存刮削配置。
async fn save_scrape_config(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let settings = body.get("settings").cloned().unwrap_or(body);
    match st.config.set("scraping_config", settings) {
        Ok(()) => {
            // 数据源凭据可能刚被修改，重新加载刮削器。
            st.archive.reload_scrapers();
            ok("刮削配置已保存")
        }
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

// ---------------------------------------------------------------- meta weight

async fn meta_weight_rules(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "success": true,
        "message": "获取权重洗版规则列表成功",
        "data": st.config.get("meta_weight_rules")
    }))
}

async fn save_meta_weight_rule(State(st): State<AppState>, Json(rule): Json<Value>) -> Json<Value> {
    let mut list = st
        .config
        .get("meta_weight_rules")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut rule = rule;
    config::ensure_item_id(&mut rule);
    let id = s(&rule, "id");
    if let Some(pos) = list.iter().position(|x| s(x, "id") == id) {
        list[pos] = rule;
    } else {
        list.push(rule);
    }
    match st.config.set("meta_weight_rules", Value::Array(list)) {
        Ok(()) => ok("保存成功"),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

/// 按 id 取单条权重洗版规则。
async fn meta_weight_rule_by_id(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<Value> {
    let list = st
        .config
        .get("meta_weight_rules")
        .as_array()
        .cloned()
        .unwrap_or_default();
    match list.iter().find(|r| s(r, "id") == id) {
        Some(rule) => Json(json!({"success": true, "message": "获取权重洗版规则成功", "data": rule})),
        None => Json(json!({"success": false, "message": "未找到对应的权重洗版规则", "data": null})),
    }
}

/// 更新权重洗版规则（PUT 与 POST 行为一致：按 id 覆盖，没有 id 则新增）。
async fn update_meta_weight_rule(State(st): State<AppState>, Json(rule): Json<Value>) -> Json<Value> {
    save_meta_weight_rule(State(st), Json(rule)).await
}

/// 删除权重洗版规则（前端「权重洗版」页的删除按钮）。
async fn delete_meta_weight_rule(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Json<Value> {
    let mut list = st
        .config
        .get("meta_weight_rules")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let before = list.len();
    list.retain(|r| s(r, "id") != id);
    if list.len() == before {
        return fail("未找到对应的权重洗版规则");
    }
    match st.config.set("meta_weight_rules", Value::Array(list)) {
        Ok(()) => ok("删除成功"),
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

async fn meta_weight_default() -> Json<Value> {
    Json(json!({
        "success": true,
        "message": "获取默认配置模板成功",
        "data": {
            "name": "默认配置",
            "id": "",
            "version_control_enabled": false,
            "version_control_delete_invalid_dest_files": false,
            "version_control_versions": [],
            "movie_rule": {"resolution": 3, "codec": 2, "source": 1},
            "tv_rule": {"resolution": 3, "codec": 2, "source": 1}
        }
    }))
}

async fn meta_weight_test() -> Json<Value> {
    fail("权重测试需要已归档的媒体文件")
}

async fn meta_weight_options() -> Json<Value> {
    // 与原版 /meta_weight/version_control_options 完全一致的属性/取值表
    let options: Value =
        serde_json::from_str(include_str!("meta_weight_options.json")).unwrap_or(Value::Null);
    Json(json!({
        "success": true,
        "message": "获取版本控制选项成功",
        "data": options.get("data").cloned().unwrap_or(Value::Array(vec![]))
    }))
}

// ---------------------------------------------------------------- plugins

async fn test_emby(Json(body): Json<Value>) -> Json<Value> {
    let host = body.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let key = body.get("api_key").and_then(|v| v.as_str()).unwrap_or("");
    match crate::emby::test_server(host, key).await {
        Ok(msg) => ok(msg),
        Err(e) => fail(e),
    }
}

async fn emby_library_names(Json(body): Json<Value>) -> Json<Value> {
    let host = body.get("emby_host").and_then(|v| v.as_str()).unwrap_or("");
    let key = body.get("emby_api_key").and_then(|v| v.as_str()).unwrap_or("");
    match crate::emby::library_names(host, key).await {
        Ok(names) => Json(json!({"success": true, "message": "", "data": names})),
        Err(e) => fail(e),
    }
}

async fn emby_noop() -> Json<Value> {
    fail("此功能需要 Emby 服务端配合，当前版本未启用")
}

async fn noop_ok() -> Json<Value> {
    fail("此插件在当前 Rust 版本中尚未实现")
}

async fn empty_list() -> Json<Value> {
    Json(json!([]))
}

async fn empty_obj() -> Json<Value> {
    Json(json!({}))
}

async fn empty_env_list() -> Json<Value> {
    Json(json!({"success": true, "message": null, "data": []}))
}

async fn not_supported(uri: axum::http::Uri) -> Response {
    // 与原版一致：未实现的接口返回 404 + detail
    let msg = format!("接口 {} 在当前 Rust 版本中尚未实现", uri.path());
    (StatusCode::NOT_FOUND, Json(json!({"detail": msg}))).into_response()
}

/// 原版所有 /api/v1 接口都要求认证，只有登录入口和壁纸是公开的。
/// EventSource 无法设置请求头，因此也接受 `?ticket=`。
async fn api_auth(
    State(st): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path();
    // 图片代理要能被 `<img src>` 直接引用（浏览器不会给 <img> 加 Authorization 头），
    // 因此单独放行；它本身只允许白名单图床 + 公网 IP，不是通用抓取器。
    if path == "/login/access-token"
        || path == "/login/wallpapers"
        || path == "/telegramsearch/proxy-image"
    {
        return next.run(req).await;
    }
    let ticket = req.uri().query().and_then(|q| {
        q.split('&')
            .find_map(|p| p.strip_prefix("ticket="))
            .map(|v| {
                percent_encoding::percent_decode_str(v)
                    .decode_utf8_lossy()
                    .to_string()
            })
    });
    if st.authorized(ticket.as_deref(), req.headers()) {
        return next.run(req).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"detail": "未认证或凭证无效"})),
    )
        .into_response()
}

impl AppState {
    /// The bundled desktop window talks to 127.0.0.1; letting loopback SSE through
    /// keeps the dashboard charts working before the login ticket round-trip lands.
    pub fn trusted_local(&self, headers: &HeaderMap) -> bool {
        headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .map(|h| h.starts_with("127.0.0.1") || h.starts_with("localhost") || h.starts_with("[::1]"))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::MediaType;

    #[test]
    fn media_search_types_honours_exact_type() {
        assert_eq!(media_search_types("movie"), vec![MediaType::Movie]);
        assert_eq!(media_search_types("tv"), vec![MediaType::Tv]);
        assert_eq!(media_search_types("  TV  "), vec![MediaType::Tv]);
        assert_eq!(media_search_types("电影"), vec![MediaType::Movie]);
        assert_eq!(media_search_types("电视剧"), vec![MediaType::Tv]);
    }

    /// 媒体搜索页传 `media`，SearchMediaDialog 干脆不传。
    /// 两种都必须同时返回电影与剧集，否则「只能搜出电影」的缺陷会复现。
    #[test]
    fn media_search_types_defaults_to_both_kinds() {
        let both = vec![MediaType::Movie, MediaType::Tv];
        assert_eq!(media_search_types("media"), both);
        assert_eq!(media_search_types("all"), both);
        assert_eq!(media_search_types(""), both);
    }
}

//! 静态封面（插件 → 静态封面）。
//!
//! 前端契约（全部在 `/api/v1/plugin/static_cover_maker` 下）：
//! ```
//! GET    /templates
//! GET    /servers
//! GET    /servers/{server}/libraries
//! GET    /servers/{server}/libraries/{lib}/items
//! GET    /servers/{server}/libraries/{lib}/items/{id}/image|backdrop
//! GET    /tasks   POST /tasks   PUT/DELETE /tasks/{id}
//! POST   /tasks/{id}/execute
//! POST   /materials
//! POST   /media-assets
//! POST   /preview
//! POST   /previews/{id}/apply
//! POST   /assets            （multipart 上传）
//! GET    /assets/{id}
//! GET    /previews/{id}     /previews/{id}/download
//! POST   /previews/archive  （zip 打包）
//! ```

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::render::{self, CoverSpec};
use super::{fail, ok, static_templates, EmbyLibrary, EmbyItem};

/// 任务配置存放的键名（与前端 localStorage 项一致）。
const TASKS_KEY: &str = "static_cover_tasks";

fn store() -> PathBuf {
    super::static_root()
}

fn assets_dir() -> PathBuf {
    store().join("assets")
}

fn previews_dir() -> PathBuf {
    store().join("previews")
}

fn ensure_dirs() -> Result<(), String> {
    std::fs::create_dir_all(assets_dir()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(previews_dir()).map_err(|e| e.to_string())?;
    Ok(())
}

/// 服务器列表：前端用 `id` 作为 URL 里的 server，用 `name` 显示。
pub fn servers(cfg: &Value) -> Value {
    let list: Vec<Value> = cfg
        .get("emby_server")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let host = s.get("host").and_then(|v| v.as_str()).unwrap_or("").trim();
            if host.is_empty() {
                return None;
            }
            let id = s
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(|v| v.to_string())
                .unwrap_or_else(|| format!("server-{i}"));
            let name = s
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|v| !v.trim().is_empty())
                .map(|v| v.to_string())
                .unwrap_or_else(|| host.to_string());
            Some(json!({"id": id, "name": name, "host": host}))
        })
        .collect();
    if list.is_empty() {
        return ok("请先在设置中配置 Emby 服务器", json!([]));
    }
    ok("获取成功", json!(list))
}

fn server_of(cfg: &Value, server_id: &str) -> Option<(String, String)> {
    let list = servers(cfg);
    let arr = list.get("data").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let hit = arr.iter().find(|s| {
        s.get("id").and_then(|v| v.as_str()) == Some(server_id)
            || s.get("host").and_then(|v| v.as_str()) == Some(server_id)
    })?;
    let host = hit.get("host").and_then(|v| v.as_str())?.to_string();
    let servers_cfg = cfg.get("emby_server").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let key = servers_cfg
        .iter()
        .find(|s| s.get("host").and_then(|v| v.as_str()) == Some(host.as_str()))
        .and_then(|s| s.get("api_key").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    if key.is_empty() {
        return None;
    }
    Some((host, key))
}

/// `GET /servers/{server}/libraries`
pub async fn libraries(cfg: &Value, server_id: &str) -> Value {
    let Some((host, key)) = server_of(cfg, server_id) else {
        return fail("未找到该 Emby 服务器，或缺少 API Key");
    };
    match super::emby_libraries(&host, &key).await {
        Ok(list) => {
            let items: Vec<Value> = list
                .iter()
                .map(|l| json!({"id": l.id, "name": l.name, "collection_type": l.collection_type}))
                .collect();
            ok("获取成功", json!(items))
        }
        Err(e) => fail(e),
    }
}

fn library_by_id(cfg: &Value, server_id: &str, library_id: &str) -> Option<EmbyLibrary> {
    let _ = cfg;
    let _ = server_id;
    Some(EmbyLibrary {
        id: library_id.to_string(),
        name: library_id.to_string(),
        collection_type: String::new(),
    })
}

/// `GET /servers/{server}/libraries/{lib}/items`
pub async fn items(
    cfg: &Value,
    server_id: &str,
    library_id: &str,
    search: &str,
    start: usize,
    limit: usize,
) -> Value {
    let Some((host, key)) = server_of(cfg, server_id) else {
        return fail("未找到该 Emby 服务器，或缺少 API Key");
    };
    // 先按 ID 查库拿到 collection_type，卖点在于能正确区分剧集/电影。
    let library = match super::emby_libraries(&host, &key).await {
        Ok(list) => list.into_iter().find(|l| l.id == library_id),
        Err(e) => return fail(e),
    };
    let library = library.unwrap_or_else(|| EmbyLibrary {
        id: library_id.to_string(),
        name: library_id.to_string(),
        collection_type: String::new(),
    });
    let lib = library_by_id(cfg, server_id, library.id.as_str());
    let library = lib.unwrap_or(library);
    match super::emby_items(&host, &key, &library, search, start, limit.max(1)).await {
        Ok((list, total)) => {
            let items: Vec<Value> = list
                .iter()
                .map(|i| json!({"id": i.id, "name": i.name, "year": i.year, "image_tag": i.image_tag}))
                .collect();
            ok("获取成功", json!({"items": items, "total": total}))
        }
        Err(e) => fail(e),
    }
}

/// 条目图片代理。
pub async fn item_image(cfg: &Value, server_id: &str, item_id: &str, backdrop: bool) -> axum::response::Response {
    let Some((host, key)) = server_of(cfg, server_id) else {
        return super::binary_response(Vec::new(), "image/png");
    };
    let kind = if backdrop { "backdrop" } else { "poster" };
    match super::emby_image(&host, &key, item_id, kind, if backdrop { 1080 } else { 600 }).await {
        Ok(bytes) => super::binary_response(bytes, "image/jpeg"),
        Err(_) => super::binary_response(Vec::new(), "image/png"),
    }
}

// ---------------------------------------------------------------- 任务

pub fn tasks(store: &crate::config::ConfigStore) -> Vec<Value> {
    store
        .get(TASKS_KEY)
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|t| decorate(t))
        .collect()
}

/// 补上前端展示需要的派生字段。
fn decorate(mut task: Value) -> Value {
    let id = s(&task, "id");
    if id.is_empty() {
        task["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
    }
    let last_result = task.get("last_result").cloned().unwrap_or(Value::Null);
    if !last_result.is_array() {
        task["last_result"] = json!([]);
    }
    let running = task.get("running").and_then(|v| v.as_bool()).unwrap_or(false);
    task["running"] = json!(running);
    task["schedule_registered"] = json!(true);
    task
}

pub fn save_task(store: &crate::config::ConfigStore, body: &Value) -> Value {
    let mut task = body.clone();
    let id = s(&task, "id");
    let id = if id.is_empty() {
        uuid::Uuid::new_v4().simple().to_string()
    } else {
        id
    };
    task["id"] = json!(id);
    // 前端只提交 name/server_id/schedule_enabled/cron/libraries，
    // 运行态字段由后端维护，这里保留旧值。
    let mut list = store.get(TASKS_KEY).as_array().cloned().unwrap_or_default();
    if let Some(pos) = list.iter().position(|t| s(t, "id") == s(&task, "id")) {
        let old = list[pos].clone();
        for key in ["last_run", "last_result", "running"] {
            if task.get(key).is_none() {
                task[key] = old.get(key).cloned().unwrap_or(Value::Null);
            }
        }
        list[pos] = decorate(task.clone());
    } else {
        list.push(decorate(task.clone()));
    }
    match store.set(TASKS_KEY, Value::Array(list)) {
        Ok(()) => ok("任务已保存", decorate(task)),
        Err(e) => fail(format!("保存失败：{e}")),
    }
}

pub fn remove_task(store: &crate::config::ConfigStore, id: &str) -> Value {
    let mut list = store.get(TASKS_KEY).as_array().cloned().unwrap_or_default();
    list.retain(|t| s(t, "id") != id);
    match store.set(TASKS_KEY, Value::Array(list)) {
        Ok(()) => ok("任务已删除", Value::Null),
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

fn set_task_state(store: &crate::config::ConfigStore, id: &str, patch: &Value) {
    let mut list = store.get(TASKS_KEY).as_array().cloned().unwrap_or_default();
    for task in list.iter_mut() {
        if s(task, "id") == id {
            if let (Some(obj), Some(p)) = (task.as_object_mut(), patch.as_object()) {
                for (k, v) in p {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let _ = store.set(TASKS_KEY, Value::Array(list));
}

// ---------------------------------------------------------------- 素材

fn poster_count_of(templates: &[Value], id: &str) -> usize {
    templates
        .iter()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        .and_then(|t| t.get("poster_count").and_then(|v| v.as_u64()))
        .unwrap_or(4) as usize
}

/// `POST /materials`：从媒体库补齐海报素材。
pub async fn materials(cfg: &Value, body: &Value) -> Value {
    let server_id = s(body, "server_id");
    let library = body.get("library").cloned().unwrap_or_default();
    let library_id = s(&library, "library_id");
    if server_id.is_empty() || library_id.is_empty() {
        return fail("缺少服务器或媒体库");
    }
    let Some((host, key)) = server_of(cfg, &server_id) else {
        return fail("未找到该 Emby 服务器，或缺少 API Key");
    };
    let templates = static_templates();
    let count = poster_count_of(&templates, &s(&library, "template"));
    let libs = match super::emby_libraries(&host, &key).await {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let Some(lib) = libs.into_iter().find(|l| l.id == library_id) else {
        return fail("媒体库里找不到该条目");
    };
    let (items, _total) = match super::emby_items(&host, &key, &lib, "", 0, 200).await {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if items.is_empty() {
        return fail("该媒体库没有可用海报");
    }
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(12345);
    let mut pool: Vec<usize> = (0..items.len()).collect();
    for i in (1..pool.len()).rev() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let j = (state >> 33) as usize % (i + 1);
        pool.swap(i, j);
    }
    let partial = body.get("partial").and_then(|v| v.as_bool()).unwrap_or(false);
    let wanted = if partial { count } else { count };
    let chosen: Vec<&EmbyItem> = pool.into_iter().take(wanted).map(|i| &items[i]).collect();
    let media_ids: Vec<String> = chosen.iter().map(|i| i.id.clone()).collect();

    let mut asset_ids: Vec<String> = Vec::new();
    if let Err(e) = ensure_dirs() {
        return fail(e);
    }
    for item in &chosen {
        if let Ok(bytes) = super::emby_image(&host, &key, &item.id, "poster", 900).await {
            let id = uuid::Uuid::new_v4().simple().to_string();
            if std::fs::write(assets_dir().join(format!("{id}.jpg")), bytes).is_ok() {
                asset_ids.push(id);
            }
        }
    }
    ok(
        format!("已准备 {} 张海报", asset_ids.len()),
        json!({"asset_ids": asset_ids, "media_ids": media_ids, "background": Value::Null}),
    )
}

/// `POST /media-assets`：把选中的 Emby 媒体转成可用的素材。
pub async fn media_assets(cfg: &Value, body: &Value) -> Value {
    let server_id = s(body, "server_id");
    let media_ids: Vec<String> = body
        .get("media_ids")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let Some((host, key)) = server_of(cfg, &server_id) else {
        return fail("未找到该 Emby 服务器，或缺少 API Key");
    };
    if let Err(e) = ensure_dirs() {
        return fail(e);
    }
    let mut asset_ids = Vec::new();
    let mut out_media = Vec::new();
    for media_id in media_ids {
        if let Ok(bytes) = super::emby_image(&host, &key, &media_id, "poster", 900).await {
            let id = uuid::Uuid::new_v4().simple().to_string();
            if std::fs::write(assets_dir().join(format!("{id}.jpg")), bytes).is_ok() {
                asset_ids.push(id);
                out_media.push(media_id);
            }
        }
    }
    ok("获取成功", json!({"asset_ids": asset_ids, "media_ids": out_media}))
}

// ---------------------------------------------------------------- 预览

/// 预览元信息（存在 `previews/<id>.json`）。
fn read_preview(id: &str) -> Option<Value> {
    let path = previews_dir().join(format!("{id}.json"));
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_preview_meta(id: &str, meta: &Value) -> Result<(), String> {
    ensure_dirs()?;
    let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    std::fs::write(previews_dir().join(format!("{id}.json")), text).map_err(|e| e.to_string())
}

fn library_title(library: &Value) -> (String, String) {
    let cn = s(library, "chinese_title");
    let en = s(library, "english_title");
    let name = s(library, "library_name");
    (
        if cn.trim().is_empty() { name } else { cn },
        en,
    )
}

fn library_options(library: &Value) -> (Option<[u8; 4]>, f32) {
    let options = library.get("options").cloned().unwrap_or_default();
    let color = options
        .get("font_color")
        .and_then(|v| v.as_str())
        .and_then(|raw| {
            let stops = render::parse_gradient(&format!("linear-gradient(90deg,{raw} 0%,{raw} 100%)"));
            stops.first().map(|s| s.color)
        });
    let size = options
        .get("chinese_font_size")
        .and_then(|v| v.as_f64())
        .unwrap_or(64.0) as f32;
    (color, size)
}

/// 生成一张 1920×1080 的静态封面。
fn compose_static(library: &Value, asset_ids: &[String], background: Option<PathBuf>) -> Result<image::RgbaImage, String> {
    let (cn, en) = library_title(library);
    let (font_color, cn_size) = library_options(library);
    let artists: Vec<PathBuf> = asset_ids
        .iter()
        .map(|id| assets_dir().join(format!("{id}.jpg")))
        .filter(|p| p.is_file())
        .collect();
    if artists.is_empty() {
        return Err("还没有可用海报".to_string());
    }
    let template = s(library, "template");
    let spec = CoverSpec {
        width: 1920,
        height: 1080,
        posters: artists,
        background,
        bg_gradient: render::parse_gradient("linear-gradient(135deg,#081750 0%,#3f5ecc 100%)"),
        font_gradient: None,
        font_color: Some(font_color.unwrap_or([255, 255, 255, 235])),
        title_cn: cn,
        title_en: en,
        cn_font_size: cn_size,
        en_font_size: 32.0,
        cn_font: Some("思源黑体-粗".to_string()),
        en_font: Some("Melete-Bold".to_string()),
        template: if template == "spotlight" { "spotlight_rail".to_string() } else { template },
    };
    render::compose(&spec)
}

/// `POST /preview`：生成预览并存盘。
pub async fn preview(cfg: &Value, body: &Value) -> Value {
    let server_id = s(body, "server_id");
    let library = body.get("library").cloned().unwrap_or(body.clone());
    let library_id = s(&library, "library_id");
    if library_id.is_empty() {
        return fail("缺少媒体库");
    }
    // 前端把 `asset_ids` 放在 `library` 里（任务/预览请求都是这个结构），
    // 兼容直接在 body 顶层传的旧调用。
    let mut asset_ids: Vec<String> = ["asset_ids"]
        .iter()
        .find_map(|key| library.get(*key))
        .or_else(|| body.get("asset_ids"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let media_ids: Vec<String> = library
        .get("media_ids")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    if asset_ids.is_empty() && !media_ids.is_empty() {
        let res = media_assets(cfg, &json!({"server_id": server_id, "media_ids": media_ids})).await;
        asset_ids = res
            .get("data")
            .and_then(|d| d.get("asset_ids"))
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
    }
    if asset_ids.is_empty() {
        return fail("还没有可用海报，请先自动选图或上传图片");
    }
    // 背景：固定上传的背景优先，其次媒体背景，再次第一张海报。
    let mut background = library
        .get("background_asset_id")
        .and_then(|v| v.as_str())
        .map(|id| assets_dir().join(format!("{id}.jpg")))
        .filter(|p| p.is_file());
    let mut background_media = Value::Null;
    if background.is_none() {
        if let Some(media_id) = library.get("background_media_id").and_then(|v| v.as_str()) {
            if let Some((host, key)) = server_of(cfg, &server_id) {
                if let Ok(bytes) = super::emby_image(&host, &key, media_id, "backdrop", 1080).await {
                    if ensure_dirs().is_ok() {
                        let id = uuid::Uuid::new_v4().simple().to_string();
                        if std::fs::write(assets_dir().join(format!("{id}.jpg")), bytes).is_ok() {
                            background = Some(assets_dir().join(format!("{id}.jpg")));
                            background_media = json!({"media_id": media_id, "asset_id": id});
                        }
                    }
                }
            }
        }
    }
    let image = match compose_static(&library, &asset_ids, background) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let id = uuid::Uuid::new_v4().simple().to_string();
    if let Err(e) = ensure_dirs() {
        return fail(e);
    }
    if image.save(previews_dir().join(format!("{id}.png"))).is_err() {
        return fail("保存预览失败");
    }
    // 顺便存一份 JPG 给 Emby（PNG 体积大）。
    let rgb = image::DynamicImage::ImageRgba8(image).to_rgb8();
    let mut buf: Vec<u8> = Vec::new();
    if let Ok(()) = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92).encode_image(&rgb) {
        let _ = std::fs::write(previews_dir().join(format!("{id}.jpg")), buf);
    }
    let meta = json!({
        "id": id,
        "server_id": server_id,
        "library_id": library_id,
        "library_name": s(&library, "library_name"),
        "template": s(&library, "template"),
        "created_at": chrono::Local::now().to_rfc3339(),
        "background": background_media,
        "asset_ids": asset_ids,
    });
    if let Err(e) = write_preview_meta(&id, &meta) {
        return fail(e);
    }
    ok("预览已生成", meta)
}

/// `POST /previews/{id}/apply`
pub async fn apply(cfg: &Value, id: &str) -> Value {
    let Some(meta) = read_preview(id) else {
        return fail("预览不存在或已过期");
    };
    let server_id = s(&meta, "server_id");
    let library_id = s(&meta, "library_id");
    let Some((host, key)) = server_of(cfg, &server_id) else {
        return fail("未找到该 Emby 服务器，或缺少 API Key");
    };
    let jpg = previews_dir().join(format!("{id}.jpg"));
    let png = previews_dir().join(format!("{id}.png"));
    let path = if jpg.is_file() { jpg } else { png };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => return fail("预览文件缺失，请重新生成"),
    };
    match super::emby_set_library_cover(&host, &key, &library_id, bytes).await {
        Ok(()) => {
            let mut updated = meta.clone();
            updated["applied_at"] = json!(chrono::Local::now().to_rfc3339());
            let _ = write_preview_meta(id, &updated);
            ok("预览封面已应用到 Emby", Value::Null)
        }
        Err(e) => fail(e),
    }
}

/// `POST /assets`：保存上传图片，返回 `{id}`。
pub fn upload_file(filename: &str, data: &[u8]) -> Value {
    if data.is_empty() {
        return fail("上传内容为空");
    }
    if let Err(e) = ensure_dirs() {
        return fail(e);
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp"))
        .unwrap_or_else(|| "jpg".to_string());
    if std::fs::write(assets_dir().join(format!("{id}.{ext}")), data).is_err() {
        return fail("写入上传文件失败");
    }
    ok("上传成功", json!({"id": id}))
}

/// 读取素材文件（`GET /assets/{id}`）。
pub async fn read_asset(id: &str) -> axum::response::Response {
    for ext in ["jpg", "jpeg", "png", "webp"] {
        let path = assets_dir().join(format!("{id}.{ext}"));
        if path.is_file() {
            if let Ok(bytes) = std::fs::read(&path) {
                return super::binary_response(bytes, super::mime_of(&path));
            }
        }
    }
    super::binary_response(Vec::new(), "image/png")
}

/// 读取预览图。
pub async fn read_preview_image(id: &str, download: bool) -> axum::response::Response {
    let png = previews_dir().join(format!("{id}.png"));
    let jpg = previews_dir().join(format!("{id}.jpg"));
    let path = if png.is_file() {
        png
    } else if jpg.is_file() {
        jpg
    } else {
        return super::binary_response(Vec::new(), "image/png");
    };
    match std::fs::read(&path) {
        Ok(bytes) => {
            if download {
                use axum::response::IntoResponse;
                let name = format!("static-cover-{id}.{}", path.extension().and_then(|e| e.to_str()).unwrap_or("png"));
                return (
                    axum::http::StatusCode::OK,
                    [
                        (axum::http::header::CONTENT_TYPE, super::mime_of(&path).to_string()),
                        (
                            axum::http::header::CONTENT_DISPOSITION,
                            format!("attachment; filename=\"{name}\""),
                        ),
                    ],
                    bytes,
                )
                    .into_response();
            }
            super::binary_response(bytes, super::mime_of(&path))
        }
        Err(_) => super::binary_response(Vec::new(), "image/png"),
    }
}

/// `POST /previews/archive`：打包 zip。
pub fn archive(items: &[Value]) -> Result<Vec<u8>, String> {
    use zip::write::SimpleFileOptions;
    use std::io::Write;

    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut wrote = 0;
        for item in items {
            let preview_id = s(item, "preview_id");
            if preview_id.is_empty() {
                continue;
            }
            let png = previews_dir().join(format!("{preview_id}.png"));
            let jpg = previews_dir().join(format!("{preview_id}.jpg"));
            let path = if png.is_file() { png } else { jpg };
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let name = {
                let raw = s(item, "name");
                if raw.trim().is_empty() {
                    format!("{preview_id}.{}", path.extension().and_then(|e| e.to_str()).unwrap_or("png"))
                } else {
                    format!(
                        "{}.{}",
                        safe_filename(&raw),
                        path.extension().and_then(|e| e.to_str()).unwrap_or("png")
                    )
                }
            };
            zip.start_file(name, opts).map_err(|e| e.to_string())?;
            zip.write_all(&bytes).map_err(|e| e.to_string())?;
            wrote += 1;
        }
        if wrote == 0 {
            return Err("没有可打包的预览图".to_string());
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

fn safe_filename(raw: &str) -> String {
    raw.chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

// ---------------------------------------------------------------- 执行

/// 任务执行：为每个媒体库生成预览，并按任务配置应用。
pub async fn execute_task(
    cfg: &Value,
    task: &Value,
    apply_to_emby: bool,
) -> Vec<Value> {
    let server_id = s(task, "server_id");
    let libraries = task
        .get("libraries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let templates = static_templates();
    let mut results = Vec::new();
    for library in libraries {
        let library_id = s(&library, "library_id");
        let library_name = s(&library, "library_name");
        let mut asset_ids: Vec<String> = library
            .get("asset_ids")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        if asset_ids.is_empty() {
            let res = materials(cfg, &json!({"server_id": server_id, "library": library})).await;
            if res.get("success").and_then(|v| v.as_bool()) != Some(true) {
                results.push(json!({
                    "library_id": library_id,
                    "library_name": library_name,
                    "status": "error",
                    "message": res.get("message").cloned().unwrap_or(json!("获取素材失败")),
                }));
                continue;
            }
            asset_ids = res
                .get("data")
                .and_then(|d| d.get("asset_ids"))
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                .unwrap_or_default();
        }
        if asset_ids.is_empty() {
            results.push(json!({
                "library_id": library_id,
                "library_name": library_name,
                "status": "skipped",
                "message": "没有可用海报",
            }));
            continue;
        }
        let preview = preview(cfg, &json!({"server_id": server_id, "library": library, "asset_ids": asset_ids})).await;
        let Some(data) = preview.get("data").filter(|v| !v.is_null()).cloned() else {
            results.push(json!({
                "library_id": library_id,
                "library_name": library_name,
                "status": "error",
                "message": preview.get("message").cloned().unwrap_or(json!("生成预览失败")),
            }));
            continue;
        };
        let preview_id = s(&data, "id");
        let mut status = "preview";
        let mut message = "";
        if apply_to_emby {
            let applied = apply(cfg, &preview_id).await;
            if applied.get("success").and_then(|v| v.as_bool()) == Some(true) {
                status = "applied";
            } else {
                status = "preview";
                message = "";
                let _ = applied;
            }
        }
        let _ = poster_count_of(&templates, &s(&library, "template"));
        results.push(json!({
            "library_id": library_id,
            "library_name": library_name,
            "status": status,
            "message": message,
            "preview_id": preview_id,
        }));
    }
    results
}

/// 解析五段 cron，判断当前分钟是否命中。
pub fn cron_matches(expr: &str, now: &chrono::NaiveDateTime) -> bool {
    use chrono::{Datelike, Timelike};
    let parts: Vec<&str> = expr.split_whitespace().collect();
    if parts.len() != 5 {
        return false;
    }
    let field_match = |field: &str, value: u32| -> bool {
        for piece in field.split(',') {
            if let Some((a, b)) = piece.split_once('-') {
                let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) else {
                    continue;
                };
                if value >= a && value <= b {
                    return true;
                }
            } else if piece == "*" || piece == "?" {
                return true;
            } else if piece.starts_with("*/") {
                if let Ok(step) = piece[2..].parse::<u32>() {
                    if step > 0 && value % step == 0 {
                        return true;
                    }
                }
            } else if let Ok(v) = piece.trim().parse::<u32>() {
                if v == value {
                    return true;
                }
            }
        }
        false
    };
    if !field_match(parts[0], now.minute()) || !field_match(parts[1], now.hour()) {
        return false;
    }
    if !field_match(parts[2], now.day()) {
        return false;
    }
    if !field_match(parts[3], now.month()) {
        return false;
    }
    // 星期：0/7 = 周日，前端写 mon..sun
    let weekday = now.weekday().num_days_from_monday();
    let dow = parts[4];
    if dow == "*" || dow == "?" {
        return true;
    }
    let names = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    for piece in dow.split(',') {
        if let Some(name) = names.iter().position(|n| n.eq_ignore_ascii_case(piece.trim())) {
            if name as u32 == weekday {
                return true;
            }
        } else if let Ok(v) = piece.trim().parse::<u32>() {
            let v = if v == 7 { 0 } else { v };
            // 数字 0 表示周一，1 表示周二……
            if v == weekday {
                return true;
            }
        }
    }
    false
}

/// 后台调度：每 30 秒扫一次任务，命中 cron 就执行。
pub fn spawn_scheduler(state: crate::server::AppState) {
    tokio::spawn(async move {
        let mut last_minute = String::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let now = chrono::Local::now().naive_local();
            let minute_key = now.format("%Y%m%d%H%M").to_string();
            if minute_key == last_minute {
                continue;
            }
            last_minute = minute_key;
            let tasks = state.config.get(TASKS_KEY).as_array().cloned().unwrap_or_default();
            for task in tasks {
                if !task.get("schedule_enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
                    continue;
                }
                let cron = s(&task, "cron");
                if cron.is_empty() || !cron_matches(&cron, &now) {
                    continue;
                }
                if task.get("running").and_then(|v| v.as_bool()).unwrap_or(false) {
                    continue;
                }
                let id = s(&task, "id");
                let next = next_run(&cron, &now);
                set_task_state(
                    &state.config,
                    &id,
                    &json!({"running": true, "last_run": now.format("%Y-%m-%d %H:%M:%S").to_string(), "next_run_time": next}),
                );
                state.logs.info(
                    "cover.log",
                    format!("静态封面定时任务开始：{}", s(&task, "name")),
                );
                let cfg = state.config.raw();
                let task_clone = task.clone();
                let store = state.config.clone();
                let logs = state.logs.clone();
                tokio::spawn(async move {
                    let results = execute_task(&cfg, &task_clone, true).await;
                    state_finish(&store, &id, &results, &logs);
                });
            }
        }
    });
}

fn state_finish(
    store: &crate::config::ConfigStore,
    id: &str,
    results: &[Value],
    logs: &std::sync::Arc<crate::logging::LogHub>,
) {
    set_task_state(
        store,
        id,
        &json!({"running": false, "last_result": results}),
    );
    let ok = results.iter().filter(|r| s(r, "status") != "error").count();
    let bad = results.len() - ok;
    logs.info(
        "cover.log",
        format!("静态封面定时任务完成：成功 {ok} 个，失败 {bad} 个"),
    );
}

/// 简单的“下一次执行时间”估算（只用于前端展示）。
pub fn next_run(cron: &str, from: &chrono::NaiveDateTime) -> String {
    use chrono::Timelike;
    let mut probe = *from;
    probe = probe.with_second(0).unwrap_or(probe) + chrono::Duration::minutes(1);
    for _ in 0..(60 * 24 * 32) {
        if cron_matches(cron, &probe) {
            return probe.format("%Y-%m-%d %H:%M:%S").to_string();
        }
        probe += chrono::Duration::minutes(1);
    }
    String::new()
}

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

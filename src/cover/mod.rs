//! 封面制作（动态封面 / 静态封面）的共享基础设施。
//!
//! 这里只做三件事：
//! 1. 二进制安全的 `multipart/form-data` 解析（浏览器上传的图片）；
//! 2. Emby 读接口（媒体库、条目、海报图）与写接口（媒体库封面）；
//! 3. 磁盘存储布局：`data/cover_maker/<任务>/…`、`data/static_cover_maker/…`。

pub mod dynamic;
pub mod fonts;
pub mod render;
pub mod static_cover;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::config::{self, ConfigStore};

/// 上传/生成文件的根目录。
pub fn cover_root() -> PathBuf {
    config::data_dir().join("cover_maker")
}

pub fn static_root() -> PathBuf {
    config::data_dir().join("static_cover_maker")
}

/// 目录名清洗：只保留字母数字和少量符号，避免路径穿越。
pub fn slug(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', '_']).to_string();
    if trimmed.is_empty() {
        "cover".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// 安全的相对子路径校验（禁止 `..`）。
pub fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || rel.split('/').any(|p| p == "..") {
        return None;
    }
    Some(root.join(rel))
}

// ---------------------------------------------------------------- multipart

/// 一个 multipart 分片。
pub struct Part {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// 二进制安全的 multipart 解析。
pub fn parse_multipart(content_type: &str, body: &[u8]) -> Vec<Part> {
    let boundary = content_type
        .split(';')
        .filter_map(|p| p.trim().strip_prefix("boundary="))
        .map(|b| b.trim_matches('"').to_string())
        .next()
        .unwrap_or_default();
    let mut parts = Vec::new();
    if boundary.is_empty() {
        return parts;
    }
    let delim = format!("--{boundary}").into_bytes();
    let mut cursor = 0usize;
    while let Some(start) = find_bytes(&body[cursor..], &delim) {
        let mut pos = cursor + start + delim.len();
        // 结束标记 `--boundary--`
        if body.get(pos..pos + 2) == Some(b"--") {
            break;
        }
        // 跳过 CRLF
        if body.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
        let Some(head_end_rel) = find_bytes(&body[pos..], b"\r\n\r\n") else {
            break;
        };
        let head_end = pos + head_end_rel;
        let head = String::from_utf8_lossy(&body[pos..head_end]).to_string();
        let data_start = head_end + 4;
        let Some(next_rel) = find_bytes(&body[data_start..], &delim) else {
            break;
        };
        let mut data_end = data_start + next_rel;
        // 分片数据尾部有 CRLF，去掉
        if data_end >= 2 && &body[data_end - 2..data_end] == b"\r\n" {
            data_end -= 2;
        }
        let mut name = String::new();
        let mut filename = None;
        let mut ct = String::new();
        for line in head.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("content-disposition:") {
                for piece in rest.split(';') {
                    let piece = piece.trim();
                    if let Some(v) = piece.strip_prefix("name=") {
                        name = v.trim_matches('"').to_string();
                    } else if let Some(v) = piece.strip_prefix("filename=") {
                        filename = Some(v.trim_matches('"').to_string());
                    }
                }
            } else if let Some(rest) = lower.strip_prefix("content-type:") {
                ct = rest.trim().to_string();
            }
        }
        parts.push(Part {
            name,
            filename,
            content_type: ct,
            data: body[data_start..data_end].to_vec(),
        });
        cursor = data_end;
    }
    parts
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

// ---------------------------------------------------------------- Emby

pub fn ok(msg: impl Into<String>, data: Value) -> Value {
    json!({"success": true, "message": msg.into(), "data": data})
}

pub fn ok_msg(msg: impl Into<String>) -> Value {
    json!({"success": true, "message": msg.into(), "data": null})
}

pub fn fail(msg: impl Into<String>) -> Value {
    json!({"success": false, "message": msg.into(), "data": null})
}

fn http() -> reqwest::Client {
    crate::dns::client_builder(std::time::Duration::from_secs(30))
        .user_agent("Symedia/1.0")
        .build()
        .unwrap_or_default()
}

/// 从 `/system/settings/emby_server` 里挑一台服务器。
pub fn emby_server(cfg: &Value, host: &str, api_key: &str) -> Option<(String, String)> {
    if !host.trim().is_empty() && !api_key.trim().is_empty() {
        return Some((
            host.trim().trim_end_matches('/').to_string(),
            api_key.trim().to_string(),
        ));
    }
    let servers = cfg
        .get("emby_server")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for server in servers {
        let h = server.get("host").and_then(|v| v.as_str()).unwrap_or("");
        let k = server.get("api_key").and_then(|v| v.as_str()).unwrap_or("");
        if h.is_empty() || k.is_empty() {
            continue;
        }
        return Some((
            h.trim_end_matches('/').to_string(),
            k.to_string(),
        ));
    }
    None
}

/// Emby 里的一个媒体库。
#[derive(Clone, Debug)]
pub struct EmbyLibrary {
    pub id: String,
    pub name: String,
    pub collection_type: String,
}

/// 列出 Emby 媒体库。
pub async fn emby_libraries(host: &str, key: &str) -> Result<Vec<EmbyLibrary>, String> {
    let url = format!("{host}/emby/Library/SelectableMediaFolders?api_key={key}");
    let resp = http()
        .get(&url)
        .header("X-Emby-Token", key)
        .send()
        .await
        .map_err(|e| format!("连接 Emby 失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Emby 返回 {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(v.as_array()
        .map(|arr| {
            arr.iter()
                .map(|item| EmbyLibrary {
                    id: item.get("Id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    name: item.get("Name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    collection_type: item
                        .get("CollectionType")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .filter(|l| !l.id.is_empty())
                .collect()
        })
        .unwrap_or_default())
}

/// 按名字（或 id）找媒体库。
pub async fn find_library(host: &str, key: &str, name: &str) -> Result<EmbyLibrary, String> {
    let libs = emby_libraries(host, key).await?;
    libs.iter()
        .find(|l| l.id == name || l.name == name)
        .cloned()
        .ok_or_else(|| format!("Emby 中找不到媒体库「{name}」"))
}

/// Emby 条目。
#[derive(Clone, Debug)]
pub struct EmbyItem {
    pub id: String,
    pub name: String,
    pub year: i64,
    pub image_tag: String,
}

fn item_type_of(library: &EmbyLibrary) -> &'static str {
    match library.collection_type.as_str() {
        "tvshows" => "Series",
        "music" => "MusicAlbum",
        _ => "Movie",
    }
}

/// 列出媒体库里的条目（分页）。
pub async fn emby_items(
    host: &str,
    key: &str,
    library: &EmbyLibrary,
    search: &str,
    start: usize,
    limit: usize,
) -> Result<(Vec<EmbyItem>, usize), String> {
    let mut url = format!(
        "{host}/emby/Items?ParentId={}&Recursive=true&IncludeItemTypes={}&Fields=ProductionYear,ImageTags&ImageTypeLimit=1&StartIndex={start}&Limit={limit}&api_key={key}",
        urlencoding(&library.id),
        item_type_of(library),
    );
    if !search.trim().is_empty() {
        url.push_str(&format!("&SearchTerm={}", urlencoding(search)));
    }
    let resp = http()
        .get(&url)
        .header("X-Emby-Token", key)
        .send()
        .await
        .map_err(|e| format!("连接 Emby 失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Emby 返回 {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    let total = v
        .get("TotalRecordCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let items = v
        .get("Items")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|item| EmbyItem {
            id: item.get("Id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            name: item.get("Name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            year: item
                .get("ProductionYear")
                .and_then(|x| x.as_i64())
                .unwrap_or(0),
            image_tag: item
                .get("ImageTags")
                .and_then(|t| t.get("Primary"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
        })
        .filter(|i| !i.id.is_empty())
        .collect();
    Ok((items, total))
}

/// 下载条目海报 / 背景图。
pub async fn emby_image(
    host: &str,
    key: &str,
    item_id: &str,
    kind: &str,
    max_height: u32,
) -> Result<Vec<u8>, String> {
    let image_type = if kind == "backdrop" { "Backdrop" } else { "Primary" };
    let index = if image_type == "Backdrop" { 0 } else { 0 };
    let url = format!(
        "{host}/emby/Items/{item_id}/Images/{image_type}/{index}?maxHeight={max_height}&api_key={key}"
    );
    let resp = http()
        .get(&url)
        .header("X-Emby-Token", key)
        .send()
        .await
        .map_err(|e| format!("下载图片失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Emby 图片返回 {}", resp.status()));
    }
    resp.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
}

/// 把本地图片写成媒体库封面。
pub async fn emby_set_library_cover(
    host: &str,
    key: &str,
    library_id: &str,
    bytes: Vec<u8>,
) -> Result<(), String> {
    let url = format!("{host}/emby/Items/{library_id}/Images/Primary?api_key={key}");
    let resp = http()
        .post(&url)
        .header("X-Emby-Token", key)
        .header("Content-Type", "image/png")
        .body(bytes)
        .send()
        .await
        .map_err(|e| format!("上传封面失败：{e}"))?;
    if resp.status().is_success() {
        Ok(())
    } else if resp.status() == reqwest::StatusCode::NOT_FOUND {
        Err(
            "Emby 拒绝写入媒体库图片（404）：媒体库封面属于管理员接口，请换成 Emby 管理员的 API Key"
                .to_string(),
        )
    } else if resp.status() == reqwest::StatusCode::UNAUTHORIZED
        || resp.status() == reqwest::StatusCode::FORBIDDEN
    {
        Err(format!(
            "Emby 拒绝访问（{}）：请确认 API Key 有效且有管理员权限",
            resp.status()
        ))
    } else {
        Err(format!("Emby 返回 {}", resp.status()))
    }
}

pub fn urlencoding(raw: &str) -> String {
    percent_encoding::utf8_percent_encode(raw, percent_encoding::NON_ALPHANUMERIC).to_string()
}

// ---------------------------------------------------------------- 素材

/// 保存上传的图片，返回相对路径（相对 data 根）。
pub fn save_asset(task: &str, filename: &str, data: &[u8]) -> Result<String, String> {
    let dir = cover_root().join(slug(task));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp" | "bmp"))
        .unwrap_or_else(|| "jpg".to_string());
    let id = format!("{}.{}", uuid::Uuid::new_v4().simple(), ext);
    std::fs::write(dir.join(&id), data).map_err(|e| format!("写入失败：{e}"))?;
    Ok(format!("{}/{id}", slug(task)))
}

/// 写二进制响应。
pub fn binary_response(bytes: Vec<u8>, mime: &str) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        axum::http::StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, mime.to_string()),
            (axum::http::header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response()
}

/// 把相对路径解析成 images 的 mime。
pub fn mime_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    }
}

/// 读取配置里的模板定义（静态封面）。
///
/// 前端只认识 `id / name / poster_count / fixed_style / options / sample_url`，
/// `options` 里每个键都是 `{type, label, default, min?, max?}`。
pub fn static_templates() -> Vec<Value> {
    vec![
        json!({
            "id": "gallery",
            "name": "光影画廊",
            "poster_count": 4,
            "fixed_style": false,
            "supports_background": true,
            "options": {
                "font_color": {"type": "color", "label": "文字颜色", "default": "#ffffff"},
                "chinese_font_size": {"type": "number", "label": "标题字号", "default": 64, "min": 32, "max": 120}
            },
            "sample_url": "plugin/static_cover_maker/samples/gallery",
        }),
        json!({
            "id": "strip",
            "name": "横向拼贴",
            "poster_count": 3,
            "fixed_style": false,
            "supports_background": true,
            "options": {
                "font_color": {"type": "color", "label": "文字颜色", "default": "#ffffff"},
                "chinese_font_size": {"type": "number", "label": "标题字号", "default": 72, "min": 32, "max": 120}
            },
            "sample_url": "plugin/static_cover_maker/samples/strip",
        }),
        json!({
            "id": "spotlight",
            "name": "巨幕聚光",
            "poster_count": 1,
            "fixed_style": true,
            "supports_background": true,
            "options": {},
            "sample_url": "plugin/static_cover_maker/samples/spotlight",
        }),
    ]
}

/// 生成一份示例素材（无需 Emby）。
pub fn sample_images(template: &str, count: usize) -> Vec<image::RgbaImage> {
    let palettes: Vec<([u8; 3], [u8; 3])> = vec![
        ([24, 34, 84], [92, 120, 210]),
        ([52, 24, 62], [200, 96, 140]),
        ([16, 52, 44], [90, 190, 150]),
        ([58, 40, 16], [220, 160, 70]),
    ];
    let mut out = Vec::new();
    for i in 0..count {
        let (a, b) = palettes[i % palettes.len()];
        let mut img: image::RgbaImage = image::ImageBuffer::new(400, 600);
        for y in 0..600u32 {
            for x in 0..400u32 {
                let k = (x + y) as f32 / 1000.0;
                let c = [
                    (a[0] as f32 + (b[0] as f32 - a[0] as f32) * k) as u8,
                    (a[1] as f32 + (b[1] as f32 - a[1] as f32) * k) as u8,
                    (a[2] as f32 + (b[2] as f32 - a[2] as f32) * k) as u8,
                    255,
                ];
                img.put_pixel(x, y, image::Rgba(c));
            }
        }
        let _ = template;
        out.push(img);
    }
    out
}

/// 配置里读某个 key 的数组。
pub fn cfg_list(store: &ConfigStore, key: &str) -> Vec<Value> {
    store.get(key).as_array().cloned().unwrap_or_default()
}

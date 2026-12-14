//! 动态封面（插件 → 动态封面）。
//!
//! 前端流程：上传/随机选图 → 预览 → 生成 → 应用到 Emby 媒体库。
//! 这里把整条链路做实：图片真正落盘、封面上真正合成、预览返回可直接
//! 显示的 data URI、应用到 Emby 时真正 POST 封面图。

use std::path::Path;

use base64::Engine;
use serde_json::{json, Value};

use super::fonts;
use super::render::{self, CoverSpec};
use super::{ok, ok_msg, fail, cover_root, slug, safe_join, EmbyLibrary};

pub const DEFAULT_TEMPLATE: &str = "diagonal_carousel";

/// 模板默认值（与前端 `CoverMakerView` 里的 `r` 完全一致）。
pub fn default_template() -> Value {
    json!({
        "template_name": DEFAULT_TEMPLATE,
        "display_name": "斜向轮播",
        "total_frames": 230,
        "search_range": 100,
        "required_images": 9,
        "chinese_enabled": true,
        "english_enabled": true,
        "background_color_enabled": true,
        "font_color_enabled": false,
        "needs_background_image": false,
        "chinese_font": "思源黑体-粗",
        "english_font": "Melete-Bold",
        "chinese_font_size": 60,
        "english_font_size": 25,
    })
}

fn spotlight_template() -> Value {
    json!({
        "template_name": "spotlight_rail",
        "display_name": "聚光轨道",
        "total_frames": 200,
        "search_range": 80,
        "required_images": 10,
        "chinese_enabled": true,
        "english_enabled": true,
        "background_color_enabled": false,
        "font_color_enabled": false,
        "needs_background_image": false,
        "chinese_font": "思源黑体-粗",
        "english_font": "Melete-Bold",
        "chinese_font_size": 70,
        "english_font_size": 20,
    })
}

/// 模板配置：配置里没有时给出内置两套。
pub fn get_config(cfg: &Value) -> Value {
    let mut list = cfg
        .get("cover_maker")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if list.is_empty() {
        list = vec![default_template(), spotlight_template()];
    } else {
        let defaults = [default_template(), spotlight_template()];
        for item in list.iter_mut() {
            let name = item
                .get("template_name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let base = defaults
                .iter()
                .find(|d| d.get("template_name").and_then(|v| v.as_str()) == Some(name))
                .cloned()
                .unwrap_or_else(default_template);
            if let (Some(obj), Some(def)) = (item.as_object_mut(), base.as_object()) {
                for (k, v) in def {
                    obj.entry(k.clone()).or_insert_with(|| v.clone());
                }
                // 前端显示名读 display_name
                if let Some(name) = obj.get("name").cloned() {
                    obj.entry("display_name".to_string()).or_insert(name);
                }
            }
        }
    }
    ok("获取成功", Value::Array(list))
}

/// 颜色表：自定义在前、内置在后。
pub fn background_colors(cfg: &Value) -> Value {
    let custom = cfg
        .get("custom_background_color")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    json!({
        "custom": custom,
        "classic": {
            "星空蓝": "linear-gradient(135deg, #081750 0%, #3f5ecc 100%)",
            "高级灰": "linear-gradient(135deg, #2a2c27 0%, #6f6e69 100%)",
            "落日橙": "linear-gradient(135deg, #b2450c 0%, #f2994a 100%)",
            "樱花粉": "linear-gradient(135deg, #c2185b 0%, #f06292 100%)",
            "森林绿": "linear-gradient(135deg, #1b5e20 0%, #66bb6a 100%)",
            "午夜紫": "linear-gradient(135deg, #311b92 0%, #7c4dff 100%)",
            "深海青": "linear-gradient(135deg, #002b36 0%, #2aa198 100%)",
        }
    })
}

pub fn font_colors(cfg: &Value) -> Value {
    let custom = cfg
        .get("custom_font_color")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    json!({
        "custom": custom,
        "classic": {
            "默认蓝": "linear-gradient(to top, #00C6FF 0%, #0072FF 100%)",
            "玫瑰红": "linear-gradient(to top, #ff2d55 0%, #ff6b88 100%)",
            "翡翠绿": "linear-gradient(to top, #00b09b 0%, #96c93d 100%)",
            "鎏金": "linear-gradient(to top, #b8860b 0%, #ffd700 100%)",
            "纯白": "linear-gradient(to top, #ffffff 0%, #e0e0e0 100%)",
            "纯黑": "linear-gradient(to top, #000000 0%, #2c2c2c 100%)",
            "樱粉": "linear-gradient(to top, #ffb7c5 0%, #ff6f91 100%)",
        }
    })
}

/// 字体清单。前端把第一项当默认值，所以把配置里的偏好字体排在最前。
pub fn font_list(cfg: &Value) -> Value {
    let (mut cn, mut en) = fonts::list_names();
    let _preferred_cn = cfg
        .get("cover_maker")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|t| {
                t.get("chinese_font")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string())
            })
        })
        .unwrap_or_else(|| "思源黑体-粗".to_string());
    let preferred_en = cfg
        .get("cover_maker")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|t| {
                t.get("english_font")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string())
            })
        })
        .unwrap_or_else(|| "Melete-Bold".to_string());

    cn.insert(0, "思源黑体-粗".to_string());
    cn.insert(1, "思源黑体".to_string());
    cn.sort_by(|a, b| {
        let pa = if a.contains("粗") || a.contains("bold") || a.contains("Bold") { 0 } else { 1 };
        let pb = if b.contains("粗") || b.contains("bold") || b.contains("Bold") { 0 } else { 1 };
        pa.cmp(&pb).then(a.cmp(b))
    });
    cn.dedup();

    if !en.iter().any(|v| v == &preferred_en) {
        en.insert(0, preferred_en);
    }
    json!({"chinese_font": cn, "english_font": en})
}

/// 字体预览：返回字体路径与 base64 数据，前端用 @font-face 渲染。
pub fn font_path(name: &str) -> Value {
    match fonts::find_file(name) {
        Some((path, index)) => {
            let data = std::fs::read(&path).unwrap_or_default();
            let format = match path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .as_deref()
            {
                Some("otf") => "opentype",
                Some("ttc") | Some("otc") => "truetype",
                Some("woff") => "woff",
                Some("woff2") => "woff2",
                _ => "truetype",
            };
            ok(
                "获取成功",
                json!({
                    "path": path.to_string_lossy(),
                    "index": index,
                    "format": format,
                    "font_data": base64::engine::general_purpose::STANDARD.encode(data),
                }),
            )
        }
        None => fail("目标机器上没有可用字体，请安装任意 TTF/OTF 字体"),
    }
}

/// 解析颜色：`#rrggbb` 或 `linear-gradient(...)`。
fn parse_color(raw: &str, fallback: &str) -> (Option<Vec<render::Stop>>, Option<[u8; 4]>) {
    let value = if raw.trim().is_empty() { fallback } else { raw.trim() };
    if value.contains("gradient") {
        (Some(render::parse_gradient(value)), None)
    } else {
        let stops = render::parse_gradient(&format!("linear-gradient(90deg, {value} 0%, {value} 100%)"));
        let c = stops.first().map(|s| s.color).unwrap_or([255, 255, 255, 255]);
        (None, Some(c))
    }
}

/// 上传的图片都放在 `data/cover_maker/<title>/`，返回给前端的是相对路径。
pub fn upload_parts(title: &str, parts: &[super::Part]) -> Value {
    let task = if title.trim().is_empty() { "preview" } else { title };
    let dir_key = slug(task);
    let mut out = Vec::new();
    let mut seq = 0usize;
    for part in parts {
        if part.data.is_empty() {
            continue;
        }
        let is_image = part.content_type.starts_with("image/")
            || part
                .filename
                .as_deref()
                .map(|f| {
                    let lower = f.to_ascii_lowercase();
                    lower.ends_with(".jpg")
                        || lower.ends_with(".jpeg")
                        || lower.ends_with(".png")
                        || lower.ends_with(".webp")
                })
                .unwrap_or(false);
        if !is_image {
            continue;
        }
        let original = part.filename.clone().unwrap_or_else(|| format!("image-{seq}.jpg"));
        let saved = match super::save_asset(task, &original, &part.data) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        // 文件名统一成可排序的序号，前端按文件名排序
        let final_name = format!("{}.{}", seq + 1, Path::new(&saved).extension().and_then(|e| e.to_str()).unwrap_or("jpg"));
        let _ = std::fs::rename(
            cover_root().join(&saved),
            cover_root().join(&dir_key).join(&final_name),
        );
        out.push(json!({
            "filename": final_name,
            "filepath": format!("{dir_key}/{final_name}"),
            "is_background": final_name.to_ascii_lowercase().contains("background"),
        }));
        seq += 1;
    }
    if out.is_empty() {
        return fail("没有收到有效的图片文件");
    }
    ok(format!("已上传 {} 张图片", out.len()), json!(out))
}

/// 读取磁盘上的图片（`filepath` 相对 `data/cover_maker`）。
pub fn download(filepath: &str) -> Result<(Vec<u8>, &'static str), String> {
    let path = safe_join(&cover_root(), filepath).ok_or_else(|| "非法文件路径".to_string())?;
    if !path.is_file() {
        return Err("文件不存在".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok((bytes, super::mime_of(&path)))
}

/// 按新顺序重命名磁盘文件，并回传新的列表。
pub fn reorder(title: &str, filenames: &[String]) -> Value {
    let dir = cover_root().join(slug(title));
    if !dir.is_dir() {
        return fail("找不到该任务的图片目录");
    }
    let mut temp: Vec<(usize, std::path::PathBuf)> = Vec::new();
    for (i, name) in filenames.iter().enumerate() {
        let path = safe_join(&dir, name).unwrap_or_default();
        if !path.is_file() {
            continue;
        }
        let tmp = dir.join(format!(".tmp-{i}-{}", name));
        if std::fs::rename(&path, &tmp).is_ok() {
            temp.push((i, tmp));
        }
    }
    let mut out = Vec::new();
    for (i, tmp) in temp {
        let ext = tmp
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("jpg")
            .to_string();
        let final_name = format!("{}.{ext}", i + 1);
        let dest = dir.join(&final_name);
        let _ = std::fs::rename(&tmp, &dest);
        out.push(json!({
            "filename": final_name,
            "filepath": format!("{}/{final_name}", slug(title)),
            "is_background": false,
        }));
    }
    ok("图片顺序已更新", json!(out))
}

/// 随机从 Emby 媒体库挑海报。
pub async fn random_select(
    host: &str,
    key: &str,
    library_name: &str,
    image_num: usize,
    download_background: bool,
    update_method: &str,
) -> Value {
    let library: EmbyLibrary = match super::find_library(host, key, library_name).await {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let (items, total) = match super::emby_items(host, key, &library, "", 0, 200).await {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if items.is_empty() {
        return fail(format!("媒体库「{}」里没有可用条目", library.name));
    }
    let need = image_num.max(1);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut pool: Vec<usize> = (0..items.len()).collect();
    // 线性同余洗牌，避免引入额外依赖
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    for i in (1..pool.len()).rev() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let j = (state >> 33) as usize % (i + 1);
        pool.swap(i, j);
    }
    let _ = update_method;
    let dir = cover_root().join(slug(&library.name));
    let _ = std::fs::create_dir_all(&dir);

    let mut out = Vec::new();
    let mut used = 0usize;
    for idx in pool {
        if used >= need {
            break;
        }
        let item = &items[idx];
        let bytes = match super::emby_image(host, key, &item.id, "poster", 900).await {
            Ok(b) => b,
            Err(_) => continue,
        };
        let name = format!("{}.jpg", used + 1);
        if std::fs::write(dir.join(&name), &bytes).is_err() {
            continue;
        }
        out.push(json!({
            "filename": name,
            "filepath": format!("{}/{name}", slug(&library.name)),
            "is_background": false,
        }));
        used += 1;
    }
    if download_background && used > 0 {
        // 背景图用第 1 条的横版图，命名带 background 前缀。
        let item = &items[0];
        if let Ok(bytes) = super::emby_image(host, key, &item.id, "backdrop", 1080).await {
            let name = "background.jpg".to_string();
            if std::fs::write(dir.join(&name), bytes).is_ok() {
                out.push(json!({
                    "filename": name,
                    "filepath": format!("{}/{name}", slug(&library.name)),
                    "is_background": true,
                }));
            }
        }
    }
    if out.is_empty() {
        return fail("该媒体库里没有可取用的海报");
    }
    ok(
        format!("已从 {} 张内容里选出 {} 张图片（共 {total} 条）", items.len(), out.len()),
        json!(out),
    )
}

/// 从请求体里挑出图片路径：优先 `posters`，否则扫描任务目录。
fn collect_posters(title: &str, body: &Value) -> Vec<std::path::PathBuf> {
    let dir = cover_root().join(slug(title));
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if let Some(list) = body.get("posters").and_then(|v| v.as_array()) {
        for item in list {
            if let Some(p) = item.as_str() {
                if let Some(path) = safe_join(&cover_root(), p) {
                    if path.is_file() {
                        files.push(path);
                    }
                }
            }
        }
        if !files.is_empty() {
            return files;
        }
    }
    if dir.is_dir() {
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && matches!(
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.to_ascii_lowercase())
                            .as_deref(),
                        Some("jpg" | "jpeg" | "png" | "webp" | "bmp")
                    )
                    && {
                        // 排除背景图，以及本插件自己产出的 preview/cover，
                        // 否则再次预览会把上一轮的成片当成海报，越叠越乱。
                        let name = p
                            .file_name()
                            .map(|n| n.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        !name.contains("background")
                            && !name.starts_with("preview")
                            && !name.starts_with("cover")
                    }
            })
            .collect();
        entries.sort();
        files = entries;
    }
    files
}

/// 找背景图：`background*` 命名优先，其次画布渐变。
fn find_background(title: &str, body: &Value) -> Option<std::path::PathBuf> {
    if let Some(p) = body.get("background_path").and_then(|v| v.as_str()) {
        if let Some(path) = safe_join(&cover_root(), p) {
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let dir = cover_root().join(slug(title));
    if !dir.is_dir() {
        return None;
    }
    std::fs::read_dir(&dir).ok().into_iter().flatten().flatten().find_map(|e| {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("background") {
            Some(e.path())
        } else {
            None
        }
    })
}

fn spec_from_body(title: &str, body: &Value) -> CoverSpec {
    let bg_gradient = render::parse_gradient(&{
        let raw = body.get("background_color").and_then(|v| v.as_str()).unwrap_or("");
        if raw.trim().is_empty() {
            "linear-gradient(135deg, #081750 0%, #3f5ecc 100%)".to_string()
        } else {
            raw.to_string()
        }
    });
    let (font_gradient, font_color) = {
        let raw = body.get("font_color").and_then(|v| v.as_str()).unwrap_or("");
        if raw.trim().is_empty() {
            (None, Some([255, 255, 255, 240]))
        } else {
            parse_color(raw, "#ffffff")
        }
    };
    let cn = {
        let c = body.get("chinese_title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if c.is_empty() {
            body.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
        } else {
            c
        }
    };
    CoverSpec {
        width: 1920,
        height: 1080,
        posters: collect_posters(title, body),
        background: find_background(title, body),
        bg_gradient,
        font_gradient,
        font_color,
        title_cn: cn,
        title_en: body
            .get("english_title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        cn_font_size: body
            .get("chinese_font_size")
            .and_then(|v| v.as_f64())
            .unwrap_or(60.0) as f32,
        en_font_size: body
            .get("english_font_size")
            .and_then(|v| v.as_f64())
            .unwrap_or(25.0) as f32,
        cn_font: body
            .get("chinese_font")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        en_font: body
            .get("english_font")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        template: body
            .get("template_name")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_TEMPLATE)
            .to_string(),
    }
}

fn data_uri(img: &image::RgbaImage, quality: u8) -> Result<String, String> {
    let mut buf: Vec<u8> = Vec::new();
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode_image(&rgb)
        .map_err(|e| format!("编码失败：{e}"))?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(buf)
    ))
}

/// 生成预览：直接返回 data URI，前端 `<img :src>` 即可显示。
pub fn preview(body: &Value) -> Value {
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("preview");
    let spec = spec_from_body(title, body);
    if spec.posters.is_empty() {
        return fail("没有可用的海报图片，请先上传或随机选图");
    }
    let img = match render::compose(&spec) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let dir = cover_root().join(slug(title));
    let _ = std::fs::create_dir_all(&dir);
    let preview_path = dir.join("preview.jpg");
    let mut buf: Vec<u8> = Vec::new();
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92);
    if encoder.encode_image(&rgb).is_ok() {
        let _ = std::fs::write(&preview_path, &buf);
    }
    match data_uri(&img, 88) {
        Ok(uri) => ok("预览已生成", json!(uri)),
        Err(e) => fail(e),
    }
}

/// 正式生成：写 PNG 到磁盘。
pub fn generate(body: &Value) -> Value {
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("cover");
    let spec = spec_from_body(title, body);
    if spec.posters.is_empty() {
        return fail("没有可用的海报图片，请先上传或随机选图");
    }
    match render::compose(&spec) {
        Ok(img) => {
            let dir = cover_root().join(slug(title));
            let _ = std::fs::create_dir_all(&dir);
            let out = dir.join("cover.png");
            if let Err(e) = img.save(&out) {
                return fail(format!("保存失败：{e}"));
            }
            let _ = img.save(dir.join("preview.jpg"));
            ok(
                format!("封面已生成：{}", out.display()),
                json!({"path": out.to_string_lossy()}),
            )
        }
        Err(e) => fail(e),
    }
}

/// 把最近一次生成的预览推到 Emby 媒体库封面。
pub async fn apply_preview(body: &Value) -> Value {
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let library = body
        .get("library_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let host = body.get("emby_host").and_then(|v| v.as_str()).unwrap_or("");
    let key = body.get("emby_api_key").and_then(|v| v.as_str()).unwrap_or("");
    if host.is_empty() || key.is_empty() {
        return fail("请先选择 Emby 服务器");
    }
    if library.is_empty() {
        return fail("请先填写媒体库名称");
    }
    let dir = cover_root().join(slug(title));
    let preview = dir.join("preview.jpg");
    let cover = dir.join("cover.png");
    let path = if preview.is_file() { preview } else { cover };
    if !path.is_file() {
        return fail("还没有可用的预览图，请先生成预览");
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => return fail(format!("读取预览失败：{e}")),
    };
    let lib = match super::find_library(host, key, &library).await {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    match super::emby_set_library_cover(host, key, &lib.id, bytes).await {
        Ok(()) => ok_msg(format!("「{}」封面已更新", lib.name)),
        Err(e) => fail(e),
    }
}

/// 供前端下载预览图（`GET /plugin/cover_maker/download?filepath=`）。
pub fn download_response(filepath: &str) -> axum::response::Response {
    match download(filepath) {
        Ok((bytes, mime)) => super::binary_response(bytes, mime),
        Err(e) => {
            use axum::response::IntoResponse;
            (axum::http::StatusCode::NOT_FOUND, e).into_response()
        }
    }
}

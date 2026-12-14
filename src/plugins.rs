//! 插件与工具类接口的真实实现：文本编辑、文件删除、字幕、重命名、
//! Emby、Telegram、Docker、自更新等。所有外部服务都从配置读取凭据，
//! 未配置时返回明确的错误信息，而不是假装成功。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn ok(msg: impl Into<String>, data: Value) -> Value {
    json!({"success": true, "message": msg.into(), "data": data})
}

fn fail(msg: impl Into<String>) -> Value {
    json!({"success": false, "message": msg.into(), "data": null})
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_default()
}

// ---------------------------------------------------------------- 文本编辑器

/// `{path, content}`：content 为空时读取，否则写入。
pub async fn text_edit(body: &Value) -> Value {
    let path = s(body, "path");
    if path.trim().is_empty() {
        return fail("文件路径为空");
    }
    let p = PathBuf::from(&path);
    if let Some(content) = body.get("content").and_then(|v| v.as_str()) {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return match std::fs::write(&p, content) {
            Ok(()) => ok("保存成功", json!({"path": path})),
            Err(e) => fail(format!("保存失败：{e}")),
        };
    }
    match std::fs::read_to_string(&p) {
        Ok(text) => ok("读取成功", json!({"path": path, "content": text})),
        Err(e) => fail(format!("读取失败：{e}")),
    }
}

// ---------------------------------------------------------------- 文件删除

/// `{folder_path, paths:[相对路径], delete_folder}`：删除文件/目录。
pub async fn easy_delete(body: &Value) -> Value {
    let base = PathBuf::from(s(body, "folder_path"));
    if !base.is_dir() {
        return fail("目录不存在");
    }
    let mut paths: Vec<String> = body
        .get("paths")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if paths.is_empty() {
        if let Some(p) = body.get("path").and_then(|v| v.as_str()) {
            paths.push(p.to_string());
        }
    }
    if paths.is_empty() {
        return fail("没有选择要删除的文件");
    }
    let mut removed = 0;
    for rel in paths {
        let target = base.join(rel.trim_start_matches('/'));
        if !target.starts_with(&base) {
            continue;
        }
        let r = if target.is_dir() {
            std::fs::remove_dir_all(&target)
        } else {
            std::fs::remove_file(&target)
        };
        if r.is_ok() {
            removed += 1;
        }
    }
    ok(format!("已删除 {removed} 个文件"), json!({"deleted": removed}))
}

// ---------------------------------------------------------------- 字幕

/// 用系统 iconv 做编码转换（GBK/GB18030/BIG5 等）。
fn iconv(data: &[u8], from: &str, to: &str) -> Result<Vec<u8>, String> {
    if from.eq_ignore_ascii_case(to) {
        return Ok(data.to_vec());
    }
    let c_from = std::ffi::CString::new(from).map_err(|e| e.to_string())?;
    let c_to = std::ffi::CString::new(to).map_err(|e| e.to_string())?;
    unsafe {
        let cd = libc::iconv_open(c_to.as_ptr(), c_from.as_ptr());
        if cd as isize == -1 {
            return Err(format!("不支持的编码：{from} -> {to}"));
        }
        let mut out = vec![0u8; data.len() * 3 + 16];
        let mut in_ptr = data.as_ptr() as *mut libc::c_char;
        let mut in_left = data.len();
        let mut out_ptr = out.as_mut_ptr() as *mut libc::c_char;
        let mut out_left = out.len();
        let rc = libc::iconv(cd, &mut in_ptr, &mut in_left, &mut out_ptr, &mut out_left);
        libc::iconv_close(cd);
        if rc == usize::MAX {
            return Err(format!("编码转换失败：{from} -> {to}"));
        }
        out.truncate(out.len() - out_left);
        Ok(out)
    }
}

fn decode_text(data: &[u8], encoding: &str) -> String {
    let enc = encoding.trim().to_ascii_lowercase();
    if enc.is_empty() || enc == "auto" {
        if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
            return String::from_utf8_lossy(&data[3..]).to_string();
        }
        if data.starts_with(&[0xFF, 0xFE]) {
            return utf16(data, true);
        }
        if data.starts_with(&[0xFE, 0xFF]) {
            return utf16(data, false);
        }
        if let Ok(s) = std::str::from_utf8(data) {
            return s.to_string();
        }
        return iconv(data, "gb18030", "utf-8")
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_else(|_| String::from_utf8_lossy(data).to_string());
    }
    match enc.as_str() {
        "utf-8" | "utf8" => String::from_utf8_lossy(data).to_string(),
        "utf-16le" | "utf16le" => utf16(data, true),
        "utf-16be" | "utf16be" => utf16(data, false),
        other => iconv(data, other, "utf-8")
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_else(|_| String::from_utf8_lossy(data).to_string()),
    }
}

fn utf16(data: &[u8], le: bool) -> String {
    let data = if data.starts_with(&[0xFF, 0xFE]) || data.starts_with(&[0xFE, 0xFF]) {
        &data[2..]
    } else {
        data
    };
    let units: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| {
            if le {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn encode_text(text: &str, encoding: &str) -> Vec<u8> {
    let enc = encoding.trim().to_ascii_lowercase();
    match enc.as_str() {
        "utf-16le" | "utf16le" => {
            let mut out = vec![0xFF, 0xFE];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out
        }
        "utf-16be" | "utf16be" => {
            let mut out = vec![0xFE, 0xFF];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
            out
        }
        "" | "utf-8" | "utf8" => text.as_bytes().to_vec(),
        other => iconv(text.as_bytes(), "utf-8", other).unwrap_or_else(|_| text.as_bytes().to_vec()),
    }
}

fn srt_to_ass(text: &str) -> String {
    let mut out = String::from(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,思源黑体,54,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    let blocks: Vec<&str> = text.split("\n\n").collect();
    for block in blocks {
        let mut lines = block.lines();
        let Some(_idx) = lines.next() else { continue };
        let Some(time) = lines.next() else { continue };
        let Some((start, end)) = time.split_once("-->") else {
            continue;
        };
        let text: Vec<&str> = lines.collect();
        out.push_str(&format!(
            "Dialogue: 0,{},{},Default,,0,0,0,,{}\n",
            ass_time(start.trim()),
            ass_time(end.trim()),
            text.join("\\N")
        ));
    }
    out
}

fn ass_time(t: &str) -> String {
    let t = t.replace(',', ".");
    let mut parts = t.split(':');
    let h = parts.next().unwrap_or("0");
    let m = parts.next().unwrap_or("0");
    let sec = parts.next().unwrap_or("0");
    let sec = if let Some((whole, frac)) = sec.split_once('.') {
        format!("{whole}.{:0<2}", &format!("{frac}00")[..2])
    } else {
        format!("{sec}.00")
    };
    format!("{h:0>2}:{m:0>2}:{sec}")
}

fn ass_to_srt(text: &str) -> String {
    let mut out = String::new();
    let mut idx = 1;
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("Dialogue:") else {
            continue;
        };
        let parts: Vec<&str> = rest.split(',').collect();
        if parts.len() < 10 {
            continue;
        }
        let start = srt_time(parts[1]);
        let end = srt_time(parts[2]);
        let body = parts[9..].join(",").replace("\\N", "\n");
        out.push_str(&format!("{idx}\n{start} --> {end}\n{body}\n\n"));
        idx += 1;
    }
    out
}

fn srt_time(t: &str) -> String {
    let t = t.trim().replace('.', ",");
    let mut parts = t.split(':');
    let h = parts.next().unwrap_or("0").parse::<u32>().unwrap_or(0);
    let m = parts.next().unwrap_or("0").parse::<u32>().unwrap_or(0);
    let sec = parts.next().unwrap_or("0,0").to_string();
    let sec = format!("{sec}00");
    format!("{h:0>2}:{m:0>2}:{}", &sec[..6])
}

fn plain_text(text: &str) -> String {
    text.split("\n\n")
        .map(|b| b.lines().skip(2).collect::<Vec<_>>().join("\n"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `{path|file_path, target_format|format, source_encoding, target_encoding}`
pub async fn subtitle_convert(body: &Value) -> Value {
    let path = {
        let p = s(body, "path");
        if p.is_empty() {
            s(body, "file_path")
        } else {
            p
        }
    };
    if path.trim().is_empty() {
        return fail("文件路径为空");
    }
    let format = {
        let f = s(body, "target_format");
        if f.is_empty() {
            s(body, "format")
        } else {
            f
        }
    };
    let format = if format.is_empty() { "srt".to_string() } else { format.to_ascii_lowercase() };
    let src_enc = s(body, "source_encoding");
    let dst_enc = {
        let e = s(body, "target_encoding");
        if e.is_empty() { "utf-8".to_string() } else { e }
    };
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => return fail(format!("读取失败：{e}")),
    };
    let text = decode_text(&data, &src_enc);
    let ext = Path::new(&path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let converted = match (ext.as_str(), format.as_str()) {
        ("srt", "ass" | "ssa") => srt_to_ass(&text),
        ("ass" | "ssa", "srt") => ass_to_srt(&text),
        (_, "txt") => plain_text(&text),
        (_, "srt") => text,
        (_, "ass") => srt_to_ass(&text),
        _ => return fail(format!("不支持转换为 {format}")),
    };
    let out_path = Path::new(&path).with_extension(&format);
    if let Err(e) = std::fs::write(&out_path, encode_text(&converted, &dst_enc)) {
        return fail(format!("写入失败：{e}"));
    }
    ok(
        format!("转换成功：{}", out_path.display()),
        json!({"path": out_path.to_string_lossy(), "format": format}),
    )
}

fn ffprobe_subtitles(file: &str) -> Vec<Value> {
    let Ok(out) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "s",
            "-show_entries",
            "stream=index:stream_tags=language,title",
            "-of",
            "json",
            file,
        ])
        .output()
    else {
        return Vec::new();
    };
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    v.get("streams")
        .and_then(|s| s.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, st)| {
                    json!({
                        "index": i,
                        "stream_index": st.get("index").cloned().unwrap_or(Value::Null),
                        "language": st.get("tags").and_then(|t| t.get("language")).cloned().unwrap_or(Value::Null),
                        "title": st.get("tags").and_then(|t| t.get("title")).cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn first_video(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && matches!(
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase())
                        .as_deref(),
                    Some("mkv" | "mp4" | "ts" | "avi" | "mov" | "m2ts" | "rmvb" | "wmv" | "flv")
                )
        })
        .collect();
    files.sort();
    files.into_iter().next()
}

/// `{folder_path}` → 预览每个视频里的字幕轨。
pub async fn subtitle_preview(body: &Value) -> Value {
    let dir = PathBuf::from(s(body, "folder_path"));
    if !dir.is_dir() {
        return fail("目录不存在");
    }
    let mut list = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let subs = ffprobe_subtitles(&p.to_string_lossy());
            if !subs.is_empty() {
                list.push(json!({
                    "file": p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                    "path": p.to_string_lossy(),
                    "subtitles": subs,
                }));
            }
        }
    }
    ok("获取成功", json!({"list": list}))
}

/// `{folder_path, subtitle_index, subtitle_format}` → ffmpeg 提取字幕。
pub async fn subtitle_extract(body: &Value) -> Value {
    let dir = PathBuf::from(s(body, "folder_path"));
    let Some(video) = first_video(&dir) else {
        return fail("目录下没有视频文件");
    };
    let index = body
        .get("subtitle_index")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let format = {
        let f = s(body, "subtitle_format");
        if f.is_empty() { "srt".to_string() } else { f }
    };
    let out = video.with_extension(&format);
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-i",
            &video.to_string_lossy(),
            "-map",
            &format!("0:s:{index}"),
            &out.to_string_lossy(),
        ])
        .status();
    match status {
        Ok(st) if st.success() => ok(
            format!("提取成功：{}", out.display()),
            json!({"path": out.to_string_lossy()}),
        ),
        Ok(_) => fail("ffmpeg 提取失败"),
        Err(e) => fail(format!("未找到 ffmpeg：{e}")),
    }
}

// ---------------------------------------------------------------- 文件重命名

fn video_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && crate::media::is_video(&p.to_string_lossy()) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// `{folder_path, ext, rules}` → 扫描出可重命名的文件。
pub async fn renamer_scan(body: &Value) -> Value {
    let dir = PathBuf::from(s(body, "folder_path"));
    if !dir.is_dir() {
        return fail("目录不存在");
    }
    let list: Vec<Value> = video_files(&dir)
        .into_iter()
        .map(|p| {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let info = crate::media::parse_media(&name);
            json!({
                "path": p.to_string_lossy(),
                "name": name,
                "title": info.title,
                "year": info.year,
                "season_episode": if info.media_type == "tv" {
                    format!("S{:02}E{:02}", info.season, info.episode)
                } else { String::new() },
                "media_type": info.media_type,
            })
        })
        .collect();
    ok(format!("扫描到 {} 个文件", list.len()), json!({"list": list}))
}

/// `{folder_path, rules}` → 预览重命名结果（不落盘）。
pub async fn renamer_preview(body: &Value) -> Value {
    let dir = PathBuf::from(s(body, "folder_path"));
    if !dir.is_dir() {
        return fail("目录不存在");
    }
    let rules = body
        .get("rules")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let list: Vec<Value> = video_files(&dir)
        .into_iter()
        .map(|p| {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let info = crate::media::parse_media(&name);
            let mut new_name = name.clone();
            for rule in &rules {
                let from = s(rule, "from");
                let to = s(rule, "to");
                if !from.is_empty() {
                    new_name = if s(rule, "regex") == "true" {
                        regex::Regex::new(&from)
                            .map(|re| re.replace_all(&new_name, to.as_str()).to_string())
                            .unwrap_or(new_name)
                    } else {
                        new_name.replace(&from, &to)
                    };
                }
            }
            let target = p.with_file_name(&new_name);
            json!({
                "path": p.to_string_lossy(),
                "old_name": name,
                "new_name": new_name,
                "new_path": target.to_string_lossy(),
                "title": info.title,
                "year": info.year,
            })
        })
        .collect();
    ok("预览成功", json!({"list": list}))
}

/// `{items:[{path,new_path}]}` 或 `{folder_path,rules}` → 执行重命名。
pub async fn renamer_rename(body: &Value) -> Value {
    let mut renamed = 0;
    let mut errors = Vec::new();
    if let Some(items) = body.get("items").and_then(|v| v.as_array()) {
        for item in items {
            let from = PathBuf::from(s(item, "path"));
            let to = PathBuf::from(s(item, "new_path"));
            if from.as_os_str().is_empty() || to.as_os_str().is_empty() {
                continue;
            }
            match std::fs::rename(&from, &to) {
                Ok(()) => renamed += 1,
                Err(e) => errors.push(format!("{}：{e}", from.display())),
            }
        }
    } else {
        let preview = renamer_preview(body).await;
        if let Some(list) = preview.get("data").and_then(|d| d.get("list")).and_then(|l| l.as_array()) {
            for item in list {
                let from = PathBuf::from(s(item, "path"));
                let to = PathBuf::from(s(item, "new_path"));
                if from == to {
                    continue;
                }
                match std::fs::rename(&from, &to) {
                    Ok(()) => renamed += 1,
                    Err(e) => errors.push(format!("{}：{e}", from.display())),
                }
            }
        }
    }
    if errors.is_empty() {
        ok(format!("重命名完成，共 {renamed} 个"), json!({"renamed": renamed}))
    } else {
        json!({
            "success": renamed > 0,
            "message": format!("重命名 {renamed} 个，失败 {} 个", errors.len()),
            "data": {"renamed": renamed, "errors": errors}
        })
    }
}

// ---------------------------------------------------------------- 115

/// `{files:[path], parent_id}` → 通过 driver115 删除网盘文件。
pub async fn delete_115(body: &Value) -> Value {
    let cfg = body.get("config").cloned().unwrap_or_default();
    let cookie = s(&cfg, "cookies");
    if cookie.trim().is_empty() {
        return fail("请先在设置中配置 115 Cookie");
    }
    let client = driver115::Client::new(&cookie);
    let ids: Vec<String> = body
        .get("file_ids")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return fail("没有要删除的文件 ID");
    }
    let joined = ids.join(",");
    match driver115::driver::manage::delete_files(&client, &joined).await {
        Ok(n) => ok(format!("已删除 {n} 个文件"), json!({"deleted": n})),
        Err(e) => fail(format!("删除失败：{e}")),
    }
}

// ---------------------------------------------------------------- Docker

/// 读取 Docker Engine 的容器列表（unix socket）。
pub async fn docker_containers() -> Value {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    // reqwest 的 unix socket 支持需要 unix_socket 特性；退回 docker CLI。
    let out = Command::new("docker")
        .args(["ps", "-a", "--format", "{{json .}}"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let list: Vec<Value> = String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .map(|c| {
                    json!({
                        "name": c.get("Names").cloned().unwrap_or(Value::Null),
                        "image": c.get("Image").cloned().unwrap_or(Value::Null),
                        "status": c.get("Status").cloned().unwrap_or(Value::Null),
                        "state": c.get("State").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            let _ = client;
            ok("获取成功", Value::Array(list))
        }
        _ => fail("无法连接 Docker：请确认已挂载 /var/run/docker.sock 并安装 docker CLI"),
    }
}

fn docker_action(container: &str) -> Value {
    match Command::new("docker")
        .args(["restart", container])
        .output()
    {
        Ok(o) if o.status.success() => ok(format!("已重启 {container}"), json!({"container": container})),
        Ok(o) => fail(format!("重启失败：{}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => fail(format!("无法执行 docker：{e}")),
    }
}

pub async fn docker_update(body: &Value) -> Value {
    let names: Vec<String> = if let Some(list) = body.get("container_names").and_then(|v| v.as_array()) {
        list.iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect()
    } else {
        vec![s(body, "alias")]
    };
    if names.is_empty() || names[0].is_empty() {
        return fail("没有指定容器");
    }
    let mut messages = Vec::new();
    for name in names {
        let r = docker_action(&name);
        messages.push(r.get("message").cloned().unwrap_or(Value::Null));
    }
    ok("操作完成", json!({"results": messages}))
}

// ---------------------------------------------------------------- Telegram

/// `{token, chat_id, message}` 发送 Telegram 消息。
pub async fn telegram_send(body: &Value) -> Value {
    let token = s(body, "token");
    let chat_id = s(body, "chat_id");
    let message = {
        let m = s(body, "message");
        if m.is_empty() {
            "Symedia 测试消息".to_string()
        } else {
            m
        }
    };
    if token.trim().is_empty() || chat_id.trim().is_empty() {
        return fail("请先配置 Telegram Bot Token 与 Chat ID");
    }
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    match http()
        .post(&url)
        .json(&json!({"chat_id": chat_id, "text": message}))
        .send()
        .await
    {
        Ok(resp) => {
            let v: Value = resp.json().await.unwrap_or_default();
            if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
                ok("发送成功", Value::Null)
            } else {
                fail(format!(
                    "发送失败：{}",
                    v.get("description")
                        .and_then(|d| d.as_str())
                        .unwrap_or("未知错误")
                ))
            }
        }
        Err(e) => fail(format!("发送失败：{e}")),
    }
}

// ---------------------------------------------------------------- 自更新

/// 查询 GitHub 最新 release，与当前版本比较。
pub async fn check_update() -> Value {
    let url = "https://api.github.com/repos/shenxianmq/symedia/releases/latest";
    match http()
        .get(url)
        .header("User-Agent", "symedia-rust")
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let v: Value = resp.json().await.unwrap_or_default();
            let latest = v
                .get("tag_name")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim_start_matches('v')
                .to_string();
            let current = crate::server::VERSION;
            ok(
                if latest == current {
                    "已是最新版本".to_string()
                } else {
                    format!("发现新版本 {latest}（当前 {current}）")
                },
                json!({"latest": latest, "current": current, "url": v.get("html_url").cloned().unwrap_or(Value::Null)}),
            )
        }
        Ok(resp) => fail(format!("查询失败：HTTP {}", resp.status())),
        Err(e) => fail(format!("查询失败：{e}")),
    }
}

// ---------------------------------------------------------------- Emby 深度

fn emby_servers(cfg: &Value) -> Vec<(String, String)> {
    cfg.get("emby_server")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|s| {
                    (
                        s.get("host").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        s.get("api_key").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    )
                })
                .filter(|(h, k)| !h.is_empty() && !k.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// `{host, api_key}` 或配置里的第一台 Emby：媒体库列表。
pub async fn emby_libraries(body: &Value, cfg: &Value) -> Value {
    let (host, key) = {
        let h = s(body, "host");
        let k = s(body, "api_key");
        if h.is_empty() || k.is_empty() {
            match emby_servers(cfg).into_iter().next() {
                Some(v) => v,
                None => return fail("请先在设置中配置 Emby 服务器"),
            }
        } else {
            (h, k)
        }
    };
    match crate::emby::library_names(&host, &key).await {
        Ok(names) => ok("获取成功", json!({"libraries": names})),
        Err(e) => fail(e),
    }
}

/// `{host, api_key, library_id, image_url}`：更换媒体库封面。
pub async fn emby_change_cover(body: &Value, cfg: &Value) -> Value {
    let (host, key) = {
        let h = s(body, "host");
        let k = s(body, "api_key");
        if h.is_empty() || k.is_empty() {
            match emby_servers(cfg).into_iter().next() {
                Some(v) => v,
                None => return fail("请先在设置中配置 Emby 服务器"),
            }
        } else {
            (h, k)
        }
    };
    let library = s(body, "library_id");
    let image = s(body, "image_url");
    if library.is_empty() || image.is_empty() {
        return fail("缺少媒体库或封面地址");
    }
    let url = format!(
        "{}/emby/Items/{}/Images/Primary?api_key={}",
        host.trim_end_matches('/'),
        library,
        key
    );
    match http()
        .post(&url)
        .header("Content-Type", "image/jpeg")
        .body(image.into_bytes())
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => ok("封面已更新", Value::Null),
        Ok(r) => fail(format!("Emby 返回 {}", r.status())),
        Err(e) => fail(format!("请求失败：{e}")),
    }
}

// ---------------------------------------------------------------- 其他网盘 / 服务

/// 这些服务需要第三方账号，未配置时给出明确提示。
pub fn not_configured(name: &str) -> Value {
    fail(format!("{name} 尚未配置账号，请先在设置中填写连接信息"))
}

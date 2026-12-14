//! 文件管理: 回收站、移动/删除/搜索、重命名/复制/新建、播放、签到。

use serde_json::{json, Value};

use crate::client::Client;
use super::{cookie, sha1_hex, user_id_from_cookie, webapi_get, webapi_post, UA};

/// 移动文件/文件夹: 从 pid 移到 target_cid
pub async fn move_files(
    st: &Client,
    file_ids: &str,
    from_pid: &str,
    to_cid: &str,
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let ids: Vec<&str> = file_ids.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if ids.is_empty() {
        return Err("缺少 fid".into());
    }
    // 115 的批量参数是 fid[0]=..&fid[1]=..
    let mut form: Vec<(String, String)> = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        form.push((format!("fid[{i}]"), (*id).to_string()));
    }
    form.push(("pid".into(), if from_pid.trim().is_empty() { "0".into() } else { from_pid.into() }));
    form.push(("cid".into(), if to_cid.trim().is_empty() { "0".into() } else { to_cid.into() }));
    let r = st
        .http
        .post("https://webapi.115.com/files/move")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(140)]))?;
    if v.get("state").and_then(|x| x.as_bool()) == Some(false) {
        let em = v
            .get("error")
            .or_else(|| v.get("error_msg"))
            .and_then(|x| x.as_str())
            .unwrap_or("未知错误");
        return Err(format!("移动失败: {em}"));
    }
    Ok(json!({"moved": ids.len(), "from_pid": from_pid, "to_cid": to_cid}))
}

/// 批量删除(进回收站)
pub async fn delete_files(st: &Client, file_ids: &str) -> Result<usize, String> {
    let ck = cookie(st)?;
    let ids: Vec<&str> = file_ids.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if ids.is_empty() {
        return Err("缺少 fid".into());
    }
    let mut form: Vec<(String, String)> = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        form.push((format!("fid[{i}]"), (*id).to_string()));
    }
    let r = st
        .http
        .post("https://webapi.115.com/rb/delete")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(140)]))?;
    if v.get("state").and_then(|x| x.as_bool()) == Some(false) {
        let em = v.get("error").and_then(|x| x.as_str()).unwrap_or("未知错误");
        return Err(format!("删除失败: {em}"));
    }
    Ok(ids.len())
}

/// 网盘内文件搜索
pub async fn search(
    st: &Client,
    keyword: &str,
    cid: &str,
    limit: usize,
    offset: usize,
) -> Result<(i64, Vec<Value>), String> {
    let ck = cookie(st)?;
    let kw = keyword.trim();
    if kw.is_empty() {
        return Err("缺少搜索关键词".into());
    }
    let cid = if cid.trim().is_empty() { "0" } else { cid.trim() };
    let r = st
        .http
        .get("https://webapi.115.com/files/search")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .query(&[
            ("search_value", kw),
            ("cid", cid),
            ("limit", &limit.to_string()),
            ("offset", &offset.to_string()),
            ("format", "json"),
            ("aid", "1"),
            ("show_dir", "1"),
        ])
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", &body[..body.len().min(140)]));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(140)]))?;
    if v.get("state").and_then(|x| x.as_bool()) == Some(false) {
        let em = v.get("error").and_then(|x| x.as_str()).unwrap_or("未知错误");
        return Err(format!("搜索失败: {em}"));
    }
    let count = v.get("count").and_then(|x| x.as_i64()).unwrap_or(0);
    let arr = v.get("data").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let items = arr
        .iter()
        .map(|it| {
            // 115 搜索结果: 目录只有 cid; 文件有 fid, cid 是它所在的父目录
            let has_fid = it.get("fid").map(|x| !x.is_null()).unwrap_or(false);
            let is_dir = !has_fid && it.get("cid").map(|x| !x.is_null()).unwrap_or(false);
            let id = it
                .get("fid")
                .filter(|x| !x.is_null())
                .or_else(|| it.get("cid"))
                .and_then(|x| {
                    if x.is_string() { x.as_str().map(|s| s.to_string()) } else { x.as_i64().map(|n| n.to_string()) }
                })
                .unwrap_or_default();
            json!({
                "id": id,
                "name": it.get("n").cloned().unwrap_or(json!("")),
                "is_dir": is_dir,
                "size": it
                    .get("s")
                    .map(|x| {
                        if let Some(n) = x.as_i64() {
                            n
                        } else if let Some(s) = x.as_str() {
                            s.parse::<i64>().unwrap_or(0)
                        } else {
                            0
                        }
                    })
                    .unwrap_or(0),
                "parent_id": it.get("pid").cloned().unwrap_or(Value::Null),
                "pickcode": it.get("pc").cloned().unwrap_or(Value::Null),
                "sha1": it.get("sha").cloned().unwrap_or(Value::Null),
                "mtime": it.get("t").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok((count, items))
}

// ===================== 扫码登录(多客户端) =====================
//
// 115 的扫码登录是 `/{api}/1.0/{client}/1.0/{tail}` 三段式, 中间那段就是"客户端"。
// 下面这些标识全部逐个实测过: token 能签发 uid/sign, 且 POST login/qrcode/ 能换出 cookie。
// 小程序对应 `wechatmini`, 115 浏览器对应 `browser`, PC 客户端对应 `pc`。
// 实测 UA 不参与服务端校验(同一 UA 打所有段都返回 200), 这里按客户端给近似 UA。

/// 回收站列表: `GET webapi.115.com/rb?aid=7&cid=0&offset=&limit=`
///
/// `aid=7` 是回收站; 传 `aid=120` 可看彻底删除区。
pub async fn recyclebin_list(
    st: &Client,
    aid: u32,
    offset: u32,
    limit: u32,
) -> Result<Value, String> {
    webapi_get(
        st,
        "https://webapi.115.com/rb",
        &[
            ("aid", aid.to_string()),
            ("cid", "0".to_string()),
            ("offset", offset.to_string()),
            ("limit", limit.max(1).to_string()),
            ("o", "dtime".to_string()),
            ("asc", "0".to_string()),
        ],
    )
    .await
}

/// 回收站条目详情: `GET webapi.115.com/rb/rb_info?rid=`
pub async fn recyclebin_info(st: &Client, rid: &str) -> Result<Value, String> {
    webapi_get(
        st,
        "https://webapi.115.com/rb/rb_info",
        &[("rid", rid.trim().to_string())],
    )
    .await
}

/// 从回收站还原: `POST webapi.115.com/rb/revert`, 字段 `rid[0..n]`
pub async fn recyclebin_revert(st: &Client, rids: &[&str]) -> Result<Value, String> {
    let rs: Vec<&str> = rids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if rs.is_empty() {
        return Err("缺少 rid".into());
    }
    let form: Vec<(String, String)> = rs
        .iter()
        .enumerate()
        .map(|(i, r)| (format!("rid[{i}]"), r.to_string()))
        .collect();
    webapi_post(st, "https://webapi.115.com/rb/revert", &form).await
}

/// 彻底删除指定的回收站条目: `POST webapi.115.com/rb/clean`
///
/// `password` 是 115 的安全密钥(6 位数字), 没设过就传 `"000000"`。
pub async fn recyclebin_clean(
    st: &Client,
    rids: &[&str],
    password: &str,
) -> Result<Value, String> {
    let rs: Vec<&str> = rids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if rs.is_empty() {
        return Err("缺少 rid".into());
    }
    let mut form: Vec<(String, String)> = rs
        .iter()
        .enumerate()
        .map(|(i, r)| (format!("rid[{i}]"), r.to_string()))
        .collect();
    form.push(("password".to_string(), password.to_string()));
    webapi_post(st, "https://webapi.115.com/rb/clean", &form).await
}

/// 清空回收站: `POST webapi.115.com/rb/secret_del`(不传 tid 即清空)
pub async fn recyclebin_clear_all(st: &Client, password: &str) -> Result<Value, String> {
    webapi_post(
        st,
        "https://webapi.115.com/rb/secret_del",
        &[
            ("tid".to_string(), String::new()),
            ("password".to_string(), password.to_string()),
        ],
    )
    .await
}

// ---------- 分享 ----------

/// 批量重命名: `POST webapi.115.com/files/batch_rename`
///
/// 传 `(file_id, 新名字)` 列表, 新名字是 basename(不含路径)。字段名是 `files_new_name[{fid}]`。
pub async fn rename_files(st: &Client, pairs: &[(&str, &str)]) -> Result<Value, String> {
    let items: Vec<(&str, &str)> = pairs
        .iter()
        .filter_map(|(id, name)| {
            let id = id.trim();
            let name = name.trim();
            if id.is_empty() || name.is_empty() { None } else { Some((id, name)) }
        })
        .collect();
    if items.is_empty() {
        return Err("缺少 (file_id, 新名字)".into());
    }
    let form: Vec<(String, String)> = items
        .iter()
        .map(|(id, name)| (format!("files_new_name[{id}]"), name.to_string()))
        .collect();
    webapi_post(st, "https://webapi.115.com/files/batch_rename", &form).await
}

/// 复制文件/目录: `POST webapi.115.com/files/copy`, 字段 `fid[0..n]` + `pid`
pub async fn copy_files(st: &Client, fids: &[&str], to_pid: &str) -> Result<Value, String> {
    let ids: Vec<&str> = fids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if ids.is_empty() {
        return Err("缺少 fid".into());
    }
    let pid = if to_pid.trim().is_empty() { "0" } else { to_pid.trim() };
    let mut form: Vec<(String, String)> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (format!("fid[{i}]"), id.to_string()))
        .collect();
    form.push(("pid".to_string(), pid.to_string()));
    webapi_post(st, "https://webapi.115.com/files/copy", &form).await
}

/// 新建目录: `POST webapi.115.com/files/add`
pub async fn mkdir(st: &Client, pid: &str, name: &str) -> Result<Value, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("缺少目录名".into());
    }
    let pid = if pid.trim().is_empty() { "0" } else { pid.trim() };
    webapi_post(
        st,
        "https://webapi.115.com/files/add",
        &[
            ("cname".to_string(), n.to_string()),
            ("pid".to_string(), pid.to_string()),
        ],
    )
    .await
}

/// 文件/目录详情: `GET webapi.115.com/files/get_info?file_id=`
pub async fn file_info(st: &Client, file_id: &str) -> Result<Value, String> {
    let id = file_id.trim();
    if id.is_empty() {
        return Err("缺少 file_id".into());
    }
    let v = webapi_get(
        st,
        "https://webapi.115.com/files/get_info",
        &[("file_id", id.to_string())],
    )
    .await?;
    // 115 这里返回的 data 是数组(单元素), 归一化成对象
    let first = match v.get("data") {
        Some(Value::Array(a)) => a.first().cloned().unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    Ok(json!({"file": first, "raw": v}))
}

/// 导出目录树: `POST webapi.115.com/files/export_dir`
///
/// `target` 默认 `U_1_0`(导出到当前账号根目录)。注意: 该任务不可并发、不可中止。
pub async fn export_dir(
    st: &Client,
    file_ids: &str,
    layer_limit: u32,
) -> Result<Value, String> {
    let ids = file_ids.trim();
    if ids.is_empty() {
        return Err("缺少 file_ids".into());
    }
    let mut form = vec![
        ("file_ids".to_string(), ids.to_string()),
        ("target".to_string(), "U_1_0".to_string()),
    ];
    if layer_limit > 0 {
        form.push(("layer_limit".to_string(), layer_limit.to_string()));
    }
    webapi_post(st, "https://webapi.115.com/files/export_dir", &form).await
}

/// 导出任务状态: `GET webapi.115.com/files/export_dir?export_id=`
pub async fn export_dir_status(st: &Client, export_id: &str) -> Result<Value, String> {
    webapi_get(
        st,
        "https://webapi.115.com/files/export_dir",
        &[("export_id", export_id.trim().to_string())],
    )
    .await
}

// ---------- 签到 / 积分 ----------

/// 签到信息: `GET proapi.115.com/android/2.0/user/points_sign`
pub async fn points_sign_info(st: &Client) -> Result<Value, String> {
    webapi_get(
        st,
        "https://proapi.115.com/android/2.0/user/points_sign",
        &[],
    )
    .await
}

/// 每日签到: `POST proapi.115.com/android/2.0/user/points_sign`
///
/// 必须带签名, 否则 115 返回「参数错误」:
/// `token = sha1("{uid}-Points_Sign@#115-{ts}")`, `token_time = ts`。
/// 另外 115 拒绝 web 段 cookie 签到, 这里固定用 android 端。
pub async fn points_sign(st: &Client) -> Result<Value, String> {
    let ck = cookie(st)?;
    let uid = user_id_from_cookie(&ck).ok_or_else(|| "cookie 里没有 UID".to_string())?;
    let t = chrono::Utc::now().timestamp();
    let token = sha1_hex(format!("{uid}-Points_Sign@#115-{t}").as_bytes());
    webapi_post(
        st,
        "https://proapi.115.com/android/2.0/user/points_sign",
        &[
            ("token".to_string(), token),
            ("token_time".to_string(), t.to_string()),
        ],
    )
    .await
}

/// 积分余额: `GET points.115.com/api/1.0/android/1.0/user/balance`
pub async fn points_balance(st: &Client) -> Result<Value, String> {
    webapi_get(
        st,
        "https://points.115.com/api/1.0/android/1.0/user/balance",
        &[],
    )
    .await
}

// ---------- 在线播放 ----------

/// 视频播放地址: `GET webapi.115.com/files/video?pickcode=`
///
/// 返回里含 `video_url` / `m3u8` 等; 直链带时效, 用前现取。
pub async fn video_play(st: &Client, pickcode: &str) -> Result<Value, String> {
    let pc = pickcode.trim();
    if pc.is_empty() {
        return Err("缺少 pickcode".into());
    }
    let v = webapi_get(
        st,
        "https://webapi.115.com/files/video",
        &[("pickcode", pc.to_string())],
    )
    .await?;
    Ok(json!({
        "file_name": v.get("file_name").cloned().unwrap_or(Value::Null),
        "pick_code": v.get("pick_code").cloned().unwrap_or(Value::Null),
        "m3u8": v.get("video_url").cloned().unwrap_or(Value::Null),
        "origin_url": v.get("origin_file_url").cloned().unwrap_or(Value::Null),
        "thumb": v.get("thumb_url").cloned().unwrap_or(Value::Null),
        "duration_sec": v.get("play_long").cloned().unwrap_or(Value::Null),
        "definition_list": v.get("definition_list").cloned().unwrap_or(Value::Null),
        "user_def": v.get("user_def").cloned().unwrap_or(Value::Null),
        "raw": v,
    }))
}

/// 设置播放清晰度: `POST webapi.115.com/files/video_def`
pub async fn video_def_set(st: &Client, definition: &str) -> Result<Value, String> {
    webapi_post(
        st,
        "https://webapi.115.com/files/video_def",
        &[("definition".to_string(), definition.trim().to_string())],
    )
    .await
}

// ===================== 上传初始化 / 秒传(sig + token + AES + LZ4) =====================
//
// 移植自 p115cipher: 所谓 ECDH 实际是**固定 key/iv 的 AES-128-CBC**,
// token 是 crc32 校验的定长结构; 响应要 AES 解密后再按 LZ4 块解压。

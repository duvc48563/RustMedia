//! 离线下载: 老 lixian 接口 + clouddownload 云下载任务。

use serde_json::{json, Value};

use crate::client::Client;
use super::{cookie, err_msg, webapi_get, UA};

/// 离线下载(磁力/ED2K/HTTP)。
///
/// 实测: `webapi.115.com/offine/task` 已废弃(返回"服务器开小差了"),
/// `webapi.115.com/offline/task` 直接 404,
/// 真正可用的是老练接口 `115.com/web/lixian/?ct=lixian&ac=add_task_url`。
pub async fn offline_add(st: &Client, url: &str, to_cid: &str) -> Result<Value, String> {
    let ck = cookie(st)?;
    let u = url.trim();
    if u.is_empty() {
        return Err("缺少 url".into());
    }
    let cid = if to_cid.trim().is_empty() { "0" } else { to_cid };
    let full = "https://115.com/web/lixian/?ct=lixian&ac=add_task_url";
    let r = st
        .http
        .post(full)
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .header("Accept", "application/json, text/plain, */*")
        .form(&[("url", u), ("wp_path_id", cid)])
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", &body[..body.len().min(160)]));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(160)]))?;
    if v.get("state").and_then(|x| x.as_bool()) != Some(true) {
        let em = v
            .get("error")
            .or_else(|| v.get("error_msg"))
            .or_else(|| v.get("message"))
            .and_then(|x| x.as_str())
            .unwrap_or("未知错误");
        return Err(format!("提交离线任务失败: {em}"));
    }
    Ok(json!({
        "url": u,
        "to_cid": cid,
        "info_hash": v.get("info_hash").cloned().unwrap_or(Value::Null),
        "name": v.get("name").cloned().unwrap_or(Value::Null),
    }))
}

/// 离线任务列表
pub async fn offline_tasks(st: &Client) -> Result<Vec<Value>, String> {
    let ck = cookie(st)?;
    let r = st
        .http
        .get("https://115.com/web/lixian/?ct=lixian&ac=task_lists")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(140)]))?;
    let arr = v.get("tasks").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let out = arr
        .iter()
        .map(|t| {
            let pct = t.get("percentDone").and_then(|x| x.as_f64()).unwrap_or(0.0);
            json!({
                "info_hash": t.get("info_hash").cloned().unwrap_or(Value::Null),
                "name": t.get("name").cloned().unwrap_or(json!("")),
                "size": t.get("size").cloned().unwrap_or(json!(0)),
                "status": t.get("status").cloned().unwrap_or(Value::Null),
                "percent": pct,
                "done": pct >= 100.0,
                "add_time": t.get("add_time").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok(out)
}

/// 删除离线任务(按 info_hash, 逗号分隔可删多个)
pub async fn offline_delete(st: &Client, hashes: &str) -> Result<Value, String> {
    let ck = cookie(st)?;
    let h = hashes.trim();
    if h.is_empty() {
        return Err("缺少 info_hash".into());
    }
    let r = st
        .http
        .post("https://115.com/web/lixian/?ct=lixian&ac=task_del")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .form(&[("hash[0]", h), ("flag", "0")])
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
    Ok(json!({"deleted": h, "raw": v}))
}

async fn clouddownload_request(
    st: &Client,
    action: &str,
    method: &str,
    payload: &[(String, String)],
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let mut q: Vec<(String, String)> = Vec::with_capacity(payload.len() + 1);
    q.push(("ac".to_string(), action.to_string()));
    q.extend(payload.iter().cloned());

    let url = "https://clouddownload.115.com/";
    let rb = if method.eq_ignore_ascii_case("POST") {
        st.http.post(url).form(&q)
    } else {
        st.http.get(url).query(&q)
    };
    let r = rb
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .header("Accept", "application/json, text/plain, */*")
        .send()
        .await
        .map_err(|e| format!("云下载 {action} 请求失败: {e}"))?;
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "云下载 {action} HTTP {status}: {}",
            &body[..body.len().min(160)]
        ));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| {
        format!(
            "云下载 {action} 非 JSON({e}): {}",
            &body[..body.len().min(160)]
        )
    })?;
    let ok = match v.get("state") {
        Some(Value::Bool(b)) => *b,
        Some(other) => other.as_i64().map(|n| n != 0).unwrap_or(true),
        None => v
            .get("errno")
            .and_then(|x| x.as_i64())
            .map(|n| n == 0)
            .unwrap_or(true),
    };
    if !ok {
        return Err(format!("云下载 {action} 失败: {}", err_msg(&v)));
    }
    Ok(v)
}

/// 云下载配额(简略 + 套餐明细): `?ac=get_quota_info` / `?ac=get_quota_package_array`
pub async fn offline_quota(st: &Client) -> Result<Value, String> {
    let quota = clouddownload_request(st, "get_quota_info", "GET", &[]).await?;
    let packages = clouddownload_request(st, "get_quota_package_array", "GET", &[])
        .await
        .unwrap_or(Value::Null);
    Ok(json!({"quota": quota, "packages": packages}))
}

/// 云下载任务列表: `GET ?ac=task_lists&page=&page_size=&stat=`
///
/// `stat`: <=0 全部, 1-9 已失败, 10-11 已完成, 12 进行中, >=13 同 10。
pub async fn offline_list(
    st: &Client,
    page: u32,
    page_size: u32,
    stat: i32,
) -> Result<Value, String> {
    clouddownload_request(
        st,
        "task_lists",
        "GET",
        &[
            ("page".to_string(), page.max(1).to_string()),
            ("page_size".to_string(), page_size.max(1).to_string()),
            ("stat".to_string(), stat.to_string()),
        ],
    )
    .await
}

/// 各类任务计数: `GET ?ac=task_count`
pub async fn offline_count(st: &Client) -> Result<Value, String> {
    clouddownload_request(st, "task_count", "GET", &[]).await
}

/// 添加云下载任务(磁力/ed2k/http): `POST ?ac=add_task_url`
pub async fn offline_task_add(
    st: &Client,
    url: &str,
    wp_path_id: &str,
    savepath: &str,
) -> Result<Value, String> {
    let u = url.trim();
    if u.is_empty() {
        return Err("缺少 url".into());
    }
    let mut p: Vec<(String, String)> = vec![("url".to_string(), u.to_string())];
    if !wp_path_id.trim().is_empty() {
        p.push(("wp_path_id".to_string(), wp_path_id.trim().to_string()));
    }
    if !savepath.trim().is_empty() {
        p.push(("savepath".to_string(), savepath.trim().to_string()));
    }
    clouddownload_request(st, "add_task_url", "POST", &p).await
}

/// 删除云下载任务: `POST ?ac=task_del`, 字段是 `hash[0..n]`
pub async fn offline_task_del(
    st: &Client,
    hashes: &[&str],
    del_source_file: bool,
) -> Result<Value, String> {
    let hs: Vec<&str> = hashes
        .iter()
        .map(|h| h.trim())
        .filter(|h| !h.is_empty())
        .collect();
    if hs.is_empty() {
        return Err("缺少 info_hash".into());
    }
    let mut p: Vec<(String, String)> = hs
        .iter()
        .enumerate()
        .map(|(i, h)| (format!("hash[{i}]"), h.to_string()))
        .collect();
    p.push((
        "flag".to_string(),
        if del_source_file { "1" } else { "0" }.to_string(),
    ));
    clouddownload_request(st, "task_del", "POST", &p).await
}

/// 清空云下载任务: `POST ?ac=task_clear`
///
/// `flag`: 0 已完成, 1 全部, 2 已失败, 3 进行中, 4 已完成+删源文件, 5 全部+删源文件。
pub async fn offline_clear(st: &Client, flag: u8) -> Result<Value, String> {
    if flag > 5 {
        return Err("flag 只能是 0-5".into());
    }
    clouddownload_request(
        st,
        "task_clear",
        "POST",
        &[("flag".to_string(), flag.to_string())],
    )
    .await
}

async fn offline_task_action(st: &Client, action: &str, info_hash: &str) -> Result<Value, String> {
    let h = info_hash.trim();
    if h.is_empty() {
        return Err("缺少 info_hash".into());
    }
    clouddownload_request(
        st,
        action,
        "POST",
        &[("info_hash".to_string(), h.to_string())],
    )
    .await
}

/// 暂停任务: `POST ?ac=pause_task`
pub async fn offline_pause(st: &Client, info_hash: &str) -> Result<Value, String> {
    offline_task_action(st, "pause_task", info_hash).await
}

/// 恢复任务: `POST ?ac=resume_task`
pub async fn offline_resume(st: &Client, info_hash: &str) -> Result<Value, String> {
    offline_task_action(st, "resume_task", info_hash).await
}

/// 重试任务: `POST ?ac=restart`
pub async fn offline_restart(st: &Client, info_hash: &str) -> Result<Value, String> {
    offline_task_action(st, "restart", info_hash).await
}

/// 云下载默认保存目录(可能有多个): `GET webapi.115.com/offine/downpath?limit=`
pub async fn offline_downpath(st: &Client, limit: u32) -> Result<Value, String> {
    webapi_get(
        st,
        "https://webapi.115.com/offine/downpath",
        &[("limit", limit.max(1).to_string())],
    )
    .await
}

/// 设置云下载默认保存目录: `POST webapi.115.com/offine/downpath`
pub async fn offline_downpath_set(st: &Client, file_id: &str) -> Result<Value, String> {
    let ck = cookie(st)?;
    let f = file_id.trim();
    if f.is_empty() {
        return Err("缺少 file_id".into());
    }
    let r = st
        .http
        .post("https://webapi.115.com/offine/downpath")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .form(&[("file_id", f)])
        .send()
        .await
        .map_err(|e| format!("设置下载目录请求失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("非 JSON({e}): {}", &body[..body.len().min(160)]))?;
    if v.get("state").and_then(|x| x.as_bool()) == Some(false) {
        return Err(format!("设置下载目录失败: {}", err_msg(&v)));
    }
    Ok(v)
}

/// 云下载相关目录 id: `GET clouddownload.115.com/?ac=get_id&torrent=1`
///
/// 返回的 `cid` 是种子文件保存目录, `dest_cid` 是云下载目标目录; 目录不存在会自动创建。
pub async fn offline_cloud_id(st: &Client) -> Result<Value, String> {
    clouddownload_request(
        st,
        "get_id",
        "GET",
        &[("torrent".to_string(), "1".to_string())],
    )
    .await
}

// ===================== 回收站 / 分享 / 文件操作 / 播放 / 签到 =====================

//! 分享: 链接解析、快照、转存、创建/列表/取消。

use serde_json::{json, Value};

use crate::client::Client;
use super::{cookie, space_str, webapi_get, webapi_post, UA};

/// 从分享链接里解析 (share_code, receive_code)
/// 支持 https://115.com/s/xxxx?password=yyyy 、 https://115cdn.com/s/xxxx 、
/// 以及直接给 share_code 的形式
pub fn parse_share(url: &str) -> Result<(String, String), String> {
    let raw = url.trim();
    if raw.is_empty() {
        return Err("分享链接为空".into());
    }
    // 纯 code
    if !raw.contains('/') && !raw.contains('?') {
        return Ok((raw.to_string(), String::new()));
    }
    let mut code = String::new();
    for marker in ["/s/", "share_code=", "/share/"] {
        if let Some(pos) = raw.find(marker) {
            let rest = &raw[pos + marker.len()..];
            let end = rest
                .find(|c: char| c == '?' || c == '&' || c == '/' || c == '#')
                .unwrap_or(rest.len());
            code = rest[..end].to_string();
            if !code.is_empty() {
                break;
            }
        }
    }
    if code.is_empty() {
        return Err(format!("无法从链接解析 share_code: {raw}"));
    }
    let mut pw = String::new();
    for marker in ["password=", "pwd=", "receive_code=", "code="] {
        if let Some(pos) = raw.find(marker) {
            let rest = &raw[pos + marker.len()..];
            let end = rest.find(|c: char| c == '&' || c == '#').unwrap_or(rest.len());
            pw = rest[..end].to_string();
            if !pw.is_empty() {
                break;
            }
        }
    }
    Ok((code, pw))
}

/// 分享快照: 返回 {count, total_size, files:[...]}
pub async fn share_snap(
    st: &Client,
    share_code: &str,
    receive_code: &str,
) -> Result<Value, String> {
    let ck = cookie(st)?;
    // webapi 是权威端点(proapi 没有 /share/snap, 会 404 盖掉真实原因)
    let mut last = String::from("no attempt");
    for base in ["https://webapi.115.com"] {
        let url = format!("{base}/share/snap");
        let r = st
            .http
            .get(&url)
            .header("Cookie", &ck)
            .header("User-Agent", UA)
            .header("Referer", "https://115.com/")
            .query(&[
                ("share_code", share_code),
                ("receive_code", receive_code),
                ("offset", "0"),
                ("limit", "100"),
                ("asc", "1"),
            ])
            .send()
            .await;
        match r {
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if !status.is_success() {
                    last = format!("{base} HTTP {status}");
                    continue;
                }
                let v: Value = match serde_json::from_str(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        last = format!("{base} 非JSON({e})");
                        continue;
                    }
                };
                if v.get("state").and_then(|x| x.as_bool()) == Some(false) {
                    let em = v
                        .get("error_msg")
                        .or_else(|| v.get("error"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    // 需要提取码
                    if em.contains("提取码") || em.contains("password") {
                        return Err(format!("需要提取码或提取码错误: {em}"));
                    }
                    if em.contains("参数错误") {
                        return Err(format!(
                            "分享码或提取码不正确(115: {em}) share_code={share_code} receive_code={receive_code:?}"
                        ));
                    }
                    return Err(format!("115: {em}"));
                }
                let d = v.get("data").cloned().unwrap_or_else(|| json!({}));
                let list = d.get("list").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                let total: i64 = list
                    .iter()
                    .map(|x| x.get("s").and_then(|s| s.as_i64()).unwrap_or(0))
                    .sum();
                let files: Vec<Value> = list
                    .iter()
                    .take(200)
                    .map(|x| {
                        json!({
                            "id": x.get("fid").or_else(|| x.get("cid")).cloned().unwrap_or(Value::Null),
                            "name": x.get("n").cloned().unwrap_or(json!("")),
                            "size": x.get("s").and_then(|s| s.as_i64()).unwrap_or(0),
                            "is_dir": x.get("cid").map(|c| !c.is_null()).unwrap_or(false),
                        })
                    })
                    .collect();
                return Ok(json!({
                    "share_code": share_code,
                    "receive_code": receive_code,
                    "count": list.len(),
                    "total_size": total,
                    "total_size_text": space_str(total),
                    "files": files,
                }));
            }
            Err(e) => last = format!("{base}: {e}"),
        }
    }
    Err(last)
}

/// 转存分享到指定目录
pub async fn share_receive(
    st: &Client,
    share_code: &str,
    receive_code: &str,
    file_ids: &str,
    to_cid: &str,
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let url = "https://webapi.115.com/share/receive";
    let r = st
        .http
        .post(url)
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .form(&[
            ("share_code", share_code),
            ("receive_code", receive_code),
            ("file_id", file_ids),
            ("cid", to_cid),
        ])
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
    if v.get("state").and_then(|x| x.as_bool()) == Some(false) {
        let em = v
            .get("error_msg")
            .or_else(|| v.get("error"))
            .and_then(|x| x.as_str())
            .unwrap_or("未知错误");
        return Err(format!("转存失败: {em}"));
    }
    Ok(json!({"share_code": share_code, "to_cid": to_cid,
        "raw": v.get("data").cloned().unwrap_or(Value::Null)}))
}

/// 创建分享: `POST webapi.115.com/share/send`
///
/// `file_ids` 多个用逗号分隔; 返回里有 `share_code` / `share_url`。
pub async fn share_send(st: &Client, file_ids: &str, order: &str) -> Result<Value, String> {
    let ids = file_ids.trim();
    if ids.is_empty() {
        return Err("缺少 file_ids".into());
    }
    let ord = if order.trim().is_empty() { "file_name" } else { order.trim() };
    webapi_post(
        st,
        "https://webapi.115.com/share/send",
        &[
            ("file_ids".to_string(), ids.to_string()),
            ("is_asc".to_string(), "1".to_string()),
            ("order".to_string(), ord.to_string()),
            ("ignore_warn".to_string(), "1".to_string()),
        ],
    )
    .await
}

/// 我的分享列表: `GET webapi.115.com/share/slist`
pub async fn share_list(st: &Client, offset: u32, limit: u32) -> Result<Value, String> {
    webapi_get(
        st,
        "https://webapi.115.com/share/slist",
        &[
            ("limit", limit.max(1).to_string()),
            ("offset", offset.to_string()),
            ("order", "create_time".to_string()),
            ("asc", "0".to_string()),
            ("show_cancel_share", "0".to_string()),
            ("share_state", "1".to_string()),
        ],
    )
    .await
}

/// 取消分享: `POST webapi.115.com/share/updateshare` + `action=cancel`
pub async fn share_cancel(st: &Client, share_codes: &str) -> Result<Value, String> {
    let codes = share_codes.trim();
    if codes.is_empty() {
        return Err("缺少 share_code".into());
    }
    webapi_post(
        st,
        "https://webapi.115.com/share/updateshare",
        &[
            ("share_code".to_string(), codes.to_string()),
            ("action".to_string(), "cancel".to_string()),
        ],
    )
    .await
}

// ---------- 文件操作 ----------

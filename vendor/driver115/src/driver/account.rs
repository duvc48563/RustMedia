//! 账号: 用户信息、空间容量、VIP、配额。

use serde_json::{json, Value};

use crate::client::Client;
use super::{cookie, loose_i64, space_str, webapi_get};

/// 从 cookie 串里取 UID 原始值(115 的 UID 形如 `1234567_A1_xxxxx`)
pub fn uid_from_cookie(cookie: &str) -> Option<String> {
    cookie
        .split(';')
        .filter_map(|p| p.trim().strip_prefix("UID="))
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

/// 从 cookie 串里取纯数字 user id(115 的 uid 签名/展示都用这个数字前缀)
pub fn user_id_from_cookie(cookie: &str) -> Option<String> {
    let raw = uid_from_cookie(cookie)?;
    let id: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    if id.is_empty() { None } else { Some(id) }
}

/// 账号资料: 昵称 / uid / 头像 / VIP 到期。
///
/// 昵称和 VIP 只在 `my.115.com/?ct=ajax&ac=nav` 里; `webapi.115.com/user/info`
/// 返回的是脱敏手机号(放在 `phone`)。后者失败不影响结果。
pub async fn user_info(st: &Client) -> Result<Value, String> {
    let ck = cookie(st)?;
    let nav = webapi_get(st, "https://my.115.com/?ct=ajax&ac=nav", &[]).await?;
    let d = nav.get("data").cloned().unwrap_or_else(|| json!({}));
    let uid = d
        .get("user_id")
        .and_then(|x| {
            if let Some(s) = x.as_str() {
                Some(s.to_string())
            } else if x.is_null() {
                None
            } else {
                Some(x.to_string())
            }
        })
        .filter(|s| !s.is_empty())
        .or_else(|| user_id_from_cookie(&ck))
        .unwrap_or_default();
    let phone = webapi_get(st, "https://webapi.115.com/user/info", &[])
        .await
        .ok()
        .and_then(|v| v.get("data").and_then(|x| x.as_str()).map(|s| s.to_string()));
    Ok(json!({
        "uid": uid,
        "user_id": uid,
        "user_name": d.get("user_name").cloned().unwrap_or(Value::Null),
        "face": d.get("face").cloned().unwrap_or(Value::Null),
        "vip": vip_from_nav(&d),
        "phone": phone,
        "raw": nav,
    }))
}

// ===================== 分享: 解析 / 快照 / 转存 =====================

// ===================== 空间 / VIP / 配额 =====================

/// 115 的空间字段形如 `{"size": "12345", "size_format": "12.06KB"}`
fn space_field(v: &Value) -> Value {
    let bytes = loose_i64(v.get("size").unwrap_or(&Value::Null));
    let text = v
        .get("size_format")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| space_str(bytes));
    json!({"bytes": bytes, "text": text})
}

/// 账号/空间概览: GET `webapi.115.com/files/index_info`
///
/// `count_space_nums`: 0 = 各类文件数量统计, 1 = 登录设备列表。
/// 返回值把 115 的 `space_info.all_total/all_use/all_remain` 归一化成
/// `{bytes, text}`, 并合并 `user/info` 的昵称与 VIP 信息(取不到就为 null)。
pub async fn index_info(st: &Client, count_space_nums: u8) -> Result<Value, String> {
    let ck = cookie(st)?;
    let v = webapi_get(
        st,
        "https://webapi.115.com/files/index_info",
        &[("count_space_nums", count_space_nums.to_string())],
    )
    .await?;

    let d = v.get("data").cloned().unwrap_or_else(|| json!({}));
    let sp = d.get("space_info").cloned().unwrap_or_else(|| json!({}));
    let field = |k: &str| {
        sp.get(k)
            .or_else(|| d.get(k))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let total = space_field(&field("all_total"));
    let used = space_field(&field("all_use"));
    let remain = space_field(&field("all_remain"));
    let total_b = loose_i64(total.get("bytes").unwrap_or(&Value::Null));
    let used_b = loose_i64(used.get("bytes").unwrap_or(&Value::Null));
    let used_p = if total_b > 0 {
        (used_b as f64) * 10000.0 / (total_b as f64) / 100.0
    } else {
        0.0
    };

    let ui = user_info(st).await.unwrap_or(Value::Null);
    let uid = ui
        .get("uid")
        .cloned()
        .filter(|x| !x.as_str().unwrap_or("").is_empty())
        .or_else(|| user_id_from_cookie(&ck).map(|s| json!(s)))
        .unwrap_or(Value::Null);
    let user_name = ui.get("user_name").cloned().unwrap_or(Value::Null);

    Ok(json!({
        "uid": uid,
        "user_id": uid,
        "user_name": user_name,
        "vip": ui.get("vip").cloned().unwrap_or(Value::Null),
        "space": {
            "all_total": total,
            "all_use": used,
            "all_remain": remain,
            "used_percent": (used_p * 100.0).round() / 100.0,
        },
        "count": d.get("count").cloned().unwrap_or(Value::Null),
        "devices": d
            .get("login_devices_info")
            .or_else(|| d.get("devices"))
            .cloned()
            .unwrap_or(Value::Null),
        "raw": v,
    }))
}

/// `nav` 里的 VIP: `vip`(0/1) + `expire`(到期时间戳) + `mark3`(权限位)
fn vip_from_nav(d: &Value) -> Value {
    let is_vip = d
        .get("vip")
        .and_then(|x| x.as_i64().map(|n| n > 0).or_else(|| x.as_bool()))
        .unwrap_or(false);
    let expire = d.get("expire").and_then(|x| x.as_i64()).unwrap_or(0);
    let forever = d
        .get("forever")
        .and_then(|x| x.as_i64().map(|n| n > 0).or_else(|| x.as_bool()))
        .unwrap_or(false);
    let expire_text = if expire > 0 {
        chrono::DateTime::from_timestamp(expire, 0)
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let now = chrono::Utc::now().timestamp();
    let days_left = if expire > now {
        ((expire - now) as f64 / 86400.0).ceil() as i64
    } else {
        0
    };
    json!({
        "is_vip": is_vip,
        "forever": forever,
        "expire": expire,
        "expire_text": expire_text,
        "days_left": days_left,
        "level_mask": d.get("mark3").cloned().unwrap_or(Value::Null),
    })
}

/// 存储空间统计(简略): GET `proapi.115.com/android/user/space_info`
pub async fn user_space_info(st: &Client) -> Result<Value, String> {
    webapi_get(st, "https://proapi.115.com/android/user/space_info", &[]).await
}

/// 上传配额: GET `uplb.115.com/3.0/getuploadquota.php`
pub async fn upload_quota(st: &Client) -> Result<Value, String> {
    webapi_get(st, "https://uplb.115.com/3.0/getuploadquota.php", &[]).await
}

/// 免登录下载流量配额(分享直链的每日消耗额度): GET `webapi.115.com/user/notlogin_dl_quota`
pub async fn dl_quota(st: &Client) -> Result<Value, String> {
    webapi_get(st, "https://webapi.115.com/user/notlogin_dl_quota", &[]).await
}

/// VIP 限制查询: GET `webapi.115.com/user/vip_limit?feature=N`
///
/// `feature=2` 是 115 网页端默认查询的那一档(离线/转存相关限制)。
pub async fn vip_limit(st: &Client, feature: u32) -> Result<Value, String> {
    webapi_get(
        st,
        "https://webapi.115.com/user/vip_limit",
        &[("feature", feature.to_string())],
    )
    .await
}

#[cfg(test)]
mod uid_tests {
    use super::*;

    #[test]
    fn parses_uid_from_cookie() {
        let ck = "UID=1234567_A1_abcdef; CID=xyz; SEID=s1; KID=k1";
        assert_eq!(uid_from_cookie(ck).as_deref(), Some("1234567_A1_abcdef"));
        assert_eq!(user_id_from_cookie(ck).as_deref(), Some("1234567"));
    }

    #[test]
    fn missing_uid_is_none() {
        assert_eq!(uid_from_cookie("CID=1; SEID=2"), None);
        assert_eq!(user_id_from_cookie("UID=; CID=1"), None);
        assert_eq!(user_id_from_cookie("UID=abc; CID=1"), None);
    }
}

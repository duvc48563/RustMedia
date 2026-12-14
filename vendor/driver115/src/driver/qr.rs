//! 扫码登录: 15 种客户端、状态轮询、POST login/qrcode/ 换 cookie。

use serde_json::{json, Value};

use crate::client::Client;

pub const QR_KINDS: &[&str] = &[
    "web",        // 115 网页版
    "browser",    // 115 浏览器
    "pc",         // PC 客户端(通用)
    "android",    // Android App
    "qandroid",   // Android HD / 平板
    "ios",        // iPhone
    "ipad",       // iPad
    "harmony",    // 鸿蒙
    "windows",    // Windows 桌面端
    "mac",        // macOS 桌面端
    "linux",      // Linux 桌面端
    "tv",         // 电视端
    "wechatmini", // 微信小程序
    "alipaymini", // 支付宝小程序
    "douyinmini", // 抖音小程序
];

/// 支持的全部扫码客户端标识
pub fn qr_clients() -> &'static [&'static str] {
    QR_KINDS
}

fn qr_kind(kind: &str) -> Result<&'static str, String> {
    let k = kind.trim().to_ascii_lowercase();
    QR_KINDS
        .iter()
        .copied()
        .find(|x| *x == k)
        .ok_or_else(|| format!("不支持的扫码客户端 `{kind}`; 可选: {}", QR_KINDS.join(", ")))
}

/// 按客户端给 UA(服务端不校验, 只求指纹一致)
fn qr_ua(kind: &str) -> &'static str {
    match kind {
        "android" | "qandroid" => {
            "Mozilla/5.0 115disk/36.2.28 115Browser/36.2.28 115wangpan_android/36.2.28"
        }
        "ios" | "ipad" => {
            "Mozilla/5.0 115disk/36.2.28 115Browser/36.2.28 115wangpan_ios/36.2.28"
        }
        "harmony" => {
            "Mozilla/5.0 115disk/36.2.28 115Browser/36.2.28 115wangpan_harmony/36.2.28"
        }
        "tv" => "Mozilla/5.0 115disk/36.2.28 115Browser/36.2.28 115wangpan_tv/36.2.28",
        "windows" | "mac" | "linux" => "Mozilla/5.0 115disk/36.2.28 115Browser/27.0.2.8",
        "wechatmini" => {
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) \
             AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 \
             MicroMessenger/8.0.49 NetType/WIFI Language/zh_CN miniProgram"
        }
        "alipaymini" => {
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) \
             AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 \
             AlipayDefined(nt:WIFI,ws:375|667|2.0) AliApp(AP/10.5.60.6000) \
             AlipayClient/10.5.60.6000 Language/zh-Hans useStatusBar/true miniProgram"
        }
        "douyinmini" => {
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) \
             AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 \
             BytedanceWebview/d8a21c6 ToutiaoMicroApp/3.11.0 JsSdk/2.0 \
             NetType/WIFI Channel/App Store"
        }
        _ => {
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
        }
    }
}

fn qr_url(kind: &str, tail: &str) -> String {
    format!("https://qrcodeapi.115.com/api/1.0/{kind}/1.0/{tail}")
}

/// 1) 申请二维码(默认 web 客户端)
pub async fn qr_start(st: &Client) -> Result<Value, String> {
    qr_start_with(st, "web").await
}

/// 1) 申请二维码: 返回 client / uid / sign / 二维码 PNG(base64) / 扫码跳转链接
pub async fn qr_start_with(st: &Client, client: &str) -> Result<Value, String> {
    let kind = qr_kind(client)?;
    let (uid, sign, qrcode_url) = fetch_qr_token(st, kind).await?;
    let ua = qr_ua(kind);
    // 2) 取二维码图片
    let png = st
        .http
        .get(qr_url(kind, "qrcode"))
        .header("User-Agent", ua)
        .header("Referer", "https://115.com/")
        .query(&[("uid", uid.as_str())])
        .send()
        .await
        .map_err(|e| format!("取二维码失败: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("读二维码失败: {e}"))?;
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
    Ok(json!({
        "client": kind,
        "uid": uid,
        "sign": sign,
        "qrcode_url": qrcode_url,
        "image_base64": b64,
        "image_mime": "image/png",
        "image_bytes": png.len(),
        "hint": "用 115 App / 115 小程序扫码后调用 /qrlogin/poll 轮询",
    }))
}

async fn fetch_qr_token(st: &Client, kind: &str) -> Result<(String, String, String), String> {
    let r = st
        .http
        .get(qr_url(kind, "token"))
        .header("User-Agent", qr_ua(kind))
        .header("Referer", "https://115.com/")
        .send()
        .await
        .map_err(|e| format!("申请二维码失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(140)]))?;
    let d = v.get("data").cloned().unwrap_or_else(|| json!({}));
    let uid = d.get("uid").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let sign = d.get("sign").and_then(|x| x.as_str()).unwrap_or("").to_string();
    // ipad / tv / windows / mac / linux 的 token 响应没有 qrcode 字段, 二维码图仍可正常取
    let qurl = d.get("qrcode").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if uid.is_empty() {
        return Err(format!("未取到 uid: {}", &body[..body.len().min(140)]));
    }
    Ok((uid, sign, qurl))
}

/// 3) 轮询扫码状态(默认 web 客户端)
pub async fn qr_poll(st: &Client, uid: &str, sign: &str) -> Result<Value, String> {
    qr_poll_with(st, uid, sign, "web").await
}

/// 3) 轮询扫码状态。确认后自动换取 cookie 并写回配置。
pub async fn qr_poll_with(
    st: &Client,
    uid: &str,
    sign: &str,
    client: &str,
) -> Result<Value, String> {
    if uid.trim().is_empty() {
        return Err("缺少 uid".into());
    }
    let kind = qr_kind(client)?;
    let ts = chrono::Utc::now().timestamp();
    let r = st
        .http
        .get(qr_url(kind, "status"))
        .header("User-Agent", qr_ua(kind))
        .header("Referer", "https://115.com/")
        .query(&[
            ("uid", uid),
            ("time", &ts.to_string()),
            ("sign", sign),
        ])
        .send()
        .await
        .map_err(|e| format!("轮询失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("返回非 JSON({e}): {}", &body[..body.len().min(140)]))?;
    let state = v.get("state").and_then(|x| x.as_bool());
    let code = v.get("code").and_then(|x| x.as_i64()).unwrap_or(0);
    let msg = v.get("message").and_then(|x| x.as_str()).unwrap_or("");

    // 未确认: state=false 且 code 90038(请扫描) / 其他等待码
    let confirmed = state == Some(true) || (state.is_none() && code == 0 && v.get("data").is_some());
    if !confirmed {
        let phase = if code == 90038 { "waiting_scan" } else { "pending" };
        return Ok(json!({"client": kind, "phase": phase, "code": code, "message": msg,
            "confirmed": false, "raw": v}));
    }

    // 4) 已确认 -> 用 uid 换真正的登录 cookie
    let mut cookie = fetch_login_cookie(st, kind, uid).await;
    if cookie.is_err() {
        // 个别客户端确认后账号 uid 在 data.uid 里, 换个 account 再试一次
        if let Some(alt) = v.pointer("/data/uid").and_then(|x| x.as_str()) {
            if !alt.is_empty() && alt != uid {
                cookie = fetch_login_cookie(st, kind, alt).await;
            }
        }
    }
    let cookie_err = cookie.as_ref().err().cloned();
    let cookie = cookie.unwrap_or_default();
    let cookie_keys: Vec<String> = cookie
        .split(';')
        .filter_map(|p| p.split('=').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let saved = if cookie.is_empty() {
        false
    } else {
        save_cookie_to_config(st, &cookie)
    };
    Ok(json!({
        "client": kind,
        "phase": "confirmed",
        "confirmed": true,
        "code": code,
        "cookie_len": cookie.len(),
        "cookie_saved": saved,
        "cookie_keys": cookie_keys,
        "message": if saved {
            "登录成功, cookie 已写入配置".to_string()
        } else {
            cookie_err.unwrap_or_else(|| "已确认, 但换取 cookie 失败或未保存".into())
        },
        "raw": v,
    }))
}

/// 扫码确认后用 uid 换真正的登录 cookie。
///
/// 走 `POST passportapi.115.com/app/1.0/{kind}/1.0/login/qrcode/`, 表单
/// `account=<uid>&app=<kind>`; 登录凭据(UID/CID/SEID/KID)只在这个响应的
/// Set-Cookie 里下发。
///
/// 不要用 `GET .../check/sso`: 它只是"检测当前会话是否有效", 不带 cookie 打过去
/// 只会拿到网关的 `acw_tc`, 把那个当登录 cookie 保存下来是错的。
async fn fetch_login_cookie(st: &Client, kind: &str, uid: &str) -> Result<String, String> {
    let r = st
        .http
        .post(format!(
            "https://passportapi.115.com/app/1.0/{kind}/1.0/login/qrcode/"
        ))
        .header("User-Agent", qr_ua(kind))
        .header("Referer", "https://115.com/")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(format!("account={uid}&app={kind}"))
        .send()
        .await
        .map_err(|e| format!("扫码换 cookie 请求失败: {e}"))?;

    // 响应里混着网关 cookie(acw_tc / USERSESSIONID), 只挑登录凭据
    const LOGIN_KEYS: &[&str] = &["UID", "CID", "SEID", "KID"];
    let mut parts: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (k, v) in r.headers().iter() {
        if !k.as_str().eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        let Ok(s) = v.to_str() else { continue };
        let kv = s.split(';').next().unwrap_or("").trim();
        let Some((name, _)) = kv.split_once('=') else {
            continue;
        };
        let name = name.trim();
        seen.push(name.to_string());
        if LOGIN_KEYS.iter().any(|x| x.eq_ignore_ascii_case(name)) {
            parts.push(kv.to_string());
        }
    }
    let has = |want: &str| {
        parts.iter().any(|p| {
            p.split_once('=')
                .map(|(n, _)| n.eq_ignore_ascii_case(want))
                .unwrap_or(false)
        })
    };
    if !(has("UID") && has("CID") && has("SEID")) {
        let body = r.text().await.unwrap_or_default();
        return Err(format!(
            "未换到登录 cookie(收到: [{}]); 响应: {}",
            seen.join(", "),
            &body[..body.len().min(160)]
        ));
    }
    Ok(parts.join("; "))
}

#[cfg(test)]
mod qr_tests {
    use super::*;

    /// 手动验证换 cookie 的判据: 假 uid 必须换不到登录凭据, 且网关 cookie 被过滤。
    /// cargo test --offline -- --ignored qr_login
    #[tokio::test]
    #[ignore]
    async fn qr_login_rejects_bogus_uid() {
        let st = Client::new("");
        let err = fetch_login_cookie(&st, "web", "deadbeef").await.unwrap_err();
        println!("{err}");
        assert!(err.contains("未换到登录 cookie"), "{err}");
        // 网关 cookie 不该出现在错误信息里的"登录凭据"部分
        assert!(!err.contains("UID=deadbeef"), "{err}");
    }
}

/// 把新 cookie 写回 settings_115[0].cookies
fn save_cookie_to_config(st: &Client, cookie: &str) -> bool {
    let mut seq = st
        .cfg
        .get("settings_115")
        .and_then(|v| v.as_sequence().cloned())
        .unwrap_or_default();
    if seq.is_empty() {
        let mut m = serde_yaml::Mapping::new();
        m.insert(serde_yaml::Value::String("name".into()), serde_yaml::Value::String("115".into()));
        m.insert(serde_yaml::Value::String("id".into()),
                 serde_yaml::Value::String(format!("qr{}", chrono::Utc::now().timestamp())));
        m.insert(serde_yaml::Value::String("status".into()), serde_yaml::Value::Bool(true));
        seq.push(serde_yaml::Value::Mapping(m));
    }
    let first = &mut seq[0];
    if let serde_yaml::Value::Mapping(m) = first {
        m.insert(serde_yaml::Value::String("cookies".into()),
                 serde_yaml::Value::String(cookie.to_string()));
        m.insert(serde_yaml::Value::String("status".into()), serde_yaml::Value::Bool(true));
    }
    let ok = st
        .cfg
        .update(|cfg| {
            if let serde_yaml::Value::Mapping(m) = cfg {
                m.insert(serde_yaml::Value::String("settings_115".into()),
                         serde_yaml::Value::Sequence(seq.clone()));
            }
        })
        .is_ok();
    ok
}

// ===================== 云下载(clouddownload) / 离线任务 =====================
//
// 老的 `115.com/web/lixian/?ct=lixian` 只够提交任务和粗列; 115 现在的云下载后台在
// `clouddownload.115.com/?ac=...`, 任务列表带分页与状态筛选, 还有计数、暂停/恢复/重试、
// 清空、配额、默认下载目录。下面这组对应后者; 老的 offline_add/offline_tasks/offline_delete
// 保留不动, 两套都能用。

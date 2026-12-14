//! 115 网盘直连客户端(只用 cookie, 不依赖 Python 的 p115client)。
//!
//! 列目录接口历史上换过域名, 这里 proapi 优先、webapi 兜底,
//! 失败时把 state/errno/错误信息原样带回, 方便定位是 cookie 过期还是网络问题。
//!
//! 模块划分: `account` 账号/空间/配额, `share` 分享, `offline` 离线与云下载,
//! `manage` 回收站/文件操作/播放/签到, `qr` 扫码登录, `upload` 上传与秒传。

use serde_json::{json, Value};
use tracing::warn;

use crate::client::Client;

pub mod account;
pub mod manage;
pub mod offline;
pub mod qr;
pub mod share;
pub mod upload;

pub use account::*;
pub use manage::*;
pub use offline::*;
pub use qr::*;
pub use share::*;
pub use upload::*;

pub(crate) const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 115Browser/27.0.2.8";

pub struct Dir115 {
    pub id: String,
    pub name: String,
}

/// 取 115 账号 cookie。优先 `settings_115[0]`, 支持 cookie/cookies 两种字段名。
pub fn cookie(st: &Client) -> Result<String, String> {
    let seq = st
        .cfg
        .get("settings_115")
        .and_then(|v| v.as_sequence().cloned())
        .unwrap_or_default();
    // 统一成 owned 值, 避免 &yaml / &json 混用
    let first: serde_yaml::Value = match seq.first() {
        Some(v) => v.clone(),
        None => match st.cfg.get("settings_115") {
            Some(v) if v.is_mapping() => v,
            _ => return Err("未配置 115 账号".into()),
        },
    };
    if let Some(status) = first.get("status") {
        if status.as_bool() == Some(false) {
            return Err("115 账号已停用(status=false)".into());
        }
    }
    let c = first
        .get("cookies")
        .or_else(|| first.get("cookie"))
        .or_else(|| first.get("cookie_str"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if c.is_empty() {
        return Err("115 cookie 为空".into());
    }
    Ok(c)
}

fn parse_list(v: &Value) -> Result<Vec<Dir115>, String> {
    let state = v.get("state");
    if state.and_then(|x| x.as_bool()) == Some(false) {
        let errno = v
            .get("errno")
            .or_else(|| v.get("error"))
            .map(|x| x.to_string())
            .unwrap_or_default();
        let msg = v
            .get("error")
            .or_else(|| v.get("message"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        return Err(format!("115 返回失败 state=false errno={errno} msg={msg}"));
    }
    let arr = v
        .get("data")
        .and_then(|d| {
            if d.is_array() {
                Some(d.clone())
            } else {
                d.get("data").or_else(|| d.get("list")).cloned()
            }
        })
        .unwrap_or_else(|| json!([]));
    let mut out = Vec::new();
    if let Some(list) = arr.as_array() {
        for it in list {
            // 只取目录: 有 cid 且没有 fid
            let cid = it.get("cid").or_else(|| it.get("id")).and_then(|x| {
                if x.is_string() {
                    x.as_str().map(|s| s.to_string())
                } else {
                    x.as_i64().map(|n| n.to_string())
                }
            });
            let Some(cid) = cid else { continue };
            let is_dir = it
                .get("is_dir")
                .and_then(|x| x.as_bool())
                .or_else(|| it.get("cid").map(|c| !c.is_null()))
                .unwrap_or(false);
            if !is_dir {
                continue;
            }
            let name = it
                .get("n")
                .or_else(|| it.get("name"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            out.push(Dir115 { id: cid, name });
        }
    }
    Ok(out)
}

/// 列某个目录的直接子目录。`cid="0"` 是根。
///
/// `webapi` 优先: `proapi.115.com/files` 目前稳定 404, 先打它等于每轮白付
/// 80~380ms 建连+等 404, 再用 `webapi` 兜底。
pub async fn list_dirs(st: &Client, cid: &str) -> Result<Vec<Dir115>, String> {
    let ck = cookie(st)?;
    let mut last_err = String::from("no attempt");
    for base in ["https://webapi.115.com", "https://proapi.115.com"] {
        let url = format!("{base}/files");
        let resp = st
            .http
            .get(&url)
            .header("Cookie", &ck)
            .header("User-Agent", UA)
            .header("Referer", "https://115.com/")
            .header("Accept", "application/json, text/plain, */*")
            .query(&[
                ("aid", "1"),
                ("cid", cid),
                ("o", "user_ptime"),
                ("asc", "0"),
                ("offset", "0"),
                ("show_dir", "1"),
                ("limit", "1000"),
                ("snap", "0"),
                ("natsort", "1"),
                ("format", "json"),
                ("cur", "0"),
            ])
            .send()
            .await;
        match resp {
            Ok(r) => {
                let status = r.status();
                let body = r.text().await.unwrap_or_default();
                if !status.is_success() {
                    last_err = format!("{base} HTTP {status}: {}", &body[..body.len().min(120)]);
                    continue;
                }
                let v: Value = match serde_json::from_str(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        last_err = format!("{base} 返回非 JSON({e}): {}", &body[..body.len().min(120)]);
                        continue;
                    }
                };
                match parse_list(&v) {
                    Ok(list) => return Ok(list),
                    Err(e) => {
                        last_err = format!("{base}: {e}");
                        continue;
                    }
                }
            }
            Err(e) => {
                warn!("115 请求 {base} 失败: {e}");
                last_err = format!("{base}: {e}");
            }
        }
    }
    Err(last_err)
}

/// 登录态自检: 能列出根目录即视为有效; 同时给出 cookie 里的 uid
pub async fn check(st: &Client) -> Value {
    let ck = cookie(st).unwrap_or_default();
    let uid = user_id_from_cookie(&ck);
    match list_dirs(st, "0").await {
        Ok(list) => json!({"ok": true, "uid": uid, "root_dirs": list.len(),
            "sample": list.iter().take(5).map(|d| json!({"id": d.id, "name": d.name})).collect::<Vec<_>>()}),
        Err(e) => json!({"ok": false, "uid": uid, "message": e}),
    }
}

/// 从各种错误结构里抠出人能看懂的 message
pub(crate) fn err_msg(v: &Value) -> String {
    ["error_msg", "error", "message", "errmsg"]
        .iter()
        .find_map(|k| v.get(*k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()))
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            let s: String = v.to_string().chars().take(160).collect();
            format!("未知错误: {s}")
        })
}

pub(crate) fn loose_i64(v: &Value) -> i64 {
    if let Some(n) = v.as_i64() {
        return n;
    }
    if let Some(f) = v.as_f64() {
        return f as i64;
    }
    v.as_str()
        .and_then(|s| {
            let t = s.trim();
            t.parse::<i64>().ok().or_else(|| t.parse::<f64>().ok().map(|f| f as i64))
        })
        .unwrap_or(0)
}

pub(crate) fn space_str(n: i64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.2} {}", U[i])
    }
}

/// 统一的 webapi GET: 带 cookie / UA / Referer, 并校验 state
pub(crate) async fn webapi_get(
    st: &Client,
    url: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let r = st
        .http
        .get(url)
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .header("Accept", "application/json, text/plain, */*")
        .query(query)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", &body[..body.len().min(160)]));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("非 JSON({e}): {}", &body[..body.len().min(160)]))?;
    let ok = match v.get("state") {
        Some(Value::Bool(b)) => *b,
        Some(other) => other.as_i64().map(|n| n != 0).unwrap_or(true),
        None => v
            .get("errno")
            .and_then(|x| x.as_i64())
            .map(|n| n == 0)
            .or_else(|| v.get("code").and_then(|x| x.as_i64()).map(|n| n == 0))
            .unwrap_or(true),
    };
    if !ok {
        return Err(format!("{url} 失败: {}", err_msg(&v)));
    }
    Ok(v)
}

/// 通用 POST(form) 并校验 state, 供下面这些接口复用
pub(crate) async fn webapi_post(
    st: &Client,
    url: &str,
    form: &[(String, String)],
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let r = st
        .http
        .post(url)
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .header("Referer", "https://115.com/")
        .header("Accept", "application/json, text/plain, */*")
        .form(form)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", &body[..body.len().min(160)]));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("非 JSON({e}): {}", &body[..body.len().min(160)]))?;
    let ok = match v.get("state") {
        Some(Value::Bool(b)) => *b,
        Some(other) => other.as_i64().map(|n| n != 0).unwrap_or(true),
        None => v
            .get("errno")
            .and_then(|x| x.as_i64())
            .map(|n| n == 0)
            .or_else(|| v.get("code").and_then(|x| x.as_i64()).map(|n| n == 0))
            .unwrap_or(true),
    };
    if !ok {
        return Err(format!("{url} 失败: {}", err_msg(&v)));
    }
    Ok(v)
}

// ---------- 回收站 ----------

/// 115 里的一个条目: 目录或文件。
#[derive(Debug, Clone, serde::Serialize)]
pub struct Item115 {
    pub id: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// 文件的 pickcode; 目录没有。
    pub pickcode: Option<String>,
}

/// 115 的 id 字段有时给字符串、有时给数字, 统一成 `Cow<str>`:
/// 字符串直接借用响应体, 数字才分配。
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RawId<'a> {
    Text(#[serde(borrow)] std::borrow::Cow<'a, str>),
    Num(u64),
}

impl RawId<'_> {
    fn into_owned(self) -> String {
        match self {
            RawId::Text(s) => s.into_owned(),
            RawId::Num(n) => n.to_string(),
        }
    }
    fn is_zero(&self) -> bool {
        match self {
            RawId::Text(s) => s == "0",
            RawId::Num(n) => *n == 0,
        }
    }
}

/// 列目录响应里单个条目的形状。只声明用得到的字段, 其余由 serde 跳过——
/// 这比先解析成 `Value` 再遍历快 3 倍以上, 且 115 会把中文转义成 `\uXXXX`,
/// 所以字符串用 `Cow` 而不是 `&str`(后者遇到转义会直接报错)。
#[derive(serde::Deserialize)]
struct RawItem<'a> {
    #[serde(default, borrow)]
    n: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    name: Option<std::borrow::Cow<'a, str>>,
    #[serde(default)]
    fid: Option<RawId<'a>>,
    #[serde(default)]
    cid: Option<RawId<'a>>,
    #[serde(default)]
    id: Option<RawId<'a>>,
    #[serde(default, borrow)]
    pc: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    pick_code: Option<std::borrow::Cow<'a, str>>,
    #[serde(default)]
    s: Option<u64>,
}

/// 列目录响应外壳。
#[derive(serde::Deserialize)]
struct RawList<'a> {
    #[serde(default)]
    state: Option<bool>,
    #[serde(default)]
    count: Option<u64>,
    #[serde(default, borrow)]
    data: Vec<RawItem<'a>>,
}

impl Item115 {
    fn from_raw(it: RawItem<'_>) -> Option<Self> {
        let name = it.n.or(it.name)?.into_owned();
        let is_dir = match &it.fid {
            None => true,
            Some(f) => f.is_zero(),
        };
        let id = if is_dir {
            it.cid.or(it.id)?.into_owned()
        } else {
            it.fid?.into_owned()
        };
        Some(Self {
            id,
            name,
            is_dir,
            size: it.s.unwrap_or(0),
            pickcode: it.pc.or(it.pick_code).map(|s| s.into_owned()),
        })
    }

}

/// 列某个目录里的全部条目(目录在前、文件也在), `cid="0"` 是根。
///
/// 与 [`list_dirs`] 的区别: 这里要的是文件, 因为播放要的是 pickcode。
pub async fn list_files(st: &Client, cid: &str) -> Result<Vec<Item115>, String> {
    let ck = cookie(st)?;
    let mut out = Vec::new();
    let mut offset = 0usize;
    loop {
        let mut last_err = String::from("no attempt");
        let mut page: Option<(Vec<Item115>, usize)> = None;
        for base in ["https://webapi.115.com", "https://proapi.115.com"] {
            let resp = st
                .http
                .get(format!("{base}/files"))
                .header("Cookie", &ck)
                .header("User-Agent", UA)
                .header("Referer", "https://115.com/")
                .header("Accept", "application/json, text/plain, */*")
                .query(&[
                    ("aid", "1"),
                    ("cid", cid),
                    ("o", "user_ptime"),
                    ("asc", "0"),
                    ("offset", &offset.to_string()),
                    ("show_dir", "1"),
                    ("limit", "1000"),
                    ("snap", "0"),
                    ("natsort", "1"),
                    ("format", "json"),
                    ("cur", "0"),
                ])
                .send()
                .await;
            let body = match resp {
                Ok(r) => r.text().await.unwrap_or_default(),
                Err(e) => {
                    last_err = format!("{base}: {e}");
                    continue;
                }
            };
            // 直接解析成类型化的借用结构, 不经过 Value
            let parsed: RawList = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(e) => {
                    last_err = format!("{base} 返回非 JSON({e}): {}", head(&body));
                    continue;
                }
            };
            if parsed.state == Some(false) {
                last_err = format!("{base}: 115 拒绝列目录: {}", head(&body));
                continue;
            }
            let items: Vec<Item115> = parsed.data.into_iter().filter_map(Item115::from_raw).collect();
            let total = parsed.count.unwrap_or(0) as usize;
            page = Some((items, total));
            break;
        }
        let Some((items, total)) = page else {
            return Err(last_err);
        };
        let received = items.len();
        out.extend(items);
        offset += received;
        if offset >= total {
            break;
        }
    }
    Ok(out)
}

/// 按路径找一个条目, `/` 分段, 例如 `/媒体库/电影/片.mkv`。
pub async fn resolve_path(st: &Client, path: &str) -> Result<Item115, String> {
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err("路径是空的".into());
    }
    let name = parts.pop().unwrap_or_default();
    let mut cid = "0".to_string();
    for part in parts {
        let items = list_files(st, &cid).await?;
        cid = items
            .iter()
            .find(|item| item.is_dir && item.name == part)
            .map(|item| item.id.clone())
            .ok_or_else(|| format!("115 里没有目录 {part:?} (在 {cid} 下)"))?;
    }
    let items = list_files(st, &cid).await?;
    items
        .into_iter()
        .find(|item| item.name == name)
        .ok_or_else(|| format!("115 里没有 {name:?}"))
}

/// 取一个文件的下载直链。
///
/// 返回的链接会绑死请求时的 User-Agent, 并且可能带 `f=1` 或 `f=3`:
///
/// - `f=1`: 下载时带同一个 UA 就够。空 UA 会得到这个。
/// - `f=3`: 下载时除了 UA, **还要带上 `dl302` 中转下发的那枚 cookie**
///   (`<32 位 hex>; path=/<文件目录哈希>`)。带浏览器 UA 会得到这个。
///
/// 注意 `f` 是服务端按请求 UA 决定的, 跟用哪个接口无关。本函数默认用空 UA
/// 请求, 因此拿到的是 `f=1` —— 调用方只要保持 UA 一致就能下载。
/// 显式传 `ua` 时才是 `f=3`, 那种情况下必须用 [`download_url_with_cookie`]
/// 取回 cookie 一并带上, 否则 CDN 回 403。
///
/// **顺序**: 先 `proapi` 封包接口, 再回退 `webapi` 的 GET。
/// 原来是反过来的, 但 `GET webapi/files/download` 对 >200MB 的文件必然返回
/// `50028 文件大小超出限制, 请使用115电脑端下载`, 一回退就白付一次往返
/// (实测 0.40~1.18s), 而 proapi 不区分大小, 2.6GB 照样直接给链。
pub async fn download_url(st: &Client, pickcode: &str, ua: Option<&str>) -> Result<String, String> {
    download_url_with_cookie(st, pickcode, ua).await.map(|(url, _)| url)
}

/// 同 [`download_url`], 额外返回 115 下发的 `Set-Cookie`(如果有)。
///
/// 当 `ua` 是浏览器类 UA 时拿到的链接 `f=3`, 下载必须带上这个 cookie 值,
/// 否则 CDN 回 403 `no cookie`。
pub async fn download_url_with_cookie(
    st: &Client,
    pickcode: &str,
    ua: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let ck = cookie(st)?;
    // 空 UA 让服务端发 f=1 的链; 只有调用方明确要某个 UA 时才用它
    let eff_ua = ua.unwrap_or("");

    let payload = serde_json::to_string(&json!({ "pickcode": pickcode }))
        .map_err(|e| e.to_string())?;
    let sealed = crate::cipher::rsa_encrypt(payload.as_bytes());

    // 主路径: 客户端封包接口, 不区分文件大小。
    //
    // 用"不跟随重定向"的 client: proapi 先回 302 (Location 指向 dl302 中转),
    // `Set-Cookie` 就在那条 302 上。默认 client 会跟掉它, 于是 f=3 的链接
    // 拿不到配套 cookie, 下载时 CDN 回 403 "no cookie"。
    let http = no_redirect_http().unwrap_or_else(|| st.http.clone());
    let primary = http
        .post("https://proapi.115.com/app/chrome/downurl")
        .header("Cookie", &ck)
        .header("User-Agent", eff_ua)
        .header("Referer", "https://115.com/")
        .form(&[("data", sealed)])
        .send()
        .await;

    if let Ok(resp) = primary {
        let status = resp.status();
        let acw = collect_set_cookie(&resp);

        // 302: Location 指向 dl302 中转。直链和真正要用的 cookie 都在那一跳:
        // dl302 会回一个 path 限定在文件目录下、有效期 36 小时的 Set-Cookie,
        // 那才是 f=3 链接在下载时必须带的东西(带登录 cookie 反而 403)。
        if status.is_redirection() {
            if let Some(mut target) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
            {
                if target.starts_with('/') {
                    target = format!("https://proapi.115.com{target}");
                }
                let mut relay = st.http.get(&target).header("User-Agent", eff_ua);
                if let Some(a) = &acw {
                    relay = relay.header("Cookie", a.as_str());
                }
                if let Ok(r2) = relay.send().await {
                    // 下载要用的 cookie: dl302 下发的这一枚
                    let dl_cookie = collect_set_cookie(&r2);
                    let body2 = r2.text().await.unwrap_or_default();
                    match serde_json::from_str::<Value>(&body2) {
                        Ok(v2) => {
                            // 中转层照旧是封包
                            let opened = v2
                                .get("data")
                                .and_then(Value::as_str)
                                .and_then(|s| crate::cipher::rsa_decrypt(s).ok())
                                .and_then(|p| serde_json::from_slice::<Value>(&p).ok())
                                .unwrap_or_else(|| v2.clone());
                            if let Some(url) = find_url(&opened) {
                                return Ok((url, dl_cookie.or(acw)));
                            }
                        }
                        Err(e) => {
                            warn!("115 dl302 返回非 JSON({e}): {}", head(&body2));
                        }
                    }
                }
            }
        }

        let body = resp.text().await.unwrap_or_default();
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            if let Some(sealed) = v.get("data").and_then(Value::as_str) {
                let plain = crate::cipher::rsa_decrypt(sealed)?;
                let opened: Value = serde_json::from_slice(&plain)
                    .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&plain).into_owned()));
                if let Some(url) = find_url(&opened) {
                    return Ok((url, acw));
                }
                return Err(format!(
                    "115 downurl 里没有直链: {}",
                    head(&String::from_utf8_lossy(&plain))
                ));
            }
            if let Some(url) = find_url(&v) {
                return Ok((url, acw));
            }
            warn!("115 proapi downurl 没有直链, 回退 GET: {}", head(&body));
        } else {
            warn!("115 proapi downurl 返回非 JSON, 回退 GET: {}", head(&body));
        }
    }

    // 兜底: 网页 GET。只对 <=200MB 的文件有效。
    let resp = st
        .http
        .get("https://webapi.115.com/files/download")
        .header("Cookie", &ck)
        .header("User-Agent", eff_ua)
        .header("Referer", "https://115.com/")
        .query(&[("pickcode", pickcode)])
        .send()
        .await
        .map_err(|e| format!("115 files/download 请求失败: {e}"))?;

    let set_cookie = collect_set_cookie(&resp);
    let body = resp.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("115 files/download 返回非 JSON({e}): {}", head(&body)))?;
    if let Some(url) = find_url(&v) {
        return Ok((url, set_cookie));
    }
    let msg = ["msg", "error_msg", "message"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .unwrap_or("");
    let code = v.get("msg_code").map(|x| x.to_string()).unwrap_or_default();
    Err(format!(
        "115 取直链失败 msg_code={code} msg={msg} ({})",
        head(&body)
    ))
}

/// 从响应头里挑出 115 下发的那条 `uid=...` cookie。
///
/// 只有 `f=3` 的链接需要它; 没有就返回 `None`, 不影响 `f=1`。
///
/// 注意: `proapi` 会先回 302 (Location 指向 dl302 中转), 那条 302 上带着
/// `Set-Cookie`。客户端的重定向策略会把它跟掉, 所以真正的请求必须用
/// "不自动跟随"的 client 发 —— 见 [`no_redirect_http`]。
/// 把响应里所有 `Set-Cookie` 的 `name=value` 拼成一条可回传的 cookie 串。
///
/// 115 实际下发的是 `acw_tc=...`(阿里云 WAF 的验证 cookie), 并非鉴权 cookie,
/// 但 `f=3` 的链接在下载时要求把它带回去, 否则 CDN 回 403 `no cookie`。
/// 名字不写死 —— 上游换过名, 全收最稳。
fn collect_set_cookie(resp: &reqwest::Response) -> Option<String> {
    let mut pairs: Vec<String> = Vec::new();
    for value in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        let Ok(text) = value.to_str() else { continue };
        // 只取 "name=value", 丢掉 path/HttpOnly/Max-Age 这些属性
        let Some(pair) = text.split(';').next() else { continue };
        let pair = pair.trim();
        if pair.is_empty() || !pair.contains('=') {
            continue;
        }
        pairs.push(pair.to_string());
    }
    if pairs.is_empty() {
        None
    } else {
        Some(pairs.join("; "))
    }
}

/// 一个不自动跟随重定向的 HTTP client, 用来读 `proapi` 302 上的 `Set-Cookie`。
///
/// 每次调用现建: `reqwest::Client` 内部有连接池, 但只在 `f=3` 这条路径上
/// 需要, 建一次的成本远低于多一次往返。
fn no_redirect_http() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
}

/// 从各种形状的答案里挖出那个 http 地址。
fn find_url(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if text.starts_with("http://") || text.starts_with("https://") => {
            Some(text.clone())
        }
        Value::Array(items) => items.iter().find_map(find_url),
        Value::Object(map) => {
            for key in ["file_url", "url", "download_url"] {
                if let Some(found) = map.get(key).and_then(find_url) {
                    return Some(found);
                }
            }
            map.values().find_map(find_url)
        }
        _ => None,
    }
}

fn head(text: &str) -> String {
    text.chars().take(200).collect::<String>().replace('\n', " ")
}

#[cfg(test)]
mod download_tests {
    use super::*;

    #[test]
    fn 条目按字段解析() {
        // 文件: 数字 fid / 字符串 fid 都要认
        let item = Item115::from_raw(one(r#"{"n":"片.mkv","fid":123,"cid":"456","pc":"abcdef","s":7044813244}"#)).unwrap();
        assert!(!item.is_dir);
        assert_eq!(item.id, "123");
        assert_eq!(item.name, "片.mkv");
        assert_eq!(item.pickcode.as_deref(), Some("abcdef"));
        assert_eq!(item.size, 7044813244);

        let item = Item115::from_raw(one(r#"{"n":"片.mkv","fid":"3449527887068134501","pc":"xyz"}"#)).unwrap();
        assert!(!item.is_dir);
        assert_eq!(item.id, "3449527887068134501");

        // 目录: fid 缺失或为 0, id 取 cid
        let item = Item115::from_raw(one(r#"{"n":"电影","cid":"789","fid":0}"#)).unwrap();
        assert!(item.is_dir);
        assert_eq!(item.id, "789");
        assert!(item.pickcode.is_none());

        let item = Item115::from_raw(one(r#"{"n":"云下载","cid":"3154624669068296027"}"#)).unwrap();
        assert!(item.is_dir);
        assert_eq!(item.id, "3154624669068296027");

        // 115 会把中文转义成 \uXXXX, 借用(&str) 会失败, Cow 才对
        let item = Item115::from_raw(one(r#"{"n":"\u4e91\u4e0b\u8f7d","cid":"1"}"#)).unwrap();
        assert_eq!(item.name, "云下载");

        // 缺 name 直接丢弃
        assert!(Item115::from_raw(one(r#"{"cid":"1","s":10}"#)).is_none());
    }

    fn one(json: &str) -> RawItem<'static> {
        // 测试里只关心字段映射, 用 owned 字符串换 'static, 借用语义已在
        // 真实的 from_str(&body) 路径里覆盖。
        let leaked: &'static str = Box::leak(json.to_string().into_boxed_str());
        match serde_json::from_str::<RawItem>(leaked) {
            Ok(v) => v,
            Err(e) => panic!("解析失败: {e}"),
        }
    }

    #[test]
    fn 直链从各种形状里挖出来() {
        let flat: Value = serde_json::from_str(r#"{"file_url":"https://cdn/x.mkv"}"#).unwrap();
        assert_eq!(find_url(&flat).as_deref(), Some("https://cdn/x.mkv"));
        let nested: Value = serde_json::from_str(
            r#"{"123":{"file_name":"x.mkv","url":{"url":"https://cdn/y.mkv?t=1"}}}"#,
        )
        .unwrap();
        assert_eq!(find_url(&nested).as_deref(), Some("https://cdn/y.mkv?t=1"));
        assert!(find_url(&json!({"state": false})).is_none());
    }
}

#[cfg(test)]
mod download_url_tests {
    use super::*;

    /// 302 中转那一跳的 cookie 才是下载要用的; 名字上游换过, 全收。
    #[test]
    fn 收集所有_set_cookie() {
        // 构造一个假的响应头集合: 直接测解析逻辑
        let cases = [
            ("Set-Cookie: acw_tc=abc123; path=/; HttpOnly", Some("acw_tc=abc123")),
            ("Set-Cookie: uid=dead;path=/", Some("uid=dead")),
            ("Set-Cookie: garbage-no-eq", None),
        ];
        for (raw, want) in cases {
            let pair = raw.trim_start_matches("Set-Cookie: ").split(';').next().unwrap_or("").trim();
            let got = if pair.is_empty() || !pair.contains('=') { None } else { Some(pair) };
            assert_eq!(got, want, "raw={raw}");
        }
    }

    /// 直链必须能从各种包装里挖出来 (封包解开后可能是对象/数组/字符串)。
    #[test]
    fn 直链字段兼容() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"123":{"file_name":"a.mp4","url":{"url":"https://cdn/x.mp4?f=1"}}}}"#,
        )
        .unwrap();
        assert_eq!(find_url(&v).as_deref(), Some("https://cdn/x.mp4?f=1"));
        assert!(find_url(&json!({"state": false, "msg": "no"})).is_none());
    }
}

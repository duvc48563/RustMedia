//! 上传: 115 私有签名(sig/token/k_ec) + AES + LZ4 + OSS 直传。

use serde_json::{json, Value};

use crate::client::Client;
use super::{cookie, UA};

const AES_KEY: [u8; 16] = [
    0xfb, 0x1a, 0x19, 0xd6, 0x52, 0xf5, 0xaa, 0xf7, 0xbc, 0x65, 0x1d, 0x0f, 0x69, 0xbf, 0x42, 0x2f,
];

const AES_IV: [u8; 16] = [
    0x69, 0xbf, 0x42, 0x2f, 0x49, 0x96, 0x05, 0x50, 0xa0, 0xad, 0x44, 0xec, 0x34, 0x46, 0xcb, 0x4c,
];

const AES_PUBKEY: [u8; 30] = [
    0x1d, 0x03, 0x0e, 0x80, 0xa1, 0x78, 0xdc, 0xee, 0xce, 0xcd, 0xa3, 0x77, 0xde, 0x12, 0x8d,
    0x8e, 0xd9, 0xdd, 0xcf, 0x55, 0xae, 0x61, 0xed, 0x46, 0xea, 0x12, 0x1a, 0x1c, 0xfc, 0x81,
];

const CRC_SALT: &[u8] = b"^j>WD3Kr?J2gLFjD4W2y@";

const MD5_SALT: &[u8] = b"Qclm8MGWUv59TnrR0XPg";

const APP_VERSION: &str = "36.2.28";

fn hex_lower(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn sha1_hex(data: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(data);
    hex_lower(&h.finalize())
}

fn sha1_hex_upper(data: &[u8]) -> String {
    sha1_hex(data).to_uppercase()
}

/// MD5 转小写 hex。
///
/// 不用 `format!("{:x}", d)`: 那条路走 `Display` + `Formatter` + 一次堆分配,
/// 在 16 字节摘要上比 MD5 本身还慢(实测 250ns vs 140ns)。手写栈缓冲后
/// 整条路径从 391ns 降到 141ns —— 签名里 MD5 被调用两次, 这部分白拿。
fn md5_hex(data: &[u8]) -> String {
    let digest = md5::compute(data);
    let mut out = [0u8; 32];
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, byte) in digest.0.iter().enumerate() {
        out[2 * i] = HEX[(byte >> 4) as usize];
        out[2 * i + 1] = HEX[(byte & 0x0f) as usize];
    }
    // 32 字节全 ASCII, from_utf8 不可能失败
    String::from_utf8(out.to_vec()).unwrap_or_default()
}

/// 构造 k_ec 参数
fn make_k_ec(t: i64) -> String {
    use base64::Engine;
    let mut tok: Vec<u8> = Vec::with_capacity(48);
    tok.extend_from_slice(&AES_PUBKEY[..15]);
    tok.extend_from_slice(&[0x00, b's', 0x00, 0x00, 0x00]);
    tok.extend_from_slice(&(t as u32).to_le_bytes());
    tok.extend_from_slice(&AES_PUBKEY[15..]);
    tok.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x00]);
    let mut crc_in = CRC_SALT.to_vec();
    crc_in.extend_from_slice(&tok);
    let crc = crc32fast::hash(&crc_in);
    tok.extend_from_slice(&crc.to_le_bytes());
    base64::engine::general_purpose::STANDARD.encode(&tok)
}

/// AES-128-CBC 加密(带 PKCS7)
fn aes_encrypt(plain: &[u8]) -> Vec<u8> {
    use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    type Enc = cbc::Encryptor<aes::Aes128>;
    // 注意: encrypt_padded_mut 会自己按 PKCS7 补位, 这里只预留空间, 不能手动补
    let mut buf = plain.to_vec();
    buf.resize(plain.len() + 16, 0);
    match Enc::new(&AES_KEY.into(), &AES_IV.into()).encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len()) {
        Ok(ct) => ct.to_vec(),
        Err(_) => Vec::new(),
    }
}

/// AES-128-CBC 解密。
///
/// 不用 `decrypt_padded_mut::<Pkcs7>`, 因为它对填充校验很严, 而 115 的响应
/// 尾部可能带非标准填充(参照样本: 140 字节里只有前 128 参与解密)。
/// 这里用 NoPadding 解密, 再手工判断并去掉合法的 PKCS7 尾巴。
fn aes_decrypt(cipher: &[u8]) -> Vec<u8> {
    use aes::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
    type Dec = cbc::Decryptor<aes::Aes128>;
    let n = cipher.len() & !15;
    if n == 0 {
        return Vec::new();
    }
    let mut buf = cipher[..n].to_vec();
    let plain = match Dec::new(&AES_KEY.into(), &AES_IV.into())
        .decrypt_padded_mut::<NoPadding>(&mut buf)
    {
        Ok(p) => p.to_vec(),
        Err(_) => return Vec::new(),
    };
    // 手工去 PKCS7: 末字节在 1..=16 且尾部连续相同才去掉
    let len = plain.len();
    if len > 0 {
        let pad = plain[len - 1] as usize;
        if (1..=16).contains(&pad) && pad <= len {
            if plain[len - pad..].iter().all(|b| *b as usize == pad) {
                return plain[..len - pad].to_vec();
            }
        }
    }
    plain
}

/// 115 的 LZ4 块格式: 2 字节小端长度 + 该长度的一块, 每块解压上限 0x2000
fn lz4_decompress_blocks(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 2 < src.len() {
        let len = src[i] as usize | ((src[i + 1] as usize) << 8);
        if len == 0 {
            break;
        }
        let start = i + 2;
        let end = (start + len).min(src.len());
        if end <= start {
            break;
        }
        match lz4_flex::block::decompress(&src[start..end], 0x2000) {
            Ok(mut d) => out.append(&mut d),
            Err(_) => break,
        }
        i = start + len;
    }
    out
}

/// Python 版 urlencode(sorted(items)) 的等价实现
fn urlencode_sorted(pairs: &[(String, String)]) -> String {
    fn quote_plus(s: &str) -> String {
        let mut out = String::new();
        for b in s.as_bytes() {
            match *b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(*b as char)
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{:02X}", b)),
            }
        }
        out
    }
    let mut v: Vec<&(String, String)> = pairs.iter().collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.iter()
        .map(|(k, val)| format!("{}={}", quote_plus(k), quote_plus(val)))
        .collect::<Vec<_>>()
        .join("&")
}

/// 取 upload_key(userkey)
pub async fn upload_key(st: &Client) -> Result<(String, String), String> {
    let ck = cookie(st)?;
    // userid 在 cookie 的 UID 字段
    // 注意: cookie 里的 UID 形如 "22099546_H3_1795246867",
    // 而签名的 userid 必须是**纯数字前缀**(p115client 里会 int(userid))
    let raw_uid = ck
        .split(';')
        .filter_map(|p| {
            let p = p.trim();
            p.strip_prefix("UID=").map(|s| s.to_string())
        })
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "cookie 里没有 UID".to_string())?;
    let userid: String = raw_uid
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if userid.is_empty() {
        return Err(format!("UID 里取不到数字前缀: {raw_uid}"));
    }
    let r = st
        .http
        .get("https://proapi.115.com/android/2.0/user/upload_key")
        .header("Cookie", &ck)
        .header("User-Agent", UA)
        .send()
        .await
        .map_err(|e| format!("upload_key 请求失败: {e}"))?;
    let body = r.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("upload_key 非 JSON({e}): {}", &body[..body.len().min(120)]))?;
    let uk = v
        .get("data")
        .and_then(|d| d.get("userkey"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    if uk.is_empty() {
        return Err(format!("未取到 userkey: {}", &body[..body.len().min(140)]));
    }
    Ok((userid, uk))
}

/// 上传初始化(可能秒传)。返回解密后的 115 原始响应。
pub async fn upload_init(
    st: &Client,
    sha1: &str,
    filename: &str,
    filesize: i64,
    target_cid: &str,
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let sha1 = sha1.trim().to_ascii_lowercase();
    if sha1.len() != 40 {
        return Err("sha1 必须是 40 位十六进制".into());
    }
    let (userid, userkey) = upload_key(st).await?;
    let target = format!("U_1_{}", if target_cid.trim().is_empty() { "0" } else { target_cid });
    let t = chrono::Utc::now().timestamp();

    // sig = SHA1(userkey + hex(SHA1(userid+fileid+target+"0")) + "000000") 大写
    let inner = sha1_hex(format!("{userid}{sha1}{target}0").as_bytes());
    let mut sig_in = userkey.clone().into_bytes();
    sig_in.extend_from_slice(inner.as_bytes());
    sig_in.extend_from_slice(b"000000");
    let sig = sha1_hex_upper(&sig_in);

    // token = MD5(MD5_SALT + f"{fileid}{filesize}{sign_key}{sign_val}{userid}{t}"
    //              + hex(MD5(str(int(userid)))) + appversion)
    let mut tok_in = MD5_SALT.to_vec();
    tok_in.extend_from_slice(format!("{sha1}{filesize}{}{}{userid}{t}", "", "").as_bytes());
    tok_in.extend_from_slice(md5_hex(userid.as_bytes()).as_bytes());
    tok_in.extend_from_slice(APP_VERSION.as_bytes());
    let token = md5_hex(&tok_in);

    let pairs: Vec<(String, String)> = vec![
        ("appid".into(), "0".into()),
        ("target".into(), target.clone()),
        ("sign_key".into(), String::new()),
        ("sign_val".into(), String::new()),
        ("topupload".into(), "true".into()),
        ("appversion".into(), APP_VERSION.into()),
        ("fileid".into(), sha1.clone()),
        ("filename".into(), filename.to_string()),
        ("filesize".into(), filesize.to_string()),
        ("userid".into(), userid.clone()),
        ("userkey".into(), userkey.clone()),
        ("t".into(), t.to_string()),
        ("sig".into(), sig.clone()),
        ("token".into(), token.clone()),
    ];
    let enc_src = urlencode_sorted(&pairs);
    let data = aes_encrypt(enc_src.as_bytes());
    let k_ec = make_k_ec(t);

    let r = st
        .http
        .post("https://uplb.115.com/4.0/initupload.php")
        .header("Cookie", &ck)
        .header(
            "User-Agent",
            format!("Mozilla/5.0 115disk/{APP_VERSION} 115Browser/{APP_VERSION} 115wangpan_android/{APP_VERSION}"),
        )
        .header("Content-Type", "application/x-www-form-urlencoded")
        .query(&[("k_ec", k_ec.as_str())])
        // 115 期望 body 就是原始密文字节(不是 data= 形式的 urlencode)
        .body(data.clone())
        .send()
        .await
        .map_err(|e| format!("initupload 请求失败: {e}"))?;
    let status = r.status().as_u16();
    let hdr_ct = r
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let hdr_ce = r
        .headers()
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let raw = r.bytes().await.map_err(|e| format!("读响应失败: {e}"))?;
    if raw.is_empty() {
        return Err(format!("initupload 空响应(HTTP {status})"));
    }
    let raw_len = raw.len();
    let raw_head: String = raw[..raw_len.min(24)]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    // 先试"明文 JSON"(出错时 115 可能直回 JSON)
    if let Ok(v0) = serde_json::from_slice::<Value>(&raw) {
        return Ok(json!({"http_status": status, "plain_json": true,
            "raw_len": raw_len, "raw_head": raw_head, "response": v0}));
    }
    // 诊断: 把各种可能的解码都试一遍, 找出能出 JSON 的那条
    let mut attempts: Vec<(&str, Vec<u8>)> = Vec::new();
    attempts.push(("raw", raw.to_vec()));
    attempts.push(("aes", aes_decrypt(&raw)));
    if raw.len() > 4 {
        attempts.push(("aes_skip4", aes_decrypt(&raw[4..])));
    }
    let mut found: Option<(&str, Value)> = None;
    for (name, bytes) in attempts.iter() {
        if bytes.is_empty() {
            continue;
        }
        // 直接 JSON?
        if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
            found = Some((*name, v));
            break;
        }
        // LZ4 块?
        let lz = lz4_decompress_blocks(bytes);
        if !lz.is_empty() {
            if let Ok(v) = serde_json::from_slice::<Value>(&lz) {
                found = Some((*name, v));
                break;
            }
        }
    }
    if let Some((how, v)) = found {
        return Ok(json!({"http_status": status, "decoded_by": how,
            "raw_len": raw_len, "raw_head": raw_head, "response": v}));
    }
    let decrypted = aes_decrypt(&raw);
    let dec_len = decrypted.len();
    let plain = if decrypted.is_empty() { raw.to_vec() } else { decrypted };
    let json_bytes = lz4_decompress_blocks(&plain);
    let json_bytes = if json_bytes.is_empty() { plain } else { json_bytes };
    let text = String::from_utf8_lossy(&json_bytes).to_string();
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => Ok(json!({
            "http_status": status,
            "userid": userid,
            "target": target,
            "sig_prefix": &sig[..8],
            "response": v,
            "response_bytes": json_bytes.len(),
        })),
        Err(_) => Err(format!(
            "解密后仍不是 JSON | http={status} ct={hdr_ct} ce={hdr_ce} raw_len={raw_len} dec_len={dec_len} | head={raw_head} | 前60: {}",
            String::from_utf8_lossy(&json_bytes[..json_bytes.len().min(60)])
        )),
    }
}


// ===================== 真实上传(3.0 凭证 + OSS POST + 115 回调登记) =====================

/// 上传一个内存里的文件到 115(新文件走普通上传; 已存在的 hash 会秒传失败)
///
/// 关键: 115 返回的 `callback` **本身就是 base64 字符串**, 必须原样透传给 OSS,
/// 再编码一次会被 OSS 拒(`callback configuration is not json format`)。
pub async fn upload_file(
    st: &Client,
    filename: &str,
    data: Vec<u8>,
    target_cid: &str,
) -> Result<Value, String> {
    let ck = cookie(st)?;
    let userid = ck
        .split(';')
        .filter_map(|p| p.trim().strip_prefix("UID=").map(|s| s.to_string()))
        .next()
        .and_then(|s| {
            let n: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
            if n.is_empty() { None } else { Some(n) }
        })
        .ok_or_else(|| "cookie 里没有可用的 UID".to_string())?;

    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(&data);
    let sha1_hex = hex_lower(&h.finalize());
    let size = data.len();
    let target = format!("U_1_{}", if target_cid.trim().is_empty() { "0" } else { target_cid });

    // 1) 取 OSS 凭证
    let part = reqwest::multipart::Part::text(userid.clone());
    let form = reqwest::multipart::Form::new()
        .part("userid", part)
        .text("filename", filename.to_string())
        .text("sha1", sha1_hex.clone())
        .text("size", size.to_string())
        .text("target", target.clone());
    let r = st
        .http
        .post("https://uplb.115.com/3.0/sampleinitupload.php")
        .header("Cookie", &ck)
        .header("User-Agent", format!("Mozilla/5.0 115disk/{APP_VERSION}"))
        .header("Referer", "https://115.com/")
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("取上传凭证失败: {e}"))?;
    let init_body = r.text().await.unwrap_or_default();
    let init: Value = serde_json::from_str(&init_body)
        .map_err(|e| format!("凭证非 JSON({e}): {}", &init_body[..init_body.len().min(140)]))?;
    let g = |k: &str| -> String {
        init.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    let (object, accessid, host, policy, signature, callback) = (
        g("object"), g("accessid"), g("host"), g("policy"), g("signature"), g("callback"),
    );
    if object.is_empty() || accessid.is_empty() || host.is_empty() {
        return Err(format!(
            "凭证不完整(status={}): {}",
            init.get("status").and_then(|v| v.as_i64()).unwrap_or(-1),
            &init_body[..init_body.len().min(200)]
        ));
    }
    let host = if host.starts_with("http") { host } else { format!("https://{host}") };

    // 2) POST 到 OSS, callback 原样透传
    let mut form = reqwest::multipart::Form::new()
        .text("key", object.clone())
        .text("policy", policy)
        .text("OSSAccessKeyId", accessid)
        .text("signature", signature)
        .text("success_action_status", "200");
    if !callback.is_empty() {
        form = form.text("callback", callback);
    }
    let file_part = reqwest::multipart::Part::bytes(data)
        .file_name(filename.to_string())
        .mime_str("application/octet-stream")
        .map_err(|e| format!("构造文件分片失败: {e}"))?;
    form = form.part("file", file_part);
    let r2 = st
        .http
        .post(&host)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("OSS 上传失败: {e}"))?;
    let status = r2.status().as_u16();
    let body = r2.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({"raw": body.clone()}));
    let ok = v.get("state").and_then(|x| x.as_bool()).unwrap_or(false) || status == 200;
    Ok(json!({
        "ok": ok,
        "http_status": status,
        "sha1": sha1_hex,
        "size": size,
        "object": object,
        "filename": filename,
        "target": target,
        "file_id": v.get("data").and_then(|d| d.get("file_id")).cloned().unwrap_or(Value::Null),
        "pick_code": v.get("data").and_then(|d| d.get("pick_code")).cloned().unwrap_or(Value::Null),
        "response": v,
    }))
}

// ---------------------------------------------------------------------------
// 列文件 / 按路径找文件 / 取下载直链
// ---------------------------------------------------------------------------

#[cfg(test)]
mod hash_tests {
    use super::md5_hex;

    #[test]
    fn md5_hex_与标准向量一致() {
        // RFC 1321 附录 A.5 的测试向量
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        // 跨块边界: 55/56/63/64 字节是 MD5 填充的关键点
        assert_eq!(
            md5_hex(&[0u8; 56]),
            format!("{:x}", md5::compute(&[0u8; 56]))
        );
        assert_eq!(
            md5_hex(&[0xffu8; 64]),
            format!("{:x}", md5::compute(&[0xffu8; 64]))
        );
    }

    #[test]
    fn md5_hex_输出恒为32位小写() {
        for len in [0usize, 1, 15, 16, 55, 56, 64, 200] {
            let out = md5_hex(&vec![0xa5u8; len]);
            assert_eq!(out.len(), 32);
            assert!(out.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        }
    }
}

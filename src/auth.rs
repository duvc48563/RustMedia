use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub username: String,
    pub role: String,
    pub iat: i64,
    pub exp: i64,
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

fn unb64(data: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(data)
        .ok()
}

pub fn create_token(secret: &[u8], username: &str, role: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    let claims = Claims {
        sub: username.to_string(),
        username: username.to_string(),
        role: role.to_string(),
        iat: now,
        exp: now + 30 * 24 * 3600,
    };
    let header = serde_json::json!({"alg": "HS256", "typ": "JWT"});
    let h = b64(serde_json::to_string(&header).unwrap().as_bytes());
    let p = b64(serde_json::to_string(&claims).unwrap().as_bytes());
    let signing_input = format!("{h}.{p}");
    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac key");
    mac.update(signing_input.as_bytes());
    let sig = b64(&mac.finalize().into_bytes());
    format!("{signing_input}.{sig}")
}

pub fn verify_token(secret: &[u8], token: &str) -> Option<Claims> {
    let mut parts = token.split('.');
    let h = parts.next()?;
    let p = parts.next()?;
    let s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let mut mac = HmacSha256::new_from_slice(secret).ok()?;
    mac.update(format!("{h}.{p}").as_bytes());
    let expected = mac.finalize().into_bytes();
    let provided = unb64(s)?;
    if expected.as_slice() != provided.as_slice() {
        return None;
    }
    let payload = unb64(p)?;
    let claims: Claims = serde_json::from_slice(&payload).ok()?;
    if claims.exp < chrono::Utc::now().timestamp() {
        return None;
    }
    Some(claims)
}

pub fn new_secret() -> Vec<u8> {
    use rand::RngCore;
    let mut bytes = [0u8; 48];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.to_vec()
}

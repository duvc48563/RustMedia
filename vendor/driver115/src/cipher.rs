//! 115 下载直链接口的封包: 固定密钥的 RSA, 加一层短密钥异或。
//!
//! `proapi.115.com/app/chrome/downurl` 收 `{"data": base64(rsa_encrypt(json))}`,
//! 也按同样的形状回一份: 两个方向用的都是 115 官方客户端内置的那对密钥, 所以
//! 既不用握手也不用随机数, 同样的明文永远得到同样的密文。
//!
//! 步骤与官方客户端一致:
//!
//! 1. 明文与 4 字节密钥逐字节异或, 再整体倒序;
//! 2. 前面补 16 个 0, 再与 12 字节密钥异或 (分段对齐, 不是简单循环);
//! 3. 按 117 字节分块, PKCS#1 v1.5 填充到 128 字节, 再逐块做模幂;
//! 4. 解密是反过来: 逐块模幂 -> 取回 16 字节前缀推出的 12 字节密钥 -> 异或、倒序、异或。

use base64::Engine;
use num_bigint::BigUint;

/// 115 的公钥模数。
const RSA_N_HEX: &str = "8686980c0f5a24c4b9d43020cd2c22703ff3f450756529058b1cf88f09b8602136477198a6e2683149659bd122c33592fdb5ad47944ad1ea4d36c6b172aad6338c3bb6ac6227502d010993ac967d1aef00f0c8e038de2e4d3bc2ec368af2e9f10a6f1eda4f7262f136420c07c331b871bf139f74f3010e3c4fe57df3afb71683";
/// 公钥指数: 两个方向都用它 (115 用私钥加密答案, 客户端用公钥解开)。
const RSA_E: u64 = 65537;
/// 与明文异或的 4 字节密钥。
const RSA_KEY: [u8; 4] = [0x8d, 0xa5, 0xa5, 0x8d];
/// 补 16 字节前缀之后异或用的 12 字节密钥。
const G_KEY_L: [u8; 12] = [0x78, 0x06, 0xad, 0x4c, 0x33, 0x86, 0x5d, 0x18, 0x4c, 0x01, 0x3f, 0x46];
/// 分块大小, 与模数同宽。
const BLOCK: usize = 128;
/// 每块能装下的明文。
const CHUNK: usize = BLOCK - 11;

#[rustfmt::skip]
const G_KTS: [u8; 144] = [
    0xf0, 0xe5, 0x69, 0xae, 0xbf, 0xdc, 0xbf, 0x8a, 0x1a, 0x45, 0xe8, 0xbe, 0x7d, 0xa6, 0x73, 0xb8,
    0xde, 0x8f, 0xe7, 0xc4, 0x45, 0xda, 0x86, 0xc4, 0x9b, 0x64, 0x8b, 0x14, 0x6a, 0xb4, 0xf1, 0xaa,
    0x38, 0x01, 0x35, 0x9e, 0x26, 0x69, 0x2c, 0x86, 0x00, 0x6b, 0x4f, 0xa5, 0x36, 0x34, 0x62, 0xa6,
    0x2a, 0x96, 0x68, 0x18, 0xf2, 0x4a, 0xfd, 0xbd, 0x6b, 0x97, 0x8f, 0x4d, 0x8f, 0x89, 0x13, 0xb7,
    0x6c, 0x8e, 0x93, 0xed, 0x0e, 0x0d, 0x48, 0x3e, 0xd7, 0x2f, 0x88, 0xd8, 0xfe, 0xfe, 0x7e, 0x86,
    0x50, 0x95, 0x4f, 0xd1, 0xeb, 0x83, 0x26, 0x34, 0xdb, 0x66, 0x7b, 0x9c, 0x7e, 0x9d, 0x7a, 0x81,
    0x32, 0xea, 0xb6, 0x33, 0xde, 0x3a, 0xa9, 0x59, 0x34, 0x66, 0x3b, 0xaa, 0xba, 0x81, 0x60, 0x48,
    0xb9, 0xd5, 0x81, 0x9c, 0xf8, 0x6c, 0x84, 0x77, 0xff, 0x54, 0x78, 0x26, 0x5f, 0xbe, 0xe8, 0x1e,
    0x36, 0x9f, 0x34, 0x80, 0x5c, 0x45, 0x2c, 0x9b, 0x76, 0xd5, 0x1b, 0x8f, 0xcc, 0xc3, 0xb8, 0xf5,
];

/// 115 的异或: 先处理 `长度 & 3` 个字节, 之后按密钥长度分块, 且对齐到那个头部,
/// 所以不是简单的循环异或。
fn xor(src: &[u8], key: &[u8]) -> Vec<u8> {
    if key.is_empty() {
        return src.to_vec();
    }
    let mut out = Vec::with_capacity(src.len());
    let head = src.len() & 0b11;
    for (at, byte) in src.iter().take(head).enumerate() {
        out.push(byte ^ key[at % key.len()]);
    }
    let mut position = head;
    while position < src.len() {
        let end = (position + key.len()).min(src.len());
        for offset in 0..end - position {
            out.push(src[position + offset] ^ key[offset]);
        }
        position = end;
    }
    out
}

/// 由 115 塞在开头的那 16 个字节推出 12 字节密钥。
fn derive_key(rand_key: &[u8], length: usize) -> Vec<u8> {
    let mut out = vec![0u8; length];
    let mut span = length * (length - 1);
    let mut index = 0usize;
    for (at, slot) in out.iter_mut().enumerate() {
        let x = rand_key[at % rand_key.len()].wrapping_add(G_KTS[index % G_KTS.len()]);
        *slot = G_KTS[span % G_KTS.len()] ^ x;
        span = span.saturating_sub(length);
        index += length;
    }
    out
}

fn modulus() -> BigUint {
    BigUint::parse_bytes(RSA_N_HEX.as_bytes(), 16).expect("固定的模数")
}

/// PKCS#1 v1.5 填充: `00 02 <ff...> 00 <message>`。
fn padded(message: &[u8]) -> BigUint {
    let mut data = Vec::with_capacity(BLOCK);
    data.push(0x00);
    data.extend(std::iter::repeat_n(0x02, BLOCK - 2 - message.len()));
    data.push(0x00);
    data.extend_from_slice(message);
    BigUint::from_bytes_be(&data)
}

/// 把请求体封起来, 返回要放进 `data` 字段的 base64。
pub fn rsa_encrypt(plain: &[u8]) -> String {
    let reversed: Vec<u8> = xor(plain, &RSA_KEY).into_iter().rev().collect();
    let mut body = vec![0u8; 16];
    body.extend(xor(&reversed, &G_KEY_L));

    let modulus = modulus();
    let exponent = BigUint::from(RSA_E);
    let mut sealed = Vec::with_capacity(body.len().div_ceil(CHUNK) * BLOCK);
    for chunk in body.chunks(CHUNK) {
        let value = padded(chunk).modpow(&exponent, &modulus);
        let bytes = value.to_bytes_be();
        sealed.extend(std::iter::repeat_n(0u8, BLOCK.saturating_sub(bytes.len())));
        sealed.extend_from_slice(&bytes);
    }
    base64::engine::general_purpose::STANDARD.encode(sealed)
}

/// 解开 115 的答案, 返回原来的 JSON 字节。
pub fn rsa_decrypt(text: &str) -> Result<Vec<u8>, String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|e| format!("base64: {e}"))?;
    let modulus = modulus();
    let exponent = BigUint::from(RSA_E);
    let mut joined = Vec::with_capacity(raw.len());
    for block in raw.chunks(BLOCK) {
        if block.len() < BLOCK {
            return Err("密文不足一个模数长度".into());
        }
        let value = BigUint::from_bytes_be(block).modpow(&exponent, &modulus);
        let bytes = value.to_bytes_be();
        let start = bytes.iter().position(|byte| *byte == 0).map(|at| at + 1).unwrap_or(0);
        joined.extend_from_slice(&bytes[start..]);
    }
    if joined.len() < 16 {
        return Err("答案比它的前缀还短".into());
    }
    let key_l = derive_key(&joined[..16], 12);
    let reversed: Vec<u8> = xor(&joined[16..], &key_l).into_iter().rev().collect();
    Ok(xor(&reversed, &RSA_KEY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 与官方客户端封出来的密文一致() {
        // 同一段明文, 官方客户端 (p115cipher) 封出来的结果。
        let expected = "Yh9WU41Eh1K3HugApZGRhPhHYaf1qR/J8G/Lmlz7KXV9OhleWQZMdaIX4MxGZUjJBbHjOxSEzRk3EV8sMREIcin//zKOpbYmn78rkZkT1wwMHR8BQ4v5E5jL7eLMhcO+DpgjQ86V54m0dEi5zZaKV9i2JMsHbvBshK6RhjwQKCQ=";
        assert_eq!(rsa_encrypt(br#"{"pickcode":"abc"}"#), expected);
    }

    #[test]
    fn 密文按模数长度分块() {
        let sealed = rsa_encrypt(b"{\"pickcode\":\"abc\"}");
        let raw = base64::engine::general_purpose::STANDARD.decode(sealed).unwrap();
        assert_eq!(raw.len() % BLOCK, 0);
        assert!(raw.len() >= BLOCK);
    }

    #[test]
    fn 乱码解不出来() {
        assert!(rsa_decrypt("not base64 !!!").is_err());
        assert!(rsa_decrypt("AAAA").is_err());
    }
}

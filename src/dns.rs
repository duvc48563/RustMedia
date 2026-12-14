//! 带 DoH 回退的域名解析。
//!
//! 某些网络环境里（尤其是 Clash 的 fake-ip 模式）系统 DNS 会返回
//! `198.18.0.0/15` / `2001:2::/48` 里的「假 IP」。如果本机的代理没登记
//! 这个映射，连到假 IP 上会直接握手失败——表现为「同一个网站换个域名就
//! 访问不了」，例如 `api.themoviedb.org` 挂了而 `image.tmdb.org` 正常。
//!
//! 这里给 reqwest 装一个自定义解析器：
//!   1. 先用 DoH（Cloudflare / 阿里 DNS）拿真实 IP；
//!   2. 再用系统解析器兜底，但会剔除落在 fake-ip 段里的地址。
//! 结果按「真实 IP 优先」返回，连接几乎不会踩到失效的假 IP。

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::net::lookup_host;

/// DoH 解析缓存的有效期。
const CACHE_TTL: Duration = Duration::from_secs(300);
/// 单次 DoH 查询的超时。
const DOH_TIMEOUT: Duration = Duration::from_secs(6);

const DOH_SERVERS: &[&str] = &[
    "https://cloudflare-dns.com/dns-query",
    "https://dns.alidns.com/resolve",
];

/// fake-ip 保留段：这些地址不是真实公网 IP，命中了要丢掉。
fn is_fake_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 198 && (o[1] & 0xfe) == 18
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            // 2001:2::/48
            seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0
        }
    }
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, (Vec<IpAddr>, Instant)>,
}

/// 解析器：DoH 优先，系统解析兜底。
#[derive(Clone)]
pub struct SmartResolver {
    /// DoH 用的客户端：用系统解析器即可，避免自举递归。
    doh: reqwest::Client,
    cache: Arc<Mutex<Cache>>,
}

impl SmartResolver {
    pub fn new() -> Self {
        let doh = reqwest::Client::builder()
            .timeout(DOH_TIMEOUT)
            .user_agent("Mozilla/5.0 (Symedia)")
            .build()
            .unwrap_or_default();
        Self {
            doh,
            cache: Arc::new(Mutex::new(Cache::default())),
        }
    }

    /// DoH 查询 A 记录。
    async fn doh_lookup(&self, host: &str) -> Vec<IpAddr> {
        {
            let cache = self.cache.lock().unwrap();
            if let Some((ips, at)) = cache.entries.get(host) {
                if at.elapsed() < CACHE_TTL {
                    return ips.clone();
                }
            }
        }
        let mut ips: Vec<IpAddr> = Vec::new();
        for server in DOH_SERVERS {
            let url = format!("{server}?name={host}&type=A");
            let Ok(resp) = self
                .doh
                .get(&url)
                .header("accept", "application/dns-json")
                .send()
                .await
            else {
                continue;
            };
            let Ok(body) = resp.json::<serde_json::Value>().await else {
                continue;
            };
            if let Some(answers) = body.get("Answer").and_then(|v| v.as_array()) {
                for item in answers {
                    let Some(data) = item.get("data").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if let Ok(ip) = data.parse::<IpAddr>() {
                        if !is_fake_ip(&ip) && !ips.contains(&ip) {
                            ips.push(ip);
                        }
                    }
                }
            }
            if !ips.is_empty() {
                break;
            }
        }
        if !ips.is_empty() {
            let mut cache = self.cache.lock().unwrap();
            cache
                .entries
                .insert(host.to_string(), (ips.clone(), Instant::now()));
        }
        ips
    }
}

impl Resolve for SmartResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = self.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let mut ips: Vec<IpAddr> = resolver.doh_lookup(&host).await;

            // 系统解析兜底，fake-ip 一律丢弃。
            if let Ok(list) = lookup_host((host.as_str(), 0)).await {
                for addr in list {
                    if !is_fake_ip(&addr.ip()) && !ips.contains(&addr.ip()) {
                        ips.push(addr.ip());
                    }
                }
            }

            if ips.is_empty() {
                // 实在查不到就把系统结果原样返回，让上层报错。
                if let Ok(list) = lookup_host((host.as_str(), 0)).await {
                    let collected: Vec<SocketAddr> = list.into_iter().collect();
                    if !collected.is_empty() {
                        let addrs: Addrs = Box::new(collected.into_iter());
                        return Ok(addrs);
                    }
                }
                let err: Box<dyn std::error::Error + Send + Sync> =
                    Box::new(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("无法解析域名：{host}"),
                    ));
                return Err(err);
            }

            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// 构造一个带智能解析的 reqwest 客户端构造器。
pub fn client_builder(timeout: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .timeout(timeout)
        .dns_resolver(Arc::new(SmartResolver::new()))
}

/// 用同一套 DoH 解析拿真实 IP（已剔除 fake-ip）。
///
/// 需要自行判断地址是否可信时用这个，别用 `tokio::net::lookup_host`——
/// 后者会拿到 Clash 的 `198.18.0.0/15` 假地址，看起来像「内网」。
pub async fn resolve_real(host: &str) -> Vec<IpAddr> {
    SmartResolver::new().doh_lookup(host).await
}

/// 构造一个带智能解析的 reqwest 客户端。
pub fn client(timeout: Duration) -> reqwest::Client {
    client_builder(timeout).build().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_ip_ranges_are_detected() {
        assert!(is_fake_ip(&"198.18.0.91".parse().unwrap()));
        assert!(is_fake_ip(&"198.19.1.1".parse().unwrap()));
        assert!(!is_fake_ip(&"13.224.245.44".parse().unwrap()));
        assert!(!is_fake_ip(&"118.184.78.78".parse().unwrap()));
        assert!(is_fake_ip(&"2001:2::59".parse().unwrap()));
    }
}

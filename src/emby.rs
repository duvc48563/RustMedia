use serde_json::Value;

fn join(host: &str, path: &str) -> String {
    format!("{}/{}", host.trim_end_matches('/'), path.trim_start_matches('/'))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .unwrap_or_default()
}

pub async fn test_server(host: &str, api_key: &str) -> Result<String, String> {
    if host.trim().is_empty() {
        return Err("Emby 地址为空".into());
    }
    let url = join(host, "emby/System/Info");
    let resp = client()
        .get(&url)
        .header("X-Emby-Token", api_key)
        .query(&[("api_key", api_key)])
        .send()
        .await
        .map_err(|e| format!("连接失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Emby 返回 {}", resp.status()));
    }
    let v: Value = resp.json().await.unwrap_or_default();
    let name = v
        .get("ServerName")
        .and_then(|x| x.as_str())
        .unwrap_or("Emby");
    let version = v
        .get("Version")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    Ok(format!("连接成功：{name} {version}"))
}

pub async fn refresh_all(cfg: &Value) {
    let servers = cfg
        .get("emby_server")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for server in servers {
        if !server
            .get("switch")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        let host = server.get("host").and_then(|v| v.as_str()).unwrap_or("");
        let key = server.get("api_key").and_then(|v| v.as_str()).unwrap_or("");
        if host.is_empty() || key.is_empty() {
            continue;
        }
        let delay = server
            .get("time_delay")
            .and_then(|v| v.as_u64())
            .unwrap_or(1);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
        }
        let url = join(host, "emby/Library/Refresh");
        let _ = client()
            .post(&url)
            .header("X-Emby-Token", key)
            .query(&[("api_key", key)])
            .send()
            .await;
    }
}

pub async fn library_names(host: &str, api_key: &str) -> Result<Vec<String>, String> {
    let url = join(host, "emby/Library/VirtualFolders");
    let resp = client()
        .get(&url)
        .header("X-Emby-Token", api_key)
        .query(&[("api_key", api_key)])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Emby 返回 {}", resp.status()));
    }
    let v: Value = resp.json().await.unwrap_or_default();
    Ok(v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.get("Name").and_then(|n| n.as_str()).map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default())
}

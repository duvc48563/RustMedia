//! CloudDrive2 gRPC 客户端（proto/clouddrive.proto v1.2.0）。
//!
//! 原版通过 CloudDrive 的挂载点把 115 网盘映射成本地目录；这里实现
//! GetSystemInfo / GetToken / GetMountPoints / GetSubFiles / Search 等调用，
//! 供“一键获取根目录”、文件浏览和 115 相关插件使用。

tonic::include_proto!("clouddrive");

use std::time::Duration;

use cloud_drive_file_srv_client::CloudDriveFileSrvClient;
use tonic::metadata::MetadataValue;
use tonic::transport::{Channel, Endpoint};
use tonic::Request;

pub struct Cd2Client {
    inner: CloudDriveFileSrvClient<Channel>,
    token: String,
}

impl Cd2Client {
    /// 连接 `host:port`；`token` 为空时用用户名密码换一次令牌。
    pub async fn connect(
        host: &str,
        port: u16,
        username: &str,
        password: &str,
        token: &str,
    ) -> Result<Self, String> {
        let host = host.trim();
        let host = if host.is_empty() { "localhost" } else { host };
        let url = format!("http://{host}:{port}");
        let channel = Endpoint::from_shared(url.clone())
            .map_err(|e| format!("CloudDrive 地址无效（{url}）：{e}"))?
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .connect()
            .await
            .map_err(|e| format!("连接 CloudDrive 失败（{url}）：{e}"))?;
        let mut client = Self {
            inner: CloudDriveFileSrvClient::new(channel),
            token: token.trim().to_string(),
        };
        if client.token.is_empty() && !username.trim().is_empty() {
            let req = GetTokenRequest {
                user_name: username.to_string(),
                password: password.to_string(),
                totp_code: None,
            };
            let resp = client
                .inner
                .get_token(req)
                .await
                .map_err(|e| format!("登录 CloudDrive 失败：{e}"))?
                .into_inner();
            if !resp.success || resp.token.is_empty() {
                return Err(format!(
                    "登录 CloudDrive 失败：{}",
                    if resp.error_message.is_empty() {
                        "未返回令牌"
                    } else {
                        &resp.error_message
                    }
                ));
            }
            client.token = resp.token;
        }
        Ok(client)
    }

    fn auth<T>(&self, mut msg: T) -> Request<T> {
        let mut req = Request::new(msg);
        if let Ok(value) = format!("Bearer {}", self.token).parse::<MetadataValue<_>>() {
            req.metadata_mut().insert("authorization", value);
        }
        req
    }

    pub async fn system_info(&mut self) -> Result<CloudDriveSystemInfo, String> {
        self.inner
            .get_system_info(())
            .await
            .map(|r| r.into_inner())
            .map_err(|e| e.to_string())
    }

    pub async fn mount_points(&mut self) -> Result<Vec<MountPoint>, String> {
        let resp = self
            .inner
            .get_mount_points(())
            .await
            .map_err(|e| format!("获取挂载点失败：{e}"))?
            .into_inner();
        Ok(resp.mount_points)
    }

    /// 删除并重建挂载点（插件「重置并添加挂载点」）。
    ///
    /// 先移除同名挂载点，再用新的挂载参数添加，避免旧配置残留。
    pub async fn reset_mount_point(&mut self, option: MountOption) -> Result<(), String> {
        let path = option.mount_point.trim().to_string();
        if !path.is_empty() {
            let resp = self
                .inner
                .remove_mount_point(MountPointRequest {
                    mount_point: path.clone(),
                })
                .await
                .map_err(|e| format!("移除挂载点失败：{e}"))?
                .into_inner();
            if !resp.success {
                return Err(format!("移除挂载点失败：{}", resp.fail_reason));
            }
        }
        let resp = self
            .inner
            .add_mount_point(option)
            .await
            .map_err(|e| format!("添加挂载点失败：{e}"))?
            .into_inner();
        if !resp.success {
            return Err(format!("添加挂载点失败：{}", resp.fail_reason));
        }
        Ok(())
    }

    /// 用用户名密码重新换取令牌（插件「刷新令牌」）。
    pub async fn refresh_token(
        host: &str,
        port: u16,
        username: &str,
        password: &str,
    ) -> Result<String, String> {
        let host = if host.trim().is_empty() {
            "localhost"
        } else {
            host.trim()
        };
        let url = format!("http://{host}:{port}");
        let channel = Endpoint::from_shared(url.clone())
            .map_err(|e| format!("CloudDrive 地址无效（{url}）：{e}"))?
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .connect()
            .await
            .map_err(|e| format!("连接 CloudDrive 失败（{url}）：{e}"))?;
        let mut client = CloudDriveFileSrvClient::new(channel);
        let resp = client
            .get_token(GetTokenRequest {
                user_name: username.to_string(),
                password: password.to_string(),
                totp_code: None,
            })
            .await
            .map_err(|e| format!("登录 CloudDrive 失败：{e}"))?
            .into_inner();
        if !resp.success || resp.token.is_empty() {
            return Err(format!(
                "登录 CloudDrive 失败：{}",
                if resp.error_message.is_empty() {
                    "未返回令牌"
                } else {
                    &resp.error_message
                }
            ));
        }
        Ok(resp.token)
    }

    /// 原版“一键获取根目录”的语义：找到媒体路径所属的挂载点作为云盘根目录，
    /// 挂载点最后一段作为云盘文件夹名。
    pub async fn cloud_root_path(&mut self, path: &str) -> Result<(String, String), String> {
        let path = path.trim().replace('\\', "/");
        if path.is_empty() {
            return Err("请输入网盘路径".into());
        }
        let mounts = self.mount_points().await?;
        let mut best: Option<&MountPoint> = None;
        for m in &mounts {
            let mp = m.mount_point.trim_end_matches('/');
            if mp.is_empty() {
                continue;
            }
            let hit = path == mp || path.starts_with(&format!("{mp}/"));
            if hit && best.map(|b| mp.len() > b.mount_point.trim_end_matches('/').len()).unwrap_or(true)
            {
                best = Some(m);
            }
        }
        let mount = best.ok_or_else(|| format!("路径 {path} 不在任何 CloudDrive 挂载点下"))?;
        let root = mount.mount_point.trim_end_matches('/').to_string();
        let name = root
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&root)
            .to_string();
        Ok((root, name))
    }

    pub async fn list_dir(&mut self, path: &str) -> Result<Vec<CloudDriveFile>, String> {
        let req = self.auth(ListSubFileRequest {
            path: path.to_string(),
            force_refresh: false,
            check_expires: None,
        });
        let mut stream = self
            .inner
            .clone()
            .get_sub_files(req)
            .await
            .map_err(|e| format!("读取目录失败：{e}"))?
            .into_inner();
        let mut out = Vec::new();
        while let Some(batch) = stream.message().await.map_err(|e| e.to_string())? {
            out.extend(batch.sub_files);
        }
        Ok(out)
    }

    pub async fn search(
        &mut self,
        path: &str,
        keyword: &str,
        fuzzy: bool,
    ) -> Result<Vec<CloudDriveFile>, String> {
        let req = self.auth(SearchRequest {
            path: path.to_string(),
            search_for: keyword.to_string(),
            force_refresh: false,
            fuzzy_match: fuzzy,
            add_result_to_mounted_search_folder: None,
            content_search: None,
        });
        let mut stream = self
            .inner
            .clone()
            .get_search_results(req)
            .await
            .map_err(|e| format!("搜索失败：{e}"))?
            .into_inner();
        let mut out = Vec::new();
        while let Some(batch) = stream.message().await.map_err(|e| e.to_string())? {
            out.extend(batch.sub_files);
        }
        Ok(out)
    }

    /// 取文件下载地址（115 直链）。
    pub async fn download_url(&mut self, path: &str) -> Result<String, String> {
        let req = self.auth(GetDownloadUrlPathRequest {
            path: path.to_string(),
            preview: false,
            lazy_read: false,
            get_direct_url: true,
        });
        let resp = self
            .inner
            .clone()
            .get_download_url_path(req)
            .await
            .map_err(|e| format!("获取下载地址失败：{e}"))?
            .into_inner();
        Ok(resp
            .direct_url
            .filter(|s| !s.is_empty())
            .unwrap_or(resp.download_url_path))
    }
}

/// 从配置里构造客户端。
pub async fn from_config(cfg: &serde_json::Value) -> Result<Cd2Client, String> {
    let c = cfg.get("cloud_drive_config").cloned().unwrap_or_default();
    let get = |k: &str| {
        c.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let port = c
        .get("port")
        .and_then(|v| v.as_u64())
        .or_else(|| c.get("port").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()))
        .unwrap_or(19798) as u16;
    Cd2Client::connect(&get("host"), port, &get("username"), &get("password"), &get("api_token"))
        .await
}

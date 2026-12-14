#![recursion_limit = "512"]
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

mod archive;
mod auth;
mod cd2;
mod config;
mod cover;
mod dns;
mod discover;
mod emby;
mod integrations;
mod logging;
mod media;
mod monitor;
mod metaparse;
mod nfo;
mod plugins;
mod schedule;
mod scraper;
mod server;
mod stats;
mod sync;
mod sysmon;
mod tmdbinfo;

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == flag {
            return it.next().cloned();
        }
        if let Some(rest) = a.strip_prefix(&format!("{flag}=")) {
            return Some(rest.to_string());
        }
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn free_port(preferred: u16) -> u16 {
    for port in preferred..preferred.saturating_add(50) {
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let screenshot = arg_value(&args, "--screenshot");

    // ---- configuration & shared services ----
    let config = match config::ConfigStore::load() {
        Ok(c) => Arc::new(c),
        Err(e) => {
            eprintln!("无法读取配置：{e}");
            std::process::exit(1);
        }
    };
    // The background services spawn tasks, so the runtime must exist first.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = rt.enter();

    let logs = Arc::new(logging::LogHub::new());
    let stats = Arc::new(stats::StatsStore::load());
    let tmdbinfo = Arc::new(tmdbinfo::TmdbInfoStore::load());
    let sync = sync::SyncManager::new(config.clone(), logs.clone(), stats.clone());
    let archive =
        archive::ArchiveManager::new(config.clone(), logs.clone(), stats.clone(), tmdbinfo.clone());
    // 归档监控：让「实时监控 / 定时扫描」开关真正生效。
    Arc::new(monitor::Monitor::new(config.clone(), archive.clone(), logs.clone())).spawn();
    let sysmon = Arc::new(sysmon::SysMon::new());

    let secret_path = config::home_dir().join("config").join(".secret_key");
    let secret = std::fs::read_to_string(&secret_path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let s = base64::Engine::encode(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                auth::new_secret(),
            );
            let _ = std::fs::create_dir_all(secret_path.parent().unwrap_or(std::path::Path::new(".")));
            let _ = std::fs::write(&secret_path, &s);
            s
        });

    let public_dir = {
        let candidate = std::path::PathBuf::from("public");
        if candidate.join("index.html").is_file() {
            candidate
        } else {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|x| x.to_path_buf()))
                .unwrap_or_default();
            let beside = exe_dir.join("public");
            if beside.join("index.html").is_file() {
                beside
            } else {
                candidate
            }
        }
    };

    // The original ships as a container with PORT (API) and NGINX_PORT (UI).
    let port = std::env::var("PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .unwrap_or_else(|| free_port(18095));
    let bind_all = has_flag(&args, "--serve");
    let state = server::AppState {
        config: config.clone(),
        logs: logs.clone(),
        sync: sync.clone(),
        archive: archive.clone(),
        stats: stats.clone(),
        tmdbinfo,
        sysmon: sysmon.clone(),
        secret: Arc::new(secret.as_bytes().to_vec()),
        public_dir: public_dir.clone(),
        tickets: Arc::new(Mutex::new(std::collections::HashMap::new())),
        qr: Arc::new(Mutex::new(None)),
        stop_flag: Arc::new(AtomicBool::new(false)),
    };

    // ---- HTTP server ----
    // 静态封面定时任务：任务配置里可以为每个媒体库设 cron。
    cover::static_cover::spawn_scheduler(state.clone());
    let app = server::router(state.clone());
    let host = if bind_all { "0.0.0.0" } else { "127.0.0.1" };
    // Bind before the UI opens so a busy port fails loudly instead of silently.
    let listener = match std::net::TcpListener::bind((host, port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("无法监听 {host}:{port} — {e}");
            std::process::exit(1);
        }
    };
    let _ = listener.set_nonblocking(true);
    rt.spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("监听器初始化失败：{e}");
                return;
            }
        };
        let _ = axum::serve(listener, app).await;
    });
    logs.info(
        "symedia.log",
        format!("Symedia {} 已启动，界面地址 http://127.0.0.1:{port}", server::VERSION),
    );

    let url = format!("http://127.0.0.1:{port}/");

    if bind_all {
        // Web deployment (Docker): serve only, no window.
        eprintln!("Symedia {} 正在 http://0.0.0.0:{port} 提供服务", server::VERSION);
        loop {
            std::thread::park();
        }
    }

    // 纯 Web 应用：没有 GTK 窗口。`--screenshot` 用系统里已安装的
    // Chrome/Chromium 无头模式抓图，二进制本身不链接任何图形库。
    if let Some(target) = screenshot.as_deref() {
        // 等 HTTP 服务把首页准备好
        std::thread::sleep(std::time::Duration::from_millis(600));
        match take_screenshot(&url, target) {
            Ok(()) => println!("已保存截图：{target}"),
            Err(e) => {
                eprintln!("截图失败：{e}");
                std::process::exit(2);
            }
        }
    } else {
        eprintln!("Symedia {} 正在 http://127.0.0.1:{port} 提供服务（浏览器打开此地址）", server::VERSION);
        let _ = open_in_browser(&url);
    }
    loop {
        std::thread::park();
    }
}

/// 用无头浏览器截图。优先 `SYMEDIA_BROWSER`，否则按常见 Chrome/Chromium 名称查找。
fn take_screenshot(url: &str, target: &str) -> Result<(), String> {
    let browser = std::env::var("SYMEDIA_BROWSER")
        .ok()
        .filter(|b| !b.trim().is_empty())
        .or_else(|| {
            [
                "google-chrome-stable",
                "google-chrome",
                "chromium",
                "chromium-browser",
                "microsoft-edge",
                "brave-browser",
            ]
            .iter()
            .find(|name| {
                std::process::Command::new("sh")
                    .arg("-c")
                    .arg(format!("command -v {name}"))
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            })
            .map(|name| name.to_string())
        })
        .ok_or_else(|| "未找到 Chrome/Chromium，可用 SYMEDIA_BROWSER 指定".to_string())?;

    let path = std::path::Path::new(target);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(path)
    };
    if let Some(parent) = absolute.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let profile = std::env::temp_dir().join(format!("symedia-shot-{}", uuid::Uuid::new_v4()));

    let status = std::process::Command::new(&browser)
        .arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--no-sandbox")
        .arg("--hide-scrollbars")
        .arg("--force-device-scale-factor=2")
        .arg("--window-size=1432,900")
        .arg("--virtual-time-budget=8000")
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--screenshot={}", absolute.display()))
        .arg(url)
        .status()
        .map_err(|e| format!("启动 {browser} 失败：{e}"))?;

    if !status.success() || !absolute.is_file() {
        return Err(format!("{browser} 退出码 {status}，未生成 {target}"));
    }
    Ok(())
}

fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd").args(["/C", "start", url]).spawn().map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().map(|_| ())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn().map(|_| ())
    }
}

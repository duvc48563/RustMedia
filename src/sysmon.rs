use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct Sample {
    pub cpu_usage: f64,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub up_speed: f64,
    pub down_speed: f64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub disk_free: u64,
    pub disk_percent: f64,
}

#[derive(Clone)]
pub struct SysMon {
    inner: Arc<Mutex<Sample>>,
}

/// 原版仪表盘的「系统占用」是这个程序自己占的：CPU 用 `psutil.Process().cpu_percent()`
/// （单核口径，可超过 100%），内存用 `psutil.Process().memory_info().rss`，
/// 而 `memory_total` 是整机 / cgroup 的总量。这里同样只统计本进程。
fn read_proc_cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let Some(idx) = stat.rfind(')') else {
        return 0;
    };
    let rest: Vec<&str> = stat[idx + 1..].split_whitespace().collect();
    // rest[0] 是 state（第 3 字段），utime 第 14 字段 → rest[11]，stime 第 15 字段 → rest[12]
    let utime: u64 = rest.get(11).and_then(|v| v.parse().ok()).unwrap_or(0);
    let stime: u64 = rest.get(12).and_then(|v| v.parse().ok()).unwrap_or(0);
    utime + stime
}

#[cfg(unix)]
fn page_size() -> u64 {
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size > 0 {
        size as u64
    } else {
        4096
    }
}

#[cfg(not(unix))]
fn page_size() -> u64 {
    4096
}

fn read_proc_rss_mb() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    pages.saturating_mul(page_size()) / (1024 * 1024)
}

fn read_mem_total_mb() -> u64 {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            return kb / 1024;
        }
    }
    0
}

fn read_net() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/net/dev").unwrap_or_default();
    let mut rx = 0u64;
    let mut tx = 0u64;
    for line in text.lines().skip(2) {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        let nums: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        if nums.len() >= 9 {
            rx += nums[0];
            tx += nums[8];
        }
    }
    (rx, tx)
}

#[cfg(unix)]
fn read_disk(path: &str) -> (u64, u64, u64) {
    use std::ffi::CString;
    let Ok(cpath) = CString::new(path) else {
        return (0, 0, 0);
    };
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(cpath.as_ptr(), &mut stat) != 0 {
            return (0, 0, 0);
        }
        let total = stat.f_blocks as u64 * stat.f_frsize as u64;
        let free = stat.f_bavail as u64 * stat.f_frsize as u64;
        (total.saturating_sub(free), total, free)
    }
}

#[cfg(not(unix))]
fn read_disk(_path: &str) -> (u64, u64, u64) {
    (0, 0, 0)
}

impl SysMon {
    pub fn new() -> Self {
        let me = Self {
            inner: Arc::new(Mutex::new(Sample::default())),
        };
        let s = me.clone();
        tokio::spawn(async move {
            let mut last_ticks = read_proc_cpu_ticks();
            let mut last_at = std::time::Instant::now();
            let mut last_rx = 0;
            let mut last_tx = 0;
            let mut first = true;
            loop {
                let ticks = read_proc_cpu_ticks();
                let now = std::time::Instant::now();
                let (rx, tx) = read_net();
                let mut sample = Sample::default();
                if !first {
                    let elapsed = now.duration_since(last_at).as_secs_f64();
                    if elapsed > 0.0 && ticks >= last_ticks {
                        // 时钟滴答一般 100 Hz；百分比按单核计算，与原版 cpu_percent 一致
                        let cpu_seconds = (ticks - last_ticks) as f64 / 100.0;
                        sample.cpu_usage =
                            (cpu_seconds / elapsed * 1000.0).round() / 10.0;
                    }
                    sample.down_speed = rx.saturating_sub(last_rx) as f64;
                    sample.up_speed = tx.saturating_sub(last_tx) as f64;
                }
                sample.mem_used_mb = read_proc_rss_mb();
                sample.mem_total_mb = read_mem_total_mb();
                let (dused, dtotal, dfree) = read_disk("/");
                sample.disk_used = dused;
                sample.disk_total = dtotal;
                sample.disk_free = dfree;
                sample.disk_percent = if dtotal > 0 {
                    ((dused as f64 / dtotal as f64) * 1000.0).round() / 10.0
                } else {
                    0.0
                };
                {
                    let mut guard = s.inner.lock().unwrap();
                    if first {
                        sample.cpu_usage = 0.0;
                        sample.up_speed = 0.0;
                        sample.down_speed = 0.0;
                    }
                    *guard = sample;
                }
                last_ticks = ticks;
                last_at = now;
                last_rx = rx;
                last_tx = tx;
                first = false;
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        me
    }

    pub fn json(&self) -> Value {
        let s = self.inner.lock().unwrap().clone();
        json!({
            "cpu_usage": s.cpu_usage,
            "memory_used": s.mem_used_mb,
            "memory_total": s.mem_total_mb,
            "network": {
                "upload_speed": s.up_speed,
                "download_speed": s.down_speed
            },
            "disk_usage": {
                "used": s.disk_used,
                "total": s.disk_total,
                "free": s.disk_free,
                "percent": s.disk_percent
            }
        })
    }
}

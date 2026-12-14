use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use tokio::sync::broadcast;

use crate::config;

#[derive(Clone, Debug)]
pub struct LogEvent {
    pub file: String,
    pub line: String,
}

pub struct LogHub {
    tx: broadcast::Sender<LogEvent>,
    dir: PathBuf,
    lock: Mutex<()>,
}

impl LogHub {
    pub fn new() -> Self {
        let dir = config::logs_dir();
        let _ = std::fs::create_dir_all(&dir);
        let (tx, _) = broadcast::channel(4096);
        Self {
            tx,
            dir,
            lock: Mutex::new(()),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LogEvent> {
        self.tx.subscribe()
    }

    pub fn path_for(&self, file: &str) -> PathBuf {
        let safe: String = file
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let name = if safe.is_empty() {
            "symedia.log".to_string()
        } else {
            safe
        };
        self.dir.join(name)
    }

    /// 原版 RotatingFileHandler 的参数：单文件 31457280 字节（30 MiB），只保留 1 个备份。
    const MAX_BYTES: u64 = 31_457_280;

    /// 追加一行，超过上限时把当前文件改名为 `<name>.log.1` 后重开。
    fn append(&self, path: &std::path::Path, line: &str) {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() + line.len() as u64 + 1 > Self::MAX_BYTES {
                let backup = path.with_extension("log.1");
                let _ = std::fs::rename(path, backup);
            }
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{}", line);
        }
    }

    pub fn log(&self, file: &str, level: &str, message: impl AsRef<str>) {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f");
        let line = format!("【{}】{} - {}", level, stamp, message.as_ref());
        let path = self.path_for(file);
        let _guard = self.lock.lock().unwrap();
        self.append(&path, &line);
        if file != "symedia.log" {
            self.append(&self.dir.join("symedia.log"), &line);
        }
        let _ = self.tx.send(LogEvent {
            file: file.to_string(),
            line,
        });
    }

    /// 原 LogBase._log_message：任务运行时额外写入 `<文件名>-<任务ID>.log`，
    /// 同时保留基础日志文件。
    pub fn log_task(&self, file: &str, task_id: &str, level: &str, message: impl AsRef<str>) {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f");
        let line = format!("【{}】{} - {}", level, stamp, message.as_ref());
        let base = self.path_for(file);
        let task_file = {
            let stem = base
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "symedia".to_string());
            self.dir.join(format!("{stem}-{task_id}.log"))
        };
        let _guard = self.lock.lock().unwrap();
        self.append(&task_file, &line);
        self.append(&base, &line);
        if file != "symedia.log" {
            self.append(&self.dir.join("symedia.log"), &line);
        }
        let _ = self.tx.send(LogEvent {
            file: file.to_string(),
            line,
        });
    }

    pub fn info(&self, file: &str, msg: impl AsRef<str>) {
        self.log(file, "INFO", msg);
    }
    pub fn debug(&self, file: &str, msg: impl AsRef<str>) {
        self.log(file, "DEBUG", msg);
    }
    pub fn warn(&self, file: &str, msg: impl AsRef<str>) {
        self.log(file, "WARNING", msg);
    }
    pub fn error(&self, file: &str, msg: impl AsRef<str>) {
        self.log(file, "ERROR", msg);
    }

    pub fn tail(&self, file: &str, n: usize) -> Vec<String> {
        let path = self.path_for(file);
        let Ok(f) = File::open(path) else {
            return Vec::new();
        };
        let reader = BufReader::new(f);
        let mut lines: Vec<String> = reader.lines().map_while(Result::ok).collect();
        if lines.len() > n {
            lines = lines.split_off(lines.len() - n);
        }
        lines
    }

    pub fn read_all(&self, file: &str) -> String {
        std::fs::read_to_string(self.path_for(file)).unwrap_or_default()
    }

    pub fn clear(&self, file: &str) -> std::io::Result<()> {
        let path = self.path_for(file);
        std::fs::write(path, b"")
    }
}

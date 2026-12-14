//! 字体解析：把前端传来的字体名映射到磁盘上的字体文件。
//!
//! 容器里通常只有 Noto CJK / 思源黑体，前端配置里的字体名（例如
//! `思源黑体-粗`、`Melete-Bold`）不一定存在，所以这里做多级回退：
//! 精确文件名 → 关键词匹配（粗/黑/宋/楷）→ 系统默认 CJK / 西文字体。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ab_glyph::{FontArc, FontVec};
use once_cell::sync::Lazy;

struct Cached {
    key: String,
    font: Option<FontArc>,
}

static CACHE: Lazy<Mutex<Vec<Cached>>> = Lazy::new(|| Mutex::new(Vec::new()));

fn roots() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
        PathBuf::from("/opt/fonts"),
        PathBuf::from("./assets/fonts"),
        PathBuf::from("./fonts"),
    ]
}

fn is_font_file(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("ttf" | "otf" | "ttc" | "otc")
    )
}

/// 列出所有字体文件（按路径排序，保证结果稳定）。
fn all_font_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in roots() {
        if !root.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file() && is_font_file(e.path()))
        {
            out.push(entry.path().to_path_buf());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// 关键词表：配置里的字体名 → 文件名里可能出现的片段。
fn markers(name: &str) -> Vec<&'static str> {
    let n = name.to_ascii_lowercase();
    let mut out: Vec<&'static str> = Vec::new();
    if n.contains("粗") || n.contains("bold") || n.contains("heavy") || n.contains("black") {
        out.extend(["bold", "black", "重量", "heavy"]);
    }
    if n.contains("细") || n.contains("light") || n.contains("thin") {
        out.extend(["light", "thin", "extralight"]);
    }
    if n.contains("宋") || n.contains("serif") || n.contains("song") {
        out.extend(["serif", "song", "ming"]);
    }
    if n.contains("楷") || n.contains("kai") {
        out.extend(["kai", "楷"]);
    }
    if n.contains("圆") || n.contains("round") {
        out.extend(["round", "圆"]);
    }
    if n.contains("黑") || n.contains("sans") || n.contains("hei") || n.contains("yahei") {
        out.extend(["sans", "hei", "gothic"]);
    }
    if n.contains("handwriting") || n.contains("script") || n.contains("melete") || n.contains("italic") {
        out.extend(["italic", "script", "hand", "oblique"]);
    }
    out
}

fn load(path: &Path, index: u32) -> Option<FontArc> {
    let data = std::fs::read(path).ok()?;
    FontVec::try_from_vec_and_index(data, index)
        .ok()
        .map(FontArc::from)
}

/// 按字体名解析字体；`cjk` 表示找不到时优先回退到中文字体。
pub fn resolve(name: Option<&str>, cjk: bool) -> Option<FontArc> {
    let key = format!("{cjk}:{}", name.unwrap_or(""));
    if let Some(hit) = CACHE
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.key == key)
        .map(|c| c.font.clone())
    {
        return hit;
    }
    let font = resolve_uncached(name, cjk);
    CACHE.lock().unwrap().push(Cached {
        key,
        font: font.clone(),
    });
    font
}

fn resolve_uncached(name: Option<&str>, cjk: bool) -> Option<FontArc> {
    let files = all_font_files();
    if files.is_empty() {
        return None;
    }
    let wanted = name.unwrap_or("").trim().to_string();

    // 1) 文件名精确包含字体名（去掉空格和连字符后比较）。
    if !wanted.is_empty() {
        let compact: String = wanted
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        for path in &files {
            let stem: String = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            if !compact.is_empty() && (stem.contains(&compact) || compact.contains(&stem)) {
                if let Some(f) = load(path, 0) {
                    return Some(f);
                }
            }
        }
    }

    // 2) 关键词匹配：粗体优先匹配 Bold 文件。
    let marks = markers(&wanted);
    if !marks.is_empty() {
        for mark in &marks {
            for path in &files {
                let lower = path.to_string_lossy().to_ascii_lowercase();
                if !lower.contains(mark) {
                    continue;
                }
                if cjk && !looks_cjk(&lower) {
                    continue;
                }
                if !cjk && looks_cjk(&lower) {
                    continue;
                }
                if let Some(f) = load(path, 0) {
                    return Some(f);
                }
            }
        }
    }

    // 3) 回退：中文用任一带 CJK 标记的字体，西文用 DejaVu / Liberation。
    if cjk {
        for path in &files {
            let lower = path.to_string_lossy().to_ascii_lowercase();
            if looks_cjk(&lower) {
                // `.ttc` 里第一个 face 通常是 JP，SC 一般在后面，依次尝试。
                for idx in 0..8 {
                    if let Some(f) = load(path, idx) {
                        return Some(f);
                    }
                }
            }
        }
    }
    for path in &files {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        if lower.contains("dejavusans") || lower.contains("liberationsans") || looks_cjk(&lower) {
            if let Some(f) = load(path, 0) {
                return Some(f);
            }
        }
    }
    files.iter().find_map(|p| load(p, 0))
}

fn looks_cjk(lower_path: &str) -> bool {
    [
        "cjk", "han", "hei", "song", "kai", "yahei", "wqy", "lily", "noto", "sourcehan", "wps",
    ]
    .iter()
    .any(|m| lower_path.contains(m))
}

/// 字体列表：给前端 `font_list` 用，返回可读名字。
pub fn list_names() -> (Vec<String>, Vec<String>) {
    let files = all_font_files();
    let mut cn = Vec::new();
    let mut en = Vec::new();
    for path in files {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        if looks_cjk(&lower) {
            if !cn.iter().any(|v| v == &name) {
                cn.push(name);
            }
        } else if !en.iter().any(|v| v == &name) {
            en.push(name);
        }
    }
    cn.sort();
    en.sort();
    (cn, en)
}

/// 给前端字体预览接口返回字体文件路径与是否 TTC 集合。
pub fn find_file(name: &str) -> Option<(PathBuf, u32)> {
    let files = all_font_files();
    let compact: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    for path in &files {
        let stem: String = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if !compact.is_empty() && (stem.contains(&compact) || compact.contains(&stem)) {
            return Some((path.clone(), 0));
        }
    }
    files.first().map(|p| (p.clone(), 0))
}

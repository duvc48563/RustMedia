use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};
use std::path::Path;

use crate::config::default_media_rule;
use crate::metaparse::{self, TemplateVars};

pub static VIDEO_EXTS: &[&str] = &[
    ".mp4", ".mkv", ".ts", ".iso", ".rmvb", ".rm", ".avi", ".mov", ".mpeg", ".mpg",
    ".wmv", ".3gp", ".asf", ".m4v", ".flv", ".m2ts", ".tp", ".f4v", ".mka", ".strm",
];

pub fn is_video(path: &str) -> bool {
    let ext = extension_with_dot(path);
    VIDEO_EXTS.contains(&ext.as_str())
}

pub fn extension_with_dot(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default()
}

pub fn split_exts(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ';' || c == ',' || c == '\n' || c == '\r' || c == '|')
        .map(|s| s.trim().trim_start_matches('*').trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let s = s.to_ascii_lowercase();
            if s.starts_with('.') {
                s
            } else {
                format!(".{s}")
            }
        })
        .collect()
}

pub fn split_words(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ';' || c == '；' || c == '\n' || c == '\r')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 识别结果。字段口径与 MoviePilot 的 `MetaVideo` 一致：
/// `season` 输出 `S01`、`episode` 输出 `E01`、`season_episode` 输出 `S01 E01`。
#[derive(Debug, Clone, Default)]
pub struct MediaInfo {
    pub title: String,
    pub year: String,
    /// 刮削得到的 TMDB 标识，供命名模板里的 `{{tmdbid}}` 使用。
    pub tmdbid: String,
    /// 刮削得到的 IMDB 标识，供命名模板里的 `{{imdbid}}` 使用。
    pub imdbid: String,
    pub media_type: String,
    pub season: i64,
    pub episode: i64,
    pub end_episode: i64,
    pub part: String,
    pub video_format: String,
    pub video_codec: String,
    pub audio_codec: String,
    pub resource_type: String,
    pub effect: String,
    /// 特效与版本，口径同 MoviePilot `MetaInfo.edition`。
    pub edition: String,
    pub release_group: String,
    pub file_ext: String,
    pub original_name: String,
    pub season_str: String,
    pub episode_str: String,
    pub season_episode: String,
}

/// 按 MoviePilot（`app/domain/meta/metavideo.py`）的词元级联识别文件名。
pub fn parse_media(name: &str) -> MediaInfo {
    let meta = metaparse::parse(name);
    let mut info = MediaInfo {
        file_ext: meta.file_ext.clone(),
        original_name: meta.original_name.clone(),
        title: meta.name(),
        year: meta.year.clone().unwrap_or_default(),
        media_type: if meta.is_tv { "tv" } else { "movie" }.to_string(),
        season: meta.begin_season.unwrap_or(0),
        episode: meta.begin_episode.unwrap_or(0),
        end_episode: meta.end_episode.unwrap_or(0),
        part: meta.part.clone().unwrap_or_default(),
        video_format: meta.resource_pix.clone().unwrap_or_default(),
        video_codec: meta.video_encode.clone().unwrap_or_default(),
        audio_codec: meta.audio_encode.clone().unwrap_or_default(),
        resource_type: meta.resource_type.clone().unwrap_or_default(),
        effect: meta.effects.first().cloned().unwrap_or_default(),
        edition: String::new(),
        release_group: meta.release_group.clone().unwrap_or_default(),
        season_str: meta.season(),
        episode_str: meta.episode(),
        season_episode: meta.season_episode(),
        ..Default::default()
    };
    if info.media_type == "tv" && info.season == 0 {
        info.season = 1;
        info.season_str = "S01".to_string();
    }
    info.edition = build_edition(&info.resource_type, &info.effect);
    info
}

/// 特效与版本：MoviePilot `MetaInfo.edition` = 来源与流媒体 + 特效（不含分辨率）。
pub fn build_edition(resource_type: &str, effect: &str) -> String {
    [resource_type.trim(), effect.trim()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<&str>>()
        .join(" ")
}

pub fn media_info_json(info: &MediaInfo) -> Value {
    json!({
        "title": info.title,
        "year": info.year,
        "tmdbid": info.tmdbid,
        "type": info.media_type,
        "media_type": info.media_type,
        "season": info.season,
        "episode": info.episode,
        "end_episode": info.end_episode,
        "season_seq": info.season.to_string(),
        "episode_seq": info.episode.to_string(),
        "season_str": info.season_str,
        "episode_str": info.episode_str,
        "season_episode": info.season_episode,
        "part": info.part,
        "videoFormat": info.video_format,
        "videoCodec": info.video_codec,
        "audioCodec": info.audio_codec,
        "resourceType": info.resource_type,
        "effect": info.effect,
        "releaseGroup": info.release_group,
        "fileExt": info.file_ext,
        "original_name": info.original_name
    })
}

fn template_vars(info: &MediaInfo) -> TemplateVars {
    TemplateVars {
        title: info.title.clone(),
        year: info.year.clone(),
        part: info.part.clone(),
        season: info.season_str.clone(),
        season_seq: info.season.to_string(),
        season_episode: info.season_episode.clone(),
        episode: info.episode_str.clone(),
        episode_seq: info.episode.to_string(),
        video_format: info.video_format.clone(),
        video_codec: info.video_codec.clone(),
        audio_codec: info.audio_codec.clone(),
        resource_type: info.resource_type.clone(),
        effect: info.effect.clone(),
        edition: info.edition.clone(),
        release_group: info.release_group.clone(),
        file_ext: info.file_ext.clone(),
        media_type: info.media_type.clone(),
        tmdbid: info.tmdbid.clone(),
        imdbid: info.imdbid.clone(),
    }
}

static LEGACY_COND_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\{([^{}]*?)\{\{(\w+)\}\}([^{}]*?)\}").unwrap());

/// 渲染重命名模板。支持 MoviePilot 的 Jinja 子集
/// （`{{var}}`、`{% if var %}…{% endif %}`、`{{var|stringformat:"02d"}}`、`{{var or 'x'}}`），
/// 同时兼容旧版 `{tmdb-{{tmdbid}}}` 这类条件分组。
///
/// `{tmdb-{{tmdbid}}}` 是前端的「片名 + 年份 + tmdbid」推荐预设：花括号是
/// MoviePilot 用来回查 TMDB ID 的 legacy 标记（`app/domain/metainfo.py` 的
/// `\{tmdb[=\-](\d+)\}`），必须原样留在目录名里；只有当变量为空时整组才消失，
/// 不留 `{tmdb-}` 这样的残渣。前端预览（`transfer_list` 的 `Dt()`）也是这个口径。
pub fn render_template(template: &str, info: &MediaInfo) -> String {
    let vars = template_vars(info);
    // 先处理旧版条件分组 `{tmdb-{{tmdbid}}}`：它依赖 `{{tmdbid}}` 的原始值，
    // 若先渲染 Jinja 子集，条件分组会被提前展开成 `{tmdb-603}` 而失去「为空则整组
    // 删除」的语义。
    let mut tpl = template.to_string();
    loop {
        let mut changed = false;
        let next = LEGACY_COND_RE
            .replace_all(&tpl, |caps: &regex::Captures| {
                changed = true;
                let value = vars_get(&vars, &caps[2]);
                if value.is_empty() {
                    // 变量为空：整组（含花括号）一起删掉。
                    String::new()
                } else {
                    // 变量有值：保留花括号，产出 `{tmdb-603}` 这种 legacy 标记。
                    format!("{{{}{}{}}}", &caps[1], value, &caps[3])
                }
            })
            .to_string();
        tpl = next;
        if !changed {
            break;
        }
    }
    tpl = metaparse::render(&tpl, &vars);
    let mut out = tpl;
    // 清理规则会把 `-.` 折叠成 `-`，从而吃掉扩展名前的分隔符。
    // 因此先把扩展名摘出来，只清理主体，最后再接回去。
    let ext = info.file_ext.clone();
    let has_ext = template.contains("{{fileExt}}") && !ext.is_empty();
    let (stem, ext) = if has_ext && out.to_ascii_lowercase().ends_with(&ext.to_ascii_lowercase()) {
        let cut = out.len() - ext.len();
        (out[..cut].to_string(), ext.clone())
    } else {
        (out.clone(), String::new())
    };
    out = stem;
    while out.contains("..") {
        out = out.replace("..", ".");
    }
    out = out.replace(".-", "-").replace("-.", "-");
    out = out.replace("- -", "-");
    out = out.replace(" .", " ").replace(". ", " ");
    out = out.replace("()", "").replace("[]", "").replace("{}", "");
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    out = out
        .trim_matches(|c: char| c == ' ' || c == '.' || c == '-' || c == '_')
        .to_string();
    format!("{out}{ext}")
}

fn vars_get(vars: &TemplateVars, key: &str) -> String {
    match key {
        "title" | "name" | "cn_name" | "en_name" | "temp_title" | "alternative_title" => {
            vars.title.clone()
        }
        "year" => vars.year.clone(),
        "part" => vars.part.clone(),
        "season" => vars.season.clone(),
        "season_seq" => vars.season_seq.clone(),
        "season_episode" => vars.season_episode.clone(),
        "episode" => vars.episode.clone(),
        "episode_seq" => vars.episode_seq.clone(),
        "videoFormat" | "resource_pix" => vars.video_format.clone(),
        "videoCodec" | "video_encode" => vars.video_codec.clone(),
        "audioCodec" | "audio_encode" => vars.audio_codec.clone(),
        "resourceType" => vars.resource_type.clone(),
        "effect" => vars.effect.clone(),
        "edition" => vars.edition.clone(),
        "releaseGroup" => vars.release_group.clone(),
        "fileExt" => vars.file_ext.clone(),
        "type" => vars.media_type.clone(),
        "tmdbid" => vars.tmdbid.clone(),
        "imdbid" => vars.imdbid.clone(),
        _ => String::new(),
    }
}

pub fn sanitize_segment(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*' | '\0') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut out = cleaned.trim().trim_matches('.').to_string();
    if out.is_empty() {
        out = "未命名".to_string();
    }
    out
}

pub fn sanitize_relative_path(p: &str) -> String {
    let parts: Vec<String> = p
        .split('/')
        .filter(|s| !s.trim().is_empty())
        .map(|s| sanitize_segment(s))
        .filter(|s| s != "." && s != "..")
        .collect();
    parts.join("/")
}

pub fn rule_for(cfg: &Value, rule_id: &str) -> Value {
    let list = cfg
        .get("media_rule_config")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if !rule_id.is_empty() {
        if let Some(rule) = list.iter().find(|r| {
            r.get("id").and_then(|v| v.as_str()) == Some(rule_id)
                || r.get("name").and_then(|v| v.as_str()) == Some(rule_id)
        }) {
            return rule.clone();
        }
    }
    list.first().cloned().unwrap_or_else(default_media_rule)
}

fn split_default_format(format: &str) -> (String, String) {
    match format.rfind('/') {
        Some(index) => (format[..index].to_string(), format[index + 1..].to_string()),
        None => (String::new(), format.to_string()),
    }
}

/// Build the destination folder + file for an archived video.
///
/// 未配置规则时使用 MoviePilot 的 `MOVIE_RENAME_FORMAT` / `TV_RENAME_FORMAT`
/// （见 `src/metaparse.rs`），规则里显式填写的模板仍然优先。
pub fn build_archive_destination(
    rule: &Value,
    task_dest: &str,
    info: &MediaInfo,
) -> (String, String) {
    let (folder_rule, file_rule) = if info.media_type == "tv" {
        let c = rule.get("tv_config").cloned().unwrap_or_default();
        let default = split_default_format(metaparse::TV_RENAME_FORMAT);
        (
            c.get("folder_naming_rule")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or(default.0),
            c.get("file_naming_rule")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or(default.1),
        )
    } else {
        let c = rule.get("movie_config").cloned().unwrap_or_default();
        let default = split_default_format(metaparse::MOVIE_RENAME_FORMAT);
        (
            c.get("folder_naming_rule")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or(default.0),
            c.get("file_naming_rule")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or(default.1),
        )
    };
    let folder = sanitize_relative_path(&render_template(&folder_rule, info));
    let mut file = sanitize_segment(&render_template(&file_rule, info));
    let ext = &info.file_ext;
    if !ext.is_empty() {
        let lower = file.to_ascii_lowercase();
        let dotted = ext.to_ascii_lowercase();
        let bare = dotted.trim_start_matches('.').to_string();
        if lower.ends_with(&dotted) {
            // 规则已经带上扩展名，保持原样。
        } else if lower.ends_with(&bare) {
            // 结尾是扩展名但缺少分隔点，补上分隔点而不是再追加一次扩展名。
            file.truncate(file.len() - bare.len());
            file.push_str(ext);
        } else {
            file.push_str(ext);
        }
    }
    if file.trim().is_empty() {
        file = format!("{}{}", info.title, ext);
    }
    let base = task_dest.trim_end_matches('/');
    let dir = if folder.is_empty() {
        base.to_string()
    } else {
        format!("{}/{}", base, folder)
    };
    (dir, file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_media_rule;

    fn tv_info() -> MediaInfo {
        MediaInfo {
            title: "庆余年".to_string(),
            year: "2019".to_string(),
            media_type: "tv".to_string(),
            season: 1,
            episode: 5,
            season_str: "S01".to_string(),
            episode_str: "E05".to_string(),
            season_episode: "S01 E05".to_string(),
            video_format: "1080p".to_string(),
            resource_type: "WEB-DL".to_string(),
            video_codec: "H.264".to_string(),
            file_ext: ".mkv".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn destination_has_single_extension() {
        let rule = default_media_rule();
        let (dir, file) = build_archive_destination(&rule, "/media", &tv_info());
        assert!(file.ends_with(".mkv"), "文件应带扩展名：{file}");
        assert_eq!(file.matches(".mkv").count(), 1, "扩展名不应重复：{file}");
        assert!(!file.contains("-."), "扩展名前不应残留分隔符：{file}");
        assert!(dir.contains("Season"), "季目录名：{dir}");
    }

    #[test]
    fn destination_uses_scraped_tmdbid() {
        // 电影目录规则带 `{tmdb-{{tmdbid}}}` 条件分组；花括号是 MoviePilot
        // 回查 TMDB ID 的 legacy 标记，必须原样保留。
        let mut info = MediaInfo {
            title: "黑客帝国".to_string(),
            year: "1999".to_string(),
            media_type: "movie".to_string(),
            video_format: "2160p".to_string(),
            resource_type: "BluRay".to_string(),
            video_codec: "x265".to_string(),
            file_ext: ".mkv".to_string(),
            ..Default::default()
        };
        info.tmdbid = "96491".to_string();
        let rule = default_media_rule();
        let (dir, _file) = build_archive_destination(&rule, "/media", &info);
        assert!(
            dir.contains("{tmdb-96491}"),
            "目录名应保留 TMDB 标识的花括号：{dir}"
        );
    }

    #[test]
    fn default_rule_matches_frontend_presets() {
        // 前端新建规则时的四个推荐预设（transfer_list 的 ul/cl/vl/ml），
        // 与线上配置 `reference/live-config.yaml` 实际使用的模板一致。
        let rule = default_media_rule();
        assert_eq!(
            rule["movie_config"]["folder_naming_rule"],
            json!("{{title}} ({{year}}) {tmdb-{{tmdbid}}}")
        );
        assert_eq!(
            rule["movie_config"]["file_naming_rule"],
            json!(
                "{{title}} ({{year}}) - {{videoFormat}}.{{edition}}.{{videoCodec}}.{{audioCodec}}-{{releaseGroup}}{{fileExt}}"
            )
        );
        assert_eq!(
            rule["tv_config"]["folder_naming_rule"],
            json!("{{title}} ({{year}}) {tmdb-{{tmdbid}}}/Season {{season}}")
        );
        assert_eq!(
            rule["tv_config"]["file_naming_rule"],
            json!(
                "{{title}}.{{year}}.{{season_episode}}.第{{episode}}集.{{videoFormat}}.{{edition}}.{{videoCodec}}-{{releaseGroup}}{{fileExt}}"
            )
        );
    }

    #[test]
    fn frontend_preset_keeps_legacy_tmdb_marker() {
        // 前端「片名 + 年份 + tmdbid（推荐）」预设：花括号必须留在目录名里。
        let mut info = MediaInfo {
            title: "流浪地球".to_string(),
            year: "2019".to_string(),
            media_type: "movie".to_string(),
            file_ext: ".mkv".to_string(),
            ..Default::default()
        };
        info.tmdbid = "535167".to_string();
        let rendered = render_template("{{title}} ({{year}}) {tmdb-{{tmdbid}}}", &info);
        assert_eq!(rendered, "流浪地球 (2019) {tmdb-535167}");

        info.tmdbid = String::new();
        let rendered = render_template("{{title}} ({{year}}) {tmdb-{{tmdbid}}}", &info);
        assert_eq!(rendered, "流浪地球 (2019)");
    }

    #[test]
    fn edition_combines_resource_type_and_effect() {
        assert_eq!(build_edition("BluRay", ""), "BluRay");
        assert_eq!(build_edition("WEB-DL", "HDR"), "WEB-DL HDR");
        assert_eq!(build_edition("", ""), "");
    }

    #[test]
    fn destination_without_tmdbid_has_no_conditional_group() {
        let rule = default_media_rule();
        let (dir, _file) = build_archive_destination(&rule, "/media", &tv_info());
        assert!(!dir.contains("tmdb-"), "无标识时不应留下条件分组：{dir}");
        assert!(!dir.contains('{'), "不应残留模板占位符：{dir}");
    }

    #[test]
    fn live_case_has_clean_name() {
        let info = parse_media("庆余年.S01E05.2023.1080p.WEB-DL.H.264.AAC.mkv");
        assert_eq!(info.release_group, "", "片源不应被当成发布组");
        let (_dir, file) =
            build_archive_destination(&default_media_rule(), "/media", &info);
        assert_eq!(file.matches(".mkv").count(), 1, "扩展名不应重复：{file}");
        assert!(file.ends_with(".mkv"), "{file}");
    }
}

//! 影视名称识别与重命名模板，规则对齐 MoviePilot（https://github.com/jxxghp/MoviePilot）。
//!
//! 对应源码：
//! - `app/domain/tokens.py`：按 `. 空格 ( ) [ ] - 【 】 / ～ ; & | # _ 「 」 ~` 切词；
//! - `app/domain/meta/metavideo.py`：`MetaVideo.__parse_token` 的词元级联
//!   （part → name → year → 分辨率 → 季 → 集 → 资源类型/特效 → 视频编码 →
//!   位深 → 音频编码 → 帧率），以及 `_name_nostring_re` 等词表；
//! - `app/domain/meta/metabase.py`：`season` / `episode` / `season_episode` 的
//!   输出格式（`S01`、`E01-E03`、`S01 E01`）；
//! - `app/runtime/config.py`：`MOVIE_RENAME_FORMAT` / `TV_RENAME_FORMAT` 默认模板。

use once_cell::sync::Lazy;
use regex::Regex;
use std::path::Path;

use crate::media::extension_with_dot;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Kind {
    #[default]
    None,
    Part,
    ChineseName,
    EnglishName,
    Year,
    Pix,
    Season,
    Episode,
    Source,
    Effect,
    VideoEncode,
    VideoBit,
    AudioEncode,
    Fps,
    NameSeasonWord,
    SeasonMarker,
    EpisodeMarker,
}

/// MoviePilot 的默认重命名模板（`app/runtime/config.py`）。
pub const MOVIE_RENAME_FORMAT: &str = "{{title}}{% if year %} ({{year}}){% endif %}/\
{{title}}{% if year %} ({{year}}){% endif %}{% if part %}-{{part}}{% endif %}\
{% if videoFormat %} - {{videoFormat}}{% endif %}{{fileExt}}";

/// 电视剧默认模板：`<标题> (年)/Season S01/<标题> - S01 E01.<扩展名>`。
pub const TV_RENAME_FORMAT: &str = "{{title}}{% if year %} ({{year}}){% endif %}/\
Season {{season}}/{{title}} - {{season_episode}}{% if part %}-{{part}}{% endif %}\
{% if episode %} - 第 {{episode_seq}} 集{% endif %}{{fileExt}}";

static SEASON_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)S(\d{3})|^S(\d{1,3})$|S(\d{1,3})E").unwrap());
static EPISODE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)EP?(\d{2,4})$|^EP?(\d{1,4})$|^S\d{1,2}EP?(\d{1,4})$|S\d{2}EP?(\d{2,4})")
        .unwrap()
});
static PART_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(^PART[0-9ABI]{0,2}$|^CD[0-9]{0,2}$|^DVD[0-9]{0,2}$|^DISK[0-9]{0,2}$|^DISC[0-9]{0,2}$)")
        .unwrap()
});
static ROMAN_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^M*(C[MD]|D?C{0,3})(X[CL]|L?X{0,3})(I[XV]|V?I{0,3})$").unwrap()
});
static SOURCE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(^BLURAY$|^HDTV$|^UHDTV$|^HDDVD$|^WEBRIP$|^DVDRIP$|^BDRIP$|^BLU$|^WEB$|^BD$|^HDRip$|^REMUX$|^UHD$)")
        .unwrap()
});
static EFFECT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(^SDR$|^HDR\d*$|^HDRVIVID$|^DOLBY$|^DOVI$|^DV$|^3D$|^REPACK$|^HLG$|^HDR10(\+|Plus)$|^HDR10P$|^VIVID$|^EDR$|^HQ$)")
        .unwrap()
});
static RESOURCES_TYPE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(^BLURAY$|^HDTV$|^UHDTV$|^HDDVD$|^WEBRIP$|^DVDRIP$|^BDRIP$|^BLU$|^WEB$|^BD$|^HDRip$|^REMUX$|^UHD$|^SDR$|^HDR\d*$|^HDRVIVID$|^DOLBY$|^DOVI$|^DV$|^3D$|^REPACK$|^HLG$|^HDR10(\+|Plus)$|^HDR10P$|^VIVID$|^EDR$|^HQ$)")
        .unwrap()
});
static PIX_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^[SBUHD]*(\d{3,4}[PI]+)|\d{3,4}X(\d{3,4})").unwrap());
static PIX_RE2: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(^[248]+K)").unwrap());
static VIDEO_ENCODE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(H26[45])$|^(x26[45])$|^AVC$|^HEVC$|^VC\d?$|^MPEG\d?$|^Xvid$|^DivX$|^AV1$|^HDR\d*$|^AVS(\+|[23])$")
        .unwrap()
});
static AUDIO_ENCODE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^DTS\d?$|^DTSHD$|^DTSHDMA$|^Atmos$|^TrueHD\d?$|^AC3$|^EAC3\d?$|^\dAudios?$|^DDP\d?$|^DD\+\d?$|^DD\d?$|^LPCM\d?$|^AAC\d?$|^FLAC\d?$|^HD\d?$|^MA\d?$|^HR\d?$|^Opus\d?$|^Vorbis\d?$|^AV[3S]A$")
        .unwrap()
});
static FPS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(\d{2,3})FPS").unwrap());
static NAME_NO_CHINESE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r".*版|.*字幕").unwrap());
static NAME_MOVIE_WORDS_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)剧场版|劇場版|电影版|電影版").unwrap());
static NAME_NOSTRING_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?i)^PTS|^JADE|^AOD|^CHC|^[A-Z]{1,4}TV[\-0-9UVHDK]*|\d{1,2}th|\d{1,2}bit|IMAX|^3D|\s+3D|\s+DC$|[第\s共]+[0-9一二三四五六七八九十\-\s]+季|[第\s共]+[0-9一二三四五六七八九十百零\-\s]+[集话話]|连载|日剧|美剧|电视剧|动画片|动漫|欧美|西德|日韩|超高清|高清|无水印|下载|蓝光|翡翠台|梦幻天堂·龙网|★?\d*月?新番|最终季|合集|[多中国英葡法俄日韩德意西印泰台港粤双文语简繁体特效内封官译外挂]+字幕|版本|出品|台版|港版|\w+字幕组|\w+字幕社|未删减版|UNCUT$|UNRATE$|WITH EXTRAS$|RERIP$|SUBBED$|PROPER$|REPACK$|SEASON$|EPISODE$|Complete$|Extended$|Extended Version$|S\d{2}\s*-\s*S\d{2}|S\d{2}|\s+S\d{1,2}|EP?\d{2,4}\s*-\s*EP?\d{2,4}|EP?\d{2,4}|\s+EP?\d{1,4}|CD[\s.]*[1-9]|DVD[\s.]*[1-9]|DISK[\s.]*[1-9]|DISC[\s.]*[1-9]|[248]K|\d{3,4}[PIX]+|CD[\s.]*[1-9]|DVD[\s.]*[1-9]|DISK[\s.]*[1-9]|DISC[\s.]*[1-9]|\s+GB"#,
    )
    .unwrap()
});
static SEASON_FULL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^(?:Season\s+|S)(\d{1,3})(?:\s*\(\d{4}\))?$").unwrap());
static FIRST_BRACKET_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[\[【](.+?)[\]】]").unwrap());
static BRACKET_DOT_TITLE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[A-Za-z]+\..+(?:19|20)\d{2}").unwrap());
static BRACKET_RESOURCE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:2160|1080|720|480)[PIpi]|4K|UHD|Blu[\-.]?ray|REMUX|WEB[\-.]?DL|HDTV")
        .unwrap()
});
static YEAR_RANGE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"([\s.]+)(\d{4})-(\d{4})").unwrap());
static FILE_SIZE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)[0-9.]+\s*[MGT]i?B\b").unwrap());
static DATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\d{4}[\s._-]\d{1,2}[\s._-]\d{1,2}").unwrap());
static CRC32_BRACKET_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\[([0-9A-Fa-f]{8})\]|\(([0-9A-Fa-f]{8})\)|【([0-9A-Fa-f]{8})】").unwrap());
static RELEASE_GROUP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[-@]([A-Za-z0-9][A-Za-z0-9_-]{1,30})$").unwrap());
static EXT_TAIL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\.[a-z0-9]{2,5}$").unwrap());

const NAME_SE_WORDS: [&str; 7] = ["共", "第", "季", "集", "话", "話", "期"];

/// 中文季号：`第二季`、`第 2 季`。
static CN_SEASON_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第\s*([0-9一二三四五六七八九十百千两]+)\s*季").unwrap());

/// 中文集号：`第12集`、`第十二话`。
static CN_EPISODE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第\s*([0-9一二三四五六七八九十百千零两]+)\s*[集话話期幕]").unwrap());

/// 中文数字转整数。
///
/// 对齐 MoviePilot 使用的 `cn2an.cn2an(value, mode="smart")`：
/// 纯阿拉伯数字直接解析，中文数字按「十/百/千/万/亿」分段累加。
pub fn cn_to_int(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| c.is_ascii_digit()) {
        return text.parse::<i64>().ok();
    }
    let mut total: i64 = 0;
    let mut section: i64 = 0;
    let mut number: i64 = 0;
    for ch in text.chars() {
        if let Some(digit) = cn_digit(ch) {
            number = number * 10 + digit;
            continue;
        }
        if ch == '零' || ch == '〇' {
            // 「零」只占位，不贡献数值。
            continue;
        }
        let unit = match cn_unit(ch) {
            Some(unit) => unit,
            None => return None,
        };
        if number == 0 {
            number = 1;
        }
        if unit >= 10_000 {
            total = (total + section + number) * unit;
            section = 0;
        } else {
            section += number * unit;
        }
        number = 0;
    }
    Some(total + section + number)
}

fn cn_digit(ch: char) -> Option<i64> {
    match ch {
        '一' | '壹' => Some(1),
        '二' | '两' | '贰' => Some(2),
        '三' | '叁' => Some(3),
        '四' | '肆' => Some(4),
        '五' | '伍' => Some(5),
        '六' | '陆' => Some(6),
        '七' | '柒' => Some(7),
        '八' | '捌' => Some(8),
        '九' | '玖' => Some(9),
        _ => None,
    }
}

fn cn_unit(ch: char) -> Option<i64> {
    match ch {
        '十' | '拾' => Some(10),
        '百' | '佰' => Some(100),
        '千' | '仟' => Some(1_000),
        '万' | '萬' => Some(10_000),
        '亿' | '億' => Some(100_000_000),
        _ => None,
    }
}

fn contains_chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn strip_crc32_checksum(title: &str) -> String {
    CRC32_BRACKET_RE
        .replace_all(title, |caps: &regex::Captures| {
            let token = caps
                .get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .map(|m| m.as_str())
                .unwrap_or("");
            let has_digit = token.chars().any(|c| c.is_ascii_digit());
            let has_alpha = token.chars().any(|c| c.is_ascii_alphabetic());
            if has_digit && has_alpha {
                String::new()
            } else {
                caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
            }
        })
        .to_string()
}

fn is_crc32_token(token: &str) -> bool {
    token.len() == 8
        && token.chars().any(|c| c.is_ascii_digit())
        && token.chars().any(|c| c.is_ascii_alphabetic())
        && token.chars().all(|c| c.is_ascii_hexdigit())
}

/// MoviePilot `Tokens.load_text` 的切词规则。
fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | '(' | ')' | '[' | ']' | '-' | '【' | '】' | '/' | '～' | ';' | '&' | '|'
                    | '#' | '_' | '「' | '」' | '~'
            )
    })
    .filter(|s| !s.is_empty())
    .map(|s| s.to_string())
    .collect()
}

#[derive(Debug, Clone, Default)]
pub struct MpMeta {
    pub cn_name: Option<String>,
    pub en_name: Option<String>,
    pub year: Option<String>,
    pub part: Option<String>,
    pub begin_season: Option<i64>,
    pub end_season: Option<i64>,
    pub begin_episode: Option<i64>,
    pub end_episode: Option<i64>,
    pub resource_pix: Option<String>,
    pub resource_type: Option<String>,
    pub effects: Vec<String>,
    pub video_encode: Option<String>,
    pub video_bit: Option<String>,
    pub audio_encode: Option<String>,
    pub fps: Option<i64>,
    pub is_tv: bool,
    pub file_ext: String,
    pub original_name: String,
    pub release_group: Option<String>,
}

impl MpMeta {
    /// 媒体标题。
    ///
    /// MoviePilot 的 `name` 属性在纯中文名下只返回中文名；本项目的中文资源
    /// 目录同时保留发布组使用的英文名，因此这里返回「中文名 + 英文名」。
    pub fn name(&self) -> String {
        let cn = self.cn_name.clone().unwrap_or_default();
        let en = self.en_name.clone().unwrap_or_default();
        match (cn.is_empty(), en.is_empty()) {
            (true, true) => String::new(),
            (true, false) => en,
            (false, true) => cn,
            (false, false) => format!("{cn} {en}"),
        }
    }

    /// `S01`（或 `S01-S03`）。
    pub fn season(&self) -> String {
        match (self.begin_season, self.end_season) {
            (Some(b), Some(e)) => format!("S{b:02}-S{e:02}"),
            (Some(b), None) => format!("S{b:02}"),
            (None, _) => {
                if self.is_tv {
                    "S01".to_string()
                } else {
                    String::new()
                }
            }
        }
    }

    /// `E01`（或 `E01-E03`）。
    pub fn episode(&self) -> String {
        match (self.begin_episode, self.end_episode) {
            (Some(b), Some(e)) => format!("E{b:02}-E{e:02}"),
            (Some(b), None) => format!("E{b:02}"),
            (None, _) => String::new()
        }
    }

    /// MoviePilot 的 `season_episode`：`S01 E01`。
    pub fn season_episode(&self) -> String {
        if !self.is_tv {
            return String::new();
        }
        let season = self.season();
        let episode = self.episode();
        match (season.is_empty(), episode.is_empty()) {
            (false, false) => format!("{season} {episode}"),
            (false, true) => season,
            (true, false) => episode,
            (true, true) => String::new()
        }
    }

}

#[derive(Default)]
struct State {
    last_kind: Kind,
    last_token: String,
    stop_name: bool,
    stop_cn_name: bool,
    pending_name: Option<String>,
    bare_digit_episode: bool,
}

struct Parser<'a> {
    tokens: &'a [String],
    index: usize,
    meta: MpMeta,
    state: State,
}

impl<'a> Parser<'a> {
    fn cur(&self) -> Option<&'a str> {
        self.tokens.get(self.index).map(|s| s.as_str())
    }

    fn prev(&self) -> Option<&'a str> {
        if self.index < 2 {
            return None;
        }
        self.tokens.get(self.index - 2).map(|s| s.as_str())
    }

    fn has_name(&self) -> bool {
        self.meta.cn_name.is_some() || self.meta.en_name.is_some()
    }

    fn remember(&mut self, kind: Kind) {
        self.state.last_kind = kind;
    }

    fn remember_token(&mut self, kind: Kind, token: &str) {
        self.state.last_kind = kind;
        self.state.last_token = token.to_string();
    }

    fn push_source(&mut self, source: &str) {
        match &mut self.meta.resource_type {
            Some(existing) => {
                if !existing
                    .split_whitespace()
                    .any(|s| s.eq_ignore_ascii_case(source))
                {
                    *existing = format!("{existing} {source}");
                }
            }
            None => self.meta.resource_type = Some(source.to_string()),
        }
    }

    fn push_effect(&mut self, effect: &str) {
        if !self
            .meta
            .effects
            .iter()
            .any(|e| e.eq_ignore_ascii_case(effect))
        {
            self.meta.effects.push(effect.to_string());
        }
    }

    fn parse(&mut self) {
        while self.index < self.tokens.len() {
            let token = self.tokens[self.index].clone();
            if is_crc32_token(&token) {
                self.state.stop_name = true;
                self.index += 1;
                continue;
            }
            if self.init_part(&token) {
                continue;
            }
            self.init_name(&token);
            if self.init_year(&token) {
                self.index += 1;
                continue;
            }
            if self.init_pix(&token) {
                self.index += 1;
                continue;
            }
            self.init_season(&token);
            self.init_episode(&token);
            if self.init_resource_type(&token) {
                self.index += 1;
                continue;
            }
            if self.init_video_encode(&token) {
                self.index += 1;
                continue;
            }
            self.init_video_bit(&token);
            self.init_audio_encode(&token);
            self.init_fps(&token);
            self.index += 1;
        }
    }

    /// `__init_part`：PART/CD/DVD/DISK/DISC，且必须已经出现过年份、季、集或资源信息。
    fn init_part(&mut self, token: &str) -> bool {
        if !self.has_name() {
            return false;
        }
        let has_ctx = self.meta.year.is_some()
            || self.meta.begin_season.is_some()
            || self.meta.begin_episode.is_some()
            || self.meta.resource_pix.is_some()
            || self.meta.resource_type.is_some();
        if !has_ctx {
            return false;
        }
        let Some(caps) = PART_RE.captures(token) else {
            return false;
        };
        let part = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
        if self.meta.part.is_none() {
            self.meta.part = Some(part.clone());
        }
        if let Some(next) = self.cur() {
            let upper = next.to_uppercase();
            let is_short_digit =
                next.chars().all(|c| c.is_ascii_digit()) && (next.len() == 1 || next.starts_with('0'));
            if is_short_digit || matches!(upper.as_str(), "A" | "B" | "C" | "I" | "II" | "III") {
                self.meta.part = Some(format!("{}{}", self.meta.part.clone().unwrap_or(part), next));
                self.index += 1;
            }
        }
        self.remember(Kind::Part);
        self.index += 1;
        true
    }

    fn is_zero_title_token(&self, token: &str) -> bool {
        if token != "0" {
            return false;
        }
        let Some(prev) = self.prev() else {
            return false;
        };
        if prev.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let Some(next) = self.cur() else {
            return false;
        };
        if next.chars().all(|c| c.is_ascii_digit()) && next.len() == 4 {
            return true;
        }
        SEASON_RE.is_match(next) || EPISODE_RE.is_match(next)
    }

    /// `__init_name`：片名累加与干扰词截断。
    fn init_name(&mut self, token: &str) {
        if let Some(pending) = self.state.pending_name.take() {
            if self.meta.cn_name.is_none() {
                match &self.meta.en_name {
                    None => self.meta.en_name = Some(pending),
                    Some(en) => {
                        if Some(&pending) != self.meta.year.as_ref() {
                            self.meta.en_name = Some(format!("{en} {pending}"));
                        }
                    }
                }
            }
        }
        if self.state.stop_name {
            return;
        }
        if token.eq_ignore_ascii_case("AKA") {
            self.state.stop_name = true;
            return;
        }
        if NAME_SE_WORDS.contains(&token) {
            self.remember(Kind::NameSeasonWord);
            return;
        }
        if contains_chinese(token) {
            self.remember(Kind::ChineseName);
            match &self.meta.cn_name {
                None => self.meta.cn_name = Some(token.to_string()),
                Some(cn) => {
                    if !self.state.stop_cn_name {
                        let allowed = NAME_MOVIE_WORDS_RE.is_match(token)
                            || (!NAME_NO_CHINESE_RE.is_match(token)
                                && !NAME_SE_WORDS.iter().any(|w| token.contains(w)));
                        if allowed {
                            self.meta.cn_name = Some(format!("{cn} {token}"));
                        }
                        self.state.stop_cn_name = true;
                    }
                }
            }
            return;
        }

        let is_roman = ROMAN_RE.is_match(token);
        if token.chars().all(|c| c.is_ascii_digit()) || is_roman {
            if self.state.last_kind == Kind::NameSeasonWord {
                return;
            }
            if self.has_name() {
                if token.starts_with('0') && !self.is_zero_title_token(token) {
                    return;
                }
                let number = token.parse::<i64>().unwrap_or(0);
                if !is_roman && self.state.last_kind == Kind::ChineseName && number < 1900 {
                    return;
                }
                if (token.len() < 4 && !is_roman) || is_roman {
                    match self.state.last_kind {
                        Kind::ChineseName => {
                            if let Some(cn) = &self.meta.cn_name {
                                self.meta.cn_name = Some(format!("{cn} {token}"));
                            }
                        }
                        Kind::EnglishName => {
                            if let Some(en) = &self.meta.en_name {
                                self.meta.en_name = Some(format!("{en} {token}"));
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                if token.len() == 4 && self.state.pending_name.is_none() {
                    self.state.pending_name = Some(token.to_string());
                }
            } else if self.state.pending_name.is_none() {
                self.state.pending_name = Some(token.to_string());
            }
            return;
        }

        if SEASON_RE.is_match(token) {
            if let Some(en) = &self.meta.en_name {
                if en.to_uppercase().ends_with("SEASON") {
                    self.meta.en_name = Some(format!("{en} "));
                }
            }
            self.state.stop_name = true;
            return;
        }
        if EPISODE_RE.is_match(token)
            || RESOURCES_TYPE_RE.is_match(token)
            || PIX_RE.is_match(token)
        {
            self.state.stop_name = true;
            return;
        }
        match &self.meta.en_name {
            Some(en) => self.meta.en_name = Some(format!("{en} {token}")),
            None => self.meta.en_name = Some(token.to_string()),
        }
        self.remember(Kind::EnglishName);
    }

    fn init_year(&mut self, token: &str) -> bool {
        if !self.has_name() || !token.chars().all(|c| c.is_ascii_digit()) || token.len() != 4 {
            return false;
        }
        let year: i64 = token.parse().unwrap_or(0);
        if !(1900..2050).contains(&year) {
            return false;
        }
        if let Some(old_year) = self.meta.year.take() {
            if let Some(en) = &self.meta.en_name {
                self.meta.en_name = Some(format!("{} {}", en.trim(), old_year));
            } else if let Some(cn) = &self.meta.cn_name {
                self.meta.cn_name = Some(format!("{cn} {old_year}"));
            }
        } else if let Some(en) = &self.meta.en_name {
            if en.to_uppercase().ends_with("SEASON") {
                self.meta.en_name = Some(format!("{en} "));
            }
        }
        self.meta.year = Some(token.to_string());
        self.remember(Kind::Year);
        self.state.stop_name = true;
        true
    }

    fn init_pix(&mut self, token: &str) -> bool {
        if !self.has_name() {
            return false;
        }
        if let Some(caps) = PIX_RE.captures(token) {
            self.remember(Kind::Pix);
            self.state.stop_name = true;
            let mut pix = caps
                .get(1)
                .or_else(|| caps.get(2))
                .map(|m| m.as_str().to_lowercase())
                .unwrap_or_default();
            if !pix.is_empty()
                && pix.chars().all(|c| c.is_ascii_digit())
                && !pix.ends_with(['k', 'p', 'i'])
            {
                pix = format!("{pix}p");
            }
            if self.meta.resource_pix.is_none() {
                self.meta.resource_pix = Some(pix);
            }
            return true;
        }
        if let Some(caps) = PIX_RE2.captures(token) {
            self.remember(Kind::Pix);
            self.state.stop_name = true;
            if self.meta.resource_pix.is_none() {
                self.meta.resource_pix = caps.get(1).map(|m| m.as_str().to_lowercase());
            }
            return true;
        }
        false
    }

    fn init_season(&mut self, token: &str) {
        // 中文季号：`第二季`。
        if let Some(caps) = CN_SEASON_RE.captures(token) {
            if let Some(season) = caps.get(1).and_then(|m| cn_to_int(m.as_str())) {
                self.remember(Kind::Season);
                self.meta.is_tv = true;
                self.state.stop_name = true;
                match self.meta.begin_season {
                    None => self.meta.begin_season = Some(season),
                    Some(begin) => {
                        if season > begin {
                            self.meta.end_season = Some(season);
                        }
                    }
                }
                return;
            }
        }
        let mut found: Option<i64> = None;
        for caps in SEASON_RE.captures_iter(token) {
            if let Some(value) = caps
                .get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .and_then(|m| m.as_str().parse::<i64>().ok())
            {
                found = Some(value);
                break;
            }
        }
        if let Some(season) = found {
            self.remember(Kind::Season);
            self.meta.is_tv = true;
            self.state.stop_name = true;
            match self.meta.begin_season {
                None => self.meta.begin_season = Some(season),
                Some(begin) => {
                    if season > begin {
                        self.meta.end_season = Some(season);
                    }
                }
            }
            return;
        }
        if token.chars().all(|c| c.is_ascii_digit())
            && self.state.last_kind == Kind::SeasonMarker
            && self.meta.begin_season.is_none()
            && token.len() < 3
        {
            self.meta.begin_season = token.parse().ok();
            self.remember(Kind::Season);
            self.state.stop_name = true;
            self.meta.is_tv = true;
        } else if token.eq_ignore_ascii_case("SEASON") && self.meta.begin_season.is_none() {
            self.remember(Kind::SeasonMarker);
        } else if self.meta.is_tv && self.meta.begin_season.is_none() {
            self.meta.begin_season = Some(1);
        }
    }

    fn init_episode(&mut self, token: &str) {
        // 中文集号：`第12集`、`第十二话`。
        if let Some(caps) = CN_EPISODE_RE.captures(token) {
            if let Some(episode) = caps.get(1).and_then(|m| cn_to_int(m.as_str())) {
                self.remember(Kind::Episode);
                self.state.stop_name = true;
                self.meta.is_tv = true;
                match self.meta.begin_episode {
                    None => self.meta.begin_episode = Some(episode),
                    Some(begin) => {
                        if episode > begin {
                            self.meta.end_episode = Some(episode);
                        }
                    }
                }
                return;
            }
        }
        let mut episodes: Vec<i64> = Vec::new();
        for caps in EPISODE_RE.captures_iter(token) {
            if let Some(value) = caps
                .iter()
                .flatten()
                .find_map(|m| m.as_str().parse::<i64>().ok())
            {
                episodes.push(value);
            }
        }
        if !episodes.is_empty() {
            self.remember(Kind::Episode);
            self.state.stop_name = true;
            self.meta.is_tv = true;
            for value in episodes {
                match self.meta.begin_episode {
                    None => self.meta.begin_episode = Some(value),
                    Some(begin) => {
                        if value > begin {
                            self.meta.end_episode = Some(value);
                        }
                    }
                }
            }
            return;
        }

        if !token.chars().all(|c| c.is_ascii_digit()) {
            if token.eq_ignore_ascii_case("EPISODE") {
                self.remember(Kind::EpisodeMarker);
            }
            return;
        }
        let value: i64 = token.parse().unwrap_or(0);
        if let Some(begin) = self.meta.begin_episode {
            if self.meta.end_episode.is_none()
                && token.len() < 5
                && value > begin
                && self.state.last_kind == Kind::Episode
            {
                self.meta.end_episode = Some(value);
                self.meta.is_tv = true;
                return;
            }
        } else if (2..4).contains(&token.len())
            && self.state.last_kind != Kind::Year
            && self.state.last_kind != Kind::VideoEncode
            && Some(token) != self.state.pending_name.as_deref()
        {
            self.meta.begin_episode = Some(value);
            self.state.bare_digit_episode = true;
            self.remember(Kind::Episode);
            self.state.stop_name = true;
            self.meta.is_tv = true;
            return;
        } else if self.state.last_kind == Kind::EpisodeMarker
            && self.meta.begin_episode.is_none()
            && token.len() < 5
        {
            self.meta.begin_episode = Some(value);
            self.state.bare_digit_episode = false;
            self.remember(Kind::Episode);
            self.state.stop_name = true;
            self.meta.is_tv = true;
        }
    }

    fn init_resource_type(&mut self, token: &str) -> bool {
        if !self.has_name() {
            return false;
        }
        let upper = token.to_uppercase();
        if upper == "DL" && self.state.last_kind == Kind::Source && self.state.last_token == "WEB" {
            self.replace_last_source("WEB", "WEB-DL");
            return true;
        }
        if upper == "RAY" && self.state.last_kind == Kind::Source && self.state.last_token == "BLU" {
            self.replace_last_source("BLU", "BluRay");
            return true;
        }
        if upper == "WEBDL" {
            self.push_source("WEB-DL");
            return true;
        }
        if let Some(caps) = SOURCE_RE.captures(token) {
            self.state.stop_name = true;
            let source = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            self.push_source(source);
            let label = source.to_uppercase();
            self.remember_token(Kind::Source, &label);
            return true;
        }
        if let Some(caps) = EFFECT_RE.captures(token) {
            self.state.stop_name = true;
            let effect = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
            self.push_effect(&effect);
            self.remember(Kind::Effect);
            return true;
        }
        false
    }

    fn replace_last_source(&mut self, from: &str, to: &str) {
        if let Some(sources) = &mut self.meta.resource_type {
            let replaced = sources
                .split_whitespace()
                .map(|s| {
                    if s.eq_ignore_ascii_case(from) {
                        to.to_string()
                    } else {
                        s.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            *sources = replaced;
        } else {
            self.meta.resource_type = Some(to.to_string());
        }
        self.remember_token(Kind::Source, &to.to_uppercase());
    }

    fn init_video_encode(&mut self, token: &str) -> bool {
        if !self.has_name() {
            return false;
        }
        let has_ctx = self.meta.year.is_some()
            || self.meta.resource_pix.is_some()
            || self.meta.resource_type.is_some()
            || self.meta.begin_season.is_some()
            || self.meta.begin_episode.is_some();
        if !has_ctx {
            return false;
        }
        if let Some(caps) = VIDEO_ENCODE_RE.captures(token) {
            self.state.stop_name = true;
            let group1 = caps.get(1).map(|m| m.as_str().to_uppercase());
            let group2 = caps.get(2).map(|m| m.as_str().to_string());
            let group3 = caps.get(2).map(|m| m.as_str().to_lowercase());
            let value = match (&group2, &group3) {
                (Some(x), _) => x.to_uppercase(),
                (None, Some(x)) => x.clone(),
                _ => group1.clone().unwrap_or_default(),
            };
            if self.meta.video_encode.is_none() {
                self.meta.video_encode = Some(value.clone());
                self.remember_token(Kind::VideoEncode, &value);
            } else if self.meta.video_encode.as_deref() == Some("10bit") {
                self.meta.video_encode = Some(format!("{} 10bit", group1.unwrap_or_default()));
            } else {
                self.remember(Kind::VideoEncode);
            }
            return true;
        }
        let upper = token.to_uppercase();
        if upper == "H" || upper == "X" {
            self.state.stop_name = true;
            let label = if upper == "H" {
                "H".to_string()
            } else {
                "x".to_string()
            };
            self.remember_token(Kind::VideoEncode, &label);
            return true;
        }
        if (token == "264" || token == "265")
            && self.state.last_kind == Kind::VideoEncode
            && matches!(self.state.last_token.as_str(), "H" | "x")
        {
            self.meta.video_encode = Some(format!("{}{}", self.state.last_token, token));
        } else if token.chars().all(|c| c.is_ascii_digit())
            && self.state.last_kind == Kind::VideoEncode
            && matches!(self.state.last_token.as_str(), "VC" | "MPEG")
        {
            self.meta.video_encode = Some(format!("{}{}", self.state.last_token, token));
        } else if upper == "10BIT" {
            self.remember(Kind::VideoEncode);
            self.meta.video_encode = Some(match self.meta.video_encode.take() {
                Some(v) => format!("{v} 10bit"),
                None => "10bit".to_string(),
            });
        }
        false
    }

    fn init_video_bit(&mut self, token: &str) {
        if !self.has_name() {
            return;
        }
        let has_ctx = self.meta.year.is_some()
            || self.meta.resource_pix.is_some()
            || self.meta.resource_type.is_some()
            || self.meta.begin_season.is_some()
            || self.meta.begin_episode.is_some();
        if !has_ctx {
            return;
        }
        if let Some(caps) = Regex::new(r"(?i)^(\d{1,2})\s?bit$")
            .ok()
            .and_then(|re| re.captures(token).map(|c| c.get(1).map(|m| m.as_str().to_string())))
            .flatten()
        {
            self.state.stop_name = true;
            self.remember(Kind::VideoBit);
            if self.meta.video_bit.is_none() {
                self.meta.video_bit = Some(format!("{caps}bit"));
            }
        }
    }

    fn init_audio_encode(&mut self, token: &str) {
        if !self.has_name() {
            return;
        }
        let has_ctx = self.meta.year.is_some()
            || self.meta.resource_pix.is_some()
            || self.meta.resource_type.is_some()
            || self.meta.begin_season.is_some()
            || self.meta.begin_episode.is_some();
        if !has_ctx {
            return;
        }
        if let Some(caps) = AUDIO_ENCODE_RE.captures(token) {
            self.state.stop_name = true;
            let value = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            self.remember_token(Kind::AudioEncode, &value.to_uppercase());
            self.meta.audio_encode = Some(match self.meta.audio_encode.take() {
                None => value.to_string(),
                Some(existing) => {
                    if existing.eq_ignore_ascii_case("DTS") {
                        format!("{existing}-{value}")
                    } else {
                        format!("{existing} {value}")
                    }
                }
            });
        } else if token.chars().all(|c| c.is_ascii_digit())
            && self.state.last_kind == Kind::AudioEncode
        {
            if let Some(existing) = self.meta.audio_encode.take() {
                let merged = if self.state.last_token.chars().all(|c| c.is_ascii_digit()) {
                    format!("{existing}.{token}")
                } else if existing
                    .chars()
                    .last()
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false)
                    && !matches!(existing.to_uppercase().as_str(), "AC3" | "EAC3")
                {
                    let head = &existing[..existing.len() - 1];
                    let last = existing.chars().last().unwrap();
                    format!("{head} {last}.{token}")
                } else {
                    format!("{existing} {token}")
                };
                self.meta.audio_encode = Some(merged);
            }
            self.state.last_token = token.to_string();
        }
    }

    fn init_fps(&mut self, token: &str) {
        if !self.has_name() {
            return;
        }
        if let Some(caps) = FPS_RE.captures(token) {
            self.state.stop_name = true;
            self.remember(Kind::Fps);
            if let Some(value) = caps.get(1).and_then(|m| m.as_str().parse::<i64>().ok()) {
                self.meta.fps = Some(value);
            }
        }
    }
}

fn fix_name(name: Option<String>) -> Option<String> {
    let name = name?;
    let cleaned = NAME_NOSTRING_RE.replace_all(&name, "").to_string();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// 识别 `name`（可为带路径或带扩展名的文件名），返回 MoviePilot 口径的元信息。
pub fn parse(name: &str) -> MpMeta {
    let file_name = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = extension_with_dot(&file_name);
    let stem = file_name
        .strip_suffix(&ext)
        .unwrap_or(&file_name)
        .to_string();

    let mut meta = MpMeta {
        file_ext: ext,
        original_name: file_name,
        ..Default::default()
    };
    if stem.is_empty() {
        return meta;
    }
    if stem.chars().all(|c| c.is_ascii_digit()) && stem.len() < 5 {
        meta.begin_episode = stem.parse().ok();
        meta.is_tv = true;
        return meta;
    }
    if let Some(caps) = SEASON_FULL_RE.captures(&stem) {
        meta.is_tv = true;
        meta.begin_season = caps.get(1).and_then(|m| m.as_str().parse().ok());
        return meta;
    }

    let mut title = stem.clone();
    if let Some(caps) = FIRST_BRACKET_RE.captures(&title) {
        let content = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
        let end = caps.get(0).map(|m| m.end()).unwrap_or(0);
        if BRACKET_DOT_TITLE_RE.is_match(&content) && BRACKET_RESOURCE_RE.is_match(&content) {
            title = format!("{content}{}", &title[end..]);
        } else {
            title = title[end..].to_string();
        }
    }
    title = YEAR_RANGE_RE.replace_all(&title, "$1$2").to_string();
    title = FILE_SIZE_RE.replace_all(&title, "").to_string();
    title = DATE_RE.replace_all(&title, "").to_string();
    title = strip_crc32_checksum(&title);

    let tokens = tokenize(&title);
    let mut parser = Parser {
        tokens: &tokens,
        index: 0,
        meta: MpMeta {
            file_ext: meta.file_ext.clone(),
            original_name: meta.original_name.clone(),
            ..Default::default()
        },
        state: State::default(),
    };
    parser.parse();
    let mut parsed = parser.meta;

    parsed.cn_name = fix_name(parsed.cn_name);
    parsed.en_name = fix_name(parsed.en_name);
    if parsed.part.as_deref() == Some("PART") {
        parsed.part = None;
    }
    parsed.release_group = extract_release_group(&stem);

    if parsed.cn_name.is_none() && parsed.en_name.is_none() {
        let fallback = EXT_TAIL_RE.replace(&stem, "").to_string();
        let fallback = fallback.replace(['_', '.'], " ").trim().to_string();
        if !fallback.is_empty() {
            if contains_chinese(&fallback) {
                parsed.cn_name = Some(fallback);
            } else {
                parsed.en_name = Some(fallback);
            }
        }
    }
    if parsed.begin_episode.is_some() || parsed.begin_season.is_some() {
        parsed.is_tv = true;
    }
    parsed
}

// ---------------------------------------------------------------- 模板渲染

/// 模板变量集合（对应 MoviePilot `TemplateContextBuilder` 暴露的字段子集）。
#[derive(Debug, Clone, Default)]
pub struct TemplateVars {
    pub title: String,
    pub year: String,
    pub part: String,
    pub season: String,
    pub season_seq: String,
    pub season_episode: String,
    pub episode: String,
    pub episode_seq: String,
    pub video_format: String,
    pub video_codec: String,
    pub audio_codec: String,
    pub resource_type: String,
    pub effect: String,
    /// 特效与版本：MoviePilot `MetaInfo.edition` = 来源与流媒体 + 特效。
    pub edition: String,
    pub release_group: String,
    pub file_ext: String,
    pub media_type: String,
    pub tmdbid: String,
    pub imdbid: String,
}

impl TemplateVars {
    fn get(&self, key: &str) -> String {
        match key {
            "title" | "name" | "cn_name" | "en_name" | "temp_title" | "alternative_title" => {
                self.title.clone()
            }
            "year" => self.year.clone(),
            "part" => self.part.clone(),
            "season" => self.season.clone(),
            "season_seq" => self.season_seq.clone(),
            "season_episode" => self.season_episode.clone(),
            "episode" => self.episode.clone(),
            "episode_seq" => self.episode_seq.clone(),
            "videoFormat" | "resource_pix" => self.video_format.clone(),
            "videoCodec" | "video_encode" => self.video_codec.clone(),
            "audioCodec" | "audio_encode" => self.audio_codec.clone(),
            "resourceType" => self.resource_type.clone(),
            "effect" => self.effect.clone(),
            "edition" => self.edition.clone(),
            "releaseGroup" => self.release_group.clone(),
            "fileExt" => self.file_ext.clone(),
            "type" => self.media_type.clone(),
            "tmdbid" => self.tmdbid.clone(),
            "imdbid" => self.imdbid.clone(),
            _ => String::new()
        }
    }
}

static IF_BLOCK_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?s)\{%\s*if\s+([A-Za-z0-9_]+)\s*%\}(.*?)\{%\s*endif\s*%\}").unwrap());
static EXPR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").unwrap());
static STRINGFORMAT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"^([A-Za-z0-9_]+)\s*\|\s*stringformat\s*:\s*["']([^"']*)["']$"#).unwrap());
static OR_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"^([A-Za-z0-9_]+)\s+or\s+['"]([^'"]*)['"]$"#).unwrap());

/// 提取发布组 / 字幕组名称。
///
/// 发布组位于文件名末尾的 `-组名` 或 `@组名` 位置。这里排除两类误判：
/// 组名本身是资源词（片源、特效、编码等），以及短横线前面是片源词
/// （例如 `WEB-DL`、`BLU-RAY`）。
fn extract_release_group(stem: &str) -> Option<String> {
    let caps = RELEASE_GROUP_RE.captures(stem)?;
    let matched = caps.get(0)?;
    let group = caps.get(1)?.as_str().to_string();
    if group.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let is_resource = RESOURCES_TYPE_RE.is_match(&group)
        || VIDEO_ENCODE_RE.is_match(&group)
        || AUDIO_ENCODE_RE.is_match(&group);
    if is_resource {
        return None;
    }
    let head = &stem[..matched.start()];
    let prev = head
        .rsplit(|c: char| c == '.' || c == '-' || c == ' ' || c == '_')
        .next()
        .unwrap_or("");
    if !prev.is_empty() && SOURCE_RE.is_match(prev) {
        return None;
    }
    Some(group)
}

fn eval_expr(vars: &TemplateVars, expr: &str) -> String {
    let expr = expr.trim();
    if let Some(caps) = STRINGFORMAT_RE.captures(expr) {
        let value = vars.get(&caps[1]);
        let fmt = &caps[2];
        return match fmt {
            "02d" => value
                .parse::<i64>()
                .map(|v| format!("{v:02}"))
                .unwrap_or(value),
            _ => value,
        };
    }
    if let Some(caps) = OR_RE.captures(expr) {
        let value = vars.get(&caps[1]);
        return if value.trim().is_empty() {
            caps[2].to_string()
        } else {
            value
        };
    }
    vars.get(expr)
}

/// 渲染 MoviePilot 风格的 Jinja 子集：`{{ var }}`、`{{ var|stringformat:"02d" }}`、
/// `{{ var or 'default' }}`、`{% if var %}…{% endif %}`（支持嵌套）。
pub fn render(template: &str, vars: &TemplateVars) -> String {
    let mut out = template.to_string();
    loop {
        let mut changed = false;
        let replaced = IF_BLOCK_RE
            .replace_all(&out, |caps: &regex::Captures| {
                changed = true;
                let key = &caps[1];
                let body = &caps[2];
                if !vars.get(key).trim().is_empty() {
                    body.to_string()
                } else {
                    String::new()
                }
            })
            .to_string();
        out = replaced;
        if !changed {
            break;
        }
    }
    EXPR_RE
        .replace_all(&out, |caps: &regex::Captures| eval_expr(vars, &caps[1]))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_movie_with_year_and_formats() {
        let meta = parse("阿甘正传.Forrest.Gump.1994.2160p.BluRay.x265.10bit.DTS-HD.MA.5.1-CMCT.mkv");
        assert_eq!(meta.name(), "阿甘正传 Forrest Gump");
        assert_eq!(meta.year.as_deref(), Some("1994"));
        assert_eq!(meta.resource_pix.as_deref(), Some("2160p"));
        assert_eq!(meta.file_ext, ".mkv");
        assert!(!meta.is_tv);
    }

    #[test]
    fn parses_tv_season_episode() {
        let meta = parse("某剧.S01E05.2023.1080p.WEB-DL.H.264.AAC-ADWeb.mkv");
        assert!(meta.is_tv);
        assert_eq!(meta.begin_season, Some(1));
        assert_eq!(meta.begin_episode, Some(5));
        assert_eq!(meta.season_episode(), "S01 E05");
        assert_eq!(meta.season(), "S01");
        assert_eq!(meta.episode(), "E05");
        assert_eq!(meta.resource_type.as_deref(), Some("WEB-DL"));
    }

    #[test]
    fn parses_chinese_episode() {
        let meta = parse("庆余年.第二季.第12集.2160p.WEB-DL.mkv");
        assert!(meta.is_tv);
        assert_eq!(meta.begin_episode, Some(12));
        assert_eq!(meta.name(), "庆余年");
    }

    #[test]
    fn parses_part() {
        let meta = parse("沙丘.2021.PART1.2160p.BluRay.mkv");
        assert_eq!(meta.year.as_deref(), Some("2021"));
        assert_eq!(meta.part.as_deref(), Some("PART1"));
    }

    #[test]
    fn renders_moviepilot_movie_format() {
        let meta = parse("阿甘正传.Forrest.Gump.1994.1080p.BluRay.x264-CMCT.mkv");
        let vars = TemplateVars {
            title: meta.name(),
            year: meta.year.clone().unwrap_or_default(),
            video_format: meta.resource_pix.clone().unwrap_or_default(),
            file_ext: meta.file_ext.clone(),
            ..Default::default()
        };
        let rendered = render(MOVIE_RENAME_FORMAT, &vars);
        assert_eq!(
            rendered,
            "阿甘正传 Forrest Gump (1994)/阿甘正传 Forrest Gump (1994) - 1080p.mkv"
        );
    }

    #[test]
    fn renders_tv_format_without_year() {
        let vars = TemplateVars {
            title: "某剧".to_string(),
            season: "S01".to_string(),
            season_episode: "S01 E05".to_string(),
            episode: "E05".to_string(),
            episode_seq: "5".to_string(),
            file_ext: ".mkv".to_string(),
            ..Default::default()
        };
        let rendered = render(TV_RENAME_FORMAT, &vars);
        assert_eq!(rendered, "某剧/Season S01/某剧 - S01 E05 - 第 5 集.mkv");
    }

    #[test]
    fn converts_chinese_numerals() {
        assert_eq!(cn_to_int("12"), Some(12));
        assert_eq!(cn_to_int("三"), Some(3));
        assert_eq!(cn_to_int("十"), Some(10));
        assert_eq!(cn_to_int("十二"), Some(12));
        assert_eq!(cn_to_int("二十"), Some(20));
        assert_eq!(cn_to_int("一百零二"), Some(102));
        assert_eq!(cn_to_int("两百"), Some(200));
        assert_eq!(cn_to_int("一千零一"), Some(1001));
        assert_eq!(cn_to_int("abc"), None);
    }

    #[test]
    fn parses_chinese_season_marker() {
        let meta = parse("庆余年.第二季.第12集.2160p.WEB-DL.mkv");
        assert_eq!(meta.begin_season, Some(2));
        assert_eq!(meta.begin_episode, Some(12));
        assert!(meta.is_tv);
    }

    #[test]
    fn extracts_release_group_without_extension() {
        let meta = parse("阿甘正传.Forrest.Gump.1994.2160p.BluRay.x265.10bit.DTS-HD.MA.5.1-CMCT.mkv");
        assert_eq!(meta.release_group.as_deref(), Some("CMCT"));
    }

    #[test]
    fn does_not_treat_source_suffix_as_release_group() {
        // `WEB-DL` 结尾时不应把 `DL` 当成发布组。
        let meta = parse("某剧.S01E05.2023.1080p.WEB-DL.H.264.AAC.mkv");
        assert_eq!(meta.release_group, None);
    }
}

//! NFO 与图片清单生成。
//!
//! 对齐 MoviePilot `app/modules/themoviedb/scraper.py`：
//! - `__gen_movie_nfo_file` / `__gen_tv_nfo_file` / `__gen_tv_season_nfo_file` /
//!   `__gen_tv_episode_nfo_file` → 本模块的四个 NFO 生成函数；
//! - `__gen_common_nfo` → [`common_nodes`]；
//! - `get_metadata_img` / `get_season_poster` → [`image_manifest`]。
//!
//! 落盘位置沿用 MoviePilot `app/chain/scraping.py` 的约定：
//! 电影 NFO 与视频同名同目录，剧集根目录 `tvshow.nfo`，季目录 `season.nfo`，
//! 单集 NFO 与视频同名同目录；图片使用 `poster`/`backdrop`/`banner` 等通用名。

use crate::scraper::{EpisodeDetail, MediaInfo, SeasonDetail};

// ---------------------------------------------------------------- XML 构建

/// 最小 XML 文档节点，输出格式对齐 Python `minidom.toprettyxml(indent="  ")`。
#[derive(Clone, Debug, Default)]
pub struct XmlElement {
    name: String,
    attrs: Vec<(String, String)>,
    text: Option<String>,
    cdata: bool,
    children: Vec<XmlElement>,
}

impl XmlElement {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// 设置属性。
    pub fn attr(mut self, key: &str, value: &str) -> Self {
        self.attrs.push((key.to_string(), value.to_string()));
        self
    }

    /// 设置纯文本内容。
    pub fn text(mut self, value: &str) -> Self {
        self.text = Some(value.to_string());
        self.cdata = false;
        self
    }

    /// 设置 CDATA 内容。
    pub fn cdata(mut self, value: &str) -> Self {
        self.text = Some(value.to_string());
        self.cdata = true;
        self
    }

    /// 追加子节点。
    pub fn push(&mut self, child: XmlElement) {
        self.children.push(child);
    }

    /// 追加一个纯文本子节点。
    pub fn add_text(&mut self, name: &str, value: &str) {
        self.children.push(XmlElement::new(name).text(value));
    }

    /// 追加一个 CDATA 子节点。
    pub fn add_cdata(&mut self, name: &str, value: &str) {
        self.children.push(XmlElement::new(name).cdata(value));
    }

    /// 序列化为带缩进的 XML 文档字符串。
    pub fn to_document(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
        self.write(&mut out, 0);
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        let indent = "  ".repeat(depth);
        out.push_str(&indent);
        out.push('<');
        out.push_str(&self.name);
        for (key, value) in &self.attrs {
            out.push(' ');
            out.push_str(key);
            out.push_str("=\"");
            out.push_str(&escape_attr(value));
            out.push('"');
        }
        if self.children.is_empty() && self.text.is_none() {
            out.push_str("/>\n");
            return;
        }
        out.push('>');
        if self.children.is_empty() {
            match &self.text {
                Some(text) if self.cdata => {
                    out.push_str("<![CDATA[");
                    out.push_str(text);
                    out.push_str("]]>");
                }
                Some(text) => out.push_str(&escape_text(text)),
                None => {}
            }
            out.push_str("</");
            out.push_str(&self.name);
            out.push_str(">\n");
            return;
        }
        out.push('\n');
        for child in &self.children {
            child.write(out, depth + 1);
        }
        out.push_str(&indent);
        out.push_str("</");
        out.push_str(&self.name);
        out.push_str(">\n");
    }
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attr(text: &str) -> String {
    escape_text(text).replace('"', "&quot;")
}

// ---------------------------------------------------------------- NFO 生成

/// 生成电影 NFO。
pub fn movie_nfo(info: &MediaInfo) -> String {
    let mut root = XmlElement::new("movie");
    common_nodes(&mut root, info);
    root.add_text("title", &info.title);
    root.add_text("originaltitle", &info.original_title);
    root.add_text("premiered", &info.release_date);
    root.add_text("year", &info.year);
    root.to_document()
}

/// 生成电视剧 NFO。
pub fn tvshow_nfo(info: &MediaInfo) -> String {
    let mut root = XmlElement::new("tvshow");
    common_nodes(&mut root, info);
    root.add_text("title", &info.title);
    root.add_text("originaltitle", &info.original_title);
    root.add_text("premiered", &info.release_date);
    root.add_text("year", &info.year);
    root.add_text("season", "-1");
    root.add_text("episode", "-1");
    root.to_document()
}

/// 生成季 NFO。
pub fn season_nfo(info: &MediaInfo, season: &SeasonDetail) -> String {
    let air_date = if season.air_date.is_empty() {
        &info.release_date
    } else {
        &season.air_date
    };
    let title = if season.name.is_empty() {
        format!("季 {}", season.season_number)
    } else {
        season.name.clone()
    };
    let mut root = XmlElement::new("season");
    root.add_cdata("plot", &season.overview);
    root.add_cdata("outline", &season.overview);
    root.add_text("title", &title);
    root.add_text("premiered", air_date);
    root.add_text("releasedate", air_date);
    root.add_text("year", &year_of(air_date));
    root.add_text("seasonnumber", &season.season_number.to_string());
    root.to_document()
}

/// 生成单集 NFO。
pub fn episode_nfo(season: i64, episode: &EpisodeDetail) -> String {
    let mut root = XmlElement::new("episodedetails");
    // 单集使用自身的 TMDB 标识，否则 Jellyfin/Emby 会用剧集标识覆盖。
    if let Some(id) = episode.id {
        root.push(
            XmlElement::new("uniqueid")
                .attr("type", "tmdb")
                .attr("default", "true")
                .text(&id.to_string()),
        );
        root.add_text("tmdbid", &id.to_string());
    }
    let title = if episode.name.is_empty() {
        format!("第 {} 集", episode.episode_number)
    } else {
        episode.name.clone()
    };
    root.add_text("title", &title);
    root.add_cdata("plot", &episode.overview);
    root.add_cdata("outline", &episode.overview);
    root.add_text("aired", &episode.air_date);
    root.add_text("year", &year_of(&episode.air_date));
    root.add_text("season", &season.to_string());
    root.add_text("episode", &episode.episode_number.to_string());
    root.add_text("rating", &format_rating(episode.vote_average));
    for director in &episode.directors {
        root.push(
            XmlElement::new("director")
                .attr("tmdbid", &director.id.to_string())
                .text(&director.name),
        );
    }
    for actor in &episode.actors {
        let mut node = XmlElement::new("actor");
        node.add_text("name", &actor.name);
        node.add_text("type", "Actor");
        node.add_text("role", &actor.role);
        node.add_text("tmdbid", &actor.id.to_string());
        if let Some(thumb) = &actor.thumb {
            node.add_text("thumb", thumb);
        }
        if let Some(profile) = &actor.profile {
            node.add_text("profile", profile);
        }
        root.push(node);
    }
    root.to_document()
}

/// 电影与剧集共用的节点。
///
/// 对齐 MoviePilot `TmdbScraper.__gen_common_nfo`：存在 IMDb 标识时把它设为默认身份，
/// 否则默认使用 TMDB 标识；时长使用分钟。
fn common_nodes(root: &mut XmlElement, info: &MediaInfo) {
    let tmdb_id = info.tmdb_id.map(|v| v.to_string()).unwrap_or_default();
    root.add_text("tmdbid", &tmdb_id);
    root.push(
        XmlElement::new("uniqueid")
            .attr("type", "tmdb")
            .attr("default", "true")
            .text(&tmdb_id),
    );
    if let Some(tvdb_id) = info.tvdb_id {
        root.add_text("tvdbid", &tvdb_id.to_string());
        root.push(
            XmlElement::new("uniqueid")
                .attr("type", "tvdb")
                .text(&tvdb_id.to_string()),
        );
    }
    if let Some(imdb_id) = &info.imdb_id {
        root.add_text("imdbid", imdb_id);
        root.push(
            XmlElement::new("uniqueid")
                .attr("type", "imdb")
                .attr("default", "true")
                .text(imdb_id),
        );
        // IMDb 优先时 TMDB 不再是默认身份。
        if let Some(node) = root.children.iter_mut().find(|c| {
            c.name == "uniqueid" && c.attrs.iter().any(|(k, v)| k == "type" && v == "tmdb")
        }) {
            node.attrs.retain(|(k, v)| !(k == "default" && v == "true"));
        }
    }
    root.add_cdata("plot", &info.overview);
    root.add_cdata("outline", &info.overview);
    for director in &info.directors {
        root.push(
            XmlElement::new("director")
                .attr("tmdbid", &director.id.to_string())
                .text(&director.name),
        );
    }
    for actor in &info.actors {
        let mut node = XmlElement::new("actor");
        node.add_text("name", &actor.name);
        node.add_text("type", "Actor");
        node.add_text("role", &actor.role);
        node.add_text("tmdbid", &actor.id.to_string());
        if let Some(thumb) = &actor.thumb {
            node.add_text("thumb", thumb);
        }
        if let Some(profile) = &actor.profile {
            node.add_text("profile", profile);
        }
        root.push(node);
    }
    for genre in &info.genres {
        root.add_text("genre", genre);
    }
    root.add_text("rating", &format_rating(info.vote_average));
    if !info.content_rating.is_empty() {
        root.add_text("mpaa", &info.content_rating);
    }
    for company in &info.production_companies {
        root.add_text("studio", company);
    }
    for country in &info.production_countries {
        root.add_text("country", country);
    }
    if info.runtime > 0 {
        root.add_text("runtime", &info.runtime.to_string());
    }
}

fn format_rating(value: f64) -> String {
    if value <= 0.0 {
        "0".to_string()
    } else {
        format!("{value:.1}")
    }
}

fn year_of(date: &str) -> String {
    if date.len() >= 4 && date[..4].chars().all(|c| c.is_ascii_digit()) {
        date[..4].to_string()
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------- 图片清单

/// 图片清单项：目标文件名与下载地址。
#[derive(Clone, Debug, PartialEq)]
pub struct ImageItem {
    /// 落盘文件名，例如 `poster.jpg`。
    pub name: String,
    /// 下载地址。
    pub url: String,
}

/// 主媒体（电影或整剧）的图片清单。
///
/// 对齐 MoviePilot `TmdbScraper.get_metadata_img`：把每个 `*_path` 属性映射成
/// 同名的图片文件（`poster_path` → `poster.jpg`）。
pub fn image_manifest(info: &MediaInfo) -> Vec<ImageItem> {
    let mut items = Vec::new();
    let sources: [(&str, Option<String>); 7] = [
        ("poster", info.poster_path.clone()),
        ("backdrop", info.backdrop_path.clone()),
        ("logo", info.logo_path.clone()),
        ("banner", info.banner_path.clone()),
        ("thumb", info.thumb_path.clone()),
        ("disc", info.disc_path.clone()),
        ("clearart", info.clearart_path.clone()),
    ];
    for (name, path) in sources {
        let Some(url) = path else { continue };
        if url.trim().is_empty() {
            continue;
        }
        items.push(ImageItem {
            name: format!("{name}{}", extension_of(&url)),
            url,
        });
    }
    items
}

/// 季图片清单。
///
/// 对齐 MoviePilot `TmdbScraper.get_season_poster`：季号 0 用
/// `season-specials-poster`，其余补足两位。
pub fn season_image_manifest(season: &SeasonDetail) -> Vec<ImageItem> {
    let Some(url) = season.poster_path.clone() else {
        return Vec::new();
    };
    if url.trim().is_empty() {
        return Vec::new();
    }
    let ext = extension_of(&url);
    let source_name = if season.season_number == 0 {
        format!("season-specials-poster{ext}")
    } else {
        format!("season{:02}-poster{ext}", season.season_number)
    };
    vec![ImageItem {
        name: source_name,
        url,
    }]
}

/// 单集剧照清单。
pub fn episode_image_manifest(episode: &EpisodeDetail) -> Vec<ImageItem> {
    let Some(url) = episode.still_path.clone() else {
        return Vec::new();
    };
    if url.trim().is_empty() {
        return Vec::new();
    }
    vec![ImageItem {
        name: format!("episode-thumb{}", extension_of(&url)),
        url,
    }]
}

/// 从地址里取图片扩展名；无法识别时退回 `.jpg`。
pub fn extension_of(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" => format!(".{ext}"),
        _ => ".jpg".to_string(),
    }
}

// ---------------------------------------------------------------- 落盘规划

/// 刮削目标层级。对齐 MoviePilot `ScrapingTarget`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrapeTarget {
    Movie,
    Tv,
    Season,
    Episode,
}

/// 单个待落盘的文件。
#[derive(Clone, Debug)]
pub struct ScrapeFile {
    /// 绝对路径。
    pub path: String,
    /// NFO 内容；图片项为 `None`。
    pub content: Option<String>,
    /// 图片下载地址；NFO 项为 `None`。
    pub url: Option<String>,
}

/// 各类 NFO 的写入开关。
///
/// 对应 `scraping_config` 里的 `write_tvshow_nfo` / `write_season_nfo` /
/// `write_episode_nfo`；电影 NFO 与视频同级，始终随电影一起生成。
#[derive(Clone, Copy, Debug)]
pub struct NfoOptions {
    pub movie: bool,
    pub tvshow: bool,
    pub season: bool,
    pub episode: bool,
}

impl Default for NfoOptions {
    fn default() -> Self {
        Self {
            movie: true,
            tvshow: true,
            season: true,
            episode: true,
        }
    }
}

/// 按目标层级规划 NFO 与图片的落盘位置。
///
/// 目录约定与 MoviePilot `app/chain/scraping.py` 的
/// `_get_target_fileitem_and_path` 一致：
/// - 电影：NFO 与视频同名同目录，图片用 `poster`/`backdrop` 等通用名；
/// - 剧集根目录：`tvshow.nfo` 与根图片；
/// - 季目录：`season.nfo` 与 `poster` 等季图片；
/// - 单集：NFO 与视频同名同目录，剧照用视频名作为前缀。
pub fn plan_files(
    target: ScrapeTarget,
    info: &MediaInfo,
    dir: &str,
    file_stem: &str,
    season: Option<i64>,
    episode: Option<i64>,
    nfo_opts: NfoOptions,
) -> Vec<ScrapeFile> {
    let mut files = Vec::new();
    let base = dir.trim_end_matches('/');
    match target {
        ScrapeTarget::Movie => {
            if nfo_opts.movie {
                files.push(ScrapeFile {
                    path: format!("{base}/{file_stem}.nfo"),
                    content: Some(movie_nfo(info)),
                    url: None,
                });
            }
            for image in image_manifest(info) {
                files.push(ScrapeFile {
                    path: format!("{base}/{}", image.name),
                    content: None,
                    url: Some(image.url),
                });
            }
        }
        ScrapeTarget::Tv => {
            if nfo_opts.tvshow {
                files.push(ScrapeFile {
                    path: format!("{base}/tvshow.nfo"),
                    content: Some(tvshow_nfo(info)),
                    url: None,
                });
            }
            for image in image_manifest(info) {
                files.push(ScrapeFile {
                    path: format!("{base}/{}", image.name),
                    content: None,
                    url: Some(image.url),
                });
            }
        }
        ScrapeTarget::Season => {
            let number = season.unwrap_or(1);
            let detail = info.season(number);
            if nfo_opts.season {
                files.push(ScrapeFile {
                    path: format!("{base}/season.nfo"),
                    content: Some(match detail {
                        Some(detail) => season_nfo(info, detail),
                        None => fallback_season_nfo(info, number),
                    }),
                    url: None,
                });
            }
            if let Some(detail) = detail {
                for image in season_image_manifest(detail) {
                    // 季目录内统一使用通用图片名，MoviePilot 同样如此。
                    let name = image
                        .name
                        .rsplit_once('-')
                        .map(|(_, rest)| rest.to_string())
                        .unwrap_or(image.name);
                    files.push(ScrapeFile {
                        path: format!("{base}/{name}"),
                        content: None,
                        url: Some(image.url),
                    });
                }
            }
        }
        ScrapeTarget::Episode => {
            let number = episode.unwrap_or(1);
            let detail = info
                .season(season.unwrap_or(1))
                .and_then(|s| s.episodes.iter().find(|e| e.episode_number == number));
            if nfo_opts.episode {
                files.push(ScrapeFile {
                    path: format!("{base}/{file_stem}.nfo"),
                    content: Some(match detail {
                        Some(detail) => episode_nfo(season.unwrap_or(1), detail),
                        None => fallback_episode_nfo(info, number),
                    }),
                    url: None,
                });
            }
            if let Some(detail) = detail {
                for image in episode_image_manifest(detail) {
                    files.push(ScrapeFile {
                        path: format!("{base}/{file_stem}{}", extension_of(&image.url)),
                        content: None,
                        url: Some(image.url),
                    });
                }
            }
        }
    }
    files
}

/// 没有取到季详情时的兜底季 NFO。
fn fallback_season_nfo(info: &MediaInfo, season: i64) -> String {
    let mut root = XmlElement::new("season");
    root.add_cdata("plot", "");
    root.add_cdata("outline", "");
    root.add_text("title", &format!("季 {season}"));
    root.add_text("premiered", &info.release_date);
    root.add_text("releasedate", &info.release_date);
    root.add_text("year", &info.year);
    root.add_text("seasonnumber", &season.to_string());
    root.to_document()
}

/// 没有取到单集详情时的兜底单集 NFO。
fn fallback_episode_nfo(info: &MediaInfo, episode: i64) -> String {
    let mut root = XmlElement::new("episodedetails");
    root.add_text("title", &format!("第 {episode} 集"));
    root.add_cdata("plot", "");
    root.add_cdata("outline", "");
    root.add_text("aired", "");
    root.add_text("year", &info.year);
    root.add_text("season", "1");
    root.add_text("episode", &episode.to_string());
    root.add_text("rating", "0");
    root.to_document()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::{MediaType, Person};

    fn sample_info() -> MediaInfo {
        MediaInfo {
            media_type: Some(MediaType::Movie),
            title: "黑客帝国".to_string(),
            original_title: "The Matrix".to_string(),
            year: "1999".to_string(),
            release_date: "1999-03-31".to_string(),
            overview: "一个关于选择的寓言。".to_string(),
            vote_average: 8.7,
            genres: vec!["动作".to_string(), "科幻".to_string()],
            runtime: 136,
            tmdb_id: Some(603),
            imdb_id: Some("tt0133093".to_string()),
            poster_path: Some("https://image.tmdb.org/t/p/original/poster.jpg".to_string()),
            backdrop_path: Some("https://image.tmdb.org/t/p/original/backdrop.jpg".to_string()),
            directors: vec![Person {
                id: 9339,
                name: "拉里·萨奇".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn movie_nfo_contains_expected_nodes() {
        let doc = movie_nfo(&sample_info());
        assert!(doc.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
        assert!(doc.contains("<title>黑客帝国</title>"));
        assert!(doc.contains("<tmdbid>603</tmdbid>"));
        assert!(doc.contains("type=\"tmdb\""));
        assert!(doc.contains("type=\"imdb\""));
        assert!(doc.contains("<year>1999</year>"));
        assert!(doc.contains("<![CDATA[一个关于选择的寓言。]]>"));
        assert!(doc.contains("<runtime>136</runtime>"));
    }

    #[test]
    fn image_manifest_maps_paths_to_filenames() {
        let items = image_manifest(&sample_info());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "poster.jpg");
        assert_eq!(items[1].name, "backdrop.jpg");
    }

    #[test]
    fn extension_of_falls_back_to_jpg() {
        assert_eq!(extension_of("https://x/y/a.png"), ".png");
        assert_eq!(extension_of("https://x/y/a.webp?v=1"), ".webp");
        assert_eq!(extension_of("https://x/y/noext"), ".jpg");
    }

    #[test]
    fn plan_files_places_movie_nfo_next_to_video() {
        let files = plan_files(
            ScrapeTarget::Movie,
            &sample_info(),
            "/media/黑客帝国 (1999)",
            "黑客帝国 (1999)",
            None,
            None,
            NfoOptions::default(),
        );
        assert_eq!(files[0].path, "/media/黑客帝国 (1999)/黑客帝国 (1999).nfo");
        assert!(files[0].content.is_some());
        assert_eq!(files[1].path, "/media/黑客帝国 (1999)/poster.jpg");
        assert!(files[1].url.is_some());
    }

    #[test]
    fn plan_files_places_tvshow_nfo_at_root() {
        let mut info = sample_info();
        info.media_type = Some(MediaType::Tv);
        let files = plan_files(
            ScrapeTarget::Tv,
            &info,
            "/media/剧集",
            "",
            None,
            None,
            NfoOptions::default(),
        );
        assert_eq!(files[0].path, "/media/剧集/tvshow.nfo");
        assert!(files[0].content.as_deref().unwrap_or("").contains("<tvshow>"));
    }

    #[test]
    fn plan_files_respects_nfo_switches() {
        let mut info = sample_info();
        info.media_type = Some(MediaType::Tv);
        let opts = NfoOptions {
            movie: true,
            tvshow: false,
            season: true,
            episode: false,
        };
        let files = plan_files(ScrapeTarget::Tv, &info, "/media/剧集", "", None, None, opts);
        assert!(files.iter().all(|f| !f.path.ends_with("tvshow.nfo")));
    }
}

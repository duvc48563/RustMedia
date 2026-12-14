//! 封面绘制内核：不依赖外部命令，也不依赖系统字体配置。
//!
//! 合成思路对齐 MoviePilot 的封面风格：底图（横向海报或纯色渐变）+ 斜向
//! 排列的竖版海报条 + 中英文标题叠加。所有绘制都是逐像素完成，所以容器里
//! 不需要 ImageMagick、ffmpeg 或 fontconfig。

use std::path::{Path, PathBuf};

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use image::{DynamicImage, ImageBuffer, Rgba, RgbaImage};

use super::fonts;

/// 渐变色停靠点。
#[derive(Clone, Copy, Debug)]
pub struct Stop {
    pub at: f32,
    pub color: [u8; 4],
}

/// 解析 `linear-gradient(135deg, #081750 0%, #3f5ecc 100%)`。
///
/// 只用到颜色和色标；角度按 135°（左上 → 右下）理解，其余角度同样
/// 按对角线插值，足够贴合前端的配色语义。
pub fn parse_gradient(raw: &str) -> Vec<Stop> {
    let lower = raw.to_ascii_lowercase();
    let inner = if let Some(i) = lower.find('(') {
        let tail = &raw[i + 1..];
        tail.strip_suffix(')').unwrap_or(tail)
    } else {
        raw
    };
    let mut stops = Vec::new();
    for part in inner.split(',') {
        let part = part.trim();
        if part.is_empty() || part.contains("deg") {
            continue;
        }
        let mut color = None;
        let mut at = None;
        for token in part.split_whitespace() {
            let t = token.trim();
            if let Some(hex) = t.strip_prefix('#') {
                color = parse_hex(hex);
            } else if let Some(pct) = t.strip_suffix('%') {
                at = pct.parse::<f32>().ok().map(|v| v / 100.0);
            } else if t.starts_with("rgb") {
                color = parse_rgb(t);
            }
        }
        if let Some(color) = color {
            stops.push(Stop {
                at: at.unwrap_or(f32::NAN),
                color,
            });
        }
    }
    if stops.is_empty() {
        return vec![
            Stop { at: 0.0, color: [8, 23, 80, 255] },
            Stop { at: 1.0, color: [63, 94, 204, 255] },
        ];
    }
    // 没写百分比的按等距分布。
    let n = stops.len();
    for (i, stop) in stops.iter_mut().enumerate() {
        if stop.at.is_nan() {
            stop.at = if n == 1 { 0.0 } else { i as f32 / (n - 1) as f32 };
        }
    }
    stops.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    stops
}

fn parse_hex(hex: &str) -> Option<[u8; 4]> {
    let h = hex.trim();
    let (r, g, b, a) = match h.len() {
        3 => {
            let v = u16::from_str_radix(h, 16).ok()?;
            (
                (((v >> 8) & 0xf) * 17) as u8,
                (((v >> 4) & 0xf) * 17) as u8,
                ((v & 0xf) * 17) as u8,
                255,
            )
        }
        6 => (
            u8::from_str_radix(&h[0..2], 16).ok()?,
            u8::from_str_radix(&h[2..4], 16).ok()?,
            u8::from_str_radix(&h[4..6], 16).ok()?,
            255,
        ),
        8 => (
            u8::from_str_radix(&h[0..2], 16).ok()?,
            u8::from_str_radix(&h[2..4], 16).ok()?,
            u8::from_str_radix(&h[4..6], 16).ok()?,
            u8::from_str_radix(&h[6..8], 16).ok()?,
        ),
        _ => return None,
    };
    Some([r, g, b, a])
}

fn parse_rgb(raw: &str) -> Option<[u8; 4]> {
    let inner = raw.split('(').nth(1)?.split(')').next()?;
    let parts: Vec<f32> = inner
        .split([',', ' ', '/'])
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let a = if parts.len() > 3 {
        if inner.contains('%') {
            (parts[3] / 100.0 * 255.0) as u8
        } else {
            (parts[3] * 255.0) as u8
        }
    } else {
        255
    };
    Some([parts[0] as u8, parts[1] as u8, parts[2] as u8, a])
}

fn gradient_at(stops: &[Stop], t: f32) -> [u8; 4] {
    if stops.is_empty() {
        return [0, 0, 0, 255];
    }
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].at {
        return stops[0].color;
    }
    for pair in stops.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if t <= b.at {
            let span = (b.at - a.at).max(1e-6);
            let k = (t - a.at) / span;
            return [
                lerp(a.color[0], b.color[0], k),
                lerp(a.color[1], b.color[1], k),
                lerp(a.color[2], b.color[2], k),
                lerp(a.color[3], b.color[3], k),
            ];
        }
    }
    stops[stops.len() - 1].color
}

fn lerp(a: u8, b: u8, k: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * k.clamp(0.0, 1.0)).round() as u8
}

/// 绘制对角线渐变底。
pub fn gradient_canvas(width: u32, height: u32, gradient: &[Stop]) -> RgbaImage {
    let mut img: RgbaImage = ImageBuffer::new(width, height);
    let denom = (width as f32 + height as f32).max(1.0);
    for y in 0..height {
        for x in 0..width {
            let t = (x as f32 + y as f32) / denom;
            let c = gradient_at(gradient, t);
            img.put_pixel(x, y, Rgba(c));
        }
    }
    img
}

/// 读取任意支持的图片，失败时返回 `None`。
pub fn load_image(path: &Path) -> Option<DynamicImage> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()
}

/// 等比裁剪缩放到目标尺寸（cover 语义）。
pub fn fit_cover(src: &DynamicImage, w: u32, h: u32) -> RgbaImage {
    let (sw, sh) = (src.width().max(1), src.height().max(1));
    let scale = (w as f32 / sw as f32).max(h as f32 / sh as f32);
    let nw = (sw as f32 * scale).round().max(1.0) as u32;
    let nh = (sh as f32 * scale).round().max(1.0) as u32;
    let resized = src.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    let ox = (nw.saturating_sub(w)) / 2;
    let oy = (nh.saturating_sub(h)) / 2;
    image::imageops::crop_imm(&resized, ox, oy, w, h).to_image()
}

/// 圆角矩形蒙版（用于海报切圆角）。
pub fn round_corners(img: &mut RgbaImage, radius: u32) {
    if radius == 0 {
        return;
    }
    let (w, h) = (img.width(), img.height());
    let r = radius.min(w / 2).min(h / 2) as i64;
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            let cx = if x < r { r - x } else if x >= w as i64 - r { x - (w as i64 - r - 1) } else { 0 };
            let cy = if y < r { r - y } else if y >= h as i64 - r { y - (h as i64 - r - 1) } else { 0 };
            if cx == 0 && cy == 0 {
                continue;
            }
            let inside = (cx * cx + cy * cy) <= r * r;
            if !inside {
                let p = img.get_pixel_mut(x as u32, y as u32);
                p.0[3] = 0;
            }
        }
    }
}

fn blend(dst: &mut RgbaImage, src: &RgbaImage, ox: i32, oy: i32, opacity: f32) {
    let (w, h) = (dst.width() as i32, dst.height() as i32);
    for sy in 0..src.height() as i32 {
        let dy = oy + sy;
        if dy < 0 || dy >= h {
            continue;
        }
        for sx in 0..src.width() as i32 {
            let dx = ox + sx;
            if dx < 0 || dx >= w {
                continue;
            }
            let s = src.get_pixel(sx as u32, sy as u32).0;
            let a = (s[3] as f32 / 255.0) * opacity.clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let d = dst.get_pixel_mut(dx as u32, dy as u32);
            for c in 0..3 {
                d.0[c] = (s[c] as f32 * a + d.0[c] as f32 * (1.0 - a)).round() as u8;
            }
            d.0[3] = 255;
        }
    }
}

/// 渐变文字填充：由上到下取渐变色。
pub fn fill_text_gradient(img: &mut RgbaImage, top: u32, bottom: u32, stops: &[Stop]) {
    let h = img.height();
    for y in 0..h {
        let t = if bottom <= top {
            0.0
        } else {
            (y as f32 / (bottom - top) as f32).clamp(0.0, 1.0)
        };
        let c = gradient_at(stops, t);
        for x in 0..img.width() {
            let p = img.get_pixel_mut(x, y);
            if p.0[3] == 0 {
                continue;
            }
            p.0[0] = c[0];
            p.0[1] = c[1];
            p.0[2] = c[2];
        }
    }
}

/// 文字排版结果：栅格化后的图层 + 包围盒。
pub struct TextLayer {
    pub image: RgbaImage,
    pub left: i32,
    pub top: i32,
}

/// 把一行文字栅格化成透明图层。
pub fn rasterize_line(font: &FontArc, text: &str, size: f32, letter_spacing: f32) -> Option<TextLayer> {
    if text.trim().is_empty() {
        return None;
    }
    let scale = PxScale::from(size.max(1.0));
    let metrics = font.as_scaled(scale);
    let ascent = metrics.ascent();
    let descent = metrics.descent();
    let line_height = (ascent - descent).max(1.0).ceil() as u32;
    let mut glyphs = Vec::new();
    let mut caret = 0.0f32;
    for ch in text.chars() {
        if ch == ' ' {
            caret += metrics.h_advance(font.glyph_id(' ')) + letter_spacing;
            continue;
        }
        let gid = font.glyph_id(ch);
        let advance = metrics.h_advance(gid);
        glyphs.push((font.glyph_id(ch).with_scale_and_position(scale, ab_glyph::point(caret, ascent)), advance));
        caret += advance + letter_spacing;
    }
    let width = caret.ceil().max(1.0) as u32 + 2;
    let height = line_height + 2;
    let mut layer: RgbaImage = ImageBuffer::from_pixel(width, height, Rgba([255, 255, 255, 0]));
    for (glyph, _) in glyphs {
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, coverage| {
                let x = bounds.min.x as i32 + gx as i32;
                let y = bounds.min.y as i32 + gy as i32;
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    return;
                }
                let a = (coverage * 255.0).round().clamp(0.0, 255.0) as u8;
                let p = layer.get_pixel_mut(x as u32, y as u32);
                if a > p.0[3] {
                    p.0 = [255, 255, 255, a];
                }
            });
        }
    }
    Some(TextLayer {
        image: layer,
        left: 0,
        top: 0,
    })
}

/// 在画布上居中/左对齐贴一行文字。
pub struct TextOptions {
    pub size: f32,
    pub color: [u8; 4],
    pub gradient: Option<Vec<Stop>>,
    pub letter_spacing: f32,
    pub max_width: Option<u32>,
}

/// 计算文字行宽。
pub fn measure(font: &FontArc, text: &str, size: f32, letter_spacing: f32) -> f32 {
    let scale = PxScale::from(size.max(1.0));
    let metrics = font.as_scaled(scale);
    text.chars()
        .map(|c| metrics.h_advance(font.glyph_id(c)) + letter_spacing)
        .sum::<f32>()
}

/// 铺一行文字，(x, y) 为左上角。
pub fn draw_line(img: &mut RgbaImage, font: &FontArc, text: &str, x: i32, y: i32, opts: &TextOptions) {
    if let Some(layer) = rasterize_line(font, text, opts.size, opts.letter_spacing) {
        let mut layer = layer.image;
        if let Some(stops) = &opts.gradient {
            let top = y.max(0) as u32;
            let bottom = (y + layer.height() as i32).max(0) as u32;
            fill_text_gradient(&mut layer, top.saturating_sub(top), bottom.saturating_sub(top), stops);
        } else {
            for p in layer.pixels_mut() {
                if p.0[3] > 0 {
                    p.0[0] = opts.color[0];
                    p.0[1] = opts.color[1];
                    p.0[2] = opts.color[2];
                    p.0[3] = (p.0[3] as f32 * opts.color[3] as f32 / 255.0) as u8;
                }
            }
        }
        blend(img, &layer, x, y, 1.0);
    }
}

/// 让长标题按宽度自动缩小字号。
pub fn fit_size(font: &FontArc, text: &str, size: f32, max_width: u32, spacing: f32) -> f32 {
    let mut s = size;
    while s > 8.0 && measure(font, text, s, spacing) > max_width as f32 {
        s -= 1.0;
    }
    s
}

/// 合成主函数：斜向海报轮播风格。
///
/// - `posters`：竖版海报（已按顺序）；
/// - `background`：可选横版背景图；
/// - `bg_gradient` / `font_gradient`：纯色或渐变；
/// - `title_cn` / `title_en`：中英文标题。
pub struct CoverSpec {
    pub width: u32,
    pub height: u32,
    pub posters: Vec<PathBuf>,
    pub background: Option<PathBuf>,
    pub bg_gradient: Vec<Stop>,
    pub font_gradient: Option<Vec<Stop>>,
    pub font_color: Option<[u8; 4]>,
    pub title_cn: String,
    pub title_en: String,
    pub cn_font_size: f32,
    pub en_font_size: f32,
    pub cn_font: Option<String>,
    pub en_font: Option<String>,
    pub template: String,
}

pub fn compose(spec: &CoverSpec) -> Result<RgbaImage, String> {
    let (w, h) = (spec.width.max(320), spec.height.max(180));
    let spotlight = spec.template.contains("spotlight");
    let mut base = match spec.background.as_deref().and_then(load_image) {
        Some(bg) => {
            let mut canvas = fit_cover(&bg, w, h);
            // 压暗一点，保证标题可读。
            for p in canvas.pixels_mut() {
                for c in 0..3 {
                    p.0[c] = (p.0[c] as f32 * 0.72) as u8;
                }
            }
            canvas
        }
        None => gradient_canvas(w, h, &spec.bg_gradient),
    };

    // 没有指定背景、海报又只有 1–2 张时，用第一张海报做高斯近似模糊的
    // 满屏底图，否则画布中间一小块、四周大片空白。
    if spec.background.is_none() && (spec.posters.len() <= 2 || spotlight) {
        if let Some(first) = spec.posters.first().and_then(|p| load_image(p)) {
            let mut backdrop = fit_cover(&first, w, h);
            // 盒式模糊的廉价近似：反复「缩小 → 放大」，每轮约 2^n 像素的
            // 平滑半径，三轮后接近 100px 高斯模糊，够把海报糊成底色。
            for (div, filter) in [
                (32u32, image::imageops::FilterType::Triangle),
                (16, image::imageops::FilterType::Triangle),
                (8, image::imageops::FilterType::Triangle),
            ] {
                let (sw, sh) = ((w / div).max(6), (h / div).max(4));
                let small = image::imageops::resize(&backdrop, sw, sh, filter);
                backdrop =
                    image::imageops::resize(&small, w, h, image::imageops::FilterType::Triangle);
            }
            // 压暗 + 降低对比，让前景海报和标题仍然是视觉焦点。
            for p in backdrop.pixels_mut() {
                for c in 0..3 {
                    let v = p.0[c] as f32 * 0.32 + 18.0;
                    p.0[c] = v.min(255.0) as u8;
                }
                p.0[3] = 255;
            }
            blend(&mut base, &backdrop, 0, 0, 1.0);
        }
    }

    // 巨幕聚光只展示一张海报，其余模板用全部素材。
    let wanted = if spotlight {
        spec.posters.len().min(1)
    } else {
        spec.posters.len()
    };
    // 海报尺寸随数量自适应：只有 1–3 张时放大，避免画布中间一小块、四周全空；
    // 同时受画布宽度约束，保证整排在 16:9 里留得住边距。
    let poster_height_ratio = match wanted {
        0 | 1 => if spotlight { 0.66 } else { 0.58 },
        2 => 0.52,
        3 => 0.52,
        _ => 0.44,
    };
    let n_cols = wanted.max(1) as f32;
    let band_w = w as f32 * 0.86;
    // 高度受三件事约束：数量决定的观感比例、整排能放进画布宽度的上限、
    // 以及「顶部 10% + 海报带 62% + 下方标题」 的竖向预算。
    let max_h_by_count = h as f32 * poster_height_ratio;
    let max_h_by_width = (band_w / n_cols) * 1.5;
    let max_h_by_vertical = h as f32 * if spotlight { 0.68 } else { 0.62 };
    let poster_h = max_h_by_count
        .min(max_h_by_width)
        .min(max_h_by_vertical)
        .round()
        .max(120.0) as u32;
    let poster_w = ((poster_h as f32 / 1.5).round() as u32).max(80);
    let poster_h = (poster_w as f32 * 1.5).round() as u32;
    let scale_h = h as f32 / 1080.0;
    let mut tiles: Vec<RgbaImage> = Vec::new();
    for path in spec.posters.iter().take(wanted.max(1)) {
        if let Some(src) = load_image(path) {
            let mut tile = fit_cover(&src, poster_w, poster_h);
            round_corners(&mut tile, (poster_w as f32 * 0.045) as u32);
            tiles.push(tile);
        }
    }
    if tiles.is_empty() {
        // 没有可用海报时退化为渐变 + 标题，仍然产出可用的封面。
        tiles.push({
            let mut t: RgbaImage = ImageBuffer::from_pixel(poster_w, poster_h, Rgba([40, 44, 60, 255]));
            round_corners(&mut t, 8);
            t
        });
    }

    // `gallery` / `diagonal_carousel` 是阶梯斜排；`strip` / `film_strip` 水平平铺；
    // `spotlight` / `spotlight_rail` 居中单张巨幕。
    let diagonal = matches!(
        spec.template.as_str(),
        "gallery" | "diagonal_carousel" | "diagonal" | ""
    );

    let n = tiles.len();
    // 拼贴模板（strip）把海报横向排成一条胶片带，略微重叠形成层次；
    // 其余模板整齐留缝。
    let strip = spec.template.contains("strip");
    let gap = if strip {
        -(poster_w as f32 * 0.06) as i32
    } else {
        (14.0 * scale_h).round() as i32
    };
    let total_w = n as i32 * poster_w as i32 + (n as i32 - 1) * gap;
    let start_x = (w as i32 - total_w) / 2;
    // 海报带顶部留 8% 的呼吸空间，标题落在海报带下方。
    let band_top = (h as f32 * 0.10) as i32;
    let step = if diagonal { ((h as f32 * 0.028) as i32).max(6) } else { 0 };
    for (i, tile) in tiles.iter().enumerate() {
        let x = start_x + i as i32 * (poster_w as i32 + gap);
        let y = band_top + (i as i32 * step) / 2;
        if diagonal && i == n / 2 && n >= 3 {
            // 中间海报略放大，形成焦点。
            let big_w = (poster_w as f32 * 1.10) as u32;
            let big_h = (poster_h as f32 * 1.10) as u32;
            let scaled = image::imageops::resize(tile, big_w, big_h, image::imageops::FilterType::Lanczos3);
            let mut scaled = scaled;
            round_corners(&mut scaled, (poster_w as f32 * 0.05) as u32);
            blend(
                &mut base,
                &scaled,
                x - (big_w as i32 - poster_w as i32) / 2,
                y - (big_h as i32 - poster_h as i32) / 2,
                1.0,
            );
        } else {
            blend(&mut base, tile, x, y, 1.0);
        }
    }

    // 底部渐变压暗，给标题留出对比度。
    let shade_top = h as f32 * 0.52;
    for y in shade_top as u32..h {
        let k = (y as f32 - shade_top) / (h as f32 - shade_top).max(1.0);
        let alpha = (k * 0.85).min(0.85);
        for x in 0..w {
            let p = base.get_pixel_mut(x, y);
            for c in 0..3 {
                p.0[c] = (p.0[c] as f32 * (1.0 - alpha * 0.75)).round() as u8;
            }
        }
    }

    let cn_font = fonts::resolve(spec.cn_font.as_deref(), true);
    let en_font = fonts::resolve(spec.en_font.as_deref(), false);

    let band_bottom = band_top + poster_h as i32 + (n as i32 * step) / 2;
    let mut cy = (band_bottom + (h as f32 * 0.055) as i32).min(h as i32 - (h as f32 * 0.22) as i32);
    if let Some(font) = &cn_font {
        if !spec.title_cn.trim().is_empty() {
            let size = fit_size(font, &spec.title_cn, spec.cn_font_size.max(10.0) * h as f32 / 1080.0, (w as f32 * 0.82) as u32, 2.0);
            let tw = measure(font, &spec.title_cn, size, 2.0) as i32;
            let x = (w as i32 - tw) / 2;
            draw_line(
                &mut base,
                font,
                &spec.title_cn,
                x,
                cy,
                &TextOptions {
                    size,
                    color: spec.font_color.unwrap_or([255, 255, 255, 235]),
                    gradient: spec.font_gradient.clone(),
                    letter_spacing: 2.0,
                    max_width: None,
                },
            );
            cy += (size * 1.35) as i32;
        }
    }
    if let Some(font) = &en_font {
        if !spec.title_en.trim().is_empty() {
            let size = fit_size(font, &spec.title_en, spec.en_font_size.max(8.0) * h as f32 / 1080.0, (w as f32 * 0.9) as u32, 6.0);
            let tw = measure(font, &spec.title_en, size, 6.0) as i32;
            let x = (w as i32 - tw) / 2;
            draw_line(
                &mut base,
                font,
                &spec.title_en,
                x,
                cy,
                &TextOptions {
                    size,
                    color: [255, 255, 255, 190],
                    gradient: None,
                    letter_spacing: 6.0,
                    max_width: None,
                },
            );
        }
    }
    Ok(base)
}

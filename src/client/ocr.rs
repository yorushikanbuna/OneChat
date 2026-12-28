use super::*;
use super::uia::is_timestamp_like;

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn is_cjk_or_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '！'
            | '？'
            | '：'
            | '；'
            | '（'
            | '）'
            | '【'
            | '】'
            | '「'
            | '」'
            | '、'
            | '·'
            | '…'
            | '['
            | ']'
            | '('
            | ')'
            | '.'
            | ','
            | '!'
            | '?'
            | ':'
            | ';'
    ) || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{3000}'..='\u{303F}').contains(&c)
        || ('\u{FF00}'..='\u{FFEF}').contains(&c)
}

fn is_closing_punct(c: char) -> bool {
    matches!(c, ']' | ')' | '】' | '）' | '」' | '，' | '。' | '！' | '？' | '：' | '；' | ':' | ';')
}

fn join_cjk_words(words: &[&str]) -> String {
    let mut out = String::new();
    for raw in words {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        if let (Some(prev), Some(next)) = (out.chars().last(), tok.chars().next()) {
            if is_ascii_word_char(prev) && is_ascii_word_char(next) {
                out.push(' ');
            } else if prev == ']' && !is_closing_punct(next) && (!is_cjk_or_punct(next) || ('\u{4E00}'..='\u{9FFF}').contains(&next)) {
                out.push(' ');
            }
        }
        out.push_str(tok);
    }
    out
}

fn normalize_ocr_timestamp(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == '：' {
            out.push(':');
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_hhmm_digits(s: &str) -> bool {
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let hh = s[0..2].parse::<u32>().unwrap_or(99);
    let mm = s[2..4].parse::<u32>().unwrap_or(99);
    hh <= 23 && mm <= 59
}

fn is_ocr_timestamp(raw: &str, start_x: f32, crop_w_px: f32) -> bool {
    let norm = normalize_ocr_timestamp(raw);
    if is_timestamp_like(&norm) {
        return true;
    }
    if start_x >= crop_w_px * 0.55 {
        for prefix in [
            "昨天", "前天", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日",
            "星期天", "周一", "周二", "周三", "周四", "周五", "周六", "周日", "周天",
        ] {
            if let Some(rest) = norm.strip_prefix(prefix) {
                if is_hhmm_digits(rest) {
                    return true;
                }
            }
        }
    }
    start_x >= crop_w_px * 0.65 && is_hhmm_digits(&norm)
}

fn is_mute_icon_artifact(tok: &str, x: f32, crop_w_px: f32) -> bool {
    if x < crop_w_px * 0.85 {
        return false;
    }
    let t = tok.trim();
    let mut chars = t.chars();
    let Some(ch) = chars.next() else {
        return true;
    };
    chars.next().is_none()
        && !ch.is_alphanumeric()
        && !('\u{4E00}'..='\u{9FFF}').contains(&ch)
        && !('\u{3400}'..='\u{4DBF}').contains(&ch)
}

fn cluster_ocr_words_into_lines(
    mut words: Vec<(String, f32, f32, f32, f32)>,
    crop_h_px: f32,
) -> Vec<Vec<(String, f32, f32)>> {
    if words.is_empty() {
        return Vec::new();
    }
    let tol = (crop_h_px * 0.22).max(6.0);
    words.sort_by(|a, b| {
        let ay = a.2 + a.4 * 0.5;
        let by = b.2 + b.4 * 0.5;
        ay.partial_cmp(&by).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut groups: Vec<(f32, Vec<(String, f32, f32)>)> = Vec::new();
    for (text, x, y, w, h) in words {
        let cy = y + h * 0.5;
        if let Some((center, row)) = groups.iter_mut().find(|(c, _)| (cy - *c).abs() <= tol) {
            let n = row.len() as f32;
            *center = (*center * n + cy) / (n + 1.0);
            row.push((text, x, w));
        } else {
            groups.push((cy, vec![(text, x, w)]));
        }
    }
    groups.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    groups
        .into_iter()
        .map(|(_, mut row)| {
            row.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            row
        })
        .collect()
}

pub(crate) fn parse_wechat_ocr_row(
    lines: &[Vec<(String, f32, f32)>],
    crop_w_px: f32,
) -> Option<UnreadPreview> {
    let top_line = lines.first()?;
    let mut top_words: Vec<(&str, f32)> = top_line
        .iter()
        .map(|(t, x, _)| (t.as_str(), *x))
        .filter(|(t, _)| !t.trim().is_empty())
        .collect();
    if top_words.is_empty() {
        return None;
    }
    top_words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut cut = top_words.len();
    for k in 0..top_words.len() {
        if top_words[k].1 >= crop_w_px * 0.50 {
            let suffix: String = top_words[k..].iter().map(|(t, _)| *t).collect();
            if is_ocr_timestamp(&suffix, top_words[k].1, crop_w_px) {
                cut = k;
                break;
            }
        }
    }
    let sender_tokens: Vec<&str> = top_words[..cut].iter().map(|(t, _)| *t).collect();
    let sender = join_cjk_words(&sender_tokens);
    let sender_norm = normalize_ocr_timestamp(&sender);
    if sender.trim().is_empty() || is_timestamp_like(&sender_norm) {
        return None;
    }
    let snippet = if lines.len() >= 2 {
        let mut bot_tokens: Vec<&str> = Vec::new();
        for line in lines.iter().skip(1) {
            let mut sorted: Vec<(&str, f32)> = line
                .iter()
                .map(|(t, x, _)| (t.as_str(), *x))
                .collect();
            sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            for (tok, x) in sorted {
                if !is_mute_icon_artifact(tok, x, crop_w_px) {
                    bot_tokens.push(tok);
                }
            }
        }
        join_cjk_words(&bot_tokens)
    } else {
        String::new()
    };
    Some(UnreadPreview { sender, snippet })
}

fn median_u8(mut vals: Vec<u8>) -> u8 {
    if vals.is_empty() {
        return 255;
    }
    vals.sort_unstable();
    vals[vals.len() / 2]
}

fn preprocess_row_for_ocr(
    pixels: &[u32],
    w: usize,
    h: usize,
    scale: usize,
) -> (Vec<u8>, usize, usize) {
    let scale = scale.max(1);
    if w == 0 || h == 0 || pixels.len() < w * h {
        return (Vec::new(), 0, 0);
    }
    let mut rs = Vec::with_capacity(w * 2 + h * 4);
    let mut gs = Vec::with_capacity(w * 2 + h * 4);
    let mut bs = Vec::with_capacity(w * 2 + h * 4);
    for x in 0..w {
        for y in [0, h - 1] {
            let [b, g, r, _] = pixels[y * w + x].to_le_bytes();
            rs.push(r);
            gs.push(g);
            bs.push(b);
        }
    }
    let right_x0 = w.saturating_sub(4);
    for y in 0..h {
        for x in right_x0..w {
            let [b, g, r, _] = pixels[y * w + x].to_le_bytes();
            rs.push(r);
            gs.push(g);
            bs.push(b);
        }
    }
    let (bg_r, bg_g, bg_b) = (median_u8(rs), median_u8(gs), median_u8(bs));
    let mut gray = vec![255u8; w * h];
    for (i, &px) in pixels[..w * h].iter().enumerate() {
        let [b, g, r, _] = px.to_le_bytes();
        let dist = r.abs_diff(bg_r).max(g.abs_diff(bg_g)).max(b.abs_diff(bg_b)) as f32;
        let dark = ((dist - 12.0) * 2.2).clamp(0.0, 255.0);
        gray[i] = (255.0 - dark).round() as u8;
    }
    let uw = w * scale;
    let uh = h * scale;
    let mut out = vec![255u8; uw * uh * 4];
    for ty in 0..uh {
        let sy = ((ty as f32 + 0.5) / scale as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(h - 1);
        let fy = sy - y0 as f32;
        for tx in 0..uw {
            let sx = ((tx as f32 + 0.5) / scale as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(w - 1);
            let fx = sx - x0 as f32;
            let v00 = gray[y0 * w + x0] as f32;
            let v10 = gray[y0 * w + x1] as f32;
            let v01 = gray[y1 * w + x0] as f32;
            let v11 = gray[y1 * w + x1] as f32;
            let top = v00 * (1.0 - fx) + v10 * fx;
            let bot = v01 * (1.0 - fx) + v11 * fx;
            let v = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            let idx = (ty * uw + tx) * 4;
            out[idx] = v;
            out[idx + 1] = v;
            out[idx + 2] = v;
            out[idx + 3] = 255;
        }
    }
    (out, uw, uh)
}

unsafe fn run_ocr_bgra(
    engine: &mut Option<windows::Media::Ocr::OcrEngine>,
    bgra: &[u8],
    w: i32,
    h: i32,
) -> Option<Vec<Vec<(String, f32, f32)>>> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    if bgra.is_empty() || w <= 0 || h <= 0 {
        return None;
    }
    if engine.is_none() {
        let zh = Language::CreateLanguage(&windows::core::HSTRING::from("zh-Hans-CN"))
            .ok()
            .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok());
        *engine = zh.or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok());
    }
    let eng = engine.as_ref()?;
    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(bgra).ok()?;
    let buffer = writer.DetachBuffer().ok()?;
    let bitmap =
        SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w, h).ok()?;
    let res = eng.RecognizeAsync(&bitmap).ok()?.join().ok()?;
    let lines = res.Lines().ok()?;
    let mut words = Vec::new();
    for line in lines {
        let Ok(line_words) = line.Words() else {
            continue;
        };
        for wd in line_words {
            let (Ok(text), Ok(rect)) = (wd.Text(), wd.BoundingRect()) else {
                continue;
            };
            let s = text.to_string();
            if !s.trim().is_empty() {
                words.push((s, rect.X, rect.Y, rect.Width, rect.Height));
            }
        }
    }
    Some(cluster_ocr_words_into_lines(words, h as f32))
}

pub(super) unsafe fn probe_wechat_preview_visual(
    hwnd: HWND,
    templates: &mut Option<badge::Templates>,
    ocr_engine: &mut Option<windows::Media::Ocr::OcrEngine>,
) -> Option<UnreadPreview> {
    let tmpl = templates.get_or_insert_with(|| badge::Templates::build());
    let cap = badge::capture_wechat_first_unread_row(hwnd, tmpl)?;
    let scale = if cap.dpi < 144 { 3 } else { 2 };
    let (bgra, uw, uh) = preprocess_row_for_ocr(&cap.pixels, cap.width, cap.height, scale);
    let lines = run_ocr_bgra(ocr_engine, &bgra, uw as i32, uh as i32)?;
    super::parse_wechat_ocr_row(&lines, uw as f32)
}

#[test]
fn wechat_ocr_row_parser_handles_cjk_timestamps_and_split_lines() {
    // 1) 同行 CJK 分词 + 全角冒号时间戳剥离 + 第二行摘要
    let lines = vec![
        vec![
            ("谢".into(), 12.0, 20.0),
            ("雨".into(), 36.0, 20.0),
            ("菲".into(), 60.0, 20.0),
            ("昨".into(), 260.0, 18.0),
            ("天".into(), 280.0, 18.0),
            ("23".into(), 304.0, 24.0),
            ("：".into(), 328.0, 10.0),
            ("34".into(), 338.0, 24.0),
        ],
        vec![
            ("[".into(), 12.0, 8.0),
            ("链".into(), 22.0, 18.0),
            ("接".into(), 40.0, 18.0),
            ("]".into(), 58.0, 8.0),
            ("夺".into(), 68.0, 18.0),
            ("冠".into(), 86.0, 18.0),
        ],
    ];
    assert_eq!(
        parse_wechat_ocr_row(&lines, 380.0),
        Some(UnreadPreview {
            sender: "谢雨菲".into(),
            snippet: "[链接] 夺冠".into(),
        })
    );

    // 2) 中英混排 + 拆成独立 OcrLine 的右侧时间戳经 Y 聚类后合并至顶行
    let clustered = cluster_ocr_words_into_lines(
        vec![
            ("小".into(), 12.0, 20.0, 20.0, 24.0),
            ("林".into(), 34.0, 20.0, 20.0, 24.0),
            ("Lin".into(), 56.0, 21.0, 32.0, 22.0),
            ("13".into(), 300.0, 22.0, 24.0, 20.0),
            ("：".into(), 324.0, 24.0, 10.0, 18.0),
            ("38".into(), 334.0, 22.0, 24.0, 20.0),
            ("hello".into(), 12.0, 66.0, 48.0, 20.0),
            ("world".into(), 68.0, 66.0, 48.0, 20.0),
        ],
        120.0,
    );
    assert_eq!(
        parse_wechat_ocr_row(&clustered, 380.0),
        Some(UnreadPreview {
            sender: "小林Lin".into(),
            snippet: "hello world".into(),
        })
    );

    // 3) 仅时间戳或空行应返回 None
    let only_ts = vec![vec![("星期三".into(), 260.0, 60.0)]];
    assert_eq!(parse_wechat_ocr_row(&only_ts, 380.0), None);
    assert_eq!(parse_wechat_ocr_row(&[], 380.0), None);

    // 4) 星期前缀 4 位 HHMM 时间戳剥离
    let day_hhmm = vec![vec![
        ("tetetetetoteto".into(), 12.0, 120.0),
        ("昨".into(), 260.0, 18.0),
        ("天".into(), 278.0, 18.0),
        ("1150".into(), 300.0, 48.0),
    ]];
    assert_eq!(
        parse_wechat_ocr_row(&day_hhmm, 380.0),
        Some(UnreadPreview {
            sender: "tetetetetoteto".into(),
            snippet: String::new(),
        })
    );
}

#[test]
fn preprocess_row_for_ocr_normalizes_light_dark_and_selected_green() {
    for (bg, fg) in [
        (0x00F7_F7F7u32, 0x0019_1919u32), // 浅色
        (0x0019_1919u32, 0x00E6_E6E6u32), // 深色
        (0x0007_C160u32, 0x00FF_FFFFu32), // 微信绿选中态
    ] {
        let (w, h) = (20usize, 12usize);
        let mut img = vec![bg; w * h];
        // 中央放置 2×2 高对比文字笔画，避免 1×1 孤立像素经双线性 2× 放大被背景过度冲淡
        for gy in 6..=7 {
            for gx in 6..=7 {
                img[gy * w + gx] = fg;
            }
        }
        let (bgra, uw, uh) = preprocess_row_for_ocr(&img, w, h, 2);
        assert_eq!((uw, uh), (40, 24));
        assert_eq!(bgra.len(), 40 * 24 * 4);
        // 角落背景映射为白色，笔画中心映射为深色
        let corner_luma = bgra[0];
        let glyph_idx = ((13 * uw) + 13) * 4;
        let glyph_luma = bgra[glyph_idx];
        assert!(corner_luma >= 250, "bg={bg:#x} corner={corner_luma}");
        assert!(glyph_luma <= 40, "bg={bg:#x} glyph={glyph_luma}");
    }
}

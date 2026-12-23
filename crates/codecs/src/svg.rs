//! Pure-Rust SVG subset rasterizer onto `RgbaImage`.
//! Supported: `<svg>` (`width`, `height`, `viewBox`), `<rect>`, `<circle>`,
//! `<ellipse>`, `<line>`, `<polyline>`, `<polygon>`, solid hex/named `fill`,
//! `stroke`, `stroke-width`, and `opacity`. Not supported: Bezier `<path>`,
//! gradients, filters, or `<text>`.

use crate::image::RgbaImage;
use crate::xml::{self, Element};

fn parse_color(s: &str) -> Option<[u8; 4]> {
    let t = s.trim().to_ascii_lowercase();
    if t == "none" || t == "transparent" {
        return None;
    }
    match t.as_str() {
        "black" => return Some([0, 0, 0, 255]),
        "white" => return Some([255, 255, 255, 255]),
        "red" => return Some([255, 0, 0, 255]),
        "green" => return Some([0, 128, 0, 255]),
        "blue" => return Some([0, 0, 255, 255]),
        "yellow" => return Some([255, 255, 0, 255]),
        "cyan" => return Some([0, 255, 255, 255]),
        "magenta" => return Some([255, 0, 255, 255]),
        "gray" | "grey" => return Some([128, 128, 128, 255]),
        "orange" => return Some([255, 165, 0, 255]),
        _ => {}
    }
    let hex = t.strip_prefix('#')?;
    let p = |r: &str| u8::from_str_radix(r, 16).ok();
    match hex.len() {
        3 => Some([p(&hex[0..1])? * 17, p(&hex[1..2])? * 17, p(&hex[2..3])? * 17, 255]),
        6 => Some([p(&hex[0..2])?, p(&hex[2..4])?, p(&hex[4..6])?, 255]),
        8 => Some([p(&hex[0..2])?, p(&hex[2..4])?, p(&hex[4..6])?, p(&hex[6..8])?]),
        _ => None,
    }
}

fn attr<'a>(el: &'a Element, key: &str) -> Option<&'a str> {
    el.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn attr_f32(el: &Element, key: &str, default: f32) -> f32 {
    attr(el, key)
        .map(|v| v.trim().trim_end_matches("px"))
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(default)
}

fn blend_px(img: &mut RgbaImage, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= img.width as i32 || y >= img.height as i32 {
        return;
    }
    let a = color[3] as f32 / 255.0;
    if a <= 0.0 {
        return;
    }
    let off = ((y as u32 * img.width + x as u32) * 4) as usize;
    let inv = 1.0 - a;
    img.pixels[off] = (color[0] as f32 * a + img.pixels[off] as f32 * inv).round() as u8;
    img.pixels[off + 1] = (color[1] as f32 * a + img.pixels[off + 1] as f32 * inv).round() as u8;
    img.pixels[off + 2] = (color[2] as f32 * a + img.pixels[off + 2] as f32 * inv).round() as u8;
    img.pixels[off + 3] = (255.0 * (a + (img.pixels[off + 3] as f32 / 255.0) * inv)).min(255.0).round() as u8;
}

fn draw_line(img: &mut RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32, stroke_w: f32, color: [u8; 4]) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    let r = (stroke_w * 0.5).max(0.5);
    let ri = r.ceil() as i32;
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let px = x0 + dx * t;
        let py = y0 + dy * t;
        for oy in -ri..=ri {
            for ox in -ri..=ri {
                if (ox as f32).hypot(oy as f32) <= r {
                    blend_px(img, px.round() as i32 + ox, py.round() as i32 + oy, color);
                }
            }
        }
    }
}

fn parse_points(s: &str) -> Vec<(f32, f32)> {
    let nums: Vec<f32> = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    nums.chunks(2).filter_map(|c| if c.len() == 2 { Some((c[0], c[1])) } else { None }).collect()
}

fn fill_polygon(img: &mut RgbaImage, pts: &[(f32, f32)], color: [u8; 4]) {
    if pts.len() < 3 {
        return;
    }
    let min_y = pts.iter().map(|p| p.1).fold(f32::INFINITY, f32::min).floor().max(0.0) as i32;
    let max_y = pts.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max).ceil().min(img.height as f32 - 1.0) as i32;
    let mut xs = Vec::new();
    for y in min_y..=max_y {
        let yf = y as f32 + 0.5;
        xs.clear();
        for i in 0..pts.len() {
            let (x1, y1) = pts[i];
            let (x2, y2) = pts[(i + 1) % pts.len()];
            if (y1 <= yf && y2 > yf) || (y2 <= yf && y1 > yf) {
                let x = x1 + (yf - y1) * (x2 - x1) / (y2 - y1);
                xs.push(x);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in xs.chunks(2) {
            if pair.len() == 2 {
                let x0 = pair[0].floor().max(0.0) as i32;
                let x1 = pair[1].ceil().min(img.width as f32 - 1.0) as i32;
                for x in x0..=x1 {
                    blend_px(img, x, y, color);
                }
            }
        }
    }
}

fn apply_opacity(mut c: [u8; 4], op: f32) -> [u8; 4] {
    c[3] = ((c[3] as f32) * op.clamp(0.0, 1.0)).round() as u8;
    c
}

fn render_el(img: &mut RgbaImage, el: &Element, sx: f32, sy: f32, vx: f32, vy: f32) {
    let op = attr_f32(el, "opacity", 1.0);
    let fill = attr(el, "fill")
        .map(parse_color)
        .unwrap_or(Some([0, 0, 0, 255]))
        .map(|c| apply_opacity(c, op));
    let stroke = attr(el, "stroke").and_then(parse_color).map(|c| apply_opacity(c, op));
    let sw = attr_f32(el, "stroke-width", 1.0) * sx.min(sy);
    let tx = |x: f32| (x - vx) * sx;
    let ty = |y: f32| (y - vy) * sy;

    let tag = el.name.rsplit(':').next().unwrap_or(&el.name);
    match tag {
        "rect" => {
            let x = tx(attr_f32(el, "x", 0.0));
            let y = ty(attr_f32(el, "y", 0.0));
            let w = attr_f32(el, "width", 0.0) * sx;
            let h = attr_f32(el, "height", 0.0) * sy;
            if let Some(c) = fill {
                let x0 = x.floor().max(0.0) as i32;
                let y0 = y.floor().max(0.0) as i32;
                let x1 = (x + w).ceil().min(img.width as f32) as i32;
                let y1 = (y + h).ceil().min(img.height as f32) as i32;
                for py in y0..y1 {
                    for px in x0..x1 {
                        blend_px(img, px, py, c);
                    }
                }
            }
            if let Some(c) = stroke {
                draw_line(img, x, y, x + w, y, sw, c);
                draw_line(img, x + w, y, x + w, y + h, sw, c);
                draw_line(img, x + w, y + h, x, y + h, sw, c);
                draw_line(img, x, y + h, x, y, sw, c);
            }
        }
        "circle" | "ellipse" => {
            let cx = tx(attr_f32(el, "cx", 0.0));
            let cy = ty(attr_f32(el, "cy", 0.0));
            let rx = if tag == "circle" { attr_f32(el, "r", 0.0) * sx } else { attr_f32(el, "rx", 0.0) * sx };
            let ry = if tag == "circle" { attr_f32(el, "r", 0.0) * sy } else { attr_f32(el, "ry", 0.0) * sy };
            if rx > 0.0 && ry > 0.0 {
                let x0 = (cx - rx - sw).floor().max(0.0) as i32;
                let y0 = (cy - ry - sw).floor().max(0.0) as i32;
                let x1 = (cx + rx + sw).ceil().min(img.width as f32) as i32;
                let y1 = (cy + ry + sw).ceil().min(img.height as f32) as i32;
                for py in y0..y1 {
                    for px in x0..x1 {
                        let nx = (px as f32 + 0.5 - cx) / rx;
                        let ny = (py as f32 + 0.5 - cy) / ry;
                        let d = (nx * nx + ny * ny).sqrt();
                        if d <= 1.0 {
                            if let Some(c) = fill {
                                blend_px(img, px, py, c);
                            }
                        }
                        if let Some(c) = stroke {
                            let edge_px = (d - 1.0).abs() * rx.min(ry);
                            if edge_px <= (sw * 0.5).max(0.5) {
                                blend_px(img, px, py, c);
                            }
                        }
                    }
                }
            }
        }
        "line" => {
            if let Some(c) = stroke {
                draw_line(
                    img,
                    tx(attr_f32(el, "x1", 0.0)),
                    ty(attr_f32(el, "y1", 0.0)),
                    tx(attr_f32(el, "x2", 0.0)),
                    ty(attr_f32(el, "y2", 0.0)),
                    sw,
                    c,
                );
            }
        }
        "polyline" | "polygon" => {
            let pts: Vec<(f32, f32)> = attr(el, "points")
                .map(parse_points)
                .unwrap_or_default()
                .into_iter()
                .map(|(x, y)| (tx(x), ty(y)))
                .collect();
            if tag == "polygon" {
                if let Some(c) = fill {
                    fill_polygon(img, &pts, c);
                }
            }
            if let Some(c) = stroke {
                for i in 0..pts.len().saturating_sub(1) {
                    draw_line(img, pts[i].0, pts[i].1, pts[i + 1].0, pts[i + 1].1, sw, c);
                }
                if tag == "polygon" && pts.len() >= 3 {
                    let last = pts.len() - 1;
                    draw_line(img, pts[last].0, pts[last].1, pts[0].0, pts[0].1, sw, c);
                }
            }
        }
        _ => {
            for child in el.child_elements() {
                render_el(img, child, sx, sy, vx, vy);
            }
        }
    }
}

/// Rasterize an SVG subset document onto a transparent or solid-background `RgbaImage`.
pub fn rasterize(svg_text: &str, width_override: Option<u32>, height_override: Option<u32>, bg: [u8; 4]) -> Result<RgbaImage, String> {
    let doc = xml::parse(svg_text).map_err(|e| format!("invalid SVG XML: {}", e))?;
    let root = &doc.root;
    let vb: Option<(f32, f32, f32, f32)> = attr(root, "viewBox").and_then(|s| {
        let nums: Vec<f32> = s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect();
        if nums.len() == 4 { Some((nums[0], nums[1], nums[2], nums[3])) } else { None }
    });
    let doc_w = attr_f32(root, "width", vb.map(|v| v.2).unwrap_or(256.0)).max(1.0);
    let doc_h = attr_f32(root, "height", vb.map(|v| v.3).unwrap_or(256.0)).max(1.0);
    let out_w = width_override.unwrap_or(doc_w.round() as u32).clamp(1, 4096);
    let out_h = height_override.unwrap_or(doc_h.round() as u32).clamp(1, 4096);
    let (vx, vy, vw, vh) = vb.unwrap_or((0.0, 0.0, doc_w, doc_h));
    let sx = out_w as f32 / vw.max(1.0);
    let sy = out_h as f32 / vh.max(1.0);

    let mut pixels = Vec::with_capacity((out_w * out_h * 4) as usize);
    for _ in 0..(out_w * out_h) {
        pixels.extend_from_slice(&bg);
    }
    let mut img = RgbaImage { width: out_w, height: out_h, pixels };
    for child in root.child_elements() {
        render_el(&mut img, child, sx, sy, vx, vy);
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_rect_and_circle() {
        let svg = r##"<svg width="20" height="20" viewBox="0 0 20 20"><rect x="0" y="0" width="20" height="20" fill="#ffffff"/><circle cx="10" cy="10" r="5" fill="#ff0000"/></svg>"##;
        let img = rasterize(svg, None, None, [0, 0, 0, 0]).unwrap();
        assert_eq!(img.width, 20);
        // Center pixel should be red
        let off = ((10 * 20 + 10) * 4) as usize;
        assert_eq!(&img.pixels[off..off + 4], &[255, 0, 0, 255]);
        // Corner pixel should be white
        assert_eq!(&img.pixels[0..4], &[255, 255, 255, 255]);
    }
}

//! Headless glyph probe: what a character looks like after rasterisation.
//!
//! `cargo run -p cs-gui --example glyphprobe -- 扫描历史 13`
//!
//! The galley only says a glyph was laid out. Whether its strokes survive at a given size
//! is decided by the rasteriser, so the probe crops each glyph out of the font atlas that
//! egui produced, writes it upscaled, and repeats the pass at several `pixels_per_point`
//! values. Nothing is drawn to a window, so this runs while another application owns the
//! desktop.

use egui::{Color32, FontId};

fn main() {
    let mut args = std::env::args().skip(1);
    let text: String = args.next().unwrap_or_else(|| "扫描历史".to_string());
    let size: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(13.0);
    let scales: Vec<f32> = args.filter_map(|s| s.parse::<f32>().ok()).collect();
    let scales = if scales.is_empty() {
        vec![1.0, 1.25, 1.5]
    } else {
        scales
    };

    for ppp in scales {
        render(&text, size, ppp);
    }
}

fn render(text: &str, size: f32, ppp: f32) {
    let ctx = egui::Context::default();
    cs_gui::theme::install_fonts(&ctx);
    cs_gui::theme::install_style(&ctx);
    // Set before the frame: the rasteriser picks the glyph size from it, and setting it
    // inside the UI closure left every pass at the unscaled size.
    ctx.set_pixels_per_point(ppp);

    let mut rects = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 60.0),
            )),
            ..Default::default()
        },
        |ui| {
            for ch in text.chars() {
                let job = egui::text::LayoutJob::simple(
                    ch.to_string(),
                    FontId::new(size, egui::FontFamily::Proportional),
                    Color32::WHITE,
                    f32::INFINITY,
                );
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                for row in &galley.rows {
                    for g in &row.glyphs {
                        println!(
                            "ppp={ppp} {} U+{:04X} advance={:.2} atlas={:.1}x{:.1}",
                            g.chr,
                            u32::from(g.chr),
                            g.advance_width,
                            g.uv_rect.size.x,
                            g.uv_rect.size.y
                        );
                        rects.push((g.chr, g.uv_rect));
                    }
                }
            }
        },
    );

    let atlas = output
        .textures_delta
        .set
        .values()
        .flatten()
        .map(|delta| &delta.image)
        .max_by_key(|image| image.width());
    let Some(atlas) = atlas else {
        println!("no font atlas was produced");
        return;
    };
    let (w, h) = (atlas.width(), atlas.height());
    let egui::epaint::ImageData::Color(image) = atlas;
    let rgba = image
        .as_raw()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2], p[3]])
        .collect::<Vec<_>>();

    let pad = 2usize;
    let slot = rects
        .iter()
        .map(|(_, r)| r.max[0] as usize - r.min[0] as usize + pad * 2)
        .max()
        .unwrap_or(8);
    let height = rects
        .iter()
        .map(|(_, r)| r.max[1] as usize - r.min[1] as usize + pad * 2)
        .max()
        .unwrap_or(8);
    let cw = slot * rects.len();
    let mut canvas = vec![[235u8, 243, 251, 255]; cw * height];
    for (i, (_, r)) in rects.iter().enumerate() {
        let rx0 = r.min[0] as usize;
        let ry0 = r.min[1] as usize;
        let gw = r.max[0] as usize - rx0;
        let gh = r.max[1] as usize - ry0;
        for y in 0..gh {
            for x in 0..gw {
                let src = (ry0 + y) * w + (rx0 + x);
                let Some(px) = rgba.get(src).copied() else {
                    continue;
                };
                let alpha = f32::from(px[3]) / 255.0;
                let dst_x = i * slot + pad + x;
                let dst_y = y + pad;
                let px_out = &mut canvas[dst_y * cw + dst_x];
                for c in 0..3 {
                    px_out[c] = (30.0 * alpha + f32::from(px_out[c]) * (1.0 - alpha)) as u8;
                }
            }
        }
    }
    let out = format!("C:/cs-target/glyph_{size:.0}px_x{ppp}.png");
    write_png(&out, cw, height, &canvas, 8);
    println!("wrote {out}");
    output.textures_delta.clear();
    let _ = h;
}

/// Writes an RGB buffer as a PNG, upscaled by `scale` with nearest neighbour.
fn write_png(path: &str, w: usize, h: usize, pixels: &[[u8; 4]], scale: usize) {
    let (ow, oh) = (w * scale, h * scale);
    let mut buf = Vec::with_capacity(ow * oh * 3);
    for y in 0..oh {
        for x in 0..ow {
            let p = pixels[(y / scale) * w + (x / scale)];
            buf.extend_from_slice(&p[..3]);
        }
    }
    let Some(img) = image::RgbImage::from_raw(ow as u32, oh as u32, buf) else {
        println!("probe buffer does not match its dimensions");
        return;
    };
    if let Err(e) = img.save(path) {
        println!("cannot write {path}: {e}");
    }
}

//! Ported flag assets for route cards and future location lists.
//!
//! The legacy app renders `/flags/{code}.svg` through `<img>` with
//! `object-fit: cover`. The SVG tiles are square 512x512 assets (the legacy
//! circular mask is stripped; see `tools/gen-flags.py`), so they are baked
//! into a single
//! 64x64-tile RGBA atlas at build/development time and uploaded once as an
//! egui texture. Drawing a flag crops the square tile vertically (`cover`),
//! exactly like the browser did for the 24x17 `.route-flag` box.

use eframe::egui::{self, Color32, ColorImage, Painter, Rect, TextureHandle, TextureOptions, pos2};

use crate::assets::flags_gen::{FLAG_ATLAS_PNG, FLAG_CODES, FLAG_COLUMNS, FLAG_ROWS};

pub struct FlagAtlas {
    texture: Option<TextureHandle>,
    width: u32,
    height: u32,
}

impl FlagAtlas {
    /// Decodes the baked PNG atlas and uploads it to the GPU. A decode error
    /// disables flags rather than crashing the shell.
    pub fn load(ctx: &egui::Context) -> Self {
        match decode_atlas() {
            Some((width, height, pixels)) => {
                let image =
                    ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &pixels);
                let texture = ctx.load_texture("flags-atlas", image, TextureOptions::LINEAR);
                Self {
                    texture: Some(texture),
                    width,
                    height,
                }
            }
            None => {
                eprintln!("[flags] failed to decode baked flag atlas");
                Self {
                    texture: None,
                    width: 0,
                    height: 0,
                }
            }
        }
    }

    pub fn has(&self, code: &str) -> bool {
        self.texture.is_some() && flag_index(code).is_some()
    }

    /// Paints `code` into `rect` with the legacy `object-fit: cover` crop.
    /// Returns `false` when the code has no asset (caller can fall back).
    pub fn paint(&self, painter: &Painter, rect: Rect, code: &str) -> bool {
        let (Some(texture), Some(index)) = (&self.texture, flag_index(code)) else {
            return false;
        };
        if self.width == 0 || self.height == 0 {
            return false;
        }

        let col = (index as u32 % FLAG_COLUMNS) as f32;
        let row = (index as u32 / FLAG_COLUMNS) as f32;

        // `object-fit: cover` on a square asset inside a wider box: scale to
        // the box width and crop the top/bottom of the tile.
        let aspect = if rect.width() > 0.0 {
            (rect.height() / rect.width()).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let crop = (1.0 - aspect) * 0.5;

        let cols = FLAG_COLUMNS as f32;
        let rows = FLAG_ROWS as f32;
        let uv_min = pos2((col + 0.001) / cols, (row + crop + 0.001) / rows);
        let uv_max = pos2(
            (col + 1.0 - 0.001) / cols,
            (row + 1.0 - crop - 0.001) / rows,
        );
        let _ = (self.width, self.height);

        let mut mesh = egui::Mesh::with_texture(texture.id());
        mesh.add_rect_with_uv(rect, Rect::from_min_max(uv_min, uv_max), Color32::WHITE);
        painter.add(egui::Shape::mesh(mesh));
        true
    }
}

fn flag_index(code: &str) -> Option<usize> {
    let lower = code.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    // Daemon/rust_iso3166 spell Kosovo as KS; the atlas carries it as XK.
    let normalized = if lower == "ks" { "xk" } else { lower.as_str() };
    FLAG_CODES.binary_search(&normalized).ok()
}

fn decode_atlas() -> Option<(u32, u32, Vec<u8>)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(FLAG_ATLAS_PNG));
    let mut reader = decoder.read_info().ok()?;
    let buffer_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buffer_size];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    Some((info.width, info.height, buf))
}

#[cfg(test)]
mod tests {
    use crate::assets::flags_gen::FLAG_TILE;

    use super::*;

    #[test]
    fn atlas_decodes_and_contains_known_codes() {
        let (w, h, pixels) = decode_atlas().expect("baked atlas should decode");
        assert_eq!(w, FLAG_COLUMNS * FLAG_TILE);
        assert_eq!(h, FLAG_ROWS * FLAG_TILE);
        assert_eq!(pixels.len(), (w * h * 4) as usize);
        assert!(flag_index("us").is_some());
        assert!(flag_index("US").is_some());
        assert!(flag_index("de").is_some());
        assert!(flag_index("xk").is_some());
        assert_eq!(flag_index("KS"), flag_index("xk"));
        assert!(flag_index("zz").is_none());
    }
}

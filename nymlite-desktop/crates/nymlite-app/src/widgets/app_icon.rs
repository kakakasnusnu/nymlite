//! Per-application thumbnail icons for the split tunneling list.
//!
//! Extracts the associated icon of an executable path with the Win32 shell
//! (`SHGetFileInfoW` + `SHGFI_ICON`), converts the `HICON` colour bitmap to
//! RGBA, and uploads it as a cached egui texture (same pattern as
//! `flags::FlagAtlas`). Extraction happens lazily on the UI thread the first
//! time a path is painted; misses are cached as `None` and rendered as a
//! generic app glyph so a missing/unreadable exe never stalls the list.

use std::collections::HashMap;

use eframe::egui::{
    ColorImage, CornerRadius, Painter, Rect, Stroke, TextureHandle, TextureOptions, pos2, vec2,
};

use crate::theme;

/// Cache of extracted app icons by executable path.
#[derive(Default)]
pub struct AppIconCache {
    entries: HashMap<String, Option<TextureHandle>>,
}

impl AppIconCache {
    /// Drops the cached icon for `path`, releasing its GPU texture.
    /// Called when an app leaves the split-tunnel list so the cache
    /// doesn't retain textures for apps that are no longer shown
    /// (previously insert-only for the life of the process).
    pub fn evict(&mut self, path: &str) {
        self.entries.remove(path);
    }

    /// Paints the app's icon centred in `rect` (falling back to a generic
    /// glyph). Returns nothing; callers allocate the rect.
    pub fn paint(&mut self, ctx: &egui::Context, painter: &Painter, rect: Rect, path: &str) {
        let entry = self
            .entries
            .entry(path.to_owned())
            .or_insert_with(|| extract_app_icon(ctx, path));
        match entry {
            Some(texture) => {
                let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(texture.id(), rect, uv, egui::Color32::WHITE);
            }
            None => paint_generic(painter, rect),
        }
    }
}

fn paint_generic(painter: &Painter, rect: Rect) {
    let inset = Rect::from_center_size(
        rect.center(),
        vec2(rect.width() * 0.72, rect.height() * 0.72),
    );
    painter.rect_filled(inset, CornerRadius::same(4), theme::SURFACE_3);
    painter.rect_stroke(
        inset,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, theme::LINE_STRONG),
        eframe::egui::StrokeKind::Inside,
    );
    let dot = pos2(inset.center().x, inset.center().y);
    painter.circle_filled(dot, (inset.width() * 0.11).max(1.5), theme::TEXT_DIM);
}

/// Converts packed BGRA pixels (top-down rows) to egui RGBA order.
pub fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    rgba
}

#[cfg(windows)]
fn extract_app_icon(ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
    let (width, height, rgba) = extract_rgba(path)?;
    let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
    Some(ctx.load_texture(format!("app-icon-{path}"), image, TextureOptions::LINEAR))
}

#[cfg(windows)]
fn extract_rgba(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Graphics::Gdi::DeleteObject;
    use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGetFileInfoW};
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    // Daemon-stored paths may carry surrounding quotes (shell-style); the
    // shell API needs the bare path.
    let path = path.trim().trim_matches('"');
    let wide: Vec<u16> = OsString::from(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut info = SHFILEINFOW::default();
    let got = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON,
        )
    };
    if got == 0 || info.hIcon.is_null() {
        return None;
    }
    let icon = info.hIcon;
    let result = (|| {
        let mut icon_info = ICONINFO::default();
        if unsafe { GetIconInfo(icon, &mut icon_info) } == 0 {
            return None;
        }
        let bitmap = icon_info.hbmColor;
        let mask = icon_info.hbmMask;
        let extracted = extract_bitmap_rgba(bitmap);
        if !bitmap.is_null() {
            unsafe { DeleteObject(bitmap as _) };
        }
        if !mask.is_null() {
            unsafe { DeleteObject(mask as _) };
        }
        extracted
    })();
    unsafe { DestroyIcon(icon) };
    result
}

#[cfg(windows)]
fn extract_bitmap_rgba(
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
) -> Option<(u32, u32, Vec<u8>)> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        GetDIBits, GetObjectW, HDC, SelectObject,
    };

    if bitmap.is_null() {
        return None;
    }
    let mut bm = BITMAP::default();
    if unsafe {
        GetObjectW(
            bitmap as _,
            std::mem::size_of::<BITMAP>() as i32,
            &mut bm as *mut _ as *mut std::ffi::c_void,
        )
    } == 0
    {
        return None;
    }
    let (width, height) = (bm.bmWidth.max(0) as u32, bm.bmHeight.max(0) as u32);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return None;
    }
    let dc: HDC = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
    if dc.is_null() {
        return None;
    }
    let old = unsafe { SelectObject(dc, bitmap) };
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: -(height as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    };
    let mut buf = vec![0u8; (width * height * 4) as usize];
    let lines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            height,
            buf.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if !old.is_null() && old as usize != 0 {
        unsafe { SelectObject(dc, old) };
    }
    unsafe { DeleteDC(dc) };
    if lines == 0 {
        return None;
    }
    Some((width, height, bgra_to_rgba(&buf)))
}

#[cfg(not(windows))]
fn extract_app_icon(_ctx: &egui::Context, _path: &str) -> Option<TextureHandle> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_swaps_to_rgba_per_pixel() {
        assert_eq!(
            bgra_to_rgba(&[10, 20, 30, 40, 1, 2, 3, 4]),
            vec![30, 20, 10, 40, 3, 2, 1, 4]
        );
        assert!(bgra_to_rgba(&[]).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn real_exe_icon_extracts() {
        // notepad.exe ships with the OS and always has an associated icon.
        let path = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
            .join("System32\\notepad.exe");
        let got = extract_rgba(path.to_str().unwrap());
        let (w, h, px) = got.expect("notepad icon should extract");
        assert!((16..=64).contains(&w), "width {w}");
        assert_eq!(w, h);
        assert_eq!(px.len(), (w * h * 4) as usize);
        assert!(
            px.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
            "some opaque pixel"
        );
    }
}

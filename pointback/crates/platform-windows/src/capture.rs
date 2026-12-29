//! Screen capture and the 32 bit bitmaps used for it, the overlay and the icon.

use crate::win;
use pointback_core::geom::{Point, Rect};
use pointback_core::model::{Image, Screenshot};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, MonitorFromPoint, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};

/// A top-down BGRA bitmap selected into its own memory DC.
pub struct Dib {
    pub dc: HDC,
    pub bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl Dib {
    pub fn new(width: i32, height: i32) -> Result<Dib, String> {
        if width <= 0 || height <= 0 || width > 32_768 || height > 32_768 {
            return Err(format!("bad bitmap size {width}x{height}"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {e}"))?;
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bitmap.into());
            Ok(Dib { dc, bitmap, old, bits: bits.cast(), len: width as usize * height as usize * 4 })
        }
    }

    pub fn pixels(&mut self) -> &mut [u8] {
        // The section stays mapped as long as the bitmap lives.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Copy the display that contains `around`.
pub fn display(around: Point) -> Result<Screenshot, String> {
    let monitor = unsafe { MonitorFromPoint(win::point_of(around), MONITOR_DEFAULTTONEAREST) };
    let bounds = win::monitor_rect(monitor).ok_or("no display found")?;
    let (w, h) = (bounds.w as i32, bounds.h as i32);
    let mut dib = Dib::new(w, h)?;
    unsafe {
        let screen = GetDC(None);
        // CAPTUREBLT includes tooltips and other layered windows of the app.
        let copied = BitBlt(dib.dc, 0, 0, w, h, Some(screen), bounds.x as i32, bounds.y as i32, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        copied.map_err(|e| format!("screen capture failed (locked or protected screen?): {e}"))?;
        let _ = GdiFlush();
    }
    let mut rgba = dib.pixels().to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
    Ok(Screenshot { image: Image { width: w as u32, height: h as u32, rgba }, bounds })
}

/// Black out what private windows show. `stack` is what is visible from the top
/// down: each window's area and whether it is private (`win::private_stack`).
pub fn black_out(shot: &mut Screenshot, stack: &[(Rect, bool)]) {
    let bounds = shot.bounds;
    if !stack.iter().any(|&(area, private)| private && area.intersection(&bounds).is_some()) {
        return;
    }
    let width = shot.image.width as usize;
    let mut hidden = vec![false; width * shot.image.height as usize];
    // Painted from the bottom up, so that upper windows win.
    for &(area, private) in stack.iter().rev() {
        let Some(part) = area.intersection(&bounds) else { continue };
        let (x, y) = ((part.x - bounds.x) as usize, (part.y - bounds.y) as usize);
        for row in y..y + part.h as usize {
            hidden[row * width + x..][..part.w as usize].fill(private);
        }
    }
    for (pixel, _) in shot.image.rgba.as_chunks_mut::<4>().0.iter_mut().zip(hidden).filter(|(_, h)| *h) {
        *pixel = [0, 0, 0, 255];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_windows_are_black_where_they_show() {
        // A display left of and above the main one, all white.
        let bounds = Rect::new(-10.0, -10.0, 10.0, 10.0);
        let mut shot = Screenshot { image: Image { width: 10, height: 10, rgba: vec![255; 400] }, bounds };
        let above = (Rect::new(-10.0, -10.0, 4.0, 10.0), false);
        let manager = (Rect::new(-8.0, -12.0, 6.0, 8.0), true);
        let below = (Rect::new(-20.0, -20.0, 40.0, 40.0), false);
        black_out(&mut shot, &[above, manager, below]);
        let black = |x: usize, y: usize| shot.image.rgba[(y * 10 + x) * 4] == 0;
        for y in 0..10 {
            for x in 0..10 {
                assert_eq!(black(x, y), (4..8).contains(&x) && y < 6, "{x},{y}");
            }
        }
    }

    #[test]
    fn other_windows_stay() {
        let bounds = Rect::new(0.0, 0.0, 4.0, 4.0);
        let mut shot = Screenshot { image: Image { width: 4, height: 4, rgba: vec![255; 64] }, bounds };
        black_out(&mut shot, &[(bounds, false), (bounds, true)]);
        assert!(shot.image.rgba.iter().all(|&v| v == 255), "the private window is fully covered");
    }
}

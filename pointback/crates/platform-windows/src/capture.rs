//! Screen capture and the 32 bit bitmaps used for it, the overlay and the icon.

use crate::win;
use pointback_core::geom::Point;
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

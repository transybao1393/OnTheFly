//! Displays, and on-demand capture of one of them with GDI.
//!
//! Nothing here runs unless `observe` asks for a screenshot, and every GDI
//! object and pixel buffer is released before the function returns.

use std::ffi::c_void;

use base64::Engine;
use onthefly_types::{DesktopError, Screenshot};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC, GetMonitorInfoW,
    HALFTONE, HBITMAP,
    HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
    SetBrushOrgEx, SetStretchBltMode, StretchBlt,
};

use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::BOOL;

use super::platform;
use crate::logic::{self, MonitorDesc, ScreenRect, Transform};

const JPEG_QUALITY: u8 = 75;

unsafe extern "system" fn enum_monitor(monitor: HMONITOR, _dc: HDC, _clip: *mut RECT, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut Vec<MonitorDesc>` passed to
    // EnumDisplayMonitors by `monitors`, which outlives the enumeration.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<MonitorDesc>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with a MONITORINFO and cbSize says which
    // of the two the buffer is.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool();
    let r = info.monitorInfo.rcMonitor;
    if ok && r.right > r.left && r.bottom > r.top {
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        // SAFETY: valid out pointers. On failure the 96 default stands.
        let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        let name_len = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
        out.push(MonitorDesc {
            rect: ScreenRect { left: r.left, top: r.top, width: r.right - r.left, height: r.bottom - r.top },
            primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            dpi: dpi_x,
            name: logic::display_name(&String::from_utf16_lossy(&info.szDevice[..name_len])),
        });
    }
    BOOL(1)
}

/// Every connected monitor in display-index order (primary first), in
/// physical pixels of the virtual desktop. The calling thread must be
/// per-monitor DPI aware (see `make_thread_dpi_aware` / `with_dpi_awareness`).
pub fn monitors() -> Result<Vec<MonitorDesc>, DesktopError> {
    let mut found: Vec<MonitorDesc> = Vec::new();
    // SAFETY: the callback only uses `found` during this call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitor), LPARAM(&mut found as *mut Vec<MonitorDesc> as isize));
    }
    if found.is_empty() {
        return Err(DesktopError::Platform("no display is connected".into()));
    }
    logic::order_monitors(&mut found);
    Ok(found)
}

/// The screen device context, released on drop.
struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: obtained from GetDC(None) and released exactly once.
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

/// A memory device context, deleted on drop.
struct MemDc(HDC);
impl Drop for MemDc {
    fn drop(&mut self) {
        // SAFETY: created by CreateCompatibleDC and deleted exactly once.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

/// A bitmap, deleted on drop. Declared before the DC it is selected into so
/// that the DC is destroyed first.
struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: created by us and deleted exactly once, after its DC.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0.0));
        }
    }
}

/// Capture the monitor described by `t`, scaled to observation space, as a
/// base64 JPEG.
pub fn capture(t: &Transform) -> Result<Screenshot, DesktopError> {
    let jpeg = capture_jpeg(t)?;
    let data_base64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    drop(jpeg);
    Ok(Screenshot { mime: "image/jpeg".into(), data_base64, width: t.obs_width, height: t.obs_height })
}

fn capture_jpeg(t: &Transform) -> Result<Vec<u8>, DesktopError> {
    let (src_w, src_h) = (t.monitor.width, t.monitor.height);
    let (dst_w, dst_h) = (t.obs_width as i32, t.obs_height as i32);
    if dst_w > u16::MAX as i32 || dst_h > u16::MAX as i32 {
        return Err(DesktopError::Platform("the screen is too large to encode".into()));
    }
    let scaled = (src_w, src_h) != (dst_w, dst_h);

    // SAFETY: every handle is checked before use and owned by a guard that
    // frees it; `bits` points at dst_w * dst_h * 4 bytes owned by the DIB
    // section, which outlives the slice made from it.
    unsafe {
        let screen = ScreenDc(GetDC(None));
        if screen.0.is_invalid() {
            return Err(DesktopError::Platform("could not open the screen for capture".into()));
        }

        // Destination: a top-down 32-bit DIB at observation size whose pixels
        // we can read directly (no second copy through GetDIBits).
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dst_w,
                biHeight: -dst_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = Bitmap(
            CreateDIBSection(Some(screen.0), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| platform("could not allocate the screenshot buffer", e))?,
        );
        if dib.0.is_invalid() || bits.is_null() {
            return Err(DesktopError::Platform("could not allocate the screenshot buffer".into()));
        }
        let dst = MemDc(CreateCompatibleDC(Some(screen.0)));
        if dst.0.is_invalid() {
            return Err(DesktopError::Platform("could not create a drawing surface for the screenshot".into()));
        }
        SelectObject(dst.0, HGDIOBJ(dib.0.0));

        if scaled {
            // Copy the screen at full size first, then shrink with HALFTONE
            // (an averaging filter, so small text stays legible). The
            // full-size copy lives only inside this block.
            let full = Bitmap(CreateCompatibleBitmap(screen.0, src_w, src_h));
            if full.0.is_invalid() {
                return Err(DesktopError::Platform("could not allocate the capture buffer".into()));
            }
            let src = MemDc(CreateCompatibleDC(Some(screen.0)));
            if src.0.is_invalid() {
                return Err(DesktopError::Platform("could not create a drawing surface for the capture".into()));
            }
            SelectObject(src.0, HGDIOBJ(full.0.0));
            BitBlt(src.0, 0, 0, src_w, src_h, Some(screen.0), t.monitor.left, t.monitor.top, SRCCOPY | CAPTUREBLT)
                .map_err(|e| platform("screen capture failed", e))?;
            SetStretchBltMode(dst.0, HALFTONE);
            let _ = SetBrushOrgEx(dst.0, 0, 0, None);
            if !StretchBlt(dst.0, 0, 0, dst_w, dst_h, Some(src.0), 0, 0, src_w, src_h, SRCCOPY).as_bool() {
                return Err(DesktopError::Platform("could not scale the screenshot".into()));
            }
            // `src` then `full` are dropped here: the big buffer is gone
            // before encoding starts.
        } else {
            BitBlt(dst.0, 0, 0, dst_w, dst_h, Some(screen.0), t.monitor.left, t.monitor.top, SRCCOPY | CAPTUREBLT)
                .map_err(|e| platform("screen capture failed", e))?;
        }
        let _ = GdiFlush();

        let len = dst_w as usize * dst_h as usize * 4;
        let pixels = std::slice::from_raw_parts(bits as *const u8, len);
        let mut jpeg = Vec::with_capacity(len / 12);
        let encoder = jpeg_encoder::Encoder::new(&mut jpeg, JPEG_QUALITY);
        // GDI's 32-bit layout is B, G, R, unused: exactly the encoder's BGRA.
        encoder
            .encode(pixels, dst_w as u16, dst_h as u16, jpeg_encoder::ColorType::Bgra)
            .map_err(|e| platform("could not encode the screenshot", e))?;
        Ok(jpeg)
        // `dst`, `dib` and `screen` are released here, in that order.
    }
}

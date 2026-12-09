//! Screen capture for the screenshot shortcut: copies the monitor under the mouse (real pixels, so a
//! window on one screen never straddles two different scale settings) with plain Win32 GDI and writes it as a BMP, which the shot window shows and the user crops.

use std::io::Write;
use std::path::Path;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW};

unsafe extern "system" fn each_window(hwnd: HWND, lp: LPARAM) -> BOOL {
    let out = &mut *(lp as *mut Vec<[i32; 4]>);
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return 1;
    }
    if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW != 0 {
        return 1;
    }
    let mut cloaked: u32 = 0; // windows hidden by Windows itself (other virtual desktops, UWP shells)
    DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast::<c_void>(), 4);
    if cloaked != 0 {
        return 1;
    }
    let mut r: RECT = std::mem::zeroed();
    let ok = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut r as *mut RECT).cast::<c_void>(), std::mem::size_of::<RECT>() as u32) == 0
        || GetWindowRect(hwnd, &mut r) != 0;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if ok && w >= 40 && h >= 40 {
        out.push([r.left, r.top, w, h]);
    }
    1
}

/// Visible top-level windows as [x, y, w, h] in screen pixels, front to back (for "click a window to capture it").
pub fn window_rects() -> Vec<[i32; 4]> {
    let mut v: Vec<[i32; 4]> = Vec::new();
    unsafe {
        EnumWindows(Some(each_window), &mut v as *mut Vec<[i32; 4]> as LPARAM);
    }
    v
}

pub struct Capture {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// top-down BGRA, alpha forced to 255
    pub bgra: Vec<u8>,
}

pub fn capture_screen() -> Result<Capture, String> {
    unsafe {
        // the monitor under the mouse; if Windows won't say, fall back to the whole desktop
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (x, y, w, h) = if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
            let r = mi.rcMonitor;
            (r.left, r.top, r.right - r.left, r.bottom - r.top)
        } else {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        if w <= 0 || h <= 0 {
            return Err("Could not read the screen size".into());
        }
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return Err("Could not read the screen".into());
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);
        let copied = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // negative = top-down rows
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(mem, bmp, 0, h as u32, bgra.as_mut_ptr().cast(), &mut bmi, DIB_RGB_COLORS);

        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);

        if copied == 0 || lines == 0 {
            return Err("Windows would not let MyBrake copy the screen".into());
        }
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(Capture { x, y, w, h, bgra })
    }
}

/// 32-bit top-down BMP: no encoder needed and it loads instantly in the window.
pub fn write_bmp(path: &Path, c: &Capture) -> Result<(), String> {
    let data = c.bgra.len() as u32;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    let mut head = Vec::with_capacity(54);
    head.extend_from_slice(b"BM");
    head.extend_from_slice(&(54 + data).to_le_bytes());
    head.extend_from_slice(&0u32.to_le_bytes());
    head.extend_from_slice(&54u32.to_le_bytes());
    head.extend_from_slice(&40u32.to_le_bytes());
    head.extend_from_slice(&c.w.to_le_bytes());
    head.extend_from_slice(&(-c.h).to_le_bytes());
    head.extend_from_slice(&1u16.to_le_bytes());
    head.extend_from_slice(&32u16.to_le_bytes());
    head.extend_from_slice(&0u32.to_le_bytes());
    head.extend_from_slice(&data.to_le_bytes());
    head.extend_from_slice(&2835i32.to_le_bytes());
    head.extend_from_slice(&2835i32.to_le_bytes());
    head.extend_from_slice(&0u32.to_le_bytes());
    head.extend_from_slice(&0u32.to_le_bytes());
    f.write_all(&head).map_err(|e| e.to_string())?;
    f.write_all(&c.bgra).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bmp_header_is_54_bytes_then_pixels() {
        let c = Capture { x: 0, y: 0, w: 2, h: 1, bgra: vec![1, 2, 3, 255, 4, 5, 6, 255] };
        let p = std::env::temp_dir().join("mybrake-test.bmp");
        write_bmp(&p, &c).unwrap();
        let b = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(b.len(), 54 + 8);
        assert_eq!(&b[0..2], b"BM");
        assert_eq!(i32::from_le_bytes(b[22..26].try_into().unwrap()), -1);
    }
}

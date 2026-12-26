//! Save just the client area of a specific freshly opened DesktopTwin window.
//! Used for inspection on an ephemeral Windows Actions desktop, outside timing.
use anyhow::{Result, ensure};
use std::{env, mem::zeroed, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(h: HWND, dc: HDC, flags: u32) -> i32;
}
fn main() -> Result<()> {
    ensure!(
        env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
    );
    let args = env::args().collect::<Vec<_>>();
    ensure!(args.len() == 4);
    let hwnd = args[1].parse::<usize>()? as HWND;
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        ensure!(pid != 0 && pid == args[2].parse::<u32>()? && IsWindowVisible(hwnd) != 0);
        let mut r = RECT::default();
        ensure!(GetClientRect(hwnd, &mut r) != 0);
        let (width, height) = (r.right, r.bottom);
        ensure!((1..=7680).contains(&width) && (1..=4320).contains(&height));
        let dc = GetDC(hwnd);
        let buf = CreateCompatibleDC(dc);
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as _;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        let mut ptr = null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        ensure!(!bmp.is_null() && !buf.is_null());
        let old = SelectObject(buf, bmp);
        let ok = PrintWindow(hwnd, buf, 3);
        GdiFlush();
        let count = width as usize * height as usize;
        let mut rgb = Vec::with_capacity(count * 3);
        for pixel in std::slice::from_raw_parts(ptr.cast::<u8>(), count * 4).chunks_exact(4) {
            rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
        SelectObject(buf, old);
        DeleteObject(bmp);
        DeleteDC(buf);
        ReleaseDC(hwnd, dc);
        ensure!(ok != 0);
        let f = std::fs::File::create_new(&args[3])?;
        let mut e = png::Encoder::new(f, width as u32, height as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header()?.write_image_data(&rgb)?;
    }
    Ok(())
}

#![allow(unsafe_op_in_unsafe_fn)]
use crate::common::*;
use windows_sys::Win32::{Security::*, System::StationsAndDesktops::*};
pub fn top_window(id: u32) -> HWND {
    unsafe {
        unsafe extern "system" fn cb(h: HWND, v: isize) -> i32 {
            let pair = &mut *(v as *mut (u32, HWND));
            let mut p = 0;
            GetWindowThreadProcessId(h, &mut p);
            if p == pair.0 && IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
                pair.1 = h;
                0
            } else {
                1
            }
        }
        let mut state = (id, null_mut::<std::ffi::c_void>());
        EnumWindows(Some(cb), &mut state as *mut _ as _);
        state.1
    }
}
pub fn owner(h: HWND) -> u32 {
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(h, &mut id);
        id
    }
}
fn ordinary(h: HWND) -> bool {
    unsafe {
        let id = owner(h);
        if session(id).ok() != session(pid()).ok() {
            return false;
        }
        let Ok(p) = Handle::wrap(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id)) else {
            return false;
        };
        let Ok(t) = p.token() else { return false };
        let mut info = [0u64; 96];
        let mut n = 0;
        if GetTokenInformation(
            t.0,
            TokenIntegrityLevel,
            info.as_mut_ptr().cast(),
            768,
            &mut n,
        ) == 0
        {
            return false;
        }
        let s = (*(info.as_ptr().cast::<TOKEN_MANDATORY_LABEL>())).Label.Sid;
        let count = *GetSidSubAuthorityCount(s);
        count > 0
            && *GetSidSubAuthority(s, (count - 1) as u32) < 0x3000
            && sid_of(t.0).ok() == sid().ok()
    }
}
pub fn title(h: HWND) -> String {
    unsafe {
        let mut s = [0u16; 1024];
        GetWindowTextW(h, s.as_mut_ptr(), 1024);
        un(&s)
    }
}
pub fn class(h: HWND) -> String {
    unsafe {
        let mut s = [0u16; 256];
        GetClassNameW(h, s.as_mut_ptr(), 256);
        un(&s)
    }
}
pub fn bounds(r: RECT) -> Json {
    json!({"x":r.left,"y":r.top,"left":r.left,"top":r.top,"right":r.right,"bottom":r.bottom,"width":r.right-r.left,"height":r.bottom-r.top})
}
unsafe extern "system" fn list(h: HWND, p: isize) -> i32 {
    let out = &mut *(p as *mut Vec<Json>);
    if IsWindowVisible(h) != 0 && ordinary(h) {
        let r = rect(h);
        let name = class(h).to_lowercase();
        let mut cloaked = 0u32;
        if r.left >= r.right
            || r.top >= r.bottom
            || name == "edit"
            || name.starts_with("richedit")
            || name == "tooltips_class32"
            || windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(
                h,
                14,
                (&mut cloaked as *mut u32).cast(),
                4,
            ) < 0
            || cloaked != 0
        {
            return 1;
        }
        out.push(json!({"id":h as usize,"pid":owner(h),"title":title(h),"className":class(h),"ownerId":GetWindow(h,GW_OWNER) as usize,"foreground":GetForegroundWindow()==h,"enabled":IsWindowEnabled(h)!=0,"minimized":IsIconic(h)!=0,"bounds":bounds(r),"left":r.left,"top":r.top,"width":r.right-r.left,"height":r.bottom-r.top}))
    }
    (out.len() < 128) as i32
}
pub fn cursor() -> POINT {
    unsafe {
        let mut p = zeroed();
        GetCursorPos(&mut p);
        p
    }
}
pub fn send(inputs: &[INPUT]) -> Result<()> {
    unsafe {
        ensure!(
            SendInput(
                inputs.len() as _,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32
            ) == inputs.len() as u32,
            "SendInput: {}",
            err()
        )
    }
    Ok(())
}
pub fn mouse(x: i32, y: i32, flags: u32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: x,
                dy: y,
                dwFlags: flags,
                mouseData: data,
                ..Default::default()
            },
        },
    }
}
pub fn key(v: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: v,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
pub fn button(index: i32, down: bool) -> INPUT {
    let flags = match index {
        1 => 2,
        2 => 8,
        3 => 32,
        _ => 128,
    };
    mouse(
        0,
        0,
        if down { flags } else { flags * 2 },
        (index - 3).max(0) as _,
    )
}
pub fn keys(name: &str) -> Result<Vec<u16>> {
    let s = name.to_ascii_uppercase();
    let vk = match s.as_str() {
        "BACKSPACE" => 8,
        "TAB" => 9,
        "ENTER" => 13,
        "ESCAPE" => 27,
        "SPACE" => 32,
        "PAGEUP" => 33,
        "PAGEDOWN" => 34,
        "END" => 35,
        "HOME" => 36,
        "LEFT" => 37,
        "UP" => 38,
        "RIGHT" => 39,
        "DOWN" => 40,
        "INSERT" => 45,
        "DELETE" => 46,
        "CTRL+SHIFT+S" => return Ok(vec![17, 16, 83]),
        "CTRL+TAB" => return Ok(vec![17, 9]),
        "SHIFT+TAB" => return Ok(vec![16, 9]),
        "SHIFT+ENTER" => return Ok(vec![16, 13]),
        "ALT+F4" => return Ok(vec![18, 115]),
        "ALT+TAB" => return Ok(vec![18, 9]),
        _ if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.as_bytes()[0] as u16,
        _ if s.starts_with("CTRL+")
            && s.len() == 6
            && b"ACFLNOSTVWXYZ".contains(&s.as_bytes()[5]) =>
        {
            return Ok(vec![17, s.as_bytes()[5] as u16]);
        }
        _ if s.starts_with('F') => {
            let n = s[1..].parse::<u16>()?;
            ensure!((1..=12).contains(&n));
            111 + n
        }
        _ => bail!("Unsupported key"),
    };
    Ok(vec![vk])
}
fn shot(x: i32, y: i32, width: i32, height: i32) -> Result<Json> {
    unsafe {
        let count = width as usize * height as usize;
        ensure!((1..=7680 * 4320).contains(&count));
        let dc = GetDC(null_mut());
        ensure!(!dc.is_null());
        let dest = CreateCompatibleDC(dc);
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as _;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        let mut ptr = null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
        let mut rgb = Vec::with_capacity(count * 3);
        if !bmp.is_null() && !dest.is_null() {
            let old = SelectObject(dest, bmp);
            if BitBlt(dest, 0, 0, width, height, dc, x, y, SRCCOPY | CAPTUREBLT) != 0 {
                GdiFlush();
                for b in std::slice::from_raw_parts(ptr.cast::<u8>(), count * 4).chunks_exact(4) {
                    rgb.extend_from_slice(&[b[2], b[1], b[0]])
                }
            }
            SelectObject(dest, old);
        }
        DeleteObject(bmp);
        DeleteDC(dest);
        ReleaseDC(null_mut(), dc);
        ensure!(rgb.len() == count * 3, "Screen capture failed");
        let mut bytes = vec![];
        let format = if count > 4096 * 2160 {
            jpeg_encoder::Encoder::new(&mut bytes, 90).encode(
                &rgb,
                width as _,
                height as _,
                jpeg_encoder::ColorType::Rgb,
            )?;
            "jpeg"
        } else {
            let mut e = png::Encoder::new(&mut bytes, width as _, height as _);
            e.set_color(png::ColorType::Rgb);
            e.set_compression(png::Compression::Fast);
            e.write_header()?.write_image_data(&rgb)?;
            "png"
        };
        Ok(json!({"width":width,"height":height,"format":format,"data":B64.encode(bytes)}))
    }
}
pub fn action(q: &Json) -> Result<Json> {
    unsafe {
        let start = Instant::now();
        let desk = loop {
            let d = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
            if !d.is_null() {
                break d;
            }
            ensure!(start.elapsed() < ms(5000), "No interactive desktop");
            pause(120)
        };
        let mut name = [0u16; 80];
        let mut needed = 0;
        let ok =
            GetUserObjectInformationW(desk, UOI_NAME, name.as_mut_ptr().cast(), 160, &mut needed);
        CloseDesktop(desk);
        ensure!(
            ok != 0 && un(&name).eq_ignore_ascii_case("Default"),
            "Not default desktop"
        );
        name.fill(0);
        yes(GetUserObjectInformationW(
            GetThreadDesktop(GetCurrentThreadId()),
            UOI_NAME,
            name.as_mut_ptr().cast(),
            160,
            &mut needed,
        ))?;
        ensure!(
            un(&name).eq_ignore_ascii_case("Default"),
            "Not a default desktop"
        );
        if !matches!(
            q["command"].as_str(),
            Some("windows" | "screenshot" | "activate")
        ) {
            ensure!(
                [16, 17, 18, 91, 92]
                    .iter()
                    .all(|k| GetAsyncKeyState(*k) >= 0),
                "Release held modifiers first"
            )
        }
        let (ox, oy, width, height) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );
        let cmd = fstr(q, "command");
        match cmd.as_str() {
            "windows" => {
                let mut out: Vec<Json> = vec![];
                EnumWindows(Some(list), &mut out as *mut _ as _);
                return Ok(
                    json!({"windows":out,"truncated":out.len()>=128,"width":width,"height":height}),
                );
            }
            "screenshot" => return shot(ox, oy, width, height),
            "activate" => {
                let h = q["windowid"].as_u64().context("windowId")? as HWND;
                ensure!(
                    ordinary(h)
                        && owner(h) == number(q, "processid", 0) as u32
                        && IsWindowVisible(h) != 0
                        && GetAncestor(h, GA_ROOT) == h
                );
                if IsIconic(h) != 0 {
                    ShowWindowAsync(h, SW_RESTORE);
                }
                SetForegroundWindow(h);
                pause(60);
                return Ok(json!({"foreground":GetForegroundWindow()==h}));
            }
            "press" | "type" => {
                ensure!(
                    ordinary(GetForegroundWindow()),
                    "Target is not an ordinary foreground window"
                );
                let mut inputs = vec![];
                if cmd == "press" {
                    let k = keys(&fstr(q, "key"))?;
                    for &v in &k {
                        inputs.push(key(v, 0, 0))
                    }
                    for &v in k.iter().rev() {
                        inputs.push(key(v, 0, 2))
                    }
                } else {
                    let s = fstr(q, "text");
                    ensure!(
                        (1..=512).contains(&s.encode_utf16().count())
                            && s.chars().all(|c| !c.is_control() || "\r\n\t".contains(c))
                    );
                    for ch in s.replace("\r\n", "\n").encode_utf16() {
                        let (vk, sc, f) = match ch {
                            10 | 13 => (13, 0, 0),
                            9 => (9, 0, 0),
                            _ => (0, ch, 4),
                        };
                        inputs.push(key(vk, sc, f));
                        inputs.push(key(vk, sc, f | 2))
                    }
                }
                send(&inputs)?
            }
            "tap" | "move" | "drag" | "scroll" => {
                let pt = |a, b| -> Result<POINT> {
                    let (x, y) = (number(q, a, -1), number(q, b, -1));
                    ensure!((0..width).contains(&x) && (0..height).contains(&y));
                    Ok(POINT {
                        x: x + ox,
                        y: y + oy,
                    })
                };
                let p = pt("x", "y")?;
                let end = if cmd == "drag" {
                    pt("endx", "endy")?
                } else {
                    p
                };
                ensure!(
                    ordinary(WindowFromPoint(p)) && ordinary(WindowFromPoint(end)),
                    "Target is elevated or unavailable"
                );
                let b = match fstr(q, "button").as_str() {
                    "" | "left" => 1,
                    "middle" => 3,
                    "right" => 2,
                    _ => bail!("button"),
                };
                let n = number(q, "count", 1);
                let d = number(q, "delta", 0);
                ensure!((1..=2).contains(&n));
                ensure!(cmd != "scroll" || d != 0 && d.unsigned_abs() <= 1200);
                yes(SetCursorPos(p.x, p.y))?;
                match cmd.as_str() {
                    "tap" => {
                        for _ in 0..n {
                            send(&[button(b, true), button(b, false)])?;
                            pause(45)
                        }
                    }
                    "drag" => {
                        send(&[button(b, true)])?;
                        for i in 1..=24 {
                            SetCursorPos(
                                p.x + (end.x - p.x) * i / 24,
                                p.y + (end.y - p.y) * i / 24,
                            );
                            pause(8)
                        }
                        send(&[button(b, false)])?
                    }
                    "scroll" => send(&[mouse(0, 0, 2048, d as _)])?,
                    _ => {}
                }
            }
            _ => bail!("Unsupported child operation"),
        };
        Ok(json!({"sent":true,"applied":true}))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricted() {
        assert_eq!(keys("ctrl+shift+s").unwrap(), [17, 16, 83]);
        for k in ["WIN+R", "CTRL+B", "F13", "CTRL+ALT+DEL", ""] {
            assert!(keys(k).is_err())
        }
    }
}

pub fn cursor_state() -> Json {
    unsafe {
        let pt = cursor();
        let mut clip: RECT = zeroed();
        let bounds = (GetClipCursor(&mut clip) != 0).then(
            || json!({"left":clip.left,"top":clip.top,"right":clip.right,"bottom":clip.bottom}),
        );
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as _,
            ..Default::default()
        };
        let visible = (GetCursorInfo(&mut info) != 0).then_some(info.flags & 1 != 0);
        json!({"x":pt.x,"y":pt.y,"captureWindow":GetCapture() as isize,"clip":bounds,"visible":visible})
    }
}

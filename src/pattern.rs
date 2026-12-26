//! Local A/B fixture only. Never start it on the console or in an existing desktop.
use crate::{com::*, common::*};
use windows_sys::core::GUID;
#[repr(C)]
struct Swap {
    w: u32,
    h: u32,
    hz: [u32; 2],
    fmt: u32,
    scan: u32,
    scale: u32,
    sample: [u32; 2],
    usage: u32,
    buffers: u32,
    hwnd: HWND,
    windowed: i32,
    effect: u32,
    flags: u32,
}
#[link(name = "d3d11")]
unsafe extern "system" {
    fn D3D11CreateDeviceAndSwapChain(
        adapter: Ptr,
        driver: u32,
        soft: Ptr,
        flags: u32,
        levels: *const u32,
        count: u32,
        sdk: u32,
        desc: *const Swap,
        swap: *mut Ptr,
        device: *mut Ptr,
        feature: *mut u32,
        ctx: *mut Ptr,
    ) -> i32;
}
pub fn start(a: &[String]) -> Result<()> {
    let id = a[1].parse::<u32>()?;
    ensure!(id != session(pid())? && child()? == Some(id));
    let name = &a[2];
    ensure!(crate::bridge::valid(name, "dt_"));
    let period = a[3].parse::<u32>()?;
    ensure!((5..=180).contains(&period));
    let result = crate::bridge::target(
        id,
        exe().to_str().unwrap(),
        &format!("--pattern {id} {name} {period}"),
        // The hosted VM's runner account may have no standard token. Only
        // the fixed synthetic workload, on a hosted VM, may use its own elevation.
        elevated()
            && env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted"),
        &AtomicBool::new(true),
    )?;
    println!("{result}");
    Ok(())
}
pub fn draw(a: &[String]) -> Result<()> {
    unsafe {
        let id = a[1].parse::<u32>()?;
        let name = &a[2];
        let secs = a[3].parse::<i64>()?;
        ensure!(
            id == session(pid())?
                && id != WTSGetActiveConsoleSessionId()
                && crate::bridge::valid(name, "dt_")
                && (5..=180).contains(&secs)
        );
        let mut f = fs::File::create_new(exe().parent().unwrap().join(format!("{name}.csv")))?;
        let (x, y) = (GetSystemMetrics(0), GetSystemMetrics(1));
        let h = CreateWindowExW(
            WS_EX_TOPMOST,
            w("STATIC").as_ptr(),
            w("DesktopTwin benchmark").as_ptr(),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            x,
            y,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        ensure!(!h.is_null());
        UpdateWindow(h);
        let desc = Swap {
            w: x as _,
            h: y as _,
            hz: [0, 1],
            fmt: 28,
            scan: 0,
            scale: 0,
            sample: [1, 0],
            usage: 32,
            buffers: 2,
            hwnd: h,
            windowed: 1,
            effect: 0,
            flags: 0,
        };
        let (mut s, mut d, mut c, mut level) = (null_mut(), null_mut(), null_mut(), 0);
        let mut driver = 1;
        let mut init = D3D11CreateDeviceAndSwapChain(
            null_mut(),
            driver,
            null_mut(),
            0,
            null(),
            0,
            7,
            &desc,
            &mut s,
            &mut d,
            &mut level,
            &mut c,
        );
        if init < 0 {
            driver = 5;
            init = D3D11CreateDeviceAndSwapChain(
                null_mut(),
                driver,
                null_mut(),
                0,
                null(),
                0,
                7,
                &desc,
                &mut s,
                &mut d,
                &mut level,
                &mut c,
            )
        }
        hr(init)?;
        let (s, d, c) = (Obj(s), Obj(d), Obj(c));
        let mut image = null_mut();
        let iid = GUID::from_u128(0x6f15aaf2d2084e899ab4489535d34f9c);
        hr(slot::<
            unsafe extern "system" fn(Ptr, u32, *const GUID, *mut Ptr) -> i32,
        >(s.0, 9)(s.0, 0, &iid, &mut image))?;
        let tex = Obj(image);
        let mut target = null_mut();
        hr(slot::<
            unsafe extern "system" fn(Ptr, Ptr, Ptr, *mut Ptr) -> i32,
        >(d.0, 9)(d.0, tex.0, null_mut(), &mut target))?;
        let view = Obj(target);
        let clear: unsafe extern "system" fn(Ptr, Ptr, *const f32) = slot(c.0, 50);
        let present: unsafe extern "system" fn(Ptr, u32, u32) -> i32 = slot(s.0, 8);
        writeln!(f, "driver,width,height,qpc,frames,occluded,rate")?;
        let rate = freq();
        let start = qpc();
        let mut next = 0;
        let mut last = start;
        let (mut total, mut missed) = (0, 0);
        let mut m = zeroed();
        while qpc() - start < secs * rate {
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if IsWindow(h) == 0 {
                break;
            }
            let now = qpc();
            if now < start + next * rate / 60 {
                thread::sleep(Duration::from_secs_f64(
                    (start + next * rate / 60 - now) as f64 / rate as f64,
                ));
                continue;
            }
            let t = (now - start) as f32 / rate as f32;
            let color = [
                0.27 + 0.24 * (t * 2.7).sin(),
                0.47 + 0.35 * (t * 2.4).cos(),
                0.53 + 0.34 * (t * 3.1).sin(),
                1.,
            ];
            clear(c.0, view.0, color.as_ptr());
            let r = present(s.0, 0, 0);
            hr(r)?;
            if r == 0 {
                total += 1
            } else {
                missed += 1
            }
            next = (next + 1).max((now - start) * 60 / rate + 1);
            if now - last >= rate {
                writeln!(
                    f,
                    "{driver},{x},{y},{now},{total},{missed},{:.3}",
                    total as f64 * rate as f64 / (now - last) as f64
                )?;
                f.flush()?;
                last = now;
                total = 0;
                missed = 0
            }
        }
        DestroyWindow(h);
        Ok(())
    }
}

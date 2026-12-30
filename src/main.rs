#![windows_subsystem = "windows"]

mod bridge;
mod com;
mod common;
mod rdp;
mod settings;
use common::*;
mod agent;
mod guard;
mod input;
mod protocol;
fn probe(session: &settings::Session, agent: bool) -> Result<Json> {
    let _apt = com::Apartment::new()?;
    let h = unsafe {
        CreateWindowExW(
            0,
            w("STATIC").as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            1280,
            720,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    ensure!(!h.is_null());
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut r = rdp::Rdp::new(
        h,
        Mail {
            hwnd: h as _,
            send: tx,
        },
        1,
    )?;
    let (fb, hw) = r.setup(session, agent)?;
    let state = r.state();
    ensure!(state == 0);
    let abs = r.abs;
    let ignore_server_moves = r.ignore_server_moves;
    drop(r);
    unsafe {
        DestroyWindow(h);
    }
    Ok(json!({
        "connected":state, "frameBuffer":fb, "hardware":hw, "absolute":abs,
        "ignoreServerGeneratedMouseMoves":ignore_server_moves,
        "enabled":enabled()?, "child":child()?
    }))
}
mod app;
mod lifecycle;
use lifecycle::{Entry, Role};
mod batch;
mod control;
mod diag;
mod game_status;
mod hoyoplay;
mod hyp_install;
mod issue;
mod launch_list;
mod launch_watch;
mod launch_window;
mod maintenance;
#[cfg(feature = "bench")]
mod pattern;
mod pin_choice;
mod quick_open;
mod shell_click;
mod shell_selection;
mod shell_target;

mod fps;
mod timers;
mod ui;
mod window;

fn request_elevation(args: &str) -> bool {
    let result = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            null_mut(),
            w("runas").as_ptr(),
            w(exe().to_string_lossy()).as_ptr(),
            w(args).as_ptr(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    result as usize > 32
}

fn start(a: &[String]) -> Result<i32> {
    let path = exe();
    let stem = path.file_stem().unwrap().to_string_lossy();
    if stem.ends_with("-AI") && a.is_empty() {
        return Ok(2);
    }
    let first = a.first().map(String::as_str).unwrap_or("");
    if stem.ends_with("FrameRecorder") {
        return Ok(fps::run(a));
    }
    match first {
        "" if a.is_empty() && hoyoplay::is_shortcut() => {
            let id = child()?.context("请先打开 DesktopTwin 并连接分身，再启动 HoYoPlay。")?;
            hoyoplay::request(id)?;
        }
        "--hoyoplay-once" => hoyoplay::approved(a)?,
        #[cfg(feature = "bench")]
        "--bench-child-sessions" if a.len() == 2 => {
            ensure!(
                env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                    && env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
                    && elevated()
                    && child()?.is_none()
            );
            let state = match a[1].as_str() {
                "on" => true,
                "off" => false,
                _ => bail!("expected on/off"),
            };
            unsafe { yes(WTSEnableChildSessions(state as _))? }
            ensure!(enabled()? == state);
        }
        #[cfg(feature = "bench")]
        "--bench-start" if a.len() == 4 => pattern::start(a)?,
        #[cfg(feature = "bench")]
        "--pattern" if a.len() == 4 => pattern::draw(a)?,
        "--session-frame-guard" => guard::serve(a)?,
        "--worker" => bridge::worker(a)?,
        "--export-lng" => settings::export()?,
        "--probe" => println!("{}", probe(&settings::Session::default(), true)?),
        "--diagnose" => println!("{}", diag::report(false)),
        "--record" => return Ok(fps::run(&a[1..])),
        "--agent-pipe" => {
            ensure!(a.len() == 2);
            return app::run(Some(&a[1]), Role::Agent);
        }
        "" | "--control-pipe" => {
            ensure!(a.is_empty() || a.len() == 2);
            if let Some(p) = a.get(1) {
                ensure!(bridge::valid(p, "DesktopTwin.Control."))
            }
            // Acquire the host token at interactive startup. Standard workers,
            // diagnostics and the agent never enter this arm.
            if Role::Gui.entry(elevated(), false) == Entry::Elevate {
                ensure!(
                    request_elevation(&a.join(" ")),
                    "未获得管理员权限，未打开桌面分身。"
                );
                return Ok(0);
            }
            return app::run(a.get(1).map(String::as_str), Role::Gui);
        }
        _ => bail!("Unsupported command"),
    }
    Ok(0)
}
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let code = match start(&args) {
        Ok(code) => code,
        Err(e) => {
            let s = format!("{e:#}");
            eprintln!("{s}");
            log(&s);
            if args.is_empty() || args.first().is_some_and(|s| s == "--hoyoplay-once") {
                info(null_mut(), &s)
            }
            1
        }
    };
    std::process::exit(code)
}

#[cfg(test)]
mod native_tests {
    use super::*;
    #[test]
    #[ignore = "Requires the Windows Remote Desktop ActiveX control, no connection"]
    fn rdp_ignores_server_moves_with_and_without_game_mouse() -> Result<()> {
        for (watch, game, agent) in [
            (false, false, false),
            (false, true, false),
            (true, true, false),
            (true, false, false),
            (false, false, true),
        ] {
            let session = settings::Session {
                watch_mode: watch,
                relative_mouse_mode: game,
                ..Default::default()
            };
            let result = probe(&session, agent)?;
            assert_eq!(
                result["ignoreServerGeneratedMouseMoves"], true,
                "watch={watch}, game={game}, agent={agent}: {result}"
            );
        }
        Ok(())
    }
    #[test]
    #[ignore = "Run on a Windows desktop with the Remote Desktop ActiveX control"]
    fn native_toolbar_and_rdp_host() -> Result<()> {
        let _com = com::Apartment::new()?;
        let (h, bar) = ui::create()?;
        let (send, _receive) = std::sync::mpsc::channel();
        let mut view = rdp::Rdp::new(h, Mail { hwnd: h as _, send }, 1)?;
        let mut cfg = settings::Settings::default();
        view.setup(&cfg.session, false)?;
        assert_eq!(view.state(), 0);
        for (small, full) in [(false, false), (true, false), (false, true)] {
            cfg.window.small_window_mode = small;
            ui::reset(h, &cfg);
            ui::update(h, bar, &cfg, false, true, full, "ready".into());
            ui::place(h, bar, view.h, full, true, cfg.session.size());
            unsafe {
                SendMessageW(h, WM_PAINT, 0, 0);
                SendMessageW(bar, WM_PAINT, 0, 0);
                assert!(IsWindowVisible(h) == 0 && IsChild(h, bar) != 0 && IsChild(h, view.h) != 0);
            }
            let (x, y) = client(view.h);
            assert!(x > 0 && y > 0 && (x * 9 - y * 16).abs() < 18, "{x} x {y}");
        }
        // A drag-restore can run entirely inside Windows' nested move loop.
        // Intentionally never drain the outer message pump between sizes.
        ui::place(h, bar, view.h, false, true, (1920, 1080));
        ui::update(h, bar, &cfg, true, false, false, "live".into());
        ui::update_rate(bar, "RDP 45.0 FPS".into());
        unsafe {
            ShowWindow(h, SW_MAXIMIZE);
            assert_ne!(IsZoomed(h), 0);
            SendMessageW(h, WM_ENTERSIZEMOVE, 0, 0);
            ShowWindow(h, SW_RESTORE);
            for (w, hgt) in [
                (1280, 810),
                (780, 540),
                (1920, 1010),
                (1050, 780),
                (1280, 810),
            ] {
                yes(SetWindowPos(
                    h,
                    null_mut(),
                    10,
                    12,
                    w,
                    hgt,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                ))?;
                let (cw, ch) = client(h);
                let bh = ui::dpi(h, 50);
                assert_eq!(client(bar), (cw, bh), "clipped toolbar after restore");
                let (x, y, width, height) = ui::aspect(cw, ch - bh, (1920, 1080));
                assert_eq!(client(view.h), (width, height));
                let mut pos = POINT::default();
                ClientToScreen(h, &mut pos);
                let r = rect(view.h);
                assert_eq!((r.left - pos.x, r.top - pos.y), (x, y + bh));
                assert!(r.bottom <= pos.y + ch && r.right <= pos.x + cw);
                UpdateWindow(bar);
                ui::assert_launch_buttons(bar);
            }
            SendMessageW(h, WM_EXITSIZEMOVE, 0, 0);
            ShowWindow(h, SW_HIDE);
        }
        drop(view);
        unsafe {
            DestroyWindow(h);
        }
        Ok(())
    }
}

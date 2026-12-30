//! Requests from the original agent.ps1 and the interactive control client.
//! Validate before a request can create a worker or touch window state.
use crate::{agent, common::*};

// Check syntax only. The child must also resolve the selected file and check
// the actual drive and reparse points in its own session before using it.
pub fn valid_item(item: &str) -> bool {
    let bytes = item.as_bytes();
    let tail = if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\" {
        &item[3..]
    } else if !item.contains('\\') {
        item
    } else {
        return false;
    };
    if item.encode_utf16().count() > 1000
        || tail.contains([':', '/', '"', '<', '>', '|', '?', '*'])
        || tail.chars().any(|c| c.is_control() || matches!(c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return false;
    }
    let Some((stem, ext)) = tail
        .rsplit('\\')
        .next()
        .and_then(|name| name.rsplit_once('.'))
    else {
        return false;
    };
    !stem.trim().is_empty()
        && (ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk"))
        && tail.split('\\').all(|part| {
            !part.is_empty() && !part.ends_with([' ', '.']) && part.encode_utf16().count() <= 255
        })
}

pub fn validate(q: &Json, agent_mode: bool) -> Result<()> {
    let map = q.as_object().context("Expected an object")?;
    let cmd = q["command"].as_str().context("Missing command")?;
    if matches!(cmd, "inspect_item" | "open_item") {
        ensure!(agent_mode, "Unknown control command");
        ensure!(
            map.len() == 2 && q["item"].as_str().is_some_and(valid_item),
            "Supply only item, a desktop filename or absolute local .exe or .lnk path"
        );
        return Ok(());
    }
    for (k, value) in map {
        let valid = match k.as_str() {
            "command" => true,
            "x" | "y" => int(value),
            "key" => value.is_string(),
            "width" | "height" | "milliseconds" if !agent_mode => int(value),
            "alt" if !agent_mode => value.is_boolean(),
            "endx" | "endy" | "delta" | "count" | "processid" if agent_mode => int(value),
            "windowid" if agent_mode => value.is_i64(),
            "text" | "button" | "exittoken" if agent_mode => value.is_string(),
            "enablechildsessions" | "logoff" if agent_mode => value.is_boolean(),
            _ => false,
        };
        ensure!(valid, "Invalid field {k}");
    }
    if cmd == "game_status" || (agent_mode && cmd == "attach") {
        ensure!(map.len() == 1, "No additional parameters");
        return Ok(());
    }
    if !agent_mode {
        ensure!((0..=1000).contains(&number(q, "milliseconds", 100)));
        match cmd {
            "state" | "focus" | "fps" | "launch_target" | "connect" | "probe_focus"
            | "release_mouse" | "click" => {}
            "resize" => ensure!(
                (415..=7680).contains(&number(q, "width", 0))
                    && (120..=4320).contains(&number(q, "height", 0))
            ),
            "mouse" => ensure!(
                number(q, "x", 0).unsigned_abs() <= 500 && number(q, "y", 0).unsigned_abs() <= 500
            ),
            "key" => ensure!(matches!(
                fstr(q, "key").to_ascii_uppercase().as_str(),
                "W" | "A" | "S" | "D" | "ESCAPE" | "ENTER" | "TAB" | "SPACE" | "ALT"
            )),
            _ => bail!("Unknown control command"),
        }
        return Ok(());
    }
    ensure!(
        cmd == "connect" || q["enablechildsessions"] != true,
        "Only connect accepts enableChildSessions"
    );
    ensure!(
        cmd == "exit" || (q["logoff"] != true && q["exittoken"].is_null()),
        "Only exit accepts logoff or exitToken"
    );
    ensure!(
        cmd == "activate"
            || (q["windowid"].as_i64().unwrap_or(0) == 0 && number(q, "processid", 0) == 0),
        "Only activate accepts windowId and processId"
    );
    match cmd {
        "state" | "fps" | "connect" | "launch_target" | "windows" | "screenshot" => {}
        "exit" => ensure!(
            !fstr(q, "exittoken").trim().is_empty(),
            "Read state before exit"
        ),
        "activate" => {
            ensure!(q["windowid"].as_i64().unwrap_or(0) > 0 && number(q, "processid", 0) > 0)
        }
        "press" => {
            agent::keys(&fstr(q, "key"))?;
        }
        "type" => {
            let s = q["text"].as_str().context("Missing text")?;
            ensure!(
                (1..=512).contains(&s.encode_utf16().count())
                    && s.chars().all(|c| !c.is_control() || "\r\n\t".contains(c)),
                "Invalid text"
            );
        }
        "scroll" | "tap" | "drag" | "move" => {
            let coord = |key| (0..i32::MAX).contains(&number(q, key, -1));
            ensure!(coord("x") && coord("y"), "Missing coordinates");
            if cmd == "drag" {
                ensure!(coord("endx") && coord("endy"), "Missing endpoint")
            }
            if matches!(cmd, "tap" | "drag") {
                let n = number(q, "count", 1);
                ensure!(n == 1 || (cmd == "tap" && n == 2));
                ensure!(matches!(
                    q["button"].as_str().unwrap_or("left"),
                    "left" | "middle" | "right"
                ));
            }
            if cmd == "scroll" {
                ensure!((1..=1200).contains(&number(q, "delta", 0).unsigned_abs()));
            }
        }
        _ => bail!("Unknown agent command"),
    }
    Ok(())
}
fn int(v: &Json) -> bool {
    v.as_i64().is_some_and(|n| i32::try_from(n).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_is_agent_only_and_takes_no_options() {
        let attach = json!({"command":"attach"});
        validate(&attach, true).unwrap();
        assert!(validate(&attach, false).is_err());
        for extra in ["x", "item", "enablechildsessions", "logoff"] {
            assert!(validate(&json!({"command":"attach",(extra):false}), true).is_err());
        }
        validate(&json!({"command":"exit","exittoken":"valid"}), true).unwrap();
    }

    #[test]
    fn item_commands_are_agent_only_with_one_exact_selection() {
        for cmd in ["inspect_item", "open_item"] {
            for item in [
                "HoYoPlay.lnk",
                "遊戲.EXE",
                r"C:\Program Files\Example\遊戲.exe",
                r"D:\連結.LnK",
            ] {
                let q = json!({"command":cmd,"item":item});
                validate(&q, true).unwrap();
                assert!(validate(&q, false).is_err());
            }
            for item in [
                "",
                "HoYoPlay",
                ".exe",
                "bad.txt",
                "app.exe /arg",
                "test.exe:stream.exe",
                "a\nb.lnk",
                "a\u{202e}b.exe",
                "*.lnk",
                "C:app.exe",
                "dir/app.exe",
                r"dir\app.exe",
                r"\\server\share\app.exe",
                r"\\?\C:\app.exe",
                r"C:\dir\..\app.exe",
                r"C:\\app.exe",
                r"C:\bad. \app.lnk",
            ] {
                assert!(
                    validate(&json!({"command":cmd,"item":item}), true).is_err(),
                    "{item:?}"
                );
            }
            for q in [
                json!({"command":cmd}),
                json!({"command":cmd,"item":["app.exe"]}),
                json!({"command":cmd,"item":"app.exe","args":""}),
                json!({"command":cmd,"item":"app.exe","admin":true}),
                json!({"command":cmd,"item":"app.exe","logoff":false}),
                json!({"command":cmd,"item":"app.exe","x":0}),
            ] {
                assert!(validate(&q, true).is_err(), "{q}");
            }
        }
        assert!(validate(&json!({"command":"connect","item":"app.exe"}), true).is_err());
    }
    #[test]
    fn rejects_ambiguous_or_malformed_requests() {
        for q in [
            json!({"command":"state","enablechildsessions":true}),
            json!({"command":"type","text":"\0"}),
            json!({"command":"state","unknown":false}),
            json!({"command":"exit"}),
            json!({"command":"tap","x":0,"y":0,"count":3}),
            json!({"command":"press","key":"Ctrl+B"}),
            json!({"command":"windows","processid":7}),
            json!({"command":"move","x":4294967297i64,"y":0}),
            json!({"command":"drag","x":1,"y":2,"endx":3,"endy":4,"count":2}),
            json!({"command":"connect","logoff":true}),
            json!({"command":"scroll","x":0,"y":0,"delta":-1201}),
        ] {
            assert!(validate(&q, true).is_err(), "{q}");
        }
    }
    #[test]
    fn validates_supported_agent_requests() {
        for q in [
            json!({"command":"exit","exittoken":"valid","logoff":true}),
            json!({"command":"connect","enablechildsessions":true}),
            json!({"command":"type","text":"中😀\r\n"}),
            json!({"command":"activate","processid":2,"windowid":3}),
            json!({"command":"tap","x":0,"y":2,"count":2}),
            json!({"command":"press","key":"CTRL+TAB"}),
            json!({"command":"scroll","delta":-1200,"x":0,"y":3}),
        ] {
            validate(&q, true).unwrap();
        }
        assert!(validate(&json!({"command":"type","text":"😀".repeat(257)}), true).is_err());
    }
    #[test]
    fn limits_interactive_commands() {
        for q in [
            json!({"command":"key","key":"Z"}),
            json!({"command":"resize","width":414,"height":120}),
            json!({"command":"mouse","x":501}),
            json!({"command":"click","milliseconds":1001}),
            json!({"command":"exit","exittoken":"test"}),
        ] {
            assert!(validate(&q, false).is_err())
        }
        validate(
            &json!({"command":"mouse","x":-500,"y":500,"alt":true}),
            false,
        )
        .unwrap();
    }
}

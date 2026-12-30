use crate::common::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use windows_sys::Win32::{Security::Cryptography::*, Storage::FileSystem::*};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Session {
    pub desktop_width: i32,
    pub desktop_height: i32,
    pub smart_sizing: bool,
    pub send_system_shortcuts_to_remote: bool,
    pub audio_muted: bool,
    pub relative_mouse_mode: bool,
    pub watch_mode: bool,
    pub topmost: bool,
}
impl Default for Session {
    fn default() -> Self {
        Self {
            desktop_width: 1920,
            desktop_height: 1080,
            smart_sizing: true,
            send_system_shortcuts_to_remote: true,
            audio_muted: false,
            relative_mouse_mode: false,
            watch_mode: false,
            topmost: false,
        }
    }
}
impl Session {
    const MIN_SIZE: (i32, i32) = (640, 480);
    const MAX_SIZE: (i32, i32) = (7680, 4320);

    pub fn size(&self) -> (i32, i32) {
        (self.desktop_width, self.desktop_height)
    }
    pub fn valid((x, y): (i32, i32)) -> bool {
        (Self::MIN_SIZE.0..=Self::MAX_SIZE.0).contains(&x)
            && (Self::MIN_SIZE.1..=Self::MAX_SIZE.1).contains(&y)
    }
    pub fn range_text(key: &str) -> String {
        let (min_w, min_h) = Self::MIN_SIZE;
        let (max_w, max_h) = Self::MAX_SIZE;
        tr(key)
            .replace("{0}", &min_w.to_string())
            .replace("{1}", &min_h.to_string())
            .replace("{2}", &max_w.to_string())
            .replace("{3}", &max_h.to_string())
    }
    pub fn parse_size(text: &str) -> std::result::Result<(i32, i32), String> {
        let text = text.trim();
        let (width, height) = text
            .split_once(['×', 'X', 'x', ',', '，'])
            .or_else(|| text.split_once(char::is_whitespace))
            .ok_or_else(|| tr("Resolution.Error.NotInteger"))?;
        match (width.trim().parse(), height.trim().parse()) {
            (Ok(x), Ok(y)) if Self::valid((x, y)) => Ok((x, y)),
            (Ok(_), Ok(_)) => Err(Self::range_text("Resolution.Error.OutOfRange")),
            _ => Err(tr("Resolution.Error.NotInteger")),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Position {
    pub left: i32,
    pub top: i32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Window {
    pub normal_position: Option<Position>,
    pub small_position: Option<Position>,
    pub small_window_mode: bool,
    pub fullscreen_bar_pinned: bool,
    pub hide_live_fps: bool,
}

pub const LIST_LIMIT: usize = 64;
pub const HISTORY_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct LaunchItem {
    pub source: String,
    pub checked: bool,
}

impl LaunchItem {
    pub fn valid_source(source: &str) -> bool {
        // valid_item rejects control and bidi characters but also accepts bare desktop names.
        Path::new(source).is_absolute() && crate::protocol::valid_item(source)
    }
}

// Missing/null may seed from the old target. An intentionally empty or
// damaged list is still configured and must never re-enable that target.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LaunchList {
    #[default]
    Unconfigured,
    Saved(Vec<LaunchItem>),
}
impl LaunchList {
    fn unconfigured(&self) -> bool {
        matches!(self, Self::Unconfigured)
    }
    pub fn contains_exactly(&self, items: &[LaunchItem]) -> bool {
        matches!(self,Self::Saved(previous) if previous==items)
    }
}
impl<'de> Deserialize<'de> for LaunchList {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let value = Json::deserialize(d)?;
        let entries = match value {
            Json::Null => return Ok(Self::Unconfigured),
            Json::Array(entries) => entries,
            // A damaged list must not silently select the legacy target again.
            _ => return Ok(Self::Saved(Vec::new())),
        };
        let mut seen = std::collections::HashSet::new();
        let items = entries
            .into_iter()
            .filter(Json::is_object)
            .filter_map(|entry| serde_json::from_value::<LaunchItem>(entry).ok())
            .filter(|item| {
                LaunchItem::valid_source(&item.source) && seen.insert(item.source.to_lowercase())
            })
            .take(LIST_LIMIT)
            .collect();
        Ok(Self::Saved(items))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Launch {
    pub target_path: Option<String>,
    pub target_arguments: String,
    pub auto_launch_on_connect: bool,
    pub run_as_administrator: bool,
    elevated_auto_launch_consent: Option<String>,
    pub recent_targets: Vec<String>,
    pub quick_targets: Vec<String>,
    #[serde(skip_serializing_if = "LaunchList::unconfigured")]
    pub launch_list: LaunchList,
}
impl Default for Launch {
    fn default() -> Self {
        Self {
            target_path: None,
            target_arguments: String::new(),
            auto_launch_on_connect: true,
            run_as_administrator: false,
            elevated_auto_launch_consent: None,
            recent_targets: vec![],
            quick_targets: vec![],
            launch_list: LaunchList::Unconfigured,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum AutoChange {
    Disable,
    EnableStandard,
    ChooseTarget,
    Confirm { path: String, args: String },
}
impl Launch {
    fn invalidate_consent(&mut self) {
        self.elevated_auto_launch_consent = None;
        if self.run_as_administrator {
            self.auto_launch_on_connect = false
        }
    }
    pub fn toggle_admin(&mut self) {
        self.run_as_administrator = !self.run_as_administrator;
        self.invalidate_consent();
    }
    pub fn auto_change(&self) -> AutoChange {
        match (
            self.auto_launch_on_connect,
            self.run_as_administrator,
            &self.target_path,
        ) {
            (true, _, _) => AutoChange::Disable,
            (false, false, _) => AutoChange::EnableStandard,
            (false, true, None) => AutoChange::ChooseTarget,
            (false, true, Some(path)) => AutoChange::Confirm {
                path: path.clone(),
                args: self.target_arguments.clone(),
            },
        }
    }
    pub fn apply_auto(&mut self, change: AutoChange, confirmed: bool) -> Result<bool> {
        ensure!(change == self.auto_change(), "启动目标已改变，请重新确认。");
        match change {
            AutoChange::ChooseTarget => return Ok(false),
            AutoChange::Confirm { .. } if !confirmed => return Ok(false),
            AutoChange::Confirm { .. } => {
                self.authorize()?;
                self.auto_launch_on_connect = true;
            }
            AutoChange::EnableStandard | AutoChange::Disable => {
                self.elevated_auto_launch_consent = None;
                self.auto_launch_on_connect = change == AutoChange::EnableStandard
            }
        }
        Ok(true)
    }
    // Manual selections never inherit arguments or automatic launch authorization.
    pub fn items(&self) -> Vec<LaunchItem> {
        if let LaunchList::Saved(items) = &self.launch_list {
            return items.clone();
        }
        if self.run_as_administrator
            && let Some(source) = &self.target_path
            && LaunchItem::valid_source(source)
        {
            return vec![LaunchItem {
                source: source.clone(),
                checked: true,
            }];
        }
        Vec::new()
    }

    // One-click entries never inherit arguments or an elevation preference.
    pub fn remember_quick(&mut self, path: &str) -> bool {
        if !crate::quick_open::executable_name(path)
            || self
                .quick_targets
                .first()
                .is_some_and(|p| p.eq_ignore_ascii_case(path))
        {
            return false;
        }
        self.quick_targets.retain(|p| !p.eq_ignore_ascii_case(path));
        self.quick_targets.insert(0, path.to_owned());
        self.quick_targets.truncate(HISTORY_LIMIT);
        true
    }
    pub fn select(&mut self, p: String, args: String) {
        if self.target_path.as_ref() != Some(&p) || self.target_arguments != args {
            self.invalidate_consent();
        }
        self.recent_targets
            .retain(|a| a.to_lowercase() != p.to_lowercase());
        self.recent_targets.insert(0, p.clone());
        self.recent_targets.truncate(HISTORY_LIMIT);
        self.target_path = Some(p);
        self.target_arguments = args
    }
    fn payload(&self) -> Result<Vec<u8>> {
        let p = self.target_path.as_deref().context("未选择目标程序")?;
        ensure!(
            Path::new(p).is_absolute()
                && !p.contains('\0')
                && !self.target_arguments.contains('\0'),
            "程序路径无效"
        );
        Ok(format!("{}\0{}", p.to_lowercase(), self.target_arguments).into_bytes())
    }
    fn authorize(&mut self) -> Result<()> {
        self.elevated_auto_launch_consent = Some(B64.encode(protect(&self.payload()?, true)?));
        Ok(())
    }
    pub fn permitted(&self) -> bool {
        if !self.run_as_administrator {
            return true;
        }
        self.elevated_auto_launch_consent
            .as_ref()
            .and_then(|s| B64.decode(s).ok())
            .and_then(|v| protect(&v, false).ok())
            .is_some_and(|p| self.payload().ok() == Some(p))
    }
}
fn protect(buf: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    unsafe {
        let b = CRYPT_INTEGER_BLOB {
            cbData: buf.len() as _,
            pbData: buf.as_ptr() as _,
        };
        let mut v = zeroed();
        yes(if encrypt {
            CryptProtectData(&b, null(), null(), null(), null(), 1, &mut v)
        } else {
            CryptUnprotectData(&b, null_mut(), null(), null(), null(), 1, &mut v)
        })?;
        let bytes = std::slice::from_raw_parts(v.pbData, v.cbData as usize).to_vec();
        LocalFree(v.pbData.cast());
        Ok(bytes)
    }
}
const VERSION: u32 = 2;
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Origin {
    #[default]
    New,
    Migrated,
    Current,
    Future,
    Corrupt,
    Unreadable,
}
impl Origin {
    fn version(v: u32) -> Self {
        match v.cmp(&VERSION) {
            std::cmp::Ordering::Less => Self::Migrated,
            std::cmp::Ordering::Equal => Self::Current,
            std::cmp::Ordering::Greater => Self::Future,
        }
    }
    fn protected(self) -> bool {
        matches!(self, Self::Future | Self::Corrupt | Self::Unreadable)
    }
}

/// Position sampling and file persistence have distinct debounce intervals.
/// A failed write stays pending without scheduling a retry loop.
pub const POSITION_DELAY: u32 = 380;
#[derive(Debug, Default, Eq, PartialEq)]
pub enum Persistence {
    #[default]
    Clean,
    Scheduled,
    RetryPending,
}
impl Persistence {
    pub fn mark(&mut self, writable: bool) -> Option<u32> {
        if !writable {
            return None;
        }
        *self = Self::Scheduled;
        Some(800)
    }
    pub fn flush(&mut self, save: impl FnOnce() -> Result<()>) -> Result<()> {
        if *self == Self::Clean {
            return Ok(());
        }
        *self = Self::RetryPending;
        save()?;
        *self = Self::Clean;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    pub settings_version: u32,
    pub session: Session,
    pub launch: Launch,
    pub window: Window,
    pub child_session_notice_accepted: bool,
    pub persistence_deep_scan_pending: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Json>,
    #[serde(skip)]
    origin: Origin,
}
impl Settings {
    pub fn load() -> Self {
        let file = data().join("settings.json");
        Self::from_read(fs::read_to_string(file))
    }
    pub fn protected(&self) -> bool {
        self.origin.protected() || self.settings_version > VERSION
    }
    fn from_read(input: io::Result<String>) -> Self {
        let origin = match input {
            Ok(s) => match Self::decode(&s) {
                Ok(cfg) => return cfg,
                Err(e) => {
                    log(format!("设置保护 {e}"));
                    Origin::Corrupt
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Origin::New,
            Err(_) => Origin::Unreadable,
        };
        Self {
            origin,
            settings_version: VERSION,
            ..Default::default()
        }
    }
    pub fn decode(s: &str) -> Result<Self> {
        let mut v: Json = serde_json::from_str(s.trim_start_matches('\u{feff}'))?;
        ensure!(v.is_object(), "对象格式错误");
        for k in ["Session", "Window", "Launch"] {
            if v[k].is_null() {
                v[k] = json!({})
            }
            ensure!(v[k].is_object(), "{k} 应为对象");
        }
        let smart = v["Session"]["AutomaticDesktopSize"] == true;
        for key in ["RecentTargets", "QuickTargets"] {
            if v["Launch"][key].is_null() {
                v["Launch"][key] = json!([])
            }
            if let Some(a) = v["Launch"][key].as_array_mut() {
                a.retain(Json::is_string)
            }
        }
        let mut c: Self = serde_json::from_value(v)?;
        c.origin = Origin::version(c.settings_version);
        if c.origin == Origin::Migrated || smart {
            c.session.smart_sizing = true
        }
        if c.origin == Origin::Migrated {
            c.window.small_window_mode = false;
            c.settings_version = VERSION;
        }
        if !Session::valid(c.session.size()) {
            c.session.desktop_width = 1920;
            c.session.desktop_height = 1080
        }
        let clean = |paths: &mut Vec<String>, valid: fn(&str) -> bool| {
            let mut seen = std::collections::HashSet::new();
            paths.retain(|p| valid(p) && seen.insert(p.to_lowercase()));
            paths.truncate(HISTORY_LIMIT);
        };
        clean(&mut c.launch.recent_targets, |p| !p.trim().is_empty());
        clean(
            &mut c.launch.quick_targets,
            crate::quick_open::executable_name,
        );
        if !c.launch.permitted() {
            c.launch.auto_launch_on_connect = false;
        }
        Ok(c)
    }
    pub fn save(&self) -> Result<()> {
        self.save_to(&data())
    }
    fn save_to(&self, dir: &Path) -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        ensure!(!self.protected(), "设置文件已损坏或版本较新，保留原文件。");
        fs::create_dir_all(dir)?;
        // Rust file creation accepts long paths. Use the same extended-length
        // directory for both Win32 rename operands, including a new destination.
        let dir = fs::canonicalize(dir)?;
        let dst = dir.join("settings.json");
        let tmp = dir.join(format!("{}.tmp", nonce()));
        let mut f = fs::File::create_new(&tmp)?;
        let res = (|| -> Result<()> {
            f.write_all(&serde_json::to_vec_pretty(self)?)?;
            f.sync_all()?;
            drop(f);
            let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
            let from = wide(&tmp);
            let to = wide(&dst);
            unsafe {
                yes(MoveFileExW(
                    from.as_ptr(),
                    to.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                ))
            }
        })();
        if res.is_err() {
            let _ = fs::remove_file(tmp);
        }
        res
    }
}
pub const TEMPLATE: &str = include_str!("../assets/zh-CN.lng");
fn parse(map: &mut HashMap<String, String>, src: &str) {
    for l in src.trim_start_matches('\u{feff}').lines() {
        let Some((k, v)) = l.split_once('=') else {
            continue;
        };
        if k.trim().starts_with(['#', ';']) || v.trim().is_empty() {
            continue;
        }
        let mut o = String::new();
        let mut chars = v.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                o.push(c)
            } else {
                match chars.next() {
                    Some('n') => o.push('\n'),
                    Some('t') => o.push('\t'),
                    Some('\\') => o.push('\\'),
                    Some('"') => o.push('"'),
                    Some(x) => {
                        o.push('\\');
                        o.push(x)
                    }
                    None => o.push('\\'),
                }
            }
        }
        map.insert(k.trim().to_ascii_lowercase(), o);
    }
}
pub fn tr(key: &str) -> String {
    static M: OnceLock<HashMap<String, String>> = OnceLock::new();
    let m = M.get_or_init(|| {
        let mut m = HashMap::new();
        parse(&mut m, TEMPLATE);
        if let Ok(s) = fs::read_to_string(exe().with_extension("lng")) {
            parse(&mut m, &s)
        }
        m
    });
    m.get(&key.to_ascii_lowercase())
        .cloned()
        .unwrap_or_else(|| key.to_owned())
}
pub fn export() -> Result<()> {
    let p = PathBuf::from(exe().file_name().unwrap()).with_extension("lng");
    if p.exists() {
        fs::copy(&p, p.with_extension(format!("{}.bak", nonce())))?;
    }
    fs::write(p, TEMPLATE)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy() {
        let v=Settings::decode(r#"{"Automation":{"Secret":"unchanged"},"Session":{"DesktopWidth":44,"SmartSizing":false},"Launch":{"RecentTargets":["a","A","","B"]},"Window":{"SmallWindowMode":true}}"#).unwrap();
        assert!(v.session.smart_sizing && !v.window.small_window_mode);
        assert_eq!(v.session.size(), (1920, 1080));
        assert_eq!(v.launch.recent_targets.len(), 2);
        assert!(v.launch.launch_list.unconfigured() && v.launch.items().is_empty());
        assert_eq!(
            serde_json::to_value(v).unwrap()["Automation"]["Secret"],
            "unchanged"
        );
    }
    #[test]
    fn auto_change_rechecks_the_exact_command_and_revokes_old_authorizations() -> Result<()> {
        let mut launch = Launch::default();
        launch.toggle_admin();
        assert_eq!(launch.auto_change(), AutoChange::ChooseTarget);
        assert!(!launch.apply_auto(AutoChange::ChooseTarget, true)?);
        launch.select(r"C:\a.exe".into(), "first".into());
        let old = launch.auto_change();
        launch.select(r"C:\a.exe".into(), "second".into());
        assert!(launch.apply_auto(old, true).is_err());
        assert!(!launch.apply_auto(launch.auto_change(), false)?);
        assert!(!launch.permitted() && !launch.auto_launch_on_connect);
        assert!(launch.apply_auto(launch.auto_change(), true)?);
        assert!(launch.permitted() && launch.auto_launch_on_connect);
        launch.select(r"C:\a.exe".into(), "second".into());
        assert!(launch.permitted());
        launch.select(r"C:\b.exe".into(), "second".into());
        assert!(!launch.permitted() && !launch.auto_launch_on_connect);
        launch.toggle_admin();
        assert!(launch.apply_auto(AutoChange::EnableStandard, false)?);
        assert!(launch.auto_launch_on_connect);
        launch.toggle_admin();
        assert!(!launch.auto_launch_on_connect && !launch.permitted());
        Ok(())
    }
    #[test]
    fn consent() {
        let mut l = Launch {
            run_as_administrator: true,
            ..Default::default()
        };
        l.select(r"C:\test.exe".into(), "abc".into());
        assert!(!l.permitted());
        l.authorize().unwrap();
        assert!(l.permitted());
        l.target_arguments.push('x');
        assert!(!l.permitted());
    }
    #[test]
    fn i18n() {
        let mut m = HashMap::new();
        parse(&mut m, TEMPLATE);
        assert_eq!(m.len(), 413);
        for key in [
            "main.quickopen",
            "menu.quickopenadmin",
            "menu.lastissue",
            "diag.persistence.pending",
            "diag.persistence.incomplete",
            "diag.repair.busy",
        ] {
            assert!(m.get(key).is_some_and(|text| !text.is_empty()));
        }
        let mut en = HashMap::new();
        parse(
            &mut en,
            include_str!("../Localization/DesktopTwin-0.2.9-EN.lng"),
        );
        for key in [
            "diag.persistence.pending",
            "diag.persistence.incomplete",
            "diag.repair.busy",
        ] {
            assert!(en.get(key).is_some_and(|text| !text.is_empty()), "{key}");
        }
        parse(&mut m, "main.TITLE= Test\\n1\nMAIN.Title=");
        assert_eq!(m["main.title"], " Test\n1");
    }
}

#[cfg(test)]
mod compatibility_tests {
    use super::*;

    fn item(source: &str, checked: bool) -> LaunchItem {
        LaunchItem {
            source: source.to_owned(),
            checked,
        }
    }

    #[test]
    fn null_and_damaged_lists_have_distinct_serialization_and_initial_selection() -> Result<()> {
        for value in [
            Json::Null,
            json!(false),
            json!({}),
            json!([]),
            json!([false]),
        ] {
            let source = json!({"Launch":{"TargetPath":r"C:\old.exe","RunAsAdministrator":true,"LaunchList":value}});
            let launch = Settings::decode(&source.to_string())?.launch;
            let encoded = serde_json::to_value(&launch)?;
            if value.is_null() {
                assert_eq!(launch.items(), [item(r"C:\old.exe", true)]);
                assert!(encoded.get("LaunchList").is_none());
                assert!(!launch.launch_list.contains_exactly(&[]));
            } else {
                assert_eq!(encoded["LaunchList"], json!([]));
                assert!(launch.launch_list.contains_exactly(&[]) && launch.items().is_empty());
            }
        }
        Ok(())
    }
    #[test]
    fn unconfigured_list_seeds_only_a_valid_administrator_target() -> Result<()> {
        let mut launch = Settings::decode(
            r#"{"Launch":{"RunAsAdministrator":true,
            "TargetPath":"C:\\Game.exe","TargetArguments":"--old","AutoLaunchOnConnect":false,
            "RecentTargets":["C:\\Other.exe"],"QuickTargets":["C:\\Quick.exe"]}}"#,
        )?
        .launch;
        assert_eq!(launch.items(), [item(r"C:\Game.exe", true)]);
        assert!(launch.launch_list.unconfigured() && !launch.auto_launch_on_connect);
        launch.run_as_administrator = false;
        assert!(launch.items().is_empty());
        launch.run_as_administrator = true;
        for invalid in [
            "Game.exe",
            r"C:\folder\..\Game.lnk",
            r"\\server\app.exe",
            "C:\\a\u{202e}b.exe",
        ] {
            launch.target_path = Some(invalid.into());
            assert!(launch.items().is_empty());
        }
        Ok(())
    }

    #[test]
    fn explicit_empty_and_unchecked_lists_never_repopulate() -> Result<()> {
        let mut cfg = Settings::decode(
            r#"{"Launch":{"RunAsAdministrator":true,
            "TargetPath":"C:\\Game.exe","LaunchList":[]}}"#,
        )?;
        assert!(cfg.launch.items().is_empty());
        for rows in [vec![], vec![item(r"D:\工具.LnK", false)]] {
            cfg.launch.launch_list = LaunchList::Saved(rows.clone());
            let restored = Settings::decode(&serde_json::to_string(&cfg)?)?.launch;
            assert!(!restored.launch_list.unconfigured());
            assert_eq!(restored.items(), rows);
        }
        Ok(())
    }

    #[test]
    fn list_round_trip_preserves_paths_checks_order_and_unrelated_settings() -> Result<()> {
        let mut cfg = Settings::decode(
            r#"{"SettingsVersion":2,"Launch":{"TargetPath":"C:\\Other.exe",
            "TargetArguments":"--start","AutoLaunchOnConnect":true,"RecentTargets":["C:\\Other.exe"],
            "QuickTargets":["D:\\Quick.exe"]}}"#,
        )?;
        let before = serde_json::to_value(&cfg.launch)?;
        let rows = vec![
            item(r"D:\遊戲 1.lnk", false),
            item(r"C:\Tools\App.EXE", true),
        ];
        cfg.launch.launch_list = LaunchList::Saved(rows.clone());
        let mut restored = Settings::decode(&serde_json::to_string(&cfg)?)?.launch;
        assert_eq!(restored.items(), rows);
        restored.launch_list = LaunchList::Unconfigured;
        assert_eq!(serde_json::to_value(restored)?, before);
        Ok(())
    }

    #[test]
    fn list_skips_malformed_rows_and_caps_after_deduplication() -> Result<()> {
        let mut entries = vec![
            Json::Null,
            json!(["C:\\Array.exe", true]),
            json!({"Source":"C:\\NoCheck.exe"}),
            json!({"Source":"C:\\Wrong.exe","Checked":"true"}),
            json!({"Source":"C:\\Extra.exe","Checked":true,"Args":"--invalid"}),
            json!(item("Relative.exe", true)),
            json!(item(r"C:\First.LnK", false)),
            json!(item(r"c:\FIRST.lnk", true)),
        ];
        for n in 1..=LIST_LIMIT {
            entries.push(json!(item(&format!(r"D:\App{n}.exe"), true)));
        }
        let mut doc = json!({"Session":{"AudioMuted":true},"Launch":{
            "TargetPath":"C:\\Game.exe","RunAsAdministrator":true,"LaunchList":entries}});
        let cfg = Settings::decode(&doc.to_string())?;
        assert!(!cfg.protected() && cfg.session.audio_muted);
        let rows = cfg.launch.items();
        assert_eq!(rows.len(), LIST_LIMIT);
        assert_eq!(rows[0], item(r"C:\First.LnK", false));
        assert_eq!(
            rows.last().unwrap().source,
            format!(r"D:\App{}.exe", LIST_LIMIT - 1)
        );
        doc["Launch"]["LaunchList"] = json!({});
        assert!(
            Settings::decode(&doc.to_string())?
                .launch
                .items()
                .is_empty()
        );
        doc["Launch"]["LaunchList"] = Json::Null;
        assert_eq!(
            Settings::decode(&doc.to_string())?.launch.items(),
            [item(r"C:\Game.exe", true)]
        );
        Ok(())
    }

    #[test]
    fn quick_history_never_reconfigures_auto_launch() {
        let mut cfg = Settings::default();
        cfg.launch
            .select(r"C:\My Game.exe".into(), "--start".into());
        cfg.launch.run_as_administrator = true;
        for n in 0..10 {
            assert!(cfg.launch.remember_quick(&format!(r"C:\App{n}.exe")));
        }
        assert!(cfg.launch.remember_quick(r"C:\app5.exe"));
        assert!(!cfg.launch.remember_quick(r"C:\APP5.exe"));
        assert!(!cfg.launch.remember_quick(r"\\server\game.exe"));
        let l = Settings::decode(&serde_json::to_string(&cfg).unwrap())
            .unwrap()
            .launch;
        assert_eq!(l.quick_targets.len(), 8);
        assert_eq!(l.quick_targets[0], r"C:\app5.exe");
        assert_eq!(l.target_path.as_deref(), Some(r"C:\My Game.exe"));
        assert_eq!(l.target_arguments, "--start");
        assert!(l.run_as_administrator);
    }
    #[test]
    fn rejects_malformed_sections_without_panicking() {
        for key in ["Launch", "Session", "Window"] {
            for invalid in [json!(false), json!(42), json!(""), json!([])] {
                let doc = json!({ (key): invalid });
                assert!(Settings::decode(&doc.to_string()).is_err(), "{doc}");
            }
        }
    }
    #[test]
    fn accepts_null_sections_and_recent_targets() {
        for doc in [
            r#"{"Launch":null,"Session":null,"Window":null}"#,
            r#"{"Launch":{"RecentTargets":null}}"#,
        ] {
            let settings = Settings::decode(doc).unwrap();
            assert!(!settings.protected() && settings.launch.recent_targets.is_empty());
            assert_eq!(settings.session.size(), Session::default().size());
        }
    }
    #[test]
    fn missing_corrupt_and_future_documents_cannot_be_confused() {
        for (input, origin, protected) in [
            (Err(io::ErrorKind::NotFound.into()), Origin::New, false),
            (
                Err(io::ErrorKind::PermissionDenied.into()),
                Origin::Unreadable,
                true,
            ),
            (Ok("[]".to_owned()), Origin::Corrupt, true),
            (Ok("{}".to_owned()), Origin::Migrated, false),
            (
                Ok(r#"{"SettingsVersion":2}"#.into()),
                Origin::Current,
                false,
            ),
            (Ok(r#"{"SettingsVersion":8}"#.into()), Origin::Future, true),
        ] {
            let cfg = Settings::from_read(input);
            assert_eq!(cfg.origin, origin);
            assert_eq!(cfg.protected(), protected);
            assert!(cfg.settings_version >= VERSION);
            assert!(serde_json::to_value(&cfg).unwrap().get("Origin").is_none());
        }
    }
    #[test]
    fn unsuccessful_flush_remains_pending_until_the_next_explicit_attempt() -> Result<()> {
        let mut p = Persistence::default();
        assert_eq!(POSITION_DELAY, 380);
        assert_eq!(p.mark(false), None);
        p.flush(|| panic!())?;
        assert_eq!(p.mark(true), Some(800));
        assert!(p.flush(|| bail!("full")).is_err());
        assert_eq!(p, Persistence::RetryPending);
        p.flush(|| Ok(()))?;
        assert_eq!(p, Persistence::Clean);
        assert_eq!(p.mark(true), Some(800));
        assert_eq!(p.mark(true), Some(800));
        Ok(())
    }
    #[test]
    fn atomic_save_preserves_the_destination_and_removes_failed_temporary_files() -> Result<()> {
        let dir = data().join(nonce());
        verify_atomic_save(&dir)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
    #[test]
    fn long_unicode_paths_preserve_the_atomic_save_contract() -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let root = data().join(nonce());
        let mut dir = root.clone();
        while dir.as_os_str().encode_wide().count() < 280 {
            dir.push("DesktopTwin 儲存測試");
        }
        verify_atomic_save(&dir)?;
        for folder in dir.ancestors().take_while(|p| p.starts_with(&root)) {
            fs::remove_dir(folder)?;
        }
        Ok(())
    }
    fn verify_atomic_save(dir: &Path) -> Result<()> {
        let dst = dir.join("settings.json");
        let mut cfg = Settings::decode("{}")?;
        cfg.save_to(dir)?;
        cfg.session.desktop_width = 1600;
        cfg.save_to(dir)?;
        let prior = fs::read_to_string(&dst)?;
        assert_eq!(Settings::decode(&prior)?.session.desktop_width, 1600);
        let future = Settings::decode(r#"{"SettingsVersion":9}"#)?;
        assert!(future.save_to(dir).is_err());
        assert_eq!(fs::read_to_string(&dst)?, prior);
        fs::remove_file(&dst)?;
        fs::create_dir(&dst)?;
        assert!(cfg.save_to(dir).is_err());
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        fs::remove_dir(dst)?;
        Ok(())
    }
    #[test]
    fn rejects_incompatible_documents_without_writing() {
        for s in ["null", "[]", "42", "{", r#"{"SettingsVersion":"9"}"#] {
            assert!(Settings::decode(s).is_err());
        }
        let v = Settings::decode(r#"{"SettingsVersion":3,"FutureFields":{"list":[1]}}"#).unwrap();
        assert!(v.protected());
        assert_eq!(v.extra["FutureFields"]["list"][0], 1);
        assert!(v.save().is_err());
    }
    #[test]
    fn preserves_fixed_resolution_and_position_v2() {
        let s=Settings::decode(r#"{"SettingsVersion":2,"Session":{"DesktopWidth":1600,"DesktopHeight":900,"SmartSizing":false},"Window":{"NormalPosition":{"Left":-1919,"Top":221},"SmallWindowMode":true}}"#).unwrap();
        assert_eq!(s.session.size(), (1600, 900));
        assert!(!s.session.smart_sizing && s.window.small_window_mode);
        let restored = Settings::decode(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(restored.window.normal_position.unwrap().left, -1919);
    }
    #[test]
    fn administrator_auto_launch_needs_valid_authorization() {
        let cfg=Settings::decode(r#"{"SettingsVersion":2,"Launch":{"TargetPath":"C:\\App.exe","RunAsAdministrator":true,"AutoLaunchOnConnect":true,"ElevatedAutoLaunchConsent":"not a token"}}"#).unwrap();
        assert!(!cfg.launch.permitted() && !cfg.launch.auto_launch_on_connect);
    }
    #[test]
    fn custom_resolution_input_and_messages() {
        for text in [
            "1920x1080",
            "1920 X 1080",
            "1920 × 1080",
            "1920，1080",
            "1920 1080",
        ] {
            assert_eq!(Session::parse_size(text), Ok((1920, 1080)));
        }
        for text in [
            "",
            "x",
            "1920",
            "1920xabc",
            "1920 1080 60",
            "1920xx1080",
            "640,480,",
        ] {
            assert_eq!(
                Session::parse_size(text).unwrap_err(),
                tr("Resolution.Error.NotInteger")
            );
        }
        for text in ["639 x 480", "7680x4321"] {
            let message = Session::parse_size(text).unwrap_err();
            assert!(!message.contains('{'));
            for bound in ["640", "480", "7680", "4320"] {
                assert!(message.contains(bound));
            }
        }
    }
    #[test]
    fn resolution_boundaries() {
        for sz in [(640, 480), (7680, 4320), (1600, 900), (1080, 1920)] {
            assert!(Session::valid(sz))
        }
        for sz in [
            (639, 480),
            (640, 479),
            (7681, 4320),
            (7680, 4321),
            (-1, 1000),
        ] {
            assert!(!Session::valid(sz))
        }
    }
}

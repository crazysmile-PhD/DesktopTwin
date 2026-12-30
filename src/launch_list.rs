//! Native, modal editor. Only the caller can persist or launch its result.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    common::*,
    settings::{LIST_LIMIT, LaunchItem},
};
use std::cell::RefCell;
use windows_sys::Win32::UI::Controls::*;

pub enum Choice {
    Cancel,
    Save(Vec<LaunchItem>),
    Run(Vec<LaunchItem>),
}

const TITLE: &str = "DesktopTwin · 管理员启动清单";
const LIST: i32 = 101;
const ADD: i32 = 102;
const REMOVE: i32 = 103;
const ALL: i32 = 104;
const NONE: i32 = 105;
const SAVE: i32 = 106;
const RUN: i32 = 107;
const COUNT: i32 = 108;
const HINT: i32 = 111;

struct Editor {
    items: Vec<LaunchItem>,
    can_run: bool,
    fonts: [HFONT; 2],
    error: Option<anyhow::Error>,
}

// Add the entire selection or leave the original list untouched. Retain
// shortcut paths since different links can point to the same executable.
fn append(items: &mut Vec<LaunchItem>, paths: Vec<String>) -> Result<usize> {
    let mut next = items.clone();
    let mut at = 0;
    for source in paths {
        ensure!(
            LaunchItem::valid_source(&source),
            "请选择本机 .exe 或 .lnk 文件。"
        );
        let key = source.to_lowercase();
        if let Some(i) = next.iter().position(|v| v.source.to_lowercase() == key) {
            next[i].checked = true;
            at = i;
        } else {
            ensure!(
                next.len() < LIST_LIMIT,
                "清单最多可添加 {LIST_LIMIT} 个程序。"
            );
            at = next.len();
            next.push(LaunchItem {
                source,
                checked: true,
            });
        }
    }
    *items = next;
    Ok(at)
}

unsafe fn set_state(list: HWND, i: usize, mask: u32, state: u32) -> Result<()> {
    let row = LVITEMW {
        stateMask: mask,
        state,
        ..Default::default()
    };
    ensure!(
        SendMessageW(list, LVM_SETITEMSTATE, i, &row as *const _ as isize) != 0,
        "无法更新勾选状态。"
    );
    Ok(())
}

impl Editor {
    unsafe fn init(&mut self, h: HWND) -> Result<()> {
        SetWindowTextW(h, w(TITLE).as_ptr());
        let work = crate::ui::monitor(h, false);
        let (mw, mh) = (work.right - work.left, work.bottom - work.top);
        let dpi = (GetDpiForWindow(h) as i32)
            .min(mw * 96 / 480)
            .min(mh * 96 / 340);
        let dp = |v: i32| (v * dpi + 48) / 96;
        let (width, height) = (dp(790).min(mw), dp(448).min(mh));
        yes(SetWindowPos(
            h,
            null_mut(),
            work.left + (mw - width) / 2,
            work.top + (mh - height) / 2,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        ))?;
        let (width, height) = client(h);
        let font = |size, weight| {
            CreateFontW(
                -dp(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w("Microsoft YaHei UI").as_ptr(),
            )
        };
        self.fonts = [font(14, 400), font(19, 600)];
        let control = |id: i32, class: &str, label: &str, style, x, y, cx, cy| -> Result<HWND> {
            let edge = if id == LIST { WS_EX_CLIENTEDGE } else { 0 };
            let c = CreateWindowExW(
                edge,
                w(class).as_ptr(),
                w(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                cx,
                cy,
                h,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            if c.is_null() {
                return Err(err());
            }
            SendMessageW(c, WM_SETFONT, self.fonts[(id == 110) as usize] as usize, 0);
            Ok(c)
        };
        let left = dp(18);
        let inner = width - left * 2;
        control(
            110,
            "STATIC",
            "立即以管理员权限启动以下程序",
            0,
            left,
            dp(12),
            inner - dp(125),
            dp(30),
        )?;
        control(
            COUNT,
            "STATIC",
            "",
            0,
            width - dp(138),
            dp(18),
            dp(120),
            dp(22),
        )?;
        control(HINT, "STATIC", "", 0, left, dp(48), inner, dp(23))?;
        for (id, label, x, cx) in [
            (ADD, "＋ 添加程序…", left, 124),
            (REMOVE, "从清单移除", dp(150), 108),
            (ALL, "全选", width - dp(176), 68),
            (NONE, "全不选", width - dp(100), 82),
        ] {
            control(id, "BUTTON", label, WS_TABSTOP, x, dp(78), dp(cx), dp(32))?;
        }
        let list = control(
            LIST,
            "SysListView32",
            "程序清单",
            WS_TABSTOP | LVS_REPORT | LVS_NOSORTHEADER | LVS_SINGLESEL | LVS_SHOWSELALWAYS,
            left,
            dp(120),
            inner,
            height - dp(186),
        )?;
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP)
                as isize,
        );
        let first = dp(204).min(inner / 3);
        for (i, (label, cx)) in [("程序", first), ("完整路径", inner - first - dp(24))]
            .into_iter()
            .enumerate()
        {
            let mut text = w(label);
            let col = LVCOLUMNW {
                mask: LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM,
                cx,
                pszText: text.as_mut_ptr(),
                iSubItem: i as i32,
                ..Default::default()
            };
            ensure!(
                SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as isize) >= 0,
                "无法显示清单列。"
            );
        }
        for (id, label, right, cx) in [
            (RUN, "", 428, 204),
            (SAVE, "仅保存", 214, 102),
            (IDCANCEL, "取消", 102, 84),
        ] {
            control(
                id,
                "BUTTON",
                label,
                WS_TABSTOP,
                width - dp(right),
                height - dp(50),
                dp(cx),
                dp(34),
            )?;
        }
        // Give Run a shield, but never make Enter on a list row start programs.
        SendDlgItemMessageW(h, RUN, BCM_SETSHIELD, 0, 1);
        self.populate(h, 0)?;
        SetFocus(if self.items.is_empty() {
            GetDlgItem(h, ADD)
        } else {
            list
        });
        #[cfg(test)]
        tests::schedule_fixture(h)?;
        Ok(())
    }

    unsafe fn populate(&self, h: HWND, at: usize) -> Result<()> {
        let list = GetDlgItem(h, LIST);
        SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
        for (i, item) in self.items.iter().enumerate() {
            let stem = Path::new(&item.source)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&item.source);
            let mut name = w(stem);
            let mut row = LVITEMW {
                mask: LVIF_TEXT,
                iItem: i as i32,
                pszText: name.as_mut_ptr(),
                ..Default::default()
            };
            ensure!(
                SendMessageW(list, LVM_INSERTITEMW, 0, &row as *const _ as isize) == i as isize,
                "无法添加清单项。"
            );
            let mut path = w(&item.source);
            row.iSubItem = 1;
            row.pszText = path.as_mut_ptr();
            ensure!(
                SendMessageW(list, LVM_SETITEMTEXTW, i, &row as *const _ as isize) != 0,
                "无法显示路径。"
            );
            set_state(
                list,
                i,
                LVIS_STATEIMAGEMASK,
                (1 + item.checked as u32) << 12,
            )?;
        }
        if !self.items.is_empty() {
            let at = at.min(self.items.len() - 1);
            let selected = LVIS_FOCUSED | LVIS_SELECTED;
            set_state(list, at, selected, selected)?;
            SendMessageW(list, LVM_ENSUREVISIBLE, at, 0);
        }
        self.refresh(h);
        Ok(())
    }

    unsafe fn read_checks(&mut self, list: HWND) {
        for (i, item) in self.items.iter_mut().enumerate() {
            item.checked =
                SendMessageW(list, LVM_GETITEMSTATE, i, LVIS_STATEIMAGEMASK as isize) == 2 << 12;
        }
    }

    unsafe fn refresh(&self, h: HWND) {
        let count = self.items.iter().filter(|x| x.checked).count();
        let index =
            SendDlgItemMessageW(h, LIST, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
        let selected = self.items.get(index as usize);
        let hint = if self.items.is_empty() {
            "点击「添加程序」选择程序或桌面快捷方式，可以一次选择多个。"
        } else if !self.can_run {
            "可先保存清单。请在分身连接、允许控制且上次启动完成后再启动。"
        } else {
            "只启动勾选的程序，并记住本次选择。取消勾选不会移除程序。"
        };
        SetDlgItemTextW(h, HINT, w(hint).as_ptr());
        SetDlgItemTextW(
            h,
            COUNT,
            w(format!("已勾选 {count} / {}", self.items.len())).as_ptr(),
        );
        SetDlgItemTextW(h, RUN, w(format!("启动已勾选的程序 ({count})")).as_ptr());
        EnableWindow(GetDlgItem(h, RUN), (self.can_run && count > 0) as _);
        EnableWindow(GetDlgItem(h, REMOVE), selected.is_some() as _);
        EnableWindow(GetDlgItem(h, ALL), (count < self.items.len()) as _);
        EnableWindow(GetDlgItem(h, NONE), (count > 0) as _);
    }

    unsafe fn command(&mut self, h: HWND, id: i32) -> Result<()> {
        let list = GetDlgItem(h, LIST);
        if matches!(id, RUN | SAVE | ADD | REMOVE) {
            self.read_checks(list);
        }
        match id {
            ADD => {
                let selection = crate::pin_choice::choose(h).and_then(|paths| {
                    if paths.is_empty() {
                        return Ok(None);
                    }
                    append(&mut self.items, paths).map(Some)
                });
                match selection {
                    Ok(Some(at)) => {
                        self.populate(h, at)?;
                        SetFocus(list);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        MessageBoxW(
                            h,
                            w(format!("{e:#}")).as_ptr(),
                            w(TITLE).as_ptr(),
                            MB_ICONWARNING,
                        );
                    }
                }
            }
            REMOVE => {
                let i = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize)
                    as usize;
                if i < self.items.len() {
                    self.items.remove(i);
                    self.populate(h, i)?;
                    SetFocus(if self.items.is_empty() {
                        GetDlgItem(h, ADD)
                    } else {
                        list
                    });
                }
            }
            ALL | NONE => {
                for (i, item) in self.items.iter_mut().enumerate() {
                    item.checked = id == ALL;
                    set_state(
                        list,
                        i,
                        LVIS_STATEIMAGEMASK,
                        (1 + item.checked as u32) << 12,
                    )?;
                }
                self.refresh(h);
                SetFocus(list);
            }
            RUN if !self.can_run || !self.items.iter().any(|i| i.checked) => {}
            RUN | SAVE | IDCANCEL => {
                EndDialog(h, id as isize);
            }
            _ => {}
        }
        Ok(())
    }
}

unsafe extern "system" fn dialog(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, lp);
    }
    // DialogBox is synchronous. Inserting rows or updating checkbox images
    // can re-enter this procedure via WM_NOTIFY while the model is locked.
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const RefCell<Editor>;
    if ptr.is_null() {
        return 0;
    }
    let Ok(mut editor) = (*ptr).try_borrow_mut() else {
        return 0;
    };
    let result = match msg {
        WM_INITDIALOG => editor.init(h),
        WM_CLOSE => editor.command(h, IDCANCEL),
        WM_COMMAND if wp >> 16 == BN_CLICKED as usize => editor.command(h, wp as i32),
        WM_NOTIFY if wp == LIST as usize && lp != 0 => {
            let header = &*(lp as *const NMHDR);
            if header.code == LVN_ITEMCHANGED && header.hwndFrom == GetDlgItem(h, LIST) {
                editor.read_checks(header.hwndFrom);
                editor.refresh(h);
            }
            return 0;
        }
        _ => return 0,
    };
    if let Err(e) = result {
        editor.error = Some(e);
        EndDialog(h, IDCANCEL as isize);
    }
    (msg != WM_INITDIALOG) as isize
}

pub fn show(owner: HWND, items: Vec<LaunchItem>, can_run: bool) -> Result<Choice> {
    ensure!(
        items.len() <= LIST_LIMIT
            && items
                .iter()
                .all(|item| LaunchItem::valid_source(&item.source)),
        "无效的启动清单。"
    );
    #[repr(C, align(4))]
    struct Template(DLGTEMPLATE, [u16; 3]); // no menu, default class, empty caption
    let template = Template(
        DLGTEMPLATE {
            style: WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_CENTER | DS_MODALFRAME) as u32,
            cx: 320,
            cy: 180,
            ..Default::default()
        },
        [0; 3],
    );
    let state = RefCell::new(Editor {
        items,
        can_run,
        fonts: [null_mut(); 2],
        error: None,
    });
    let result = unsafe {
        yes(InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as _,
            dwICC: ICC_LISTVIEW_CLASSES,
        }))?;
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            &template.0,
            owner,
            Some(dialog),
            &state as *const _ as isize,
        )
    };
    let editor = state.into_inner();
    for font in editor.fonts {
        if !font.is_null() {
            unsafe {
                DeleteObject(font);
            }
        }
    }
    if let Some(e) = editor.error {
        return Err(e);
    }
    match result as i32 {
        IDCANCEL => Ok(Choice::Cancel),
        SAVE => Ok(Choice::Save(editor.items)),
        RUN => Ok(Choice::Run(editor.items)),
        _ => bail!("无法打开管理员启动清单。"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    thread_local! {
        static ACTION:std::cell::Cell<i32>=const{std::cell::Cell::new(0)};
        static ERROR:RefCell<Option<anyhow::Error>>=const{RefCell::new(None)};
    }
    pub(super) unsafe fn schedule_fixture(h: HWND) -> Result<()> {
        if ACTION.get() != 0 {
            ensure!(SetTimer(h, 541, 170, Some(exercise)) != 0);
        }
        Ok(())
    }
    unsafe extern "system" fn exercise(h: HWND, _msg: u32, n: usize, _time: u32) {
        KillTimer(h, n);
        if let Err(e) = exercise_controls(h, ACTION.get()) {
            ERROR.replace(Some(e));
            EndDialog(h, IDCANCEL as _);
        }
    }
    unsafe fn exercise_controls(h: HWND, action: i32) -> Result<()> {
        let list = GetDlgItem(h, LIST);
        let click = |id| SendDlgItemMessageW(h, id, BM_CLICK, 0, 0);
        ensure!(SendMessageW(list, LVM_GETITEMCOUNT, 0, 0) == 3);
        click(NONE);
        ensure!(IsWindowEnabled(GetDlgItem(h, RUN)) == 0);
        click(ALL);
        set_state(list, 1, LVIS_STATEIMAGEMASK, 1 << 12)?;
        ensure!(SendMessageW(list, LVM_GETITEMSTATE, 1, LVIS_STATEIMAGEMASK as _) == 1 << 12);
        if action == RUN {
            ensure!(IsWindowEnabled(GetDlgItem(h, RUN)) != 0);
            if let Some(dst) = env::var_os("DT_LIST_PREVIEW") {
                preview(h, dst)?;
            }
        } else {
            ensure!(IsWindowEnabled(GetDlgItem(h, RUN)) == 0);
            click(REMOVE);
        }
        click(action);
        Ok(())
    }

    // Paint only this synthetic dialog into an in-memory bitmap.
    unsafe fn preview(h: HWND, dst: std::ffi::OsString) -> Result<()> {
        let r = rect(h);
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        let dc = CreateCompatibleDC(null_mut());
        ensure!(!dc.is_null());
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as _;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        ensure!(!bmp.is_null() && !bits.is_null());
        let old = SelectObject(dc, bmp);
        SendMessageW(
            h,
            WM_PRINT,
            dc as _,
            (PRF_NONCLIENT | PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as _,
        );
        GdiFlush();
        let rgb = std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize)
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|[b, g, r, _]| [*r, *g, *b])
            .collect::<Vec<_>>();
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        let mut encoder =
            png::Encoder::new(fs::File::create_new(dst)?, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header()?.write_image_data(&rgb)?;
        Ok(())
    }
    #[test]
    #[ignore = "Uses the native checklist on an isolated Windows test desktop"]
    fn native_checklist_controls() -> Result<()> {
        let mut items = Vec::new();
        append(
            &mut items,
            vec![
                r"C:\Games\HoYoPlay.lnk".into(),
                r"C:\Tools\Guide.exe".into(),
                r"C:\Tools\BetterGI\BetterGI.exe".into(),
            ],
        )?;
        for action in [RUN, SAVE, IDCANCEL] {
            ACTION.set(action);
            let choice = show(null_mut(), items.clone(), action == RUN)?;
            ACTION.set(0);
            if let Some(e) = ERROR.take() {
                return Err(e);
            }
            match choice {
                Choice::Run(rows) => {
                    assert_eq!(action, RUN);
                    assert_eq!(
                        rows.iter().map(|x| x.checked).collect::<Vec<_>>(),
                        [true, false, true]
                    );
                }
                Choice::Save(rows) => {
                    assert_eq!(action, SAVE);
                    assert_eq!(rows.len(), 2);
                    assert_eq!(rows[0].source, items[1].source);
                }
                Choice::Cancel => assert_eq!(action, IDCANCEL),
            }
        }
        Ok(())
    }

    #[test]
    fn adds_links_once_and_rechecks_without_reordering() -> Result<()> {
        let mut items = Vec::new();
        append(&mut items, vec![r"C:\A.exe".into(), r"C:\A.lnk".into()])?;
        items[0].checked = false;
        assert_eq!(append(&mut items, vec![r"c:\a.EXE".into()])?, 0);
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.checked));
        assert_eq!(items[0].source, r"C:\A.exe");
        assert_eq!(items[1].source, r"C:\A.lnk");
        Ok(())
    }

    #[test]
    fn invalid_or_oversized_batch_leaves_checks_unchanged() {
        let mut items = vec![LaunchItem {
            source: r"C:\A.exe".into(),
            checked: false,
        }];
        let initial = items.clone();
        assert!(append(&mut items, vec![r"C:\A.exe".into(), "test.cmd".into()]).is_err());
        assert_eq!(items, initial);
        let many = (0..LIST_LIMIT).map(|n| format!(r"C:\{n}.exe")).collect();
        assert!(append(&mut items, many).is_err());
        assert_eq!(items, initial);
    }
}

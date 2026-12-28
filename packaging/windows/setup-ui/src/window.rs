//! Standalone, per-user setup window with standard keyboard-accessible Win32
//! buttons. NSIS never calls into GDI or waits on an unpumped window.
use crate::paint::{wide, Art, ButtonState, Scale, HEIGHT, WIDTH};
use crate::{Command, Options, Reply, NEXT};
use std::cell::{Cell, RefCell};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, Sender};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{BST_CHECKED, WM_MOUSELEAVE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Start,
    Copy,
    Commit,
    Cancelling,
    Success,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Control {
    Open = 1,
    Back,
    Shortcut,
    Min,
    Close,
}

use Control::*;
const BUTTONS: [Control; 5] = [Shortcut, Open, Back, Min, Close];
impl Control {
    pub fn label(self, phase: Phase) -> &'static str {
        match self {
            Open if phase == Phase::Success => "Открыть",
            Open => "Установить",
            Back if phase == Phase::Start => "Отмена",
            Back if phase == Phase::Copy => "Отменить",
            Back => "Закрыть",
            Shortcut => "Создать ярлык на рабочем столе",
            Min => "Свернуть",
            Close => "Закрыть",
        }
    }

    pub fn layout(self, phase: Phase) -> [i32; 4] {
        match self {
            Open => [534, 397, 168, 48],
            Back if matches!(phase, Phase::Copy | Phase::Error) => [578, 397, 124, 48],
            Back => [420, 397, 110, 48],
            Shortcut => [426, 295, 276, 45],
            Min => [644, 0, 48, 44],
            Close => [692, 0, 48, 44],
        }
    }

    fn visible(self, phase: Phase) -> bool {
        match self {
            Open => matches!(phase, Phase::Start | Phase::Success),
            Back => !matches!(phase, Phase::Commit | Phase::Cancelling),
            Shortcut => phase == Phase::Start,
            Min | Close => true,
        }
    }
}

struct Ui {
    art: Art,
    path: String,
    phase: Cell<Phase>,
    shortcut: Cell<bool>,
    existing: bool,
    hot: Cell<HWND>,
    progress: Cell<u32>,
    // Only the staging directory created by this invocation is measured.
    tracking: RefCell<Option<(PathBuf, u64)>>,
    rx: Receiver<Command>,
    tx: Sender<Reply>,
    keyboard: Cell<bool>,
}

impl Ui {
    unsafe fn add_controls(&self, window: HWND) -> bool {
        for id in BUTTONS {
            let style = if id == Shortcut {
                BS_AUTOCHECKBOX
            } else {
                BS_PUSHBUTTON
            };
            let child = CreateWindowExW(
                0,
                w!("BUTTON"),
                null(),
                WS_CHILD | WS_TABSTOP | style as u32,
                0,
                0,
                1,
                1,
                window,
                id as usize as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            if child.is_null() || SetWindowSubclass(child, Some(button_proc), id as usize, 0) == 0 {
                return false;
            }
        }
        if self.existing {
            let checkbox = GetDlgItem(window, Shortcut as i32);
            SendMessageW(checkbox, BM_SETCHECK, BST_CHECKED as usize, 0);
            EnableWindow(checkbox, 0);
        }
        self.layout(window, Phase::Start);
        true
    }

    unsafe fn layout(&self, hwnd: HWND, phase: Phase) {
        self.phase.set(phase);
        self.hot.set(null_mut());
        self.keyboard.set(false);
        for id in BUTTONS {
            let child = GetDlgItem(hwnd, id as i32);
            if id.visible(phase) {
                let r = self.art.scale.bounds(id.layout(phase));
                SetWindowTextW(child, wide(id.label(phase)).as_ptr());
                MoveWindow(child, r.left, r.top, r.right - r.left, r.bottom - r.top, 0);
                if id == Close {
                    EnableWindow(
                        child,
                        (!matches!(phase, Phase::Commit | Phase::Cancelling)) as i32,
                    );
                }
                ShowWindow(child, SW_SHOWNA);
                InvalidateRect(child, null(), 0);
            } else {
                ShowWindow(child, SW_HIDE);
            }
        }
        SetFocus(hwnd);
        InvalidateRect(hwnd, null(), 0);
        UpdateWindow(hwnd);
    }

    unsafe fn click(&self, hwnd: HWND, id: Control) {
        let phase = self.phase.get();
        if !id.visible(phase) {
            return;
        }
        match (id, phase) {
            (Min, _) => {
                ShowWindow(hwnd, SW_MINIMIZE);
            }
            (Shortcut, _) => {
                InvalidateRect(GetDlgItem(hwnd, id as i32), null(), 0);
            }
            (Open, Phase::Start) => {
                let checked = SendMessageW(GetDlgItem(hwnd, Shortcut as i32), BM_GETCHECK, 0, 0)
                    == BST_CHECKED as isize;
                self.shortcut.set(checked);
                self.layout(hwnd, Phase::Copy);
                let _ = self.tx.send(Reply::Install(checked && !self.existing));
            }
            (Close | Back, Phase::Copy) => self.layout(hwnd, Phase::Cancelling),
            (Close | Back, Phase::Start) => self.end(hwnd, Reply::Cancel),
            (Open, Phase::Success) => self.end(hwnd, Reply::Open),
            (Close | Back, Phase::Success | Phase::Error) => self.end(hwnd, Reply::Close),
            _ => {}
        }
    }

    unsafe fn end(&self, hwnd: HWND, reply: Reply) {
        let _ = self.tx.send(reply);
        DestroyWindow(hwnd);
    }

    unsafe fn receive(&self, hwnd: HWND) {
        let Ok(cmd) = self.rx.try_recv() else { return };
        match cmd {
            Command::Extract(path, bytes) => {
                self.tracking.replace(Some((path, bytes.max(1))));
                SetTimer(hwnd, 1, 60, None);
                self.sample(hwnd);
            }
            Command::Commit => {
                KillTimer(hwnd, 1);
                self.tracking.take();
                // Once the first file can be replaced, cancellation is no longer
                // offered. Any error from here triggers NSIS rollback instead.
                let reply = if self.phase.get() == Phase::Cancelling {
                    Reply::Cancel
                } else {
                    self.progress.set(96);
                    self.layout(hwnd, Phase::Commit);
                    Reply::Commit
                };
                let _ = self.tx.send(reply);
            }
            Command::Finish(result) => {
                KillTimer(hwnd, 1);
                self.tracking.take();
                match result.as_str() {
                    "cancel" => self.end(hwnd, Reply::Close),
                    "ok" | "no-shortcut" => {
                        if result == "no-shortcut" {
                            self.shortcut.set(false);
                        }
                        self.layout(hwnd, Phase::Success);
                    }
                    _ => self.layout(hwnd, Phase::Error),
                }
            }
        }
    }

    unsafe fn sample(&self, hwnd: HWND) {
        if self.phase.get() != Phase::Copy || IsIconic(hwnd) != 0 {
            return;
        }
        let track = self.tracking.borrow();
        let Some((folder, total)) = track.as_ref() else {
            return;
        };
        let copied = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            // Directory entries can report zero until CloseHandle. A query-only
            // handle sees the current length without blocking the writer.
            .filter_map(|f| {
                let info = f.metadata().ok()?;
                if !info.is_file() || info.len() != 0 {
                    return Some(info);
                }
                std::fs::OpenOptions::new()
                    .read(true)
                    .access_mode(0)
                    .open(f.path())
                    .and_then(|file| file.metadata())
                    .ok()
            })
            .filter(|m| m.is_file())
            .fold(0u64, |sum, m| sum.saturating_add(m.len()));
        // The last 6% is reserved for committing files, registry and links.
        let progress = self
            .progress
            .get()
            .max(4 + (90 * copied.min(*total) / total) as u32);
        if self.progress.replace(progress) != progress {
            InvalidateRect(hwnd, &self.art.scale.bounds([34, 282, 675, 68]), 0);
        }
    }

    unsafe fn key(&self, hwnd: HWND, key: u16) -> bool {
        let focus = GetFocus();
        match key {
            VK_ESCAPE => self.click(hwnd, Back),
            VK_TAB => {
                self.keyboard.set(true);
                let prev = GetKeyState(VK_SHIFT as i32) < 0;
                let start = if focus == hwnd { null_mut() } else { focus };
                let next = GetNextDlgTabItem(hwnd, start, prev as i32);
                if !next.is_null() {
                    SetFocus(next);
                    InvalidateRect(next, null(), 0);
                }
            }
            VK_RETURN => {
                let selected = BUTTONS
                    .iter()
                    .find(|id| GetDlgItem(hwnd, **id as i32) == focus)
                    .copied();
                if let Some(id) = selected {
                    if id == Shortcut {
                        SendMessageW(focus, BM_CLICK, 0, 0);
                    } else {
                        self.click(hwnd, id);
                    }
                } else if self.phase.get() == Phase::Error {
                    self.click(hwnd, Back);
                } else {
                    self.click(hwnd, Open);
                }
            }
            _ => return false,
        }
        true
    }
}

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    let parent = GetParent(hwnd);
    let Some(ui) = (GetWindowLongPtrW(parent, GWLP_USERDATA) as *const Ui).as_ref() else {
        return DefSubclassProc(hwnd, msg, wp, lp);
    };
    let Some(&button) = BUTTONS.iter().find(|b| **b as usize == id) else {
        return DefSubclassProc(hwnd, msg, wp, lp);
    };
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT | WM_PRINTCLIENT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = if msg == WM_PAINT {
                BeginPaint(hwnd, &mut paint)
            } else {
                wp as HDC
            };
            let state = ButtonState {
                hot: ui.hot.get() == hwnd,
                down: SendMessageW(hwnd, BM_GETSTATE, 0, 0) & (BST_PUSHED as isize) != 0,
                focus: ui.keyboard.get() && GetFocus() == hwnd,
                checked: button == Shortcut
                    && SendMessageW(hwnd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize,
                disabled: IsWindowEnabled(hwnd) == 0,
            };
            ui.art.draw_control(dc, button, ui.phase.get(), state);
            if msg == WM_PAINT {
                EndPaint(hwnd, &paint);
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            if ui.hot.replace(hwnd) != hwnd {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            if ui.hot.get() == hwnd {
                ui.hot.set(null_mut());
            }
            InvalidateRect(hwnd, null(), 0);
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            return 1;
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_LBUTTONDOWN | WM_LBUTTONUP | BM_SETCHECK | BM_SETSTATE
        | WM_ENABLE => {
            if msg == WM_LBUTTONDOWN {
                ui.keyboard.set(false);
            }
            let result = DefSubclassProc(hwnd, msg, wp, lp);
            if IsWindow(hwnd) != 0 {
                InvalidateRect(hwnd, null(), 0);
            }
            return result;
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(ui) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ui).as_ref() else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            ui.art.draw(
                dc,
                paint.rcPaint,
                ui.phase.get(),
                ui.shortcut.get(),
                &ui.path,
                ui.progress.get(),
            );
            EndPaint(hwnd, &paint);
        }
        WM_NCHITTEST => {
            let mut point = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut point);
            if point.y < ui.art.scale.px(46) && point.x < ui.art.scale.px(644) {
                return HTCAPTION as isize;
            }
            return HTCLIENT as isize;
        }
        WM_COMMAND => {
            if let Some(&id) = BUTTONS.iter().find(|b| **b as usize == wp) {
                if GetDlgItem(hwnd, id as i32) == lp as HWND {
                    ui.click(hwnd, id);
                }
            }
        }
        WM_TIMER if wp == 1 => ui.sample(hwnd),
        NEXT => ui.receive(hwnd),
        WM_CLOSE => ui.click(hwnd, Close),
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

pub fn run(opts: Options, rx: Receiver<Command>, tx: Sender<Reply>) {
    // All window data and GDI resources live on this thread, through WM_DESTROY.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = w!("ExtraTools.RSSetup.1");
        let icon = LoadImageW(
            null_mut(),
            wide(&opts.resources.join("app.ico").to_string_lossy()).as_ptr(),
            IMAGE_ICON,
            48,
            48,
            LR_LOADFROMFILE,
        ) as HICON;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&wc) != 0 {
            message_loop(opts, rx, tx, icon, class, instance);
            UnregisterClassW(class, instance);
        }
        if !icon.is_null() {
            DestroyIcon(icon);
        }
    }
}

unsafe fn message_loop(
    opts: Options,
    rx: Receiver<Command>,
    tx: Sender<Reply>,
    icon: HICON,
    class: *const u16,
    instance: HINSTANCE,
) {
    let mut work = RECT::default();
    if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) == 0 {
        work.right = GetSystemMetrics(SM_CXSCREEN);
        work.bottom = GetSystemMetrics(SM_CYSCREEN);
    }
    let (screen_w, screen_h) = (work.right - work.left, work.bottom - work.top);
    let dc = GetDC(null_mut());
    if dc.is_null() {
        return;
    }
    let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32 / 96.;
    let scale = Scale(
        dpi.min((screen_w - 16) as f32 / WIDTH as f32)
            .min((screen_h - 16) as f32 / HEIGHT as f32)
            .clamp(0.5, 4.0),
    );
    let art = Art::new(dc, scale, &opts, icon);
    ReleaseDC(null_mut(), dc);
    let Some(art) = art else { return };
    let (w, h) = (scale.px(WIDTH), scale.px(HEIGHT));
    let folder = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let path = if !folder.is_empty() && opts.location.starts_with(&folder) {
        opts.location.replacen(&folder, "%LOCALAPPDATA%", 1)
    } else {
        opts.location
    };
    let ui = Box::new(Ui {
        art,
        path,
        phase: Cell::new(Phase::Start),
        shortcut: Cell::new(opts.has_shortcut),
        existing: opts.has_shortcut,
        hot: Cell::new(null_mut()),
        progress: Cell::new(0),
        tracking: RefCell::new(None),
        rx,
        tx,
        keyboard: Cell::new(false),
    });
    let hwnd = CreateWindowExW(
        WS_EX_APPWINDOW,
        class,
        w!("Установка Яндекс Музыка RS"),
        WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN,
        work.left + (screen_w - w) / 2,
        work.top + (screen_h - h) / 2,
        w,
        h,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        return;
    }
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*ui as *const Ui) as isize);
    let d = scale.px(32);
    let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
    if !region.is_null() && SetWindowRgn(hwnd, region, 0) == 0 {
        DeleteObject(region);
    }
    if !ui.add_controls(hwnd) {
        DestroyWindow(hwnd);
        return;
    }
    ShowWindow(hwnd, SW_SHOWNORMAL);
    SetForegroundWindow(hwnd);
    UpdateWindow(hwnd);
    let _ = ui.tx.send(Reply::Ready(hwnd as usize));
    let mut message = MSG::default();
    while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
        if message.message == WM_KEYDOWN && ui.key(hwnd, message.wParam as u16) {
            continue;
        }
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    if IsWindow(hwnd) != 0 {
        DestroyWindow(hwnd);
    }
}

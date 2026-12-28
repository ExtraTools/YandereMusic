//! Windows x64 Unicode NSIS plug-in. Only presentation runs on the UI thread.
//! NSIS owns the mutex, destination, extraction, rollback and shortcuts.
#![cfg(windows)]

mod paint;
mod window;

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::{mpsc, Mutex};
use std::thread;

use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GPTR};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

struct Options {
    location: String,
    resources: PathBuf,
    version: String,
    has_shortcut: bool,
}

enum Command {
    Extract(PathBuf, u64),
    Commit,
    Finish(String),
}

enum Reply {
    Ready(usize),
    Install(bool),
    Cancel,
    Commit,
    Open,
    Close,
}

const NEXT: u32 = WM_APP + 18;

struct Session {
    hwnd: usize,
    ui: thread::JoinHandle<()>,
    commands: mpsc::Sender<Command>,
    replies: mpsc::Receiver<Reply>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

impl Session {
    fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
            && unsafe { PostMessageW(self.hwnd as HWND, NEXT, 0, 0) != 0 }
    }
}

fn start(opts: Options) -> &'static str {
    let mut slot = SESSION.lock().unwrap();
    if slot.is_some() {
        return "error";
    }
    let (to_ui, commands) = mpsc::channel();
    let (to_nsis, replies) = mpsc::channel();
    let Ok(ui) = thread::Builder::new()
        .name("rs-setup".into())
        .spawn(move || window::run(opts, commands, to_nsis))
    else {
        return "error";
    };
    let Ok(Reply::Ready(hwnd)) = replies.recv() else {
        let _ = ui.join();
        return "error";
    };
    match replies.recv() {
        Ok(Reply::Install(shortcut)) => {
            *slot = Some(Session {
                hwnd,
                ui,
                commands: to_ui,
                replies,
            });
            if shortcut {
                "1"
            } else {
                "0"
            }
        }
        reply => {
            let _ = ui.join();
            if matches!(reply, Ok(Reply::Cancel)) {
                "cancel"
            } else {
                "error"
            }
        }
    }
}

fn command(cmd: Command) -> &'static str {
    let mut slot = SESSION.lock().unwrap();
    let Some(s) = slot.as_ref() else {
        return "error";
    };
    let finishing = matches!(cmd, Command::Finish(_));
    let wait = !matches!(cmd, Command::Extract(..));
    let result = if !s.send(cmd) {
        "error"
    } else if !wait {
        "ok"
    } else {
        match s.replies.recv() {
            Ok(Reply::Commit) => "ok",
            Ok(Reply::Cancel) => "cancel",
            Ok(Reply::Open) => "open",
            Ok(Reply::Close) => "close",
            _ => "error",
        }
    };
    // Finish is the final call before NSIS can unload the plug-in.
    if finishing {
        let _ = slot.take().unwrap().ui.join();
    }
    result
}

// Unicode stack_t from NSIS ExDLL. NSIS allocates a fixed string_size in
// UTF-16 code units per entry and transfers ownership of popped entries.
#[repr(C)]
struct Entry {
    next: *mut Entry,
    text: [u16; 1],
}
struct Stack {
    head: *mut *mut Entry,
    capacity: usize,
}

impl Stack {
    unsafe fn pop(&self) -> String {
        let item = *self.head;
        if item.is_null() {
            return String::new();
        }
        *self.head = (*item).next;
        let src = ptr::addr_of!((*item).text).cast::<u16>();
        let mut len = 0;
        while len < self.capacity && *src.add(len) != 0 {
            len += 1;
        }
        let value = String::from_utf16_lossy(std::slice::from_raw_parts(src, len));
        GlobalFree(item.cast());
        value
    }

    unsafe fn push(&self, value: &str) {
        let bytes = std::mem::size_of::<Entry>() + self.capacity * 2;
        let item = GlobalAlloc(GPTR, bytes).cast::<Entry>();
        if item.is_null() {
            return;
        }
        (*item).next = *self.head;
        let dst = ptr::addr_of_mut!((*item).text).cast::<u16>();
        for (i, ch) in value.encode_utf16().take(self.capacity - 1).enumerate() {
            *dst.add(i) = ch;
        }
        *self.head = item;
    }
}

macro_rules! plugin {
    ($entry:ident, $stack:ident, $result:expr) => {
        #[no_mangle]
        unsafe extern "C" fn $entry(
            _: HWND,
            string_size: i32,
            _: *mut u16,
            stack: *mut *mut Entry,
            _: *mut c_void,
        ) {
            if stack.is_null() || !(8..=65536).contains(&string_size) {
                return;
            }
            let $stack = Stack {
                head: stack,
                capacity: string_size as usize,
            };
            $stack.push($result);
        }
    };
}

plugin!(
    Start,
    s,
    start(Options {
        location: s.pop(),
        resources: PathBuf::from(s.pop()),
        version: s.pop(),
        has_shortcut: s.pop() == "1",
    })
);
plugin!(
    Extract,
    s,
    command(Command::Extract(
        PathBuf::from(s.pop()),
        s.pop().parse().unwrap_or(0)
    ))
);
plugin!(Commit, s, command(Command::Commit));
plugin!(Finish, s, command(Command::Finish(s.pop())));

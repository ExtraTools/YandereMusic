//! Device-independent 740 × 476 layout. Cache the expensive artwork, then
//! composite changes into a back buffer to avoid white flashes on Windows.
use super::window::{Control, Phase};
use super::Options;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HANDLE, RECT, SIZE};
use windows_sys::Win32::Graphics::{Gdi::*, GdiPlus as gp};
use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL, HICON};

pub const WIDTH: i32 = 740;
pub const HEIGHT: i32 = 476;
const BG: u32 = 0xff0d0d0f;
const WHITE: u32 = 0xfff8f6f7;
const DIM: u32 = 0xffb5b2bc;
const YELLOW: u32 = 0xffffe51b;
const INK: u32 = 0xff120f09;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[derive(Clone, Copy)]
pub struct Scale(pub f32);
impl Scale {
    pub fn px(self, v: i32) -> i32 {
        (self.0 * v as f32).round() as i32
    }
    pub fn bounds(self, r: [i32; 4]) -> RECT {
        let [x, y, w, h] = r;
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }
}

struct Runtime {
    token: usize,
    fonts: [HANDLE; 2],
}

impl Runtime {
    unsafe fn new() -> Option<Self> {
        let mut token = 0;
        let input = gp::GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        if gp::GdiplusStartup(&mut token, &input, null_mut()) != gp::Ok {
            return None;
        }
        let register = |face: &[u8]| {
            let mut n = 0;
            AddFontMemResourceEx(face.as_ptr().cast(), face.len() as u32, null(), &raw mut n)
        };
        let fonts = [
            register(include_bytes!("../assets/Text.ttf")),
            register(include_bytes!("../assets/Title.ttf")),
        ];
        Some(Self { token, fonts })
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts {
                if !font.is_null() {
                    RemoveFontMemResourceEx(font);
                }
            }
            gp::GdiplusShutdown(self.token);
        }
    }
}

struct Layer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pixels: *const u32,
    stride: usize,
    rows: usize,
    g: *mut gp::GpGraphics,
    scale: Scale,
}

impl Layer {
    fn dib(w: i32, h: i32) -> BITMAPINFO {
        BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    unsafe fn new(screen: HDC, window: Scale, n: i32) -> Option<Self> {
        let (w, h) = (window.px(WIDTH) * n, window.px(HEIGHT) * n);
        let scale = Scale(window.0 * n as f32);
        let dc = CreateCompatibleDC(screen);
        if dc.is_null() {
            return None;
        }
        let mut pixels = null_mut();
        let bitmap = CreateDIBSection(
            screen,
            &Self::dib(w, h),
            DIB_RGB_COLORS,
            &mut pixels,
            null_mut(),
            0,
        );
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        if pixels.is_null() || old.is_null() {
            DeleteDC(dc);
            DeleteObject(bitmap);
            return None;
        }
        std::ptr::write_bytes(pixels.cast::<u32>(), 0, (w * h) as usize);
        let mut layer = Self {
            dc,
            bitmap,
            old,
            pixels: pixels.cast(),
            stride: w as usize,
            rows: h as usize,
            g: null_mut(),
            scale,
        };
        if gp::GdipCreateFromHDC(dc, &mut layer.g) != gp::Ok {
            return None;
        }
        gp::GdipSetSmoothingMode(layer.g, gp::SmoothingModeAntiAlias);
        gp::GdipSetInterpolationMode(layer.g, gp::InterpolationModeHighQualityBicubic);
        SetBkMode(dc, TRANSPARENT as i32);
        Some(layer)
    }

    fn px(&self, v: i32) -> i32 {
        self.scale.px(v)
    }

    fn fill(&self, rect: [i32; 4], radius: i32, color: u32) {
        let [x, y, w, h] = rect;
        if w <= 0 || h <= 0 {
            return;
        }
        let d = self.px((2 * radius).min(w).min(h));
        let (x, y, w, h) = (self.px(x), self.px(y), self.px(w), self.px(h));
        unsafe {
            let mut brush = null_mut();
            if gp::GdipCreateSolidFill(color, &mut brush) != gp::Ok {
                return;
            }
            let brush = brush.cast();
            let mut path = null_mut();
            if d < 2 || gp::GdipCreatePath(gp::FillModeWinding, &mut path) != gp::Ok {
                gp::GdipFillRectangleI(self.g, brush, x, y, w, h);
            } else {
                for (xx, yy, angle) in [
                    (x, y, 180.),
                    (x + w - d, y, 270.),
                    (x + w - d, y + h - d, 0.),
                    (x, y + h - d, 90.),
                ] {
                    gp::GdipAddPathArcI(path, xx, yy, d, d, angle, 90.);
                }
                gp::GdipClosePathFigure(path);
                gp::GdipFillPath(self.g, brush, path);
                gp::GdipDeletePath(path);
            }
            gp::GdipDeleteBrush(brush);
        }
    }

    fn stroke(&self, points: &[(i32, i32)], width: f32, color: u32) {
        let p: Vec<_> = points
            .iter()
            .map(|&(x, y)| gp::Point {
                X: self.px(x),
                Y: self.px(y),
            })
            .collect();
        unsafe {
            let mut pen = null_mut();
            if gp::GdipCreatePen1(color, width * self.scale.0, gp::UnitPixel, &mut pen) != gp::Ok {
                return;
            }
            gp::GdipSetPenLineCap197819(pen, gp::LineCapRound, gp::LineCapRound, gp::DashCapRound);
            gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
            gp::GdipDrawLinesI(self.g, pen, p.as_ptr(), p.len() as i32);
            gp::GdipDeletePen(pen);
        }
    }

    fn text(
        &self,
        text: &str,
        bounds: [i32; 4],
        size: i32,
        bold: bool,
        color: u32,
        flags: u32,
    ) -> i32 {
        let mut rect = self.scale.bounds(bounds);
        let face = wide(if bold {
            "RS Setup Title"
        } else {
            "RS Setup Text"
        });
        let value = wide(text);
        let mut metrics = SIZE::default();
        unsafe {
            let font = CreateFontW(
                -self.px(size),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                ANTIALIASED_QUALITY as u32,
                0,
                face.as_ptr(),
            );
            let old = SelectObject(self.dc, font);
            SetTextColor(
                self.dc,
                ((color >> 16) & 255) | (color & 0xff00) | ((color & 255) << 16),
            );
            if size > 30 {
                SetTextCharacterExtra(self.dc, -self.px(2));
            }
            GetTextExtentPoint32W(
                self.dc,
                value.as_ptr(),
                (value.len() - 1) as i32,
                &mut metrics,
            );
            DrawTextW(
                self.dc,
                value.as_ptr(),
                -1,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | flags,
            );
            if size > 30 {
                SetTextCharacterExtra(self.dc, 0);
            }
            SelectObject(self.dc, old);
            DeleteObject(font);
        }
        (metrics.cx as f32 / self.scale.0).round() as i32
    }

    fn heading(&self, opts: &Options, icon: HICON) {
        self.fill([0, 0, WIDTH, HEIGHT], 0, BG);
        let image = wide(&opts.resources.join("wave.jpg").to_string_lossy());
        unsafe {
            let mut art = null_mut();
            if gp::GdipLoadImageFromFile(image.as_ptr(), &mut art) == gp::Ok {
                gp::GdipDrawImageRectI(self.g, art, -1, -1, self.px(WIDTH) + 2, self.px(310) + 1);
                gp::GdipDisposeImage(art);
            }
            if !icon.is_null() {
                DrawIconEx(
                    self.dc,
                    self.px(18),
                    self.px(12),
                    icon,
                    self.px(24),
                    self.px(24),
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            }
        }
        self.text("Установка", [50, 0, 460, 47], 13, false, WHITE, 0);
        let end = 38 + self.text("Яндекс Музыка", [38, 171, 595, 67], 46, true, WHITE, 0);
        self.text("RS", [end + 11, 171, 110, 67], 46, true, YELLOW, 0);
        self.text(
            &format!(
                "Версия {}   ·   Неофициальный клиент для Windows 10 и 11",
                opts.version
            ),
            [38, 234, 664, 30],
            14,
            false,
            0xffe6e3e9,
            DT_END_ELLIPSIS,
        );
        self.fill([38, 374, 664, 1], 0, 0xff2a292c);
        self.stroke(
            &[
                (39, 414),
                (46, 411),
                (53, 414),
                (53, 421),
                (51, 425),
                (46, 429),
                (41, 425),
                (39, 421),
                (39, 414),
            ],
            1.2,
            DIM,
        );
        self.stroke(&[(43, 420), (45, 422), (49, 418)], 1.2, DIM);
        self.text(
            "Права администратора не нужны",
            [63, 397, 340, 48],
            13,
            false,
            DIM,
            0,
        );
    }

    fn body(&self, phase: Phase, shortcut: bool, path: &str, progress: u32) {
        match phase {
            Phase::Start => {
                self.stroke(
                    &[
                        (40, 323),
                        (40, 310),
                        (46, 310),
                        (49, 313),
                        (56, 313),
                        (56, 324),
                        (40, 324),
                        (40, 316),
                        (56, 316),
                    ],
                    1.45,
                    DIM,
                );
                self.text("Папка установки", [72, 293, 342, 25], 14, true, WHITE, 0);
                self.text(path, [72, 317, 342, 23], 13, false, DIM, DT_PATH_ELLIPSIS);
            }
            Phase::Copy | Phase::Commit | Phase::Cancelling => {
                let label = match phase {
                    Phase::Commit => "Добавляем в меню «Пуск»",
                    Phase::Cancelling => "Отменяем установку…",
                    _ if progress < 4 => "Готовим папку",
                    _ => "Копируем файлы",
                };
                self.text(label, [38, 288, 586, 32], 16, true, WHITE, 0);
                self.text(
                    &format!("{progress}%"),
                    [610, 288, 92, 32],
                    16,
                    true,
                    YELLOW,
                    DT_RIGHT,
                );
                self.fill([38, 331, 664, 7], 4, 0xff333236);
                self.fill([38, 331, 664 * progress as i32 / 100, 7], 4, YELLOW);
            }
            Phase::Success => {
                self.stroke(&[(40, 306), (45, 311), (55, 300)], 2.3, YELLOW);
                self.text(
                    "Установка завершена",
                    [69, 285, 630, 40],
                    20,
                    true,
                    YELLOW,
                    0,
                );
                self.text(
                    if shortcut {
                        "Ярлык уже на рабочем столе."
                    } else {
                        "Приложение есть в меню «Пуск»."
                    },
                    [38, 322, 650, 23],
                    14,
                    false,
                    DIM,
                    0,
                );
            }
            Phase::Error => {
                self.text(
                    "Не удалось установить приложение",
                    [38, 285, 664, 40],
                    20,
                    true,
                    0xffffac94,
                    0,
                );
                self.text(
                    "Проверь свободное место на диске и доступ к папке установки.",
                    [38, 322, 650, 23],
                    14,
                    false,
                    WHITE,
                    0,
                );
            }
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                gp::GdipDeleteGraphics(self.g);
            }
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub struct Art {
    base: Layer,
    frame: Layer,
    pub scale: Scale,
    samples: i32,
    // Last field: GDI+ must remain initialized until both layers are released.
    _runtime: Runtime,
}

impl Art {
    pub unsafe fn new(screen: HDC, scale: Scale, opts: &Options, icon: HICON) -> Option<Self> {
        let runtime = Runtime::new()?;
        // Supersample thin icons and curves on low-density displays.
        let samples = if scale.0 < 1.6 { 2 } else { 1 };
        let base = Layer::new(screen, scale, samples)?;
        let frame = Layer::new(screen, scale, samples)?;
        base.heading(opts, icon);
        Some(Self {
            base,
            frame,
            scale,
            samples,
            _runtime: runtime,
        })
    }

    unsafe fn composited(&self, dc: HDC, r: RECT, local: bool, paint: impl FnOnce(&Layer)) {
        let n = self.samples;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let (x, y) = (r.left * n, r.top * n);
        BitBlt(
            self.frame.dc,
            x,
            y,
            w * n,
            h * n,
            self.base.dc,
            x,
            y,
            SRCCOPY,
        );
        paint(&self.frame);
        let (dx, dy) = if local { (0, 0) } else { (r.left, r.top) };
        if n == 1 {
            BitBlt(dc, dx, dy, w, h, self.frame.dc, x, y, SRCCOPY);
        } else {
            // Some display drivers ignore HALFTONE and pick one sample. Average
            // all four subpixels instead, only for the invalidated rectangle.
            let (pitch, rows) = (self.frame.stride, self.frame.rows);
            if x < 0 || y < 0 || (x + 2 * w) as usize > pitch || (y + 2 * h) as usize > rows {
                return;
            }
            gp::GdipFlush(self.frame.g, gp::FlushIntentionSync);
            GdiFlush();
            let input = std::slice::from_raw_parts(self.frame.pixels, pitch * rows);
            let mut output: Vec<u32> = Vec::with_capacity((w * h) as usize);
            for row in 0..h as usize {
                let top = (y as usize + 2 * row) * pitch + x as usize;
                for col in 0..w as usize {
                    let i = top + 2 * col;
                    let rgb = [
                        input[i],
                        input[i + 1],
                        input[i + pitch],
                        input[i + pitch + 1],
                    ];
                    let mean = |mask: u32| {
                        ((rgb.iter().map(|pixel| *pixel & mask).sum::<u32>() + (mask & 0x020202))
                            >> 2)
                            & mask
                    };
                    output.push(mean(0xff00ff) | mean(0x00ff00));
                }
            }
            SetDIBitsToDevice(
                dc,
                dx,
                dy,
                w as _,
                h as _,
                0,
                0,
                0,
                h as _,
                output.as_ptr().cast(),
                &Layer::dib(w, h),
                DIB_RGB_COLORS,
            );
        }
    }

    pub unsafe fn draw(
        &self,
        dc: HDC,
        r: RECT,
        phase: Phase,
        shortcut: bool,
        path: &str,
        progress: u32,
    ) {
        self.composited(dc, r, false, |f| f.body(phase, shortcut, path, progress));
    }
    pub unsafe fn draw_control(&self, dc: HDC, control: Control, phase: Phase, state: ButtonState) {
        let rect = control.layout(phase);
        let r = self.scale.bounds(rect);
        self.composited(dc, r, true, |f| f.control(control, phase, state, rect));
    }
}

#[derive(Default)]
pub struct ButtonState {
    pub hot: bool,
    pub down: bool,
    pub focus: bool,
    pub checked: bool,
    pub disabled: bool,
}

impl Layer {
    fn control(&self, id: Control, phase: Phase, b: ButtonState, [x, y, w, h]: [i32; 4]) {
        let bg = if b.down { 0xff38373b } else { 0xff242327 };
        let ink = if b.disabled {
            0xff67666c
        } else if b.hot || b.focus {
            WHITE
        } else {
            DIM
        };
        match id {
            Control::Open => {
                let color = if b.down {
                    0xffedc900
                } else if b.hot {
                    0xffffed54
                } else {
                    YELLOW
                };
                self.fill([x, y, w, h], h / 2, color);
                if b.focus {
                    self.fill([x + 3, y + 3, w - 6, h - 6], h / 2, INK);
                    self.fill([x + 5, y + 5, w - 10, h - 10], h / 2, color);
                }
                let done = phase == Phase::Success;
                if done {
                    for dx in 0..=10 {
                        let hh = 7 - dx * 2 / 3;
                        self.stroke(
                            &[(x + 38 + dx, y + 24 - hh), (x + 38 + dx, y + 24 + hh)],
                            1.4,
                            INK,
                        );
                    }
                } else {
                    self.stroke(
                        &[(x + 37, y + 16), (x + 37, y + 26), (x + 33, y + 22)],
                        1.6,
                        INK,
                    );
                    self.stroke(&[(x + 37, y + 26), (x + 41, y + 22)], 1.6, INK);
                    self.stroke(
                        &[
                            (x + 30, y + 26),
                            (x + 30, y + 31),
                            (x + 44, y + 31),
                            (x + 44, y + 26),
                        ],
                        1.4,
                        INK,
                    );
                }
                self.text(
                    if done {
                        "Открыть"
                    } else {
                        "Установить"
                    },
                    [x + if done { 60 } else { 55 }, y, w - 65, h],
                    15,
                    true,
                    INK,
                    0,
                );
            }
            Control::Back => {
                if b.hot || b.focus {
                    self.fill([x, y, w, h], 24, bg);
                }
                self.text(id.label(phase), [x, y, w, h], 14, true, ink, DT_CENTER);
            }
            Control::Shortcut => {
                if b.hot || b.focus {
                    self.fill([x, y, w, h], 13, bg);
                }
                let mark = if b.checked {
                    YELLOW
                } else if b.focus {
                    WHITE
                } else {
                    DIM
                };
                self.fill([x + 7, y + 13, 19, 19], 6, mark);
                if b.checked {
                    self.stroke(
                        &[(x + 12, y + 22), (x + 15, y + 25), (x + 21, y + 19)],
                        2.,
                        INK,
                    );
                } else {
                    self.fill(
                        [x + 8, y + 14, 17, 17],
                        5,
                        if b.hot || b.focus { bg } else { BG },
                    );
                }
                self.text(
                    id.label(phase),
                    [x + 35, y, w - 35, h],
                    13,
                    false,
                    WHITE,
                    DT_END_ELLIPSIS,
                );
            }
            Control::Min | Control::Close => {
                if b.hot || b.focus {
                    self.fill(
                        [x, y, w, h],
                        0,
                        if id == Control::Close {
                            0xffc42b1c
                        } else {
                            0x36ffffff
                        },
                    );
                }
                let ink = if b.disabled { DIM } else { WHITE };
                if id == Control::Min {
                    self.stroke(&[(x + 18, 22), (x + 30, 22)], 1.3, ink);
                } else {
                    self.stroke(&[(x + 19, 17), (x + 29, 27)], 1.3, ink);
                    self.stroke(&[(x + 19, 27), (x + 29, 17)], 1.3, ink);
                }
            }
        }
    }
}

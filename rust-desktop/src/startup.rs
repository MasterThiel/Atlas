//! A child of the existing frame keeps the taskbar identity and focus intact.
use crate::{ICON, WindowIcon, app};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{Error, Result, w},
};

const MIN: Duration = Duration::from_millis(950);
const SLOW: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_secs(30);
#[derive(Debug, PartialEq, Eq)]
pub enum Stage {
    Idle,
    Waiting,
    Reveal,
    TimedOut,
}
fn stage(elapsed: Option<Duration>, loaded: bool, ready: bool) -> Stage {
    match elapsed {
        None => Stage::Idle,
        Some(t) if t >= MIN && loaded && ready => Stage::Reveal,
        Some(t) if t >= TIMEOUT => Stage::TimedOut,
        _ => Stage::Waiting,
    }
}
pub fn cold_start(installed: bool, failed: bool) -> bool {
    !installed || failed
}
pub struct Splash {
    hwnd: HWND,
    since: Cell<Option<Instant>>,
    failure: RefCell<Option<String>>,
    pub loaded: Cell<bool>,
    pub ready: Cell<bool>,
    pub chrome: Cell<bool>,
    slow: Cell<bool>,
    motion: bool,
    icon: Ribbon,
}
// Decode the 256 px resource once. Composite alpha at native resolution
// against the clear center of the paper before filtering to the display DPI.
struct Ribbon {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}
impl Drop for Ribbon {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
fn icon(module: HINSTANCE) -> Result<Ribbon> {
    unsafe {
        let image = WindowIcon(HICON(
            LoadImageW(Some(module), ICON, IMAGE_ICON, 256, 256, IMAGE_FLAGS(0))?.0,
        ));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 256,
                biHeight: -256,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut ptr = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut ptr, None, 0)?;
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            let _ = DeleteObject(bitmap.into());
            return Err(Error::from_thread());
        }
        let previous = SelectObject(dc, bitmap.into());
        let ribbon = Ribbon {
            dc,
            bitmap,
            previous,
        };
        std::slice::from_raw_parts_mut(ptr.cast::<u32>(), 256 * 256).fill(0xff000000 | PAPER);
        DrawIconEx(dc, 0, 0, image.0, 256, 256, 0, None, DI_NORMAL)?;
        Ok(ribbon)
    }
}
impl Splash {
    pub fn create(owner: HWND, module: HINSTANCE) -> Result<Self> {
        unsafe {
            let class = WNDCLASSW {
                hInstance: module,
                lpfnWndProc: Some(wndproc),
                lpszClassName: w!("AtlasStartupPaper"),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE,
                class.lpszClassName,
                w!("Opening Atlas"),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                Some(module),
                None,
            )?;
            let mut enabled = 0i32;
            let motion = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut enabled as *mut i32).cast()),
                Default::default(),
            )
            .is_ok()
                && enabled != 0;
            Ok(Self {
                hwnd,
                since: Cell::new(None),
                failure: RefCell::default(),
                loaded: Cell::new(false),
                ready: Cell::new(false),
                chrome: Cell::new(false),
                slow: Cell::new(false),
                motion,
                icon: icon(module)?,
            })
        }
    }
    pub fn failed(&self) -> bool {
        self.failure.borrow().is_some()
    }
    pub fn active(&self) -> bool {
        self.since.get().is_some() || self.failure.borrow().is_some()
    }
    pub fn stage(&self) -> Stage {
        stage(
            self.since.get().map(|s| s.elapsed()),
            self.loaded.get(),
            self.ready.get(),
        )
    }
    pub fn cover(&self, owner: HWND) {
        if !self.active() {
            return;
        }
        unsafe {
            let mut r = RECT::default();
            if GetClientRect(owner, &mut r).is_ok() {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    r.right,
                    r.bottom,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }
    pub fn begin(&self, owner: HWND) {
        self.failure.take();
        self.since.set(Some(Instant::now()));
        self.slow.set(false);
        self.chrome.set(false);
        self.loaded.set(false);
        self.ready.set(false);
        self.cover(owner);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            if self.motion {
                SetTimer(Some(self.hwnd), 1, 16, None);
            }
        }
    }
    pub fn navigation(&self) {
        // Navigation never starts an intro. Only cold connect/retry owns it.
        self.loaded.set(false);
        self.ready.set(false);
        self.chrome.set(false);
    }
    pub fn tick(&self) {
        if self.since.get().is_some_and(|s| s.elapsed() >= SLOW) && !self.slow.replace(true) {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }
    pub fn finish(&self) {
        self.since.set(None);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), 1);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
    pub fn fail(&self, owner: HWND, msg: &str) {
        self.since.set(None);
        self.failure.replace(Some(msg.chars().take(220).collect()));
        self.cover(owner);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), 1);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(a) = app() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let splash = &a.splash;
        match msg {
            WM_TIMER => {
                if splash.since.get().is_none_or(|t| t.elapsed() >= MIN) {
                    let _ = KillTimer(Some(hwnd), 1);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            WM_LBUTTONUP if splash.failed() => a.connect(),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                if GetClientRect(hwnd, &mut r).is_ok() && r.right > 0 && r.bottom > 0 {
                    let t = splash.since.get().map(|t| t.elapsed()).unwrap_or(MIN);
                    paint(
                        dc,
                        r,
                        GetDpiForWindow(hwnd),
                        &splash.icon,
                        visual(t, splash.motion),
                        splash.failure.borrow().as_deref(),
                    );
                }
                let _ = EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}
#[derive(PartialEq, Debug)]
struct Visual {
    lift: i32,
    reveal: i32,
    stroke: i32,
    slow: bool,
}
fn visual(t: Duration, motion: bool) -> Visual {
    let ms = if motion { t.as_millis() as f32 } else { 950. };
    let ease = |offset: f32, len: f32| {
        let u = ((ms - offset) / len).clamp(0., 1.);
        u * u * (3. - 2. * u)
    };
    Visual {
        lift: (20. * (1. - ease(0., 345.)) - 3. * (ease(160., 100.) - ease(260., 180.))).round()
            as i32,
        reveal: (212. * ease(100., 465.)).round() as i32,
        stroke: (204. * ease(405., 455.)).round() as i32,
        slow: t >= SLOW,
    }
}
fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}
const PAPER: u32 = 0xfffdf6;
const INK: u32 = 0x202635;
const MARK: u32 = 0xf7ad45;

// The marker is a tiny subpixel-rasterized curve, independent of the integer
// coordinates used by GDI's Polygon. Round caps and a taper keep it ink-like.
fn stroke_bitmap(dpi: i32, progress: i32) -> (i32, i32, Vec<u32>) {
    let scale = dpi as f32 / 96.;
    let w = ((progress as f32 + 6.) * scale).ceil() as i32;
    let h = (14. * scale).ceil() as i32;
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut covered = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let sample_x = (x as f32 + (sx as f32 + 0.5) / 4.) / scale - 3.;
                    let sample_y = (y as f32 + (sy as f32 + 0.5) / 4.) / scale - 4.;
                    let along = sample_x.clamp(0., progress as f32);
                    let center = 0.5 + 5. * (along / 204. * std::f32::consts::PI).sin();
                    let radius = 2.5 - 1.45 * ((along - 170.) / 34.).clamp(0., 1.);
                    if (sample_x - along).powi(2) + (sample_y - center).powi(2) <= radius.powi(2) {
                        covered += 1;
                    }
                }
            }
            let blend = |shift: u32| {
                let bg = (PAPER >> shift) & 255u32;
                let ink = (MARK >> shift) & 255u32;
                (bg * (16 - covered) + ink * covered + 8) / 16
            };
            pixels.push((blend(16) << 16) | (blend(8) << 8) | blend(0));
        }
    }
    (w, h, pixels)
}

fn paint(out: HDC, r: RECT, dpi: u32, icon: &Ribbon, v: Visual, err: Option<&str>) {
    unsafe {
        let dc = CreateCompatibleDC(Some(out));
        let bmp = CreateCompatibleBitmap(out, r.right, r.bottom);
        let old = SelectObject(dc, bmp.into());
        let dpi = (dpi as i32)
            .min(r.right * 96 / 480)
            .min(r.bottom * 96 / 330)
            .max(48);
        let px = |n: i32| (n * dpi + 48) / 96;
        let x = |n| r.right / 2 + px(n);
        let y = |n| r.bottom / 2 + px(n);
        let _ = SetBkMode(dc, TRANSPARENT);
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, color(PAPER));
        FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
        let grid = px(26) as usize;
        for j in ((r.bottom / 2) % (grid as i32)..r.bottom).step_by(grid) {
            for i in ((r.right / 2) % (grid as i32)..r.right).step_by(grid) {
                let radius = (((i - r.right / 2) as f32 / px(255) as f32).powi(2)
                    + ((j - r.bottom / 2) as f32 / px(125) as f32).powi(2))
                .sqrt();
                if radius >= 1. {
                    let _ = SetPixelV(
                        dc,
                        i,
                        j,
                        color(if radius < 1.45 { 0xece6d8 } else { 0xdcd6c9 }),
                    );
                }
            }
        }
        let text = |s: &str, [l, t, right, bottom]: [i32; 4], size: i32, ink, flags| {
            if s.is_empty() {
                return;
            }
            let title = size >= 40;
            let f = CreateFontW(
                -px(size),
                0,
                0,
                0,
                if title || size == 17 { 700 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                if title {
                    w!("Segoe Print")
                } else {
                    w!("Segoe UI")
                },
            );
            let prev = SelectObject(dc, f.into());
            let mut bounds = RECT {
                left: x(l),
                top: y(t),
                right: x(right),
                bottom: y(bottom),
            };
            let mut w: Vec<_> = s.encode_utf16().chain([0]).collect();
            let n = w.len() - 1;
            SetTextColor(dc, color(ink));
            DrawTextW(dc, &mut w[..n], &mut bounds, flags | DT_NOPREFIX);
            SelectObject(dc, prev);
            let _ = DeleteObject(f.into());
        };
        let _ = SetStretchBltMode(dc, HALFTONE);
        let _ = SetBrushOrgEx(dc, 0, 0, None);
        let _ = StretchBlt(
            dc,
            x(-155),
            y(-74 + v.lift),
            px(108),
            px(108),
            Some(icon.dc),
            0,
            0,
            256,
            256,
            SRCCOPY,
        );
        let saved = SaveDC(dc);
        if saved != 0 {
            let _ = IntersectClipRect(dc, x(-43), y(-100), x(-43 + v.reveal), y(60));
        }
        text(
            "Atlas",
            [-42, -87, 177, 41],
            68,
            INK,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        if saved != 0 {
            let _ = RestoreDC(dc, saved);
        }
        if v.stroke > 0 {
            let (width, height, pixels) = stroke_bitmap(dpi, v.stroke);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let _ = StretchDIBits(
                dc,
                x(-45),
                y(27),
                width,
                height,
                0,
                0,
                width,
                height,
                Some(pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        if let Some(reason) = err {
            text(
                reason,
                [-215, 66, 215, 135],
                15,
                INK,
                DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS,
            );
            text(
                "Click to reconnect",
                [-215, 135, 215, 166],
                17,
                0x863938,
                DT_CENTER | DT_SINGLELINE,
            );
        } else if v.slow {
            text(
                "Waiting for the local workspace…",
                [-210, 68, 210, 108],
                15,
                0x4c5260,
                DT_CENTER | DT_SINGLELINE,
            );
        }
        let _ = BitBlt(out, 0, 0, r.right, r.bottom, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marker_stroke_has_smoothed_edges_at_multiple_dpis() {
        for dpi in [48, 96, 120, 144, 192] {
            let (width, height, pixels) = stroke_bitmap(dpi, 204);
            assert_eq!(pixels.len(), (width * height) as usize);
            assert!(pixels.contains(&PAPER));
            assert!(pixels.contains(&MARK));
            assert!(pixels.iter().any(|&pixel| pixel != PAPER && pixel != MARK));
            let (partial_width, _, _) = stroke_bitmap(dpi, 71);
            assert!(partial_width < width);
        }
    }
    #[test]
    fn both_navigation_and_data_required() {
        assert!(cold_start(false, false));
        assert!(cold_start(true, true));
        assert!(!cold_start(true, false));
        let ms = Duration::from_millis;
        assert_eq!(stage(Some(ms(949)), true, true), Stage::Waiting);
        assert_eq!(stage(Some(ms(950)), true, true), Stage::Reveal);
        assert_eq!(stage(Some(ms(4500)), false, true), Stage::Waiting);
        assert_eq!(stage(Some(ms(4500)), true, false), Stage::Waiting);
        assert_eq!(stage(Some(TIMEOUT), true, false), Stage::TimedOut);
        assert_eq!(stage(None, true, true), Stage::Idle);
        assert_eq!(visual(Duration::ZERO, false), visual(MIN, true));
        assert!(visual(SLOW, true).slow);
        assert!(visual(ms(505), true).stroke > 0);
    }
    #[test]
    fn offscreen_paper_and_reconnect() {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        unsafe {
            let ribbon = icon(HINSTANCE(GetModuleHandleW(None).unwrap().0)).unwrap();
            for dpi in [96, 144] {
                let w = 720 * dpi / 96;
                let h = 410 * dpi / 96;
                let dc = CreateCompatibleDC(None);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: h,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut p = std::ptr::null_mut();
                let bmp =
                    CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut p, None, 0).unwrap();
                let old = SelectObject(dc, bmp.into());
                for (label, ms, reason) in [
                    ("start", 210, None),
                    ("pen", 640, None),
                    ("settled", 950, None),
                    ("waiting", 4300, None),
                    ("offline", 4300, Some("The local roadmap did not load.")),
                ] {
                    paint(
                        dc,
                        RECT {
                            left: 0,
                            top: 0,
                            right: w,
                            bottom: h,
                        },
                        dpi as u32,
                        &ribbon,
                        visual(Duration::from_millis(ms), true),
                        reason,
                    );
                    let _ = GdiFlush();
                    let data = std::slice::from_raw_parts(p.cast::<u32>(), (w * h) as usize);
                    assert!(
                        data.iter().filter(|v| **v & 0xffffff == PAPER).count() > data.len() / 2
                    );
                    if ms > 600 {
                        assert!(data.iter().filter(|v| **v & 0xffffff == MARK).count() > 100);
                        assert!(data.iter().filter(|v| **v & 0xffffff == INK).count() > 50);
                    }
                    if reason.is_some() {
                        assert!(data.iter().any(|v| v & 0xffffff == 0x863938));
                    }
                    if std::env::var_os("ATLAS_TOAST_FIXTURES").is_some() {
                        let mut bytes = b"BM".to_vec();
                        bytes.extend((54 + 4 * w * h).to_le_bytes());
                        bytes.extend([0; 4]);
                        bytes.extend(54u32.to_le_bytes());
                        bytes.extend(std::slice::from_raw_parts(
                            (&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(),
                            40,
                        ));
                        bytes.extend(std::slice::from_raw_parts(p.cast::<u8>(), data.len() * 4));
                        std::fs::create_dir_all("target/alerts").unwrap();
                        std::fs::write(format!("target/alerts/startup-{label}-{dpi}.bmp"), bytes)
                            .unwrap();
                    }
                }
                SelectObject(dc, old);
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
            }
        }
    }
}

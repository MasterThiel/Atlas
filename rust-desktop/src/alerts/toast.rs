//! A single unowned, non-activating window also works while Atlas is minimized.
use super::{BURST_MS, Frame, Host, PEN_MS, Preview, Status, frame};
use std::{
    mem::size_of,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{Error, Result, w},
};

const WIDTH: i32 = 410;
const PAPER: u32 = 0xfffdf5;
const INK: u32 = 0x1d2530;
const MUTED: u32 = 0x494f59;
const LINE: u32 = 0xddd8c8;
const SECONDARY: u32 = 0x343943;
const CTA: u32 = 0xffe08c;
const BUTTON_TEXT: u32 = 0x1b2028;
const CARD: u32 = 0xffffff;
const HEADER: i32 = 56;
fn summary_entries(p: &Preview) -> Vec<(String, u32, &'static str, i32)> {
    Status::ORDER
        .iter()
        .filter_map(|&status| {
            let n = p.counts[status as usize];
            if n == 0 {
                return None;
            }
            let (_, accent, glyph) = status.style();
            let (noun, width) = match status {
                Status::HumanReview => (if n == 1 { "needs you" } else { "need you" }, 118),
                Status::Testing => ("to test", 86),
                Status::Review => ("review", 90),
                Status::Blocked => ("stuck", 80),
                Status::Done => ("done", 80),
            };
            Some((
                format!("{n} {noun}"),
                accent,
                glyph,
                width + (n.to_string().len() as i32 - 1) * 8,
            ))
        })
        .collect()
}
fn summary_height(p: &Preview) -> i32 {
    let mut rows = 1;
    let mut x = 22;
    for (_, _, _, width) in summary_entries(p) {
        if x + width > WIDTH - 15 {
            rows += 1;
            x = 22;
        }
        x += width;
    }
    33 + (rows - 1) * 23
}
fn row_height(item: &super::Item) -> i32 {
    if item.context().is_empty() { 76 } else { 98 }
}
fn title_extra(item: &super::Item) -> i32 {
    if item.title.chars().count() > 35 {
        24
    } else {
        0
    }
}
fn height(p: &Preview) -> i32 {
    if p.total == 1 {
        let body = if p.items[0].context().is_empty() {
            168
        } else {
            221
        };
        body + title_extra(&p.items[0])
    } else {
        HEADER + summary_height(p) + p.items.iter().map(row_height).sum::<i32>() + 58
    }
}
// Drop only the oldest visible rows. Counts and the full history remain intact.
fn fit_rows(p: &mut Preview, dpi: u32, work_height: i32) -> Option<i32> {
    let available = work_height - 2 * scale(dpi, 16);
    loop {
        let h = scale(dpi, height(p));
        if h <= available {
            return Some(h);
        }
        if p.items.len() <= 1 {
            return None;
        }
        p.items.pop();
    }
}
fn scale(dpi: u32, n: i32) -> i32 {
    (n * dpi as i32 + 48) / 96
}
fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}

fn create() -> Result<HWND> {
    unsafe {
        let module = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module,
            lpszClassName: w!("AtlasNotificationPreview"),
            hCursor: LoadCursorW(None, IDC_HAND)?,
            style: CS_DROPSHADOW,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(Error::from_thread());
        }
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
            class.lpszClassName,
            w!("Atlas notifications"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(module),
            None,
        )
    }
}

pub(super) fn show(host: &Host, owner: HWND) -> Result<()> {
    unsafe {
        let mut hwnd = host.popup.get();
        if hwnd.is_invalid() {
            hwnd = create()?;
            host.popup.set(hwnd);
        }
        let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let work = info.rcWork;
        let dpi = GetDpiForWindow(owner);
        let px = |n| scale(dpi, n);
        let width = px(WIDTH);
        let Some(h) = fit_rows(&mut host.preview.borrow_mut(), dpi, work.bottom - work.top) else {
            // On an exceptionally small work area preserve the alert in Atlas.
            return Err(Error::new(E_FAIL, "No room for a notification"));
        };
        let burst = host.preview.borrow().total > 1;
        let mut effect = 0i32;
        let animate = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut effect as *mut i32).cast()),
            Default::default(),
        )
        .is_ok()
            && effect != 0;
        host.animate.set(animate);
        let first = if animate {
            Frame::default()
        } else {
            Frame::FULL
        };
        host.last_frame.set(first);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), first.opacity(burst), LWA_ALPHA)?;
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            work.right - width - px(16),
            work.bottom - h - px(16),
            width,
            h,
            SWP_NOACTIVATE,
        )?;
        let region = CreateRoundRectRgn(0, 0, width + 1, h + 1, px(28), px(28));
        if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), false) == 0 {
            let _ = DeleteObject(region.into());
        }
        if SetTimer(Some(hwnd), 1, if animate { 16 } else { 100 }, None) == 0 {
            return Err(Error::from_thread());
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
        Ok(())
    }
}

fn cursor(hwnd: HWND) -> (bool, bool) {
    unsafe {
        let mut pt = POINT::default();
        let mut bounds = RECT::default();
        if GetCursorPos(&mut pt).is_err()
            || GetWindowRect(hwnd, &mut bounds).is_err()
            || !PtInRect(&bounds, pt).as_bool()
        {
            return (false, false);
        }
        let size = scale(GetDpiForWindow(hwnd), 44);
        (
            true,
            pt.x >= bounds.right - size && pt.y < bounds.top + size,
        )
    }
}

fn task_at(summary: &Preview, x: i32, y: i32) -> Option<(&str, &str)> {
    let item = if summary.total == 1 {
        summary.items.first()?
    } else {
        if !(18..WIDTH - 19).contains(&x) {
            return None;
        }
        let mut top = HEADER + summary_height(summary);
        summary.items.iter().find(|item| {
            let row = row_height(item);
            let hit = (top..top + row - 15).contains(&y);
            top += row;
            hit
        })?
    };
    (!item.preview && !item.project.is_empty()).then_some((&item.project, &item.task_id))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(a) = crate::app() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let host = &a.alerts;
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE | WM_RBUTTONUP => host.dismiss(),
            WM_LBUTTONUP => {
                if host.dismissing.get().is_some() {
                    return LRESULT(0);
                }
                let dpi = GetDpiForWindow(hwnd).max(1) as i32;
                let x = (lp.0 as i16 as i32) * 96 / dpi;
                let y = ((lp.0 >> 16) as i16 as i32) * 96 / dpi;
                let close = x >= WIDTH - 45 && y < 45;
                let summary = host.preview.borrow().clone();
                host.dismiss();
                if !close {
                    if let Some((project, task_id)) = task_at(&summary, x, y) {
                        a.open_notification_task(project, task_id);
                    } else {
                        a.open_notifications();
                    }
                }
            }
            WM_TIMER => {
                let Some(start) = host.started.get() else {
                    return LRESULT(0);
                };
                let last = host.last_frame.get();
                let burst = host.preview.borrow().total > 1;
                let (inside, close) = cursor(hwnd);
                let hover_changed = host.hover_close.replace(close) != close;
                let next = if let Some((exit, written)) = host.dismissing.get() {
                    Frame::erase(written, exit.elapsed())
                } else if host.suppress_on_focus(a.hwnd) {
                    host.hide();
                    return LRESULT(0);
                } else if inside && last == Frame::FULL {
                    host.started
                        .set(Instant::now().checked_sub(Duration::from_millis(PEN_MS)));
                    Frame::FULL
                } else {
                    frame(start.elapsed(), host.animate.get(), burst)
                };
                if next.opacity(burst) == 0 {
                    host.hide();
                } else if last != next || hover_changed {
                    host.last_frame.set(next);
                    if last.opacity(burst) != next.opacity(burst) {
                        let _ = SetLayeredWindowAttributes(
                            hwnd,
                            COLORREF(0),
                            next.opacity(burst),
                            LWA_ALPHA,
                        );
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                if GetClientRect(hwnd, &mut r).is_ok() {
                    draw(
                        dc,
                        r.right,
                        r.bottom,
                        GetDpiForWindow(hwnd),
                        &host.preview.borrow(),
                        host.hover_close.get(),
                        host.last_frame.get(),
                    );
                }
                let _ = EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

struct Canvas {
    dc: HDC,
    dpi: u32,
}
impl Canvas {
    fn px(&self, n: i32) -> i32 {
        scale(self.dpi, n)
    }
    fn box_fill(&self, [x, y, r, b]: [i32; 4], radius: i32, fill: u32, border: u32) {
        unsafe {
            SetDCBrushColor(self.dc, color(fill));
            SetDCPenColor(self.dc, color(border));
            let rad = self.px(radius * 2);
            let _ = RoundRect(
                self.dc,
                self.px(x),
                self.px(y),
                self.px(r),
                self.px(b),
                rad,
                rad,
            );
        }
    }
    fn text(
        &self,
        s: &str,
        [x, y, r, b]: [i32; 4],
        size: i32,
        bold: bool,
        ink: u32,
        align: DRAW_TEXT_FORMAT,
    ) {
        self.write_text(s, [x, y, r, b], (size, bold, ink, align), None);
    }
    fn write_text(
        &self,
        s: &str,
        [x, y, r, b]: [i32; 4],
        (size, bold, ink, align): (i32, bool, u32, DRAW_TEXT_FORMAT),
        fraction: Option<f32>,
    ) -> i32 {
        // DrawTextW can dereference even a zero-length UTF-16 slice. A Rust
        // empty Vec has a dangling sentinel pointer (0x2), which is not text.
        if s.is_empty() || x >= r || y >= b || fraction.is_some_and(|f| f <= 0.) {
            return x;
        }
        unsafe {
            let font = CreateFontW(
                -self.px(size),
                0,
                0,
                0,
                if bold { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                if s.chars()
                    .next()
                    .is_some_and(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))
                {
                    w!("Segoe MDL2 Assets")
                } else if bold && size >= 16 {
                    w!("Segoe Print")
                } else {
                    w!("Segoe UI")
                },
            );
            let old = SelectObject(self.dc, font.into());
            SetTextColor(self.dc, color(ink));
            let mut rect = RECT {
                left: self.px(x),
                top: self.px(y),
                right: self.px(r),
                bottom: self.px(b),
            };
            let mut utf16: Vec<_> = s.encode_utf16().chain([0]).collect();
            let len = utf16.len() - 1;
            // Measure in the selected font at monitor DPI, then mask the
            // glyphs without changing the line width or its ellipsis.
            let mut end = r;
            let mut saved = 0;
            if let Some(fraction) = fraction {
                let mut extent = SIZE::default();
                if GetTextExtentPoint32W(self.dc, &utf16[..len], &mut extent).as_bool() {
                    end = x + (extent.cx * 96 / self.dpi.max(1) as i32 + 3).clamp(0, r - x);
                }
                saved = SaveDC(self.dc);
                if saved != 0 {
                    let right =
                        rect.left + ((self.px(end) - rect.left) as f32 * fraction).round() as i32;
                    let _ = IntersectClipRect(self.dc, rect.left, rect.top, right, rect.bottom);
                }
            }
            DrawTextW(
                self.dc,
                &mut utf16[..len],
                &mut rect,
                DT_NOPREFIX
                    | if align == DT_WORDBREAK {
                        DT_END_ELLIPSIS
                    } else {
                        DT_WORD_ELLIPSIS
                    }
                    | if align == DT_WORDBREAK {
                        DT_WORDBREAK | DT_EDITCONTROL
                    } else {
                        DT_VCENTER | DT_SINGLELINE | align
                    },
            );
            if saved != 0 {
                let _ = RestoreDC(self.dc, saved);
            }
            SelectObject(self.dc, old);
            let _ = DeleteObject(font.into());
            end
        }
    }
}
// Each writing pass covers a text baseline, with a brief pen lift and return.
// Dynamic title wrapping and count rows share the same layout as the final card.
fn bands(p: &Preview) -> Vec<i32> {
    let bottom = height(p);
    let mut rows = vec![0, HEADER - 4];
    let item = &p.items[0];
    if title_extra(item) > 0 {
        rows.push(87);
    }
    if !item.context().is_empty() {
        rows.extend([99 + title_extra(item), 121 + title_extra(item)]);
    }
    rows.push(bottom - 69);
    rows.push(bottom);
    rows
}

#[derive(Clone, Copy)]
struct Tool {
    x: i32,
    y: i32,
    eraser: bool,
}

fn clip_paths(c: &Canvas, summary: &Preview, progress: Frame) -> Option<Tool> {
    let height = height(summary);
    let mut tip = None;
    let skip = |x0, y0, x1, y1| unsafe {
        let _ = ExcludeClipRect(c.dc, c.px(x0), c.px(y0), c.px(x1), c.px(y1));
    };
    if summary.total == 1 && progress.written < 1000 {
        let rows = bands(summary);
        let row = progress.written as f32 * (rows.len() - 1) as f32 / 1000.;
        let i = row as usize;
        let (top, bottom) = (rows[i], rows[i + 1]);
        let t = row.fract();
        let sweep = (t / 0.79).min(1.);
        let mut x = 12. + (WIDTH - 24) as f32 * sweep;
        let mut y = (top + bottom) as f32 * 0.5;
        if sweep < 1. {
            // Small wrist oscillations articulate the edge of the current mark.
            y += ((x * 0.13).sin() * 3.) + ((x * 0.31).cos() * 2.);
            let center = x as i32;
            let mut lo = top;
            while lo < bottom {
                let hi = (lo + 3).min(bottom);
                let offset = ((lo as f32 - y) * 0.18).round() as i32;
                skip(center - offset, lo, WIDTH + 1, hi);
                lo = hi;
            }
        } else if i + 2 < rows.len() {
            let u = (t - 0.79) / 0.21;
            let ease = u * u * (3. - 2. * u);
            x -= (WIDTH - 24) as f32 * ease;
            y += ((rows[i + 2] - top) as f32 * 0.5) * ease - 16. * (u * std::f32::consts::PI).sin();
        } else {
            y -= 12. * (t - 0.79) / 0.21;
        }
        if bottom < height {
            skip(0, bottom, WIDTH + 1, height + 1);
        }
        tip = Some(Tool {
            x: x.round() as i32,
            y: y.round() as i32,
            eraser: false,
        });
    }
    if progress.erased > 0 {
        // Horizontal back-and-forth swaths with continuous turns at the ends.
        let n = (height + 51) / 52;
        let progress = progress.erased as f32 * n as f32 / 1000.;
        let i = (progress as i32).min(n - 1);
        let top = height * i / n;
        let bottom = height * (i + 1) / n;
        let t = progress - i as f32;
        let u = (t / 0.85).min(1.);
        let eased = (1. - (u * std::f32::consts::PI).cos()) * 0.5;
        let x = (WIDTH as f32 * if i % 2 == 0 { eased } else { 1. - eased }).round() as i32;
        if top > 0 {
            skip(0, 0, WIDTH + 1, top);
        }
        if i % 2 == 0 {
            skip(0, top, x, bottom)
        } else {
            skip(x, top, WIDTH + 1, bottom)
        }
        let y = (top + bottom) / 2
            + if i + 1 < n {
                ((t - 0.85).max(0.) / 0.15 * (bottom - top) as f32) as i32
            } else {
                0
            };
        tip = Some(Tool {
            x: x.clamp(20, WIDTH - 20),
            y,
            eraser: true,
        });
    }
    tip
}

const PEN_BLUE: u32 = 0x4664e2;
const RUBBER: u32 = 0xf18c82;
impl Tool {
    fn paint(self, c: &Canvas, burst: bool) {
        let poly = |coords: &[(i32, i32)], fill, outline| unsafe {
            let points: Vec<_> = coords
                .iter()
                .map(|&(x, y)| POINT {
                    x: c.px(self.x + x),
                    y: c.px(self.y + y),
                })
                .collect();
            SetDCPenColor(c.dc, color(outline));
            SetDCBrushColor(c.dc, color(fill));
            let _ = Polygon(c.dc, &points);
        };
        if self.eraser {
            // Angled pink rubber block, graphite contact bevel and paper sleeve.
            poly(
                &[(-23, -14), (12, -25), (25, 14), (-11, 25)],
                0xc7bda9,
                0xc7bda9,
            );
            poly(&[(-23, -17), (11, -28), (24, 13), (-10, 24)], 0xbd574f, INK);
            poly(&[(-23, -17), (11, -28), (22, 8), (-12, 19)], RUBBER, INK);
            poly(&[(-19, -6), (14, -17), (20, 1), (-14, 12)], 0xfff4d7, INK);
            poly(
                &[(-13, -4), (9, -11), (10, -9), (-12, -2)],
                0x5c6c98,
                0x5c6c98,
            );
            poly(&[(-11, 1), (5, -4), (6, -3), (-10, 2)], 0x5c6c98, 0x5c6c98);
            poly(&[(-19, -15), (8, -24), (-18, -13)], 0xffc3b8, 0xffc3b8);
        } else {
            // Marker drawn from its felt tip. Tilt the shaft inward near the right edge.
            let body = |pts: &[(i32, i32)], fill, edge| {
                let tilt = ((self.x - 320).clamp(0, 80)) as f32 / 80.;
                let mapped: Vec<_> = pts
                    .iter()
                    .map(|&(x, y)| {
                        // Small markers point into unprinted space in the row.
                        let a = if burst {
                            -0.46 + tilt * 1.1
                        } else {
                            tilt * 1.16
                        };
                        let factor = if burst { 0.61 } else { 1.0 };
                        let (x, y) = (x as f32 * factor, y as f32 * factor);
                        (
                            (x * a.cos() + y * a.sin()).round() as i32,
                            (y * a.cos() - x * a.sin()).round() as i32,
                        )
                    })
                    .collect();
                poly(&mapped, fill, edge);
            };
            body(&[(0, 1), (1, -7), (6, -10), (10, -6), (4, 0)], INK, INK);
            body(&[(1, -9), (5, -18), (16, -10), (9, -4)], 0x8092aa, INK);
            body(&[(3, -17), (27, -51), (41, -41), (17, -7)], 0xfffdf7, INK);
            body(
                &[(13, -11), (36, -44), (40, -41), (17, -8)],
                0xbcc9d4,
                0xbcc9d4,
            );
            body(&[(4, -17), (7, -21), (19, -12), (16, -8)], PEN_BLUE, INK);
            body(
                &[(12, -20), (23, -36), (26, -34), (15, -18)],
                PEN_BLUE,
                PEN_BLUE,
            );
            body(
                &[
                    (24, -46),
                    (30, -55),
                    (34, -56),
                    (43, -50),
                    (45, -46),
                    (38, -36),
                ],
                PEN_BLUE,
                INK,
            );
            body(
                &[(28, -46), (33, -53), (35, -52), (30, -45)],
                0xc8d7ff,
                0xc8d7ff,
            );
        }
    }
}

// Header and task metadata are available immediately. A brief pen lift
// connects the measured title endpoint to the next line in the same row.
fn write_card(c: &Canvas, top: i32, item: &super::Item, elapsed: f32) -> Option<Tool> {
    let context = item.context();
    let has_body = !context.is_empty();
    let title_ms = if has_body { 260. } else { 360. };
    let body_start = title_ms + 60.;
    let title_rect = [34, top + 29, WIDTH - 34, top + 57];
    let body_rect = [34, top + 56, WIDTH - 34, top + row_height(item) - 20];
    if elapsed
        >= if has_body {
            body_start + 200.
        } else {
            title_ms
        }
    {
        c.text(&item.title, title_rect, 16, true, INK, DT_LEFT);
        c.text(context, body_rect, 14, false, SECONDARY, DT_LEFT);
        return None;
    }
    if elapsed < 0. {
        return None;
    }
    let ease = |t: f32| {
        let u = t.clamp(0., 1.);
        u * (1.24 - 0.24 * u)
    };
    let title_t = ease(elapsed / title_ms);
    let end = c.write_text(
        &item.title,
        title_rect,
        (16, true, INK, DT_LEFT),
        Some(title_t),
    );
    let pen = |x: f32, dy: f32| {
        Some(Tool {
            x: x.round() as i32,
            y: top + dy.round() as i32,
            eraser: false,
        })
    };
    let trace = |end: i32, t: f32, y: f32| {
        let x = 34. + (end - 34) as f32 * t;
        pen(x, y + 1.5 * (x * 0.22).sin() + 0.8 * (x * 0.56).sin())
    };
    if elapsed < title_ms {
        return trace(end, title_t, 47.);
    }
    if elapsed < body_start {
        let t = (elapsed - title_ms) / 60.;
        let lift = (t * std::f32::consts::PI).sin();
        return pen(
            end as f32 - (end - 34) as f32 * t * t * (3. - 2. * t),
            47. + 24. * t + 10. * lift,
        );
    }
    let t = ease((elapsed - body_start) / 200.);
    let end = c.write_text(context, body_rect, (14, false, SECONDARY, DT_LEFT), Some(t));
    trace(end, t, 71.)
}

fn draw(dc: HDC, width: i32, h: i32, dpi: u32, summary: &Preview, hover: bool, reveal: Frame) {
    unsafe {
        let mem = CreateCompatibleDC(Some(dc));
        let image = CreateCompatibleBitmap(dc, width, h);
        let old = SelectObject(mem, image.into());
        let c = Canvas { dc: mem, dpi };
        let _ = SetBkMode(mem, TRANSPARENT);
        SelectObject(mem, GetStockObject(DC_BRUSH));
        SelectObject(mem, GetStockObject(DC_PEN));
        SetDCBrushColor(mem, color(PAPER));
        FillRect(
            mem,
            &RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: h,
            },
            HBRUSH(GetStockObject(DC_BRUSH).0),
        );
        let bottom = height(summary);
        c.box_fill([0, 0, WIDTH, bottom], 14, 0xe2ddcf, 0xc5bfae);
        c.box_fill([0, 0, WIDTH, bottom - 3], 14, 0xf3eee2, LINE);
        c.box_fill([0, 0, WIDTH, bottom - 6], 14, PAPER, LINE);
        // Fine whiteboard registration dots and a marker stroke under the masthead.
        for y in (14..bottom - 12).step_by(16) {
            for x in (14..WIDTH - 10).step_by(16) {
                let _ = SetPixelV(mem, c.px(x), c.px(y), color(0xe5e0d0));
            }
        }
        // Clip only the memory DC. The native window and its rounded region never
        // move during a stroke. Background paper remains visible under the pen.
        let saved = SaveDC(mem);
        let tool = clip_paths(&c, summary, reveal);
        c.box_fill([57, 40, 117, 44], 2, 0xffe9a8, 0xffe9a8);

        if let Ok(module) = GetModuleHandleW(None)
            && let Ok(icon) = LoadIconW(Some(HINSTANCE(module.0)), crate::ICON)
        {
            let _ = DrawIconEx(
                mem,
                c.px(21),
                c.px(17),
                icon,
                c.px(27),
                c.px(27),
                0,
                None,
                DI_NORMAL,
            );
        }
        c.text("Atlas", [59, 0, 125, HEADER], 18, true, INK, DT_LEFT);
        let one = summary.total == 1;
        let preview = summary.samples();
        let header = if preview {
            if one {
                "Test notification".into()
            } else {
                format!("{} test alerts", summary.total)
            }
        } else if one {
            let i = &summary.items[0];
            i.attribution()
        } else {
            format!("{} updates", summary.total)
        };
        c.text(
            &header,
            [132, 2, WIDTH - 54, HEADER],
            14,
            false,
            MUTED,
            DT_LEFT,
        );
        if hover {
            c.box_fill([WIDTH - 45, 12, WIDTH - 14, 44], 10, 0xf0ede3, 0xf0ede3);
        }
        c.text(
            "\u{e711}",
            [WIDTH - 45, 12, WIDTH - 14, 44],
            12,
            false,
            if hover { INK } else { MUTED },
            DT_CENTER,
        );
        if one {
            let item = &summary.items[0];
            let extra = title_extra(item);
            c.text(
                &item.title,
                [21, 57, WIDTH - 21, 93 + extra],
                19,
                true,
                INK,
                if extra > 0 { DT_WORDBREAK } else { DT_LEFT },
            );
            c.text(
                item.context(),
                [22, 104 + extra, WIDTH - 22, 150 + extra],
                15,
                false,
                SECONDARY,
                DT_WORDBREAK,
            );
            let (label, accent, glyph) = item.status.style();
            c.text(
                glyph,
                [20, bottom - 67, 40, bottom - 23],
                17,
                false,
                accent,
                DT_LEFT,
            );
            c.text(
                label,
                [46, bottom - 67, 220, bottom - 23],
                14,
                true,
                INK,
                DT_LEFT,
            );
        } else {
            // A single summary line groups similar outcomes without repeated badges.
            let mut x = 22;
            let mut sy = HEADER - 2;
            for (text, accent, glyph, w) in summary_entries(summary) {
                if x + w > WIDTH - 15 {
                    x = 22;
                    sy += 23;
                }
                c.text(glyph, [x, sy, x + 18, sy + 20], 14, false, accent, DT_LEFT);
                c.text(
                    &text,
                    [x + 21, sy - 1, x + w, sy + 20],
                    13,
                    true,
                    INK,
                    DT_LEFT,
                );
                x += w;
            }
            let mut y = HEADER + summary_height(summary);
            for (index, item) in summary.items.iter().enumerate() {
                let row = row_height(item);
                let (label, accent, glyph) = item.status.style();
                c.box_fill([20, y + 3, WIDTH - 17, y + row - 12], 8, 0xf0ecdf, 0xf0ecdf);
                c.box_fill([18, y, WIDTH - 19, y + row - 15], 8, CARD, 0xe3dfd1);
                c.text(glyph, [34, y + 9, 53, y + 30], 14, false, accent, DT_LEFT);
                let label_w = match item.status {
                    Status::HumanReview => 75,
                    Status::Testing => 53,
                    Status::Review => 55,
                    _ => 43,
                };
                c.text(
                    label,
                    [55, y + 7, 55 + label_w, y + 31],
                    13,
                    true,
                    INK,
                    DT_LEFT,
                );
                c.text(
                    &item.attribution(),
                    [67 + label_w, y + 7, WIDTH - 35, y + 31],
                    13,
                    false,
                    MUTED,
                    DT_LEFT,
                );
                let ms = if index < summary.fresh {
                    reveal.written as f32 * BURST_MS as f32 / 1000. - index as f32 * 80.
                } else {
                    BURST_MS as f32
                };
                if let Some(tip) = write_card(&c, y, item, ms)
                    && reveal.erased == 0
                {
                    tip.paint(&c, true);
                }
                y += row;
            }
            let more = summary.total.saturating_sub(summary.items.len() as u32);
            if more > 0 {
                c.text(
                    &format!("+{more} more"),
                    [22, bottom - 62, 230, bottom - 16],
                    14,
                    false,
                    MUTED,
                    DT_LEFT,
                );
            }
        }
        let action = if preview {
            "Open Atlas".into()
        } else if one {
            "View update".into()
        } else {
            format!("View all {}", summary.total)
        };
        let middle = if one { bottom - 45 } else { bottom - 39 };
        c.box_fill(
            [WIDTH - 165, middle - 16, WIDTH - 21, middle + 20],
            8,
            0xddd3ac,
            0xddd3ac,
        );
        c.box_fill(
            [WIDTH - 166, middle - 18, WIDTH - 22, middle + 18],
            8,
            CTA,
            0xe7c672,
        );
        c.text(
            &action,
            [WIDTH - 156, middle - 16, WIDTH - 54, middle + 16],
            14,
            true,
            BUTTON_TEXT,
            DT_CENTER,
        );
        c.text(
            "\u{e72a}",
            [WIDTH - 57, middle - 15, WIDTH - 32, middle + 16],
            14,
            false,
            BUTTON_TEXT,
            DT_CENTER,
        );
        if saved != 0 {
            let _ = RestoreDC(mem, saved);
        }
        if let Some(tip) = tool {
            tip.paint(&c, !one);
        }
        let _ = BitBlt(dc, 0, 0, width, h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(image.into());
        let _ = DeleteDC(mem);
    }
}

#[test]
fn paint_preview_offscreen() {
    use super::{Item, Status};
    let main = Item {
        preview: false,
        project: "demo".into(),
        status: Status::HumanReview,
        project_name: "Portable".into(),
        task_id: "GUIDE-3".into(),
        title: "Check the guide illustrations at night".into(),
        next: "Choose the beam that keeps lane markings visible on both flat roads and hills."
            .into(),
        description: String::new(),
        reason: String::new(),
    };
    let second = Item {
        status: Status::Blocked,
        project: "fieldwork".into(),
        project_name: "Fieldwork".into(),
        task_id: "CHECK-18".into(),
        title: "Keep speech in sync after an interruption".into(),
        reason: "The old reply still plays after you start talking.".into(),
        ..main.clone()
    };
    let sample = Item {
        preview: true,
        project: "example".into(),
        status: Status::Done,
        title: "Recovery verified".into(),
        project_name: "Preview".into(),
        task_id: "SAMPLE-7".into(),
        description: String::new(),
        reason: String::new(),
        next: String::new(),
    };
    let sample_with_context = Item {
        status: Status::HumanReview,
        title: "Approve the next step".into(),
        next: "Choose whether to proceed with the next milestone.".into(),
        ..sample.clone()
    };
    let mut snapshots = vec![
        (
            "single",
            Preview {
                fresh: 1,
                samples_only: false,
                total: 1,
                items: vec![main.clone()],
                counts: [0, 0, 0, 0, 1],
            },
        ),
        (
            "burst",
            Preview {
                fresh: 3,
                samples_only: false,
                total: 8,
                items: vec![
                    main,
                    second,
                    Item {
                        status: Status::Done,
                        title: "Verify the build from backup".into(),
                        project: "atlas".into(),
                        project_name: "Atlas".into(),
                        task_id: "ATLAS-08".into(),
                        reason: "Restored and started on a clean PC.".into(),
                        preview: false,
                        ..sample.clone()
                    },
                ],
                counts: [5, 0, 0, 1, 2],
            },
        ),
        (
            "single-preview-empty-context",
            Preview {
                fresh: 1,
                samples_only: true,
                total: 1,
                items: vec![sample.clone()],
                counts: [1, 0, 0, 0, 0],
            },
        ),
        (
            "seven-preview",
            Preview {
                fresh: 3,
                samples_only: true,
                total: 7,
                items: vec![
                    sample_with_context,
                    sample.clone(),
                    Item {
                        title: "Voice response ready".into(),
                        status: Status::Testing,
                        ..sample.clone()
                    },
                ],
                counts: [2, 1, 1, 1, 2],
            },
        ),
    ];
    let mut stack = Preview::default();
    for (index, name) in [
        "arrival1", "arrival2", "arrival3", "arrival4", "arrival5", "arrival6", "arrival7",
    ]
    .iter()
    .enumerate()
    {
        let item = Item {
            task_id: format!("DEMO-{index}"),
            status: Status::ORDER[index % 5],
            title: [
                "Set up the new motion tests",
                "Verify the battery floor",
                "Compare alternate camera angles",
                "Recheck the cornering limits",
                "Ship the route planner",
                "Approve the HUD layout",
                "Restore voice input",
            ][index]
                .into(),
            ..sample.clone()
        };
        stack.merge(super::Batch {
            kind: "atlas:notifications".into(),
            items: vec![item],
            sound: false,
            background: true,
            count: None,
            counts: None,
        });
        assert_eq!(stack.items[0].task_id, format!("DEMO-{index}"));
        assert_eq!(stack.items.len(), (index + 1).min(3));
        assert_eq!(stack.counts.iter().sum::<u32>(), stack.total);
        snapshots.push((*name, stack.clone()));
    }
    assert_eq!(stack.counts, [1, 1, 1, 2, 2]);
    assert_eq!(stack.items[2].task_id, "DEMO-4");
    assert_eq!(stack.total - stack.items.len() as u32, 4);
    for dpi in [96, 144] {
        let mut limited = stack.clone();
        let available = scale(dpi, height(&limited) + 32);
        assert!(fit_rows(&mut limited, dpi, available).is_some());
        assert_eq!(limited.items.len(), 3);
        assert!(fit_rows(&mut limited, dpi, available - 1).is_some());
        assert_eq!(limited.items.len(), 2);
        assert_eq!(limited.total, 7);
        assert_eq!(limited.items[0].task_id, "DEMO-6");
        assert!(fit_rows(&mut limited, dpi, 90).is_none());
    }
    for (mode, summary) in snapshots {
        if summary.total == 1 {
            let lines = bands(&summary);
            assert!(lines.windows(2).all(|r| r[1] > r[0]));
        }
        let sample_click = task_at(&summary, 68, HEADER + summary_height(&summary) + 12);
        match mode {
            "single" => assert_eq!(sample_click, Some(("demo", "GUIDE-3"))),
            "burst" => {
                assert_eq!(sample_click, Some(("demo", "GUIDE-3")));
                let next_y = HEADER + summary_height(&summary) + row_height(&summary.items[0]) + 12;
                assert_eq!(
                    task_at(&summary, 68, next_y),
                    Some(("fieldwork", "CHECK-18"))
                );
                assert_eq!(
                    task_at(&summary, 68, next_y + row_height(&summary.items[1])),
                    Some(("atlas", "ATLAS-08"))
                );
                assert_eq!(task_at(&summary, 68, height(&summary) - 35), None);
            }
            _ => assert_eq!(sample_click, None),
        }
        for dpi in [96, 144] {
            unsafe {
                let w = scale(dpi, WIDTH);
                let h = scale(dpi, height(&summary));
                let dc = CreateCompatibleDC(None);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: 40,
                        biWidth: w,
                        biHeight: h,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut pixels = std::ptr::null_mut();
                let bitmap =
                    CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut pixels, None, 0)
                        .unwrap();
                let old = SelectObject(dc, bitmap.into());
                // The exact seven-preview path previously dereferenced an
                // empty preview attribution. Also exercise partial paint frames.
                // DIB is bottom-up. Every pixel below newly delivered cards
                // stays identical across overlapping marker strokes.
                let stable_len = if summary.total > 1 {
                    ((h - scale(
                        dpi,
                        HEADER
                            + summary_height(&summary)
                            + summary
                                .items
                                .iter()
                                .take(summary.fresh)
                                .map(row_height)
                                .sum::<i32>(),
                    )) * w) as usize
                } else {
                    0
                };
                let mut expected = None;
                for reveal in [0, 1, 96, 180, 255] {
                    let reveal = Frame {
                        written: (reveal * 1000u32 / 255) as u16,
                        erased: 0,
                    };
                    draw(dc, w, h, dpi, &summary, false, reveal);
                    let _ = GdiFlush();
                    let stable = std::slice::from_raw_parts(pixels.cast::<u32>(), stable_len);
                    assert!(
                        stable == expected.get_or_insert_with(|| stable.to_owned()).as_slice(),
                        "Marker overlaps content in {mode} dpi {dpi} at {reveal:?}"
                    );
                }
                for (stage, frame) in [
                    (
                        "pen-",
                        Frame {
                            written: if mode == "single" { 284 } else { 320 },
                            erased: 0,
                        },
                    ),
                    (
                        "detail-",
                        Frame {
                            written: 630,
                            erased: 0,
                        },
                    ),
                    (
                        "erase-",
                        Frame {
                            written: 1000,
                            erased: 315,
                        },
                    ),
                    ("", Frame::FULL),
                ] {
                    if stage == "detail-" && mode != "burst" {
                        continue;
                    }
                    draw(dc, w, h, dpi, &summary, false, frame);
                    let _ = GdiFlush();
                    let count = (w * h) as usize;
                    let data = std::slice::from_raw_parts(pixels.cast::<u32>(), count);
                    for expected in match stage {
                        "detail-" | "pen-" => [PAPER, INK, PEN_BLUE],
                        "erase-" => [PAPER, INK, RUBBER],
                        _ => [PAPER, INK, CTA],
                    } {
                        assert!(
                            data.iter().filter(|p| **p & 0xffffff == expected).count() > 20,
                            "Missing {expected:x}"
                        );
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
                        bytes.extend(std::slice::from_raw_parts(pixels.cast::<u8>(), count * 4));
                        std::fs::create_dir_all("target/alerts").unwrap();
                        std::fs::write(format!("target/alerts/{stage}{mode}-{dpi}.bmp"), bytes)
                            .unwrap();
                    }
                }
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
            }
        }
    }
}
#[test]
fn contrast_of_task_text_and_symbols() {
    fn y(c: u32) -> f64 {
        let channel = |shift: u32| {
            let v = ((c >> shift) & 255) as f64 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
    let ratio = |a, b| (y(a).max(y(b)) + 0.05) / (y(a).min(y(b)) + 0.05);
    println!(
        "Title {:.2}, description {:.2}, metadata {:.2}, action {:.2}",
        ratio(INK, CARD),
        ratio(SECONDARY, CARD),
        ratio(MUTED, CARD),
        ratio(CTA, BUTTON_TEXT)
    );
    for surface in [PAPER, CARD] {
        for text in [INK, SECONDARY, MUTED] {
            assert!(ratio(text, surface) > 7.);
        }
        for status in Status::ORDER {
            assert!(ratio(status.style().1, surface) > 4.5);
        }
    }
    assert!(ratio(CTA, BUTTON_TEXT) > 7.);
}

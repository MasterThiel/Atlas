//! Task updates arrive only from the existing origin-checked WebView bridge.
mod sound;
mod toast;
use serde::Deserialize;
use std::{
    cell::{Cell, OnceCell, RefCell},
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Done,
    Testing,
    Review,
    Blocked,
    HumanReview,
}
impl Status {
    const ORDER: [Status; 5] = [
        Self::HumanReview,
        Self::Blocked,
        Self::Review,
        Self::Testing,
        Self::Done,
    ];
    fn style(self) -> (&'static str, u32, &'static str) {
        match self {
            Self::Done => ("Done", 0x137358, "\u{e73e}"),
            Self::Testing => ("To test", 0x136686, "\u{e721}"),
            Self::Review => ("Review", 0x885809, "\u{e890}"),
            Self::Blocked => ("Stuck", 0xad3724, "\u{e7ba}"),
            Self::HumanReview => ("Needs you", 0x843aa7, "\u{e77b}"),
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    title: String,
    project_name: String,
    #[serde(default)]
    project: String,
    task_id: String,
    status: Status,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    description: String,
    #[serde(default)]
    next: String,
    #[serde(default)]
    reason: String,
}
impl Item {
    fn attribution(&self) -> String {
        if self.preview {
            String::new()
        } else if self.project_name.eq_ignore_ascii_case("Atlas") {
            self.task_id.clone()
        } else {
            format!("{}  /  {}", self.project_name, self.task_id)
        }
    }
    fn context(&self) -> &str {
        let choices = match self.status {
            Status::Done => [&self.reason, &self.description, &self.next],
            Status::Blocked => [&self.reason, &self.description, &self.next],
            _ => [&self.next, &self.reason, &self.description],
        };
        choices
            .into_iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&self.title))
            .unwrap_or("")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    #[serde(rename = "type")]
    kind: String,
    items: Vec<Item>,
    sound: bool,
    background: bool,
    count: Option<u32>,
    #[serde(rename = "statusCounts")]
    counts: Option<std::collections::BTreeMap<Status, u32>>,
}

fn parse(json: &str) -> Option<Batch> {
    if json.len() > 65536 {
        return None;
    }
    let b: Batch = serde_json::from_str(json).ok()?;
    if b.kind != "atlas:notifications"
        || !(1..=100).contains(&b.items.len())
        || b.count
            .is_some_and(|n| n < b.items.len() as u32 || n > 100_000)
    {
        return None;
    }
    if let Some(counts) = &b.counts
        && counts.values().map(|n| u64::from(*n)).sum::<u64>()
            > u64::from(b.count.unwrap_or(b.items.len() as u32))
    {
        return None;
    }
    for item in &b.items {
        if item.project.len() > 128
            || !item
                .project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            return None;
        }
        for (s, limit) in [
            (&item.title, 360),
            (&item.project_name, 160),
            (&item.task_id, 128),
            (&item.description, 512),
            (&item.next, 512),
            (&item.reason, 512),
        ] {
            if (limit != 512 && s.trim().is_empty())
                || s.chars().count() > limit
                || s.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
            {
                return None;
            }
        }
    }
    Some(b)
}

#[derive(Default, Clone)]
struct Preview {
    items: Vec<Item>,
    fresh: usize,
    samples_only: bool,
    total: u32,
    counts: [u32; 5],
}
impl Preview {
    fn samples(&self) -> bool {
        self.samples_only
    }
    fn merge(&mut self, b: Batch) {
        // Keep demonstrations separate from real events. A new delivery
        // commits the previous text and animates only its own visible rows.
        if self.samples() != b.items.iter().all(|i| i.preview) {
            *self = Self::default();
        }
        self.samples_only = b.items.iter().all(|i| i.preview);
        self.fresh = b.items.len().min(3);
        self.total = self
            .total
            .saturating_add(b.count.unwrap_or(b.items.len() as u32));
        for status in Status::ORDER {
            let frequency = b
                .counts
                .as_ref()
                .and_then(|m| m.get(&status))
                .copied()
                .unwrap_or_else(|| b.items.iter().filter(|i| i.status == status).count() as u32);
            self.counts[status as usize] = self.counts[status as usize].saturating_add(frequency);
        }
        let mut rows = b.items;
        rows.append(&mut self.items);
        rows.truncate(3);
        self.items = rows;
    }
}

#[derive(Default)]
pub(crate) struct Host {
    popup: Cell<HWND>,
    preview: RefCell<Preview>,
    started: Cell<Option<Instant>>,
    sound: OnceCell<Option<SyncSender<Status>>>,
    hover_close: Cell<bool>,
    dismissing: Cell<Option<(Instant, u16)>>,
    animate: Cell<bool>,
    last_frame: Cell<Frame>,
}
fn focused(owner: HWND) -> bool {
    unsafe { GetForegroundWindow() == owner && !IsIconic(owner).as_bool() }
}

fn allow_popup(b: &Batch, active: bool) -> bool {
    b.background && (!active || b.items.iter().all(|i| i.preview))
}

impl Host {
    fn suppress_on_focus(&self, owner: HWND) -> bool {
        !self.preview.borrow().samples() && focused(owner)
    }
    pub fn receive(&self, owner: HWND, json: &str) {
        let Some(batch) = parse(json) else { return };
        if batch.sound
            && let Some(cue) = Status::ORDER.iter().copied().find(|status| {
                batch
                    .counts
                    .as_ref()
                    .and_then(|counts| counts.get(status))
                    .copied()
                    .unwrap_or(0)
                    > 0
                    || batch.items.iter().any(|item| item.status == *status)
            })
            && let Some(worker) = self.sound.get_or_init(sound::worker)
        {
            let _ = worker.try_send(cue);
        }
        if !allow_popup(&batch, focused(owner)) {
            if !self.preview.borrow().samples() {
                self.hide();
            }
            return;
        }
        if self.dismissing.take().is_some() || self.last_frame.get().erased > 0 {
            self.preview.replace(Preview::default());
        }
        self.preview.borrow_mut().merge(batch);
        self.started.set(Some(Instant::now()));
        if toast::show(self, owner).is_err() {
            self.hide();
        }
    }
    pub fn tick(&self, owner: HWND) {
        if self.started.get().is_some()
            && self.dismissing.get().is_none()
            && self.suppress_on_focus(owner)
        {
            self.hide()
        }
    }
    fn dismiss(&self) {
        if !self.animate.get() {
            self.hide();
            return;
        }
        if self.dismissing.get().is_none() && self.last_frame.get().erased == 0 {
            self.dismissing
                .set(Some((Instant::now(), self.last_frame.get().written)));
        }
    }
    fn hide(&self) {
        self.started.set(None);
        self.dismissing.set(None);
        self.last_frame.set(Frame::default());
        self.preview.replace(Preview::default());
        self.hover_close.set(false);
        let hwnd = self.popup.get();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = KillTimer(Some(hwnd), 1);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let hwnd = self.popup.get();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}
const BURST_MS: u64 = 680;
const PEN_MS: u64 = 1150;
const ERASE_MS: u64 = 740;
const HOLD_MS: u64 = 9000;
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
struct Frame {
    written: u16, // Both fields use thousandths of the full path.
    erased: u16,
}
impl Frame {
    const FULL: Self = Self {
        written: 1000,
        erased: 0,
    };
    fn erase(written: u16, elapsed: Duration) -> Self {
        Self {
            written,
            erased: progress(elapsed, ERASE_MS),
        }
    }
    fn opacity(self, burst: bool) -> u8 {
        // Keep tools and lettering opaque for most of each stroke.
        let enter = if burst {
            255
        } else {
            (self.written as u32 * 255 / 80).clamp(1, 255)
        };
        let exit = (1000 - self.erased as u32) * 255 / 90;
        enter.min(exit) as u8
    }
}
fn progress(elapsed: Duration, ms: u64) -> u16 {
    ((elapsed.as_micros() / ms as u128).min(1000)) as u16
}
fn frame(elapsed: Duration, animate: bool, burst: bool) -> Frame {
    let hold = Duration::from_millis(HOLD_MS);
    if !animate {
        return if elapsed < hold {
            Frame::FULL
        } else {
            Frame {
                written: 1000,
                erased: 1000,
            }
        };
    }
    Frame {
        written: progress(elapsed, if burst { BURST_MS } else { PEN_MS }),
        erased: progress(elapsed.saturating_sub(hold), ERASE_MS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const VALID: &str = r#"{"type":"atlas:notifications","items":[{"title":"Checks passed","status":"done","project_name":"Atlas","task_id":"QA-1"}],"sound":true,"background":false}"#;
    #[test]
    fn only_demo_packets_can_surface_while_focused() {
        let mut batch = parse(VALID).unwrap();
        batch.background = true;
        assert!(allow_popup(&batch, false));
        assert!(!allow_popup(&batch, true));
        let real = batch.items[0].clone();
        batch.items[0].preview = true;
        assert!(allow_popup(&batch, true));
        let mut stack = Preview::default();
        stack.merge(batch);
        assert!(stack.samples());
        let mut mixed = parse(VALID).unwrap();
        mixed.background = true;
        mixed.items.push(stack.items[0].clone());
        assert!(!allow_popup(&mixed, true));
        assert!(allow_popup(&mixed, false));
        mixed.items = vec![real];
        stack.merge(mixed);
        assert!(!stack.samples());
        assert_eq!(stack.total, 1);
    }
    #[test]
    fn bounded_native_payload() {
        let b = parse(VALID).unwrap();
        assert!(b.sound && !b.background);
        for invalid in [
            VALID.replace("done", "a"),
            VALID.replace("true", "1"),
            VALID.replace("QA-1", "hello\\u202eworld"),
            VALID.replace("QA-1", &"x".repeat(129)),
            VALID.replace("QA-1", &"y".repeat(65536)),
            VALID.replace("notifications", "toggle-pin"),
            VALID.replace("\"items\"", "\"count\":0,\"items\""),
            VALID.replace("\"items\"", "\"command\":\"unsafe\",\"items\""),
        ] {
            assert!(parse(&invalid).is_none())
        }
    }
    #[test]
    fn rapid_batches_remain_bounded() {
        let mut preview = Preview::default();
        for n in 0..8 {
            preview.merge(parse(&VALID.replace("QA-1", &format!("QA-{n}"))).unwrap());
        }
        assert_eq!(preview.total, 8);
        assert_eq!(
            preview
                .items
                .iter()
                .map(|i| i.task_id.as_str())
                .collect::<Vec<_>>(),
            ["QA-7", "QA-6", "QA-5"]
        );
        let mut large = parse(VALID).unwrap();
        large.count = Some(400);
        preview.merge(large);
        assert_eq!(preview.total, 408);
        preview.merge(
            parse(
                &VALID
                    .replace("done", "human_review")
                    .replace("QA-1", "URGENT"),
            )
            .unwrap(),
        );
        preview.merge(parse(&VALID.replace("QA-1", "LATEST")).unwrap());
        assert_eq!(preview.items[0].task_id, "LATEST");
        assert_eq!(preview.items[1].task_id, "URGENT");
        assert_eq!(preview.counts[Status::Done as usize], 10);
    }
    #[test]
    fn single_and_burst_context() {
        let mut visible = Preview::default();
        let json=VALID.replace("\"items\"",r#""count":12,"statusCounts":{"done":12},"items""#).replace("\"status\"",r#""next":"Test it","description":"What it does","reason":"All samples passed","status""#);
        let done = parse(&json).unwrap();
        assert_eq!(done.items[0].context(), "All samples passed");
        visible.merge(parse(&json.replace("done", "human_review")).unwrap());
        visible.merge(done);
        assert_eq!(visible.items[0].context(), "All samples passed");
        assert_eq!(visible.items[1].context(), "Test it");
        assert_eq!(visible.counts[Status::HumanReview as usize], 12);
        assert_eq!(visible.total, 24);
        assert!(parse(&json.replace("\"done\":12", "\"done\":14")).is_none());
        assert!(parse(&json.replace("Test it", &"x".repeat(513))).is_none());
    }
    #[test]
    fn motion_and_reduced_motion() {
        assert_eq!(Frame::default().opacity(true), 255);
        assert_eq!(
            frame(Duration::from_millis(BURST_MS), true, true),
            Frame::FULL
        );
        assert_eq!(
            frame(Duration::from_millis(BURST_MS / 2), true, true).written,
            500
        );
        assert_eq!(frame(Duration::ZERO, false, false), Frame::FULL);
        assert_eq!(
            frame(Duration::from_secs(10), false, false).opacity(false),
            0
        );
        assert_eq!(frame(Duration::from_secs(2), true, false), Frame::FULL);
        assert_eq!(
            frame(Duration::from_secs(10), true, false).opacity(false),
            0
        );
        for ms in 0..10000 {
            let a = frame(Duration::from_millis(ms), true, false);
            let b = frame(Duration::from_millis(ms + 1), true, false);
            assert!(a.written <= b.written && a.erased <= b.erased);
        }
        let host = Host::default();
        host.animate.set(true);
        host.last_frame.set(Frame {
            written: 430,
            erased: 0,
        });
        host.dismiss();
        let (_, limit) = host.dismissing.get().unwrap();
        assert_eq!(
            Frame::erase(limit, Duration::from_millis(ERASE_MS / 2)),
            Frame {
                written: 430,
                erased: 500
            }
        );
    }
}

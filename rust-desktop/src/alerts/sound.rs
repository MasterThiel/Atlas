//! One short, quiet status-specific Atlas cue per batch. No audio device configuration.
//! The synchronous WinMM call runs on one bounded worker so samples never overlap
//! and the memory buffer lives until playback is complete.
use super::Status;
use std::{
    f32::consts::TAU,
    sync::{
        OnceLock,
        mpsc::{SyncSender, sync_channel},
    },
    thread,
};
use windows::{
    Win32::Media::Audio::{PlaySoundA, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
    core::PCSTR,
};

pub(super) fn worker() -> Option<SyncSender<Status>> {
    let (send, recv) = sync_channel(6);
    thread::Builder::new()
        .name("Atlas cues".into())
        .spawn(move || {
            for status in recv {
                let bytes = wave(status);
                unsafe {
                    let _ = PlaySoundA(
                        PCSTR(bytes.as_ptr()),
                        None,
                        SND_MEMORY | SND_SYNC | SND_NODEFAULT,
                    );
                }
            }
        })
        .ok()?;
    Some(send)
}
#[derive(serde::Deserialize)]
struct Cue {
    duration: f32,
    // Onset, length, start/end frequency, gain, noise, harmonic and attack.
    voices: Vec<[f32; 8]>,
}

fn cue(status: Status) -> &'static Cue {
    static CUES: OnceLock<std::collections::BTreeMap<Status, Cue>> = OnceLock::new();
    &CUES.get_or_init(|| {
        serde_json::from_str(include_str!("../../../assets/notification-cues.json"))
            .expect("Bundled Atlas cue data")
    })[&status]
}

fn wave(status: Status) -> Vec<u8> {
    let cue = cue(status);
    const HZ: u32 = 24000;
    let frames = (HZ as f32 * cue.duration).round() as u32;
    let mut out = Vec::with_capacity((44 + frames * 2) as usize);
    out.extend(b"RIFF");
    out.extend((36 + frames * 2).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(HZ.to_le_bytes());
    out.extend((HZ * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend((frames * 2).to_le_bytes());
    let mut seed = 0x91ae4137u32;
    let mut filtered = 0.;
    let mut samples = Vec::with_capacity(frames as usize);
    for n in 0..frames {
        let t = n as f32 / HZ as f32;
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        filtered = 0.58 * filtered + 0.42 * (seed as f32 / u32::MAX as f32 * 2. - 1.);
        let signal = cue
            .voices
            .iter()
            .map(
                |&[start, length, from, to, gain, noise, harmonic, attack]| {
                    let age = t - start;
                    if age < 0. || age >= length {
                        return 0.;
                    }
                    let progress = age / length;
                    let phase = TAU * (from * age + (to - from) * age * progress * 0.5);
                    let envelope = (1. - (-age / attack).exp()) * (1. - progress).powi(2);
                    let body = phase.sin()
                        + harmonic * (0.8 * (phase * 3.).sin() + 0.2 * (phase * 5.).sin());
                    gain * envelope * ((1. - noise) * body + noise * filtered * 1.6)
                },
            )
            .sum::<f32>();
        samples.push(signal);
    }
    let peak = samples.iter().map(|x| x.abs()).fold(0., f32::max).max(0.01);
    for signal in samples {
        out.extend(((signal * 4600. / peak) as i16).to_le_bytes());
    }
    out
}

#[test]
fn quiet_distinct_pcm_without_playback() {
    let done = wave(Status::Done);
    assert_ne!(done, wave(Status::HumanReview));
    assert_ne!(done, wave(Status::Blocked));
    assert_ne!(wave(Status::Review), wave(Status::Testing));
    for s in [
        Status::Done,
        Status::Blocked,
        Status::HumanReview,
        Status::Review,
        Status::Testing,
    ] {
        let data = wave(s);
        assert_eq!(&data[..4], b"RIFF");
        assert_eq!(
            data.len(),
            44 + (24000. * cue(s).duration).round() as usize * 2
        );
        let peak = data[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
            .max()
            .unwrap();
        assert!((2000..7000).contains(&peak));
        assert_eq!(&data[44..46], &[0, 0]);
        assert_eq!(&data[data.len() - 2..], &[0, 0]);
        if std::env::var_os("ATLAS_SOUND_FIXTURES").is_some() {
            let dir = std::path::Path::new("target/alerts/sounds");
            std::fs::create_dir_all(dir).unwrap();
            let name = match s {
                Status::Done => "done",
                Status::Blocked => "stuck",
                Status::HumanReview => "needs-you",
                Status::Review => "review",
                Status::Testing => "to-test",
            };
            std::fs::write(dir.join(format!("{name}.wav")), &data).unwrap();
        }
    }
}

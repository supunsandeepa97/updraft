//! Local voice (Phase 4): press Ctrl+Shift+Space and talk (sherpa-onnx streaming
//! zipformer, on this PC), and Claude's say/done lines spoken by a Piper
//! voice. Models live in `<Updraft home>\models` (see DESIGN.md); when they
//! are missing, listening is off ("Voice not installed") and replies fall
//! back to the Windows SAPI voice.

pub mod sherpa;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::live::audio;

pub const LIB: &str = "sherpa-onnx-v2.0.4-win-x64-shared-MT-Release-lib\\lib";
pub const ASR: &str = "sherpa-onnx-streaming-zipformer-en-20M-2023-02-17";
pub const TTS: &str = "vits-piper-en_US-lessac-medium";
pub const TTS_ONNX: &str = "en_US-lessac-medium.onnx";
pub const NOT_INSTALLED: &str = "Voice not installed";

pub fn models() -> PathBuf {
    crate::config::home().join("models")
}

fn lib_dir() -> PathBuf {
    models().join(LIB)
}

/// Listening works (the runtime and the speech model are there).
pub fn can_listen() -> bool {
    // The default build has no local speech models: nothing is looked for.
    if !cfg!(feature = "local-voice") {
        return false;
    }
    let m = models();
    m.join(LIB).join("sherpa-onnx-c-api.dll").exists() && m.join(ASR).join("tokens.txt").exists()
}

/// Set when Piper could not speak (sherpa-onnx v2.0.4 dropped its built-in
/// espeak phonemizer, so the Piper voice gives "no audio" for plain text);
/// from then on the Windows voice speaks.
static PIPER_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn can_speak_piper() -> bool {
    if !cfg!(feature = "local-voice") {
        return false;
    }
    if PIPER_FAILED.load(Ordering::SeqCst) {
        return false;
    }
    let m = models();
    m.join(LIB).join("sherpa-onnx-c-api.dll").exists() && m.join(TTS).join(TTS_ONNX).exists()
}

static ASR_ENGINE: OnceLock<Mutex<Option<sherpa::Asr>>> = OnceLock::new();
static TTS_ENGINE: OnceLock<Mutex<Option<sherpa::Tts>>> = OnceLock::new();

/// Load the speech model once (about a second); later calls reuse it.
pub fn with_asr<T>(f: impl FnOnce(&sherpa::Asr) -> T) -> Result<T, String> {
    if !cfg!(feature = "local-voice") {
        return Err(NOT_INSTALLED.into());
    }
    let m = ASR_ENGINE.get_or_init(|| Mutex::new(None));
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(sherpa::Asr::new(&lib_dir(), &models().join(ASR), 2)?);
    }
    Ok(f(g.as_ref().unwrap()))
}

fn with_tts<T>(f: impl FnOnce(&sherpa::Tts) -> T) -> Result<T, String> {
    if !cfg!(feature = "local-voice") {
        return Err(NOT_INSTALLED.into());
    }
    let m = TTS_ENGINE.get_or_init(|| Mutex::new(None));
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(sherpa::Tts::new(&lib_dir(), &models().join(TTS), TTS_ONNX, 2)?);
    }
    Ok(f(g.as_ref().unwrap()))
}

pub fn to_f32(pcm: &[i16]) -> Vec<f32> {
    pcm.iter().map(|&s| s as f32 / 32768.0).collect()
}

/// A PCM16 WAV file as 16 kHz mono samples.
pub fn read_wav(path: &Path) -> Result<Vec<i16>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_wav(&b)
}

pub fn parse_wav(b: &[u8]) -> Result<Vec<i16>, String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut i, mut ch, mut rate, mut bits) = (12usize, 0u16, 0u32, 0u16);
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let n = u32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
        let body = &b[i + 8..(i + 8 + n).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            ch = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            if bits != 16 || ch == 0 {
                return Err(format!("only 16-bit PCM WAV ({bits} bit, {ch} channels)"));
            }
            let pcm: Vec<i16> = body.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            let mono = audio::mono_from_i16(&pcm, ch as usize);
            return Ok(if rate == 16000 { mono } else { audio::Resampler::new(rate, 16000).process(&mono) });
        }
        i += 8 + n + (n & 1);
    }
    Err("no audio data in the WAV file".into())
}

/// What a replayed recording gave, and how fast.
pub struct Heard {
    pub text: String,
    pub audio_ms: u128,
    /// Compute time of all decoding / audio length.
    pub rtf: f64,
    /// From the "key release" (end of audio) to the final text.
    pub release_ms: u128,
    pub load_ms: u128,
    /// The primer's compute time (at key-down).
    pub prime_ms: u128,
}

/// Replay a recording as if it were said after Ctrl+Shift+Space (fed in
/// real time, 40 ms chunks; `partial` sees the growing text), then released.
pub fn transcribe_file(path: &Path, mut partial: impl FnMut(&str)) -> Result<Heard, String> {
    let mut pcm = read_wav(path)?;
    if std::env::var_os("UPDRAFT_VOICE_TWICE").is_some() {
        pcm = [pcm.clone(), pcm].concat();
    }
    let t_load = Instant::now();
    with_asr(|_| ())?;
    let load_ms = t_load.elapsed().as_millis();
    with_asr(|asr| {
        let t_prime = Instant::now();
        let Primed { stream: mut s, skip } = primed(asr);
        let prime_ms = t_prime.elapsed().as_millis();
        let mut busy = Duration::ZERO;
        let start = Instant::now();
        let mut last = String::new();
        let size = if std::env::var_os("UPDRAFT_VOICE_WHOLE").is_some() { pcm.len().max(1) } else { 640 };
        for (k, chunk) in pcm.chunks(size).enumerate() {
            // Real time: chunk k is "spoken" at k * 40 ms.
            let due = Duration::from_millis(40 * k as u64);
            if let Some(w) = due.checked_sub(start.elapsed()) {
                std::thread::sleep(w);
            }
            let t = Instant::now();
            s.accept(&to_f32(chunk));
            busy += t.elapsed();
            let now = s.text_after(skip);
            if now != last {
                partial(&now);
                last = now;
            }
        }
        let released = Instant::now();
        s.finish(&lead_in(tail_ms()));
        let text = s.text_after(skip);
        let release = released.elapsed();
        busy += release;
        let audio_ms = (pcm.len() as u128 * 1000) / 16000;
        Heard {
            text,
            audio_ms,
            rtf: busy.as_secs_f64() / (audio_ms.max(1) as f64 / 1000.0),
            release_ms: release.as_millis(),
            load_ms,
            prime_ms,
        }
    })
}

/// Measured on this model through the C API (21 Dec 2026): a new stream
/// misses roughly the first second of speech ("ULATE FORTY SEVEN" for
/// "CALCULATE FORTY SEVEN"; noise or silence first does not help, while the
/// same clip fed a second time comes out whole). So every stream first
/// hears a primer: the model's own sample `test_wavs/8k.wav` (4.8 s of
/// speech, about 0.25 s of compute), then a short pause; only tokens after
/// it count.
pub struct Primed<'a> {
    pub stream: sherpa::AsrStream<'a>,
    /// Seconds of primer; tokens before this are the primer's.
    pub skip: f32,
}

fn primer() -> Vec<f32> {
    static P: OnceLock<Vec<f32>> = OnceLock::new();
    P.get_or_init(|| {
        let mut v = read_wav(&models().join(ASR).join("test_wavs").join("8k.wav"))
            .map(|p| to_f32(&p))
            .unwrap_or_default();
        v.extend(lead_in(std::env::var("UPDRAFT_VOICE_PAUSE").ok().and_then(|p| p.parse().ok()).unwrap_or(1000)));
        v
    })
    .clone()
}

pub fn primed(asr: &sherpa::Asr) -> Primed<'_> {
    let mut stream = asr.stream();
    let p = primer();
    stream.accept(&p);
    Primed {
        stream,
        // Timestamps sit a little before the audio they decode; the pause
        // after the primer leaves room for that.
        skip: p.len() as f32 / 16000.0 - 0.25,
    }
}

/// Quiet padding after the last word so the model finishes it.
pub fn tail_ms() -> usize {
    std::env::var("UPDRAFT_VOICE_TAIL").ok().and_then(|p| p.parse().ok()).unwrap_or(660)
}

/// Quiet room noise (not digital zeros).
pub fn lead_in(ms: usize) -> Vec<f32> {
    let mut x: u32 = 0x1234_5678;
    (0..ms * 16)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 0.002
        })
        .collect()
}

// ---- Speaking ----

/// Bumped to cut off what is being said (the user talks, Esc twice, a new line).
static SPEECH: AtomicU64 = AtomicU64::new(0);
static SPEAKER: OnceLock<Mutex<Option<audio::Speaker>>> = OnceLock::new();

/// Stop speaking now.
pub fn hush() {
    SPEECH.fetch_add(1, Ordering::SeqCst);
    if let Some(m) = SPEAKER.get()
        && let Some(sp) = m.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
    {
        sp.flush();
    }
}

/// Short text for speaking: the first two sentences, at most 220 characters.
pub fn speakable(text: &str) -> String {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (n, s) in t.split_inclusive(['.', '!', '?']).enumerate() {
        if n == 2 || out.len() + s.len() > 220 {
            break;
        }
        out.push_str(s);
    }
    if out.is_empty() {
        out = t.chars().take(220).collect();
    }
    out.trim().to_string()
}

/// Say `text` on a thread (replacing anything being said). Returns at once.
pub fn speak(text: &str) {
    let text = speakable(text);
    if text.is_empty() {
        return;
    }
    let id = SPEECH.fetch_add(1, Ordering::SeqCst) + 1;
    if let Some(m) = SPEAKER.get()
        && let Some(sp) = m.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
    {
        sp.flush();
    }
    let _ = std::thread::Builder::new()
        .name("updraft-say".into())
        .spawn(move || {
            let _ = say_now(&text, id);
        });
}

/// Say `text` and wait for it to finish (the CLI test).
pub fn speak_blocking(text: &str) -> Result<Option<u128>, String> {
    let id = SPEECH.fetch_add(1, Ordering::SeqCst) + 1;
    say_now(text, id)
}

/// Say `text` and wait; Some(ms to the first audio) when Piper spoke.
fn say_now(text: &str, id: u64) -> Result<Option<u128>, String> {
    let t0 = Instant::now();
    if !can_speak_piper() {
        sapi_speak(text, id);
        return Ok(None);
    }
    let (samples, rate) = match with_tts(|t| t.speak(text, 1.05)).and_then(|r| r) {
        Ok(v) => v,
        Err(_) => {
            PIPER_FAILED.store(true, Ordering::SeqCst);
            sapi_speak(text, id);
            return Ok(None);
        }
    };
    if SPEECH.load(Ordering::SeqCst) != id {
        return Ok(None);
    }
    let pcm: Vec<i16> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
    let pcm = audio::Resampler::new(rate, 24000).process(&pcm);
    let m = SPEAKER.get_or_init(|| Mutex::new(None));
    {
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Some(audio::Speaker::start()?);
        }
        g.as_ref().unwrap().play(&audio::to_bytes(&pcm));
    }
    let first = t0.elapsed().as_millis();
    // Wait while it plays (cut short by hush()).
    let len = Duration::from_millis(pcm.len() as u64 * 1000 / 24000);
    let end = Instant::now() + len;
    while Instant::now() < end && SPEECH.load(Ordering::SeqCst) == id {
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(Some(first))
}

/// The Windows voice (SAPI), when Piper is not installed or cannot speak.
/// Stops early when `hush()` (or newer speech) changes the speech id.
fn sapi_speak(text: &str, id: u64) {
    use windows::Win32::Media::Speech::{ISpVoice, SPF_ASYNC, SPF_PURGEBEFORESPEAK, SpVoice};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    let w = windows::core::HSTRING::from(text);
    // SAFETY: COM on this thread; the voice speaks synchronously below.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(v) = CoCreateInstance::<_, ISpVoice>(&SpVoice, None, CLSCTX_ALL) {
            let _ = v.Speak(&w, (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None);
            let end = Instant::now() + Duration::from_secs(15);
            let done = |v: &ISpVoice| {
                let mut st = windows::Win32::Media::Speech::SPVOICESTATUS::default();
                v.GetStatus(&mut st, std::ptr::null_mut()).is_err() || st.dwRunningState == 1 // SPRS_DONE
            };
            std::thread::sleep(Duration::from_millis(60));
            while Instant::now() < end && !done(&v) {
                std::thread::sleep(Duration::from_millis(50));
                if SPEECH.load(Ordering::SeqCst) != id {
                    let _ = v.Speak(&windows::core::HSTRING::new(), SPF_PURGEBEFORESPEAK.0 as u32, None);
                    break;
                }
            }
        }
    }
}


/// When local listening ends on its own (real-use fixes, 21 Dec 2026): after
/// the user spoke and then paused about 1.2 s, or 8 s with no speech, or
/// 30 s in all. Fed the mic level (0..1, see `audio::level`) per chunk; the
/// speech threshold follows the room's noise floor.
#[derive(Debug, Clone, Default)]
pub struct EndOfSpeech {
    floor: Option<f64>,
    speech_ms: u32,
    quiet_ms: u32,
    total_ms: u32,
}

impl EndOfSpeech {
    pub const QUIET_MS: u32 = 1200;
    pub const NOTHING_MS: u32 = 8000;
    pub const MAX_MS: u32 = 30_000;
    /// Audio kept after the stop decision, so the last word is not clipped.
    pub const TAIL_MS: u64 = 400;

    pub fn started(&self) -> bool {
        self.speech_ms >= 160
    }

    /// One chunk of `ms` at `level`: true when listening should end.
    pub fn push(&mut self, level: f64, ms: u32) -> bool {
        self.total_ms += ms;
        let floor = *self.floor.get_or_insert(level);
        let floor = if level < floor { level } else { floor * 0.995 + level * 0.005 };
        self.floor = Some(floor);
        let speaking = level > (floor + 0.18).max(0.3);
        if speaking {
            self.speech_ms += ms;
            self.quiet_ms = 0;
        } else {
            self.quiet_ms += ms;
        }
        (self.started() && self.quiet_ms >= Self::QUIET_MS)
            || (!self.started() && self.total_ms >= Self::NOTHING_MS)
            || self.total_ms >= Self::MAX_MS
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn listening_ends_after_a_pause_not_mid_word() {
        let mut e = super::EndOfSpeech::default();
        // Quiet room, then 1 s of speech with a 400 ms gap inside it.
        for _ in 0..10 {
            assert!(!e.push(0.08, 40));
        }
        for _ in 0..12 {
            assert!(!e.push(0.7, 40));
        }
        for _ in 0..10 {
            assert!(!e.push(0.1, 40), "a short gap between words must not end it");
        }
        for _ in 0..12 {
            assert!(!e.push(0.65, 40));
        }
        let mut ended = 0;
        for i in 0..40 {
            if e.push(0.09, 40) {
                ended = (i + 1) * 40;
                break;
            }
        }
        assert_eq!(ended, 1200);
        // Nothing said: it gives up after 8 s.
        let mut n = super::EndOfSpeech::default();
        let mut t = 0;
        while !n.push(0.05, 40) {
            t += 40;
        }
        assert_eq!(t + 40, 8000);
    }

    use super::*;

    #[test]
    fn a_wav_header_is_read_and_resampled_to_16k() {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&16000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(800u32 * 2).to_le_bytes());
        b.extend(std::iter::repeat_n([0x10u8, 0x00], 800).flatten());
        let pcm = parse_wav(&b).unwrap();
        assert!((1590..=1610).contains(&pcm.len()), "{}", pcm.len());
        assert!(parse_wav(b"nope").is_err());
    }

    #[test]
    fn replies_are_cut_to_two_short_sentences() {
        assert_eq!(speakable("47 + 58 = 105"), "47 + 58 = 105");
        assert_eq!(speakable("One. Two!  Three? Four."), "One. Two!");
        assert!(speakable(&"word ".repeat(100)).len() <= 220);
    }
}

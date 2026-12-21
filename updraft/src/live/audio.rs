//! Audio for Live mode. Pure parts first (resampling, energy check, format
//! conversion, the speaker queue), then WASAPI under Windows: the default
//! microphone to 16 kHz mono PCM16 for the model, and the model's 24 kHz
//! voice to the default speaker, flushed at once on barge-in, "stop" or Esc.
//! Nothing records unless a Live session is on; audio is never written to disk.

use std::collections::VecDeque;

/// Linear resample of mono PCM16 (port of Freefall's `live/base.py`
/// `resample_pcm16`). Cheap and good enough for speech.
#[cfg(test)]
pub fn resample_pcm16(pcm: &[i16], src: u32, dst: u32) -> Vec<i16> {
    if src == dst || pcm.is_empty() {
        return pcm.to_vec();
    }
    let n = pcm.len();
    let m = ((n as u64 * dst as u64) / src as u64).max(1) as usize;
    let ratio = src as f64 / dst as f64;
    (0..m)
        .map(|i| {
            let x = i as f64 * ratio;
            let j = x as usize;
            let f = x - j as f64;
            let s0 = if j < n { pcm[j] } else { pcm[n - 1] } as f64;
            let s1 = if j + 1 < n { pcm[j + 1] as f64 } else { s0 };
            (s0 + (s1 - s0) * f) as i16
        })
        .collect()
}

/// A streaming linear resampler: chunk after chunk with no seam between them.
#[derive(Debug, Clone)]
pub struct Resampler {
    src: u32,
    dst: u32,
    /// Position of the next output sample, in input samples from `prev`.
    pos: f64,
    prev: Option<i16>,
}

impl Resampler {
    pub fn new(src: u32, dst: u32) -> Resampler {
        Resampler {
            src: src.max(1),
            dst: dst.max(1),
            pos: 0.0,
            prev: None,
        }
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev = None;
    }

    pub fn process(&mut self, input: &[i16]) -> Vec<i16> {
        if self.src == self.dst {
            return input.to_vec();
        }
        if input.is_empty() {
            return Vec::new();
        }
        let mut buf: Vec<i16> = Vec::with_capacity(input.len() + 1);
        buf.extend(self.prev);
        buf.extend_from_slice(input);
        let step = self.src as f64 / self.dst as f64;
        let mut out = Vec::with_capacity((input.len() as f64 / step) as usize + 2);
        while self.pos + 1.0 < buf.len() as f64 {
            let j = self.pos as usize;
            let f = self.pos - j as f64;
            let (a, b) = (buf[j] as f64, buf[j + 1] as f64);
            out.push((a + (b - a) * f).round() as i16);
            self.pos += step;
        }
        self.pos -= (buf.len() - 1) as f64;
        self.prev = buf.last().copied();
        out
    }
}

/// Energy check on PCM16 (RMS over full scale of the first 100 ms at 24 kHz,
/// every 4th sample), as Freefall's `voiced`.
pub fn voiced(pcm: &[i16], threshold: f64) -> bool {
    let a: Vec<f64> = pcm.iter().take(2400).step_by(4).map(|s| *s as f64).collect();
    if a.is_empty() {
        return false;
    }
    (a.iter().map(|x| x * x).sum::<f64>() / a.len() as f64).sqrt() / 32768.0 > threshold
}

pub const VOICE_THRESHOLD: f64 = 0.01;

/// Loudness for the orb, 0..1: RMS over full scale on a soft log scale
/// (about -50 dBFS is 0, -10 dBFS and louder is 1).
pub fn level(pcm: &[i16]) -> f64 {
    if pcm.is_empty() {
        return 0.0;
    }
    let rms = (pcm.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / pcm.len() as f64).sqrt() / 32768.0;
    if rms <= 0.0 {
        return 0.0;
    }
    ((20.0 * rms.log10() + 50.0) / 40.0).clamp(0.0, 1.0)
}

pub fn to_bytes(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}

pub fn from_bytes(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}

fn f32_to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Interleaved device samples to mono PCM16 (channels averaged).
pub fn mono_from_f32(data: &[f32], channels: usize) -> Vec<i16> {
    let ch = channels.max(1);
    data.chunks(ch)
        .map(|f| f32_to_i16(f.iter().sum::<f32>() / f.len() as f32))
        .collect()
}

pub fn mono_from_i16(data: &[i16], channels: usize) -> Vec<i16> {
    let ch = channels.max(1);
    data.chunks(ch)
        .map(|f| (f.iter().map(|s| *s as i32).sum::<i32>() / f.len() as i32) as i16)
        .collect()
}

/// A tone, then silence: scripted "speech" for the fake backend's VAD.
pub fn scripted_utterance(rate: u32, speech_ms: u32, quiet_ms: u32) -> Vec<i16> {
    let speech = (rate * speech_ms / 1000) as usize;
    let quiet = (rate * quiet_ms / 1000) as usize;
    let mut out: Vec<i16> = (0..speech)
        .map(|i| ((i as f64 * 2.0 * std::f64::consts::PI * 220.0 / rate as f64).sin() * 9000.0) as i16)
        .collect();
    out.resize(speech + quiet, 0);
    out
}

/// The model's voice waiting to play (24 kHz mono), shared with the render thread.
#[derive(Debug, Default)]
pub struct VoiceQueue {
    samples: VecDeque<i16>,
    /// Bumped by every flush: the render thread resets its resampler.
    pub generation: u64,
}

impl VoiceQueue {
    pub fn push(&mut self, pcm: &[i16]) {
        // Never more than 2 minutes queued.
        let room = (24_000 * 120usize).saturating_sub(self.samples.len());
        self.samples.extend(pcm.iter().take(room));
    }
    /// Drop everything queued; true when something was waiting.
    pub fn flush(&mut self) -> bool {
        let had = !self.samples.is_empty();
        self.samples.clear();
        self.generation += 1;
        had
    }
    pub fn take(&mut self, n: usize) -> Vec<i16> {
        let n = n.min(self.samples.len());
        self.samples.drain(..n).collect()
    }
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.samples.len()
    }
}

/// Instant start (21 Dec 2026): the microphone records from the hotkey on,
/// while the socket connects; this holds that audio (16 kHz PCM16, the
/// newest `cap` bytes) until it can be sent, in order.
#[derive(Debug)]
pub struct PreRoll {
    buf: std::collections::VecDeque<u8>,
    cap: usize,
    /// Bytes dropped from the front because the connect took longer than `cap`.
    pub dropped: usize,
}

impl PreRoll {
    pub fn new(cap: usize) -> PreRoll {
        PreRoll {
            buf: std::collections::VecDeque::new(),
            cap: cap & !1,
            dropped: 0,
        }
    }
    pub fn push(&mut self, pcm: &[u8]) {
        self.buf.extend(pcm.iter().copied());
        while self.buf.len() > self.cap {
            // Whole samples only (two bytes), oldest first.
            self.buf.pop_front();
            self.buf.pop_front();
            self.dropped += 2;
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    /// Everything held, oldest first, in chunks of at most `chunk` bytes.
    pub fn drain_chunks(&mut self, chunk: usize) -> Vec<Vec<u8>> {
        let all: Vec<u8> = self.buf.drain(..).collect();
        all.chunks(chunk.max(2)).map(<[u8]>::to_vec).collect()
    }
}

/// Twenty seconds of 16 kHz PCM16: longer than the slowest connect seen (10 s).
pub const PRE_ROLL_BYTES: usize = 16_000 * 2 * 20;

/// Where mic chunks go: the pre-roll until the backend is attached, then the
/// backend. Attaching sends the pre-roll first, under the same lock, so the
/// order never changes.
pub struct MicRoute {
    inner: std::sync::Mutex<(Option<std::sync::Arc<dyn super::LiveBackend>>, PreRoll)>,
}

impl MicRoute {
    pub fn new(cap: usize) -> MicRoute {
        MicRoute {
            inner: std::sync::Mutex::new((None, PreRoll::new(cap))),
        }
    }
    pub fn push(&self, pcm: &[u8]) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match &g.0 {
            Some(b) => {
                let _ = b.send_audio(pcm);
            }
            None => g.1.push(pcm),
        }
    }
    /// The socket is ready: send what was held (in 100 ms chunks), then
    /// route straight through. Returns the bytes sent from the pre-roll.
    pub fn attach(&self, backend: std::sync::Arc<dyn super::LiveBackend>) -> usize {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let chunks = g.1.drain_chunks(3200);
        let n = chunks.iter().map(Vec::len).sum();
        for c in &chunks {
            let _ = backend.send_audio(c);
        }
        g.0 = Some(backend);
        n
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn held(&self) -> usize {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).1.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pre_roll_flushes_in_order_then_routes_straight() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        struct Rec(Mutex<Vec<u8>>);
        impl crate::live::LiveBackend for Rec {
            fn name(&self) -> String {
                "rec".into()
            }
            fn full_duplex(&self) -> bool {
                false
            }
            fn max_fps(&self) -> f64 {
                1.0
            }
            fn send_audio(&self, pcm: &[u8]) -> Result<(), String> {
                self.0.lock().unwrap().extend_from_slice(pcm);
                Ok(())
            }
            fn send_frame(&self, _: &[u8]) -> Result<(), String> {
                Ok(())
            }
            fn send_text(&self, _: &str) -> Result<bool, String> {
                Ok(false)
            }
            fn send_tool_result(&self, _: &str, _: &str, _: &serde_json::Value) -> Result<(), String> {
                Ok(())
            }
            fn recv(&self, _: Duration) -> Option<crate::live::LiveEvent> {
                None
            }
            fn close(&self) {}
        }
        // The cap keeps the newest audio, whole samples.
        let mut p = PreRoll::new(6);
        p.push(&[1, 2, 3, 4]);
        p.push(&[5, 6, 7, 8]);
        assert_eq!((p.len(), p.dropped), (6, 2));
        assert_eq!(p.drain_chunks(4), vec![vec![3, 4, 5, 6], vec![7, 8]]);
        assert!(p.is_empty());
        // Speech before the socket is ready is held, then sent first, in order.
        let route = MicRoute::new(PRE_ROLL_BYTES);
        let said: Vec<u8> = (0..8000u32).map(|i| (i % 251) as u8).collect();
        for c in said.chunks(1280) {
            route.push(c);
        }
        assert_eq!(route.held(), 8000);
        let rec = Arc::new(Rec(Mutex::new(Vec::new())));
        assert_eq!(route.attach(rec.clone()), 8000);
        route.push(&[9, 9]);
        let mut want = said.clone();
        want.extend([9, 9]);
        assert_eq!(*rec.0.lock().unwrap(), want);
        assert_eq!(route.held(), 0);
    }

    #[test]
    fn resampling_lengths_and_values() {
        let pcm: Vec<i16> = (0..480).map(|i| i as i16).collect();
        let down = resample_pcm16(&pcm, 48_000, 16_000);
        assert_eq!(down.len(), 160);
        assert_eq!(down[1], 3, "every third sample");
        let up = resample_pcm16(&[0, 100], 16_000, 24_000);
        assert_eq!(up, vec![0, 66, 100], "linear in between, last held");
        assert_eq!(resample_pcm16(&pcm, 16_000, 16_000), pcm);
        assert!(resample_pcm16(&[], 48_000, 16_000).is_empty());
    }

    #[test]
    fn streaming_resampler_has_no_seams() {
        let pcm: Vec<i16> = (0..4800).map(|i| (i % 1000) as i16).collect();
        let mut r = Resampler::new(48_000, 16_000);
        let mut chunked = Vec::new();
        for c in pcm.chunks(441) {
            chunked.extend(r.process(c));
        }
        let mut whole = Resampler::new(48_000, 16_000);
        let all = whole.process(&pcm);
        assert_eq!(chunked, all, "chunk boundaries change nothing");
        assert!((all.len() as i64 - 1600).abs() <= 1, "{}", all.len());
        let mut up = Resampler::new(24_000, 48_000);
        let out: Vec<i16> = [&[0i16, 100][..], &[200, 300][..]]
            .iter()
            .flat_map(|c| up.process(c))
            .collect();
        assert_eq!(out, vec![0, 50, 100, 150, 200, 250]);
        let mut same = Resampler::new(16_000, 16_000);
        assert_eq!(same.process(&[1, 2, 3]), vec![1, 2, 3]);
    }

    #[test]
    fn energy_and_conversions() {
        assert!(!voiced(&[0; 2400], VOICE_THRESHOLD));
        assert!(!voiced(&[100; 2400], VOICE_THRESHOLD), "-50 dBFS hum is not speech");
        assert!(voiced(&scripted_utterance(16_000, 200, 0), VOICE_THRESHOLD));
        assert!(!voiced(&[], VOICE_THRESHOLD));
        assert_eq!(mono_from_f32(&[1.0, 0.0, -1.0, -1.0], 2), vec![16384, -32767]);
        assert_eq!(mono_from_i16(&[10, 20, -4, -6], 2), vec![15, -5]);
        assert_eq!(from_bytes(&to_bytes(&[1, -2, 300])), vec![1, -2, 300]);
        let u = scripted_utterance(16_000, 100, 50);
        assert_eq!(u.len(), 2400);
        assert!(u[1600..].iter().all(|s| *s == 0));
    }

    #[test]
    fn the_voice_queue_flushes_at_once() {
        let mut q = VoiceQueue::default();
        assert!(!q.flush());
        q.push(&[1, 2, 3, 4]);
        assert_eq!(q.take(3), vec![1, 2, 3]);
        assert_eq!(q.len(), 1);
        let g = q.generation;
        assert!(q.flush());
        assert_eq!(q.len(), 0);
        assert_eq!(q.generation, g + 1);
    }
}

#[cfg(windows)]
pub use win::{Mic, Speaker};

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AudioCategory_Communications, AudioClientProperties,
        IAudioCaptureClient, IAudioClient, IAudioClient2, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
    };
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };
    use windows::core::Interface;

    use super::{Resampler, VoiceQueue, mono_from_f32, mono_from_i16, to_bytes};

    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

    #[derive(Debug, Clone, Copy)]
    struct Format {
        rate: u32,
        channels: usize,
        float: bool,
        bits: u16,
    }

    /// The device mix format (shared mode takes it as is).
    unsafe fn read_format(p: *const WAVEFORMATEX) -> Format {
        // SAFETY: `p` comes from GetMixFormat and lives until CoTaskMemFree.
        unsafe {
            let f = &*p;
            let float = if f.wFormatTag == WAVE_FORMAT_EXTENSIBLE {
                let x = &*(p as *const WAVEFORMATEXTENSIBLE);
                let sub = x.SubFormat;
                sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            } else {
                f.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT
            };
            Format {
                rate: f.nSamplesPerSec,
                channels: f.nChannels.max(1) as usize,
                float,
                bits: f.wBitsPerSample,
            }
        }
    }

    /// The default endpoint's client, initialised in shared mode at its mix format.
    unsafe fn open(capture: bool) -> Result<(IAudioClient, Format), String> {
        // SAFETY: COM calls on this thread after CoInitializeEx; the format is freed here.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let e: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("audio devices: {e}"))?;
            let dev = e
                .GetDefaultAudioEndpoint(if capture { eCapture } else { eRender }, eConsole)
                .map_err(|_| {
                    if capture {
                        "no microphone found"
                    } else {
                        "no speaker found"
                    }
                    .to_string()
                })?;
            let client: IAudioClient = dev
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("audio device: {e}"))?;
            // Communications category: Windows may switch on its echo canceller.
            if let Ok(c2) = client.cast::<IAudioClient2>() {
                let props = AudioClientProperties {
                    cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                    bIsOffload: false.into(),
                    eCategory: AudioCategory_Communications,
                    ..Default::default()
                };
                let _ = c2.SetClientProperties(&props);
            }
            let fmt_ptr = client.GetMixFormat().map_err(|e| format!("audio format: {e}"))?;
            let fmt = read_format(fmt_ptr);
            let r = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None);
            CoTaskMemFree(Some(fmt_ptr as *const _));
            r.map_err(|e| format!("audio start: {e}"))?;
            if !(fmt.float && fmt.bits == 32) && fmt.bits != 16 {
                return Err(format!("unsupported audio format ({} bit)", fmt.bits));
            }
            Ok((client, fmt))
        }
    }

    /// The default microphone, as 16 kHz mono PCM16LE chunks of `chunk_ms`.
    pub struct Mic {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Mic {
        /// Starts capturing at once; `sink` gets every chunk (on the mic thread).
        pub fn start(chunk_ms: u32, mut sink: impl FnMut(Vec<u8>) + Send + 'static) -> Result<Mic, String> {
            let stop = Arc::new(AtomicBool::new(false));
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
            let s2 = stop.clone();
            let thread = std::thread::Builder::new()
                .name("updraft-mic".into())
                .spawn(move || {
                    // SAFETY: all WASAPI objects live and die on this thread.
                    let opened = unsafe { open(true) }.and_then(|(client, fmt)| {
                        // SAFETY: as above.
                        let cap: IAudioCaptureClient =
                            unsafe { client.GetService() }.map_err(|e| format!("microphone: {e}"))?;
                        unsafe { client.Start() }.map_err(|e| format!("microphone: {e}"))?;
                        Ok((client, cap, fmt))
                    });
                    let (client, cap, fmt) = match opened {
                        Ok(x) => {
                            let _ = ready_tx.send(Ok(()));
                            x
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let mut rs = Resampler::new(fmt.rate, super::super::IN_RATE);
                    let chunk = (super::super::IN_RATE * chunk_ms / 1000) as usize;
                    let mut pending: Vec<i16> = Vec::with_capacity(chunk * 2);
                    while !s2.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(10));
                        // SAFETY: GetBuffer/ReleaseBuffer pairs on this thread; the
                        // buffer is read only between them, for `frames` frames.
                        unsafe {
                            while let Ok(n) = cap.GetNextPacketSize() {
                                if n == 0 {
                                    break;
                                }
                                let mut data: *mut u8 = std::ptr::null_mut();
                                let (mut frames, mut flags) = (0u32, 0u32);
                                if cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                                    break;
                                }
                                let count = frames as usize * fmt.channels;
                                let mono = if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                                    vec![0i16; frames as usize]
                                } else if fmt.float {
                                    mono_from_f32(std::slice::from_raw_parts(data as *const f32, count), fmt.channels)
                                } else {
                                    mono_from_i16(std::slice::from_raw_parts(data as *const i16, count), fmt.channels)
                                };
                                let _ = cap.ReleaseBuffer(frames);
                                pending.extend(rs.process(&mono));
                            }
                        }
                        while pending.len() >= chunk {
                            let rest = pending.split_off(chunk);
                            sink(to_bytes(&pending));
                            pending = rest;
                        }
                    }
                    // SAFETY: stop the stream before the objects drop.
                    unsafe {
                        let _ = client.Stop();
                    }
                })
                .map_err(|e| format!("microphone: {e}"))?;
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Mic {
                    stop,
                    thread: Some(thread),
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => {
                    stop.store(true, Ordering::SeqCst);
                    Err("the microphone did not start".into())
                }
            }
        }

        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    impl Drop for Mic {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// The default speaker, playing the model's 24 kHz voice from a queue.
    pub struct Speaker {
        queue: Arc<Mutex<VoiceQueue>>,
        last_play: Arc<Mutex<Option<Instant>>>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Speaker {
        pub fn start() -> Result<Speaker, String> {
            let queue = Arc::new(Mutex::new(VoiceQueue::default()));
            let last_play = Arc::new(Mutex::new(None));
            let stop = Arc::new(AtomicBool::new(false));
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
            let (q, lp, s2) = (queue.clone(), last_play.clone(), stop.clone());
            let thread = std::thread::Builder::new()
                .name("updraft-speaker".into())
                .spawn(move || {
                    // SAFETY: all WASAPI objects live and die on this thread.
                    let opened = unsafe { open(false) }.and_then(|(client, fmt)| {
                        // SAFETY: as above.
                        unsafe {
                            let size = client.GetBufferSize().map_err(|e| format!("speaker: {e}"))?;
                            let render: IAudioRenderClient =
                                client.GetService().map_err(|e| format!("speaker: {e}"))?;
                            client.Start().map_err(|e| format!("speaker: {e}"))?;
                            Ok((client, render, fmt, size))
                        }
                    });
                    let (client, render, fmt, size) = match opened {
                        Ok(x) => {
                            let _ = ready_tx.send(Ok(()));
                            x
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let mut rs = Resampler::new(super::super::OUT_RATE, fmt.rate);
                    let mut generation = 0u64;
                    let mut carry: Vec<i16> = Vec::new();
                    while !s2.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(10));
                        // SAFETY: GetBuffer/ReleaseBuffer pairs on this thread; at most
                        // `room` frames are written between them.
                        unsafe {
                            let Ok(padding) = client.GetCurrentPadding() else {
                                continue;
                            };
                            // Keep about 60 ms queued in the device: a flush is heard at once.
                            let target = (fmt.rate / 1000 * 60).min(size);
                            let room = target.saturating_sub(padding) as usize;
                            if room == 0 {
                                continue;
                            }
                            {
                                let mut g = q.lock().unwrap_or_else(|p| p.into_inner());
                                if g.generation != generation {
                                    generation = g.generation;
                                    rs.reset();
                                    carry.clear();
                                }
                                let need = (room * super::super::OUT_RATE as usize / fmt.rate as usize)
                                    .saturating_sub(carry.len() / 2)
                                    + 2;
                                let input = g.take(need);
                                if !input.is_empty() {
                                    *lp.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
                                }
                                carry.extend(rs.process(&input));
                            }
                            if carry.is_empty() {
                                continue;
                            }
                            let frames = room.min(carry.len());
                            let Ok(buf) = render.GetBuffer(frames as u32) else {
                                continue;
                            };
                            for (i, s) in carry.drain(..frames).enumerate() {
                                for c in 0..fmt.channels {
                                    let k = i * fmt.channels + c;
                                    if fmt.float {
                                        *(buf as *mut f32).add(k) = s as f32 / 32768.0;
                                    } else {
                                        *(buf as *mut i16).add(k) = s;
                                    }
                                }
                            }
                            let _ = render.ReleaseBuffer(frames as u32, 0);
                        }
                    }
                    // SAFETY: stop the stream before the objects drop.
                    unsafe {
                        let _ = client.Stop();
                    }
                })
                .map_err(|e| format!("speaker: {e}"))?;
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Speaker {
                    queue,
                    last_play,
                    stop,
                    thread: Some(thread),
                }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => {
                    stop.store(true, Ordering::SeqCst);
                    Err("the speaker did not start".into())
                }
            }
        }

        /// Queue 24 kHz mono PCM16LE.
        pub fn play(&self, pcm: &[u8]) {
            self.queue
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(&super::from_bytes(pcm));
        }

        /// Drop the queued voice at once; true when the agent was still talking.
        pub fn flush(&self) -> bool {
            let had = self.queue.lock().unwrap_or_else(|p| p.into_inner()).flush();
            let recent = self
                .last_play
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some_and(|t| t.elapsed() < Duration::from_millis(400));
            had || recent
        }

        pub fn stop(&mut self) {
            self.flush();
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    impl Drop for Speaker {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Opens the default mic for 2 s and the speaker without playing
        /// anything. Run by hand: `--ignored device_smoke`.
        #[test]
        #[ignore = "opens the microphone"]
        fn device_smoke() {
            let got = std::sync::Arc::new(std::sync::Mutex::new((0usize, 0usize)));
            let g = got.clone();
            let mut mic = Mic::start(40, move |pcm| {
                let mut g = g.lock().unwrap();
                g.0 += 1;
                g.1 += pcm.len();
            })
            .expect("mic");
            std::thread::sleep(std::time::Duration::from_secs(2));
            mic.stop();
            let (chunks, bytes) = *got.lock().unwrap();
            println!("mic: {chunks} chunks, {bytes} bytes of 16 kHz PCM16 in 2 s");
            assert!(chunks >= 30, "{chunks}");
            assert!((50_000..=80_000).contains(&bytes), "{bytes}");
            let mut sp = Speaker::start().expect("speaker");
            assert!(!sp.flush(), "nothing queued, nothing to cut");
            sp.stop();
        }
    }
}

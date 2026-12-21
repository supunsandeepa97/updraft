//! `--live-probe FILE.wav [--probe-frame FILE.jpg]`: a protocol check against
//! the real Gemini Live API with no microphone and no screen capture. It
//! streams a recorded 16 kHz mono WAV (for example a Windows text-to-speech
//! request), then silence, and prints every event that comes back: what the
//! model heard and said, every tool call (answered "probe: not run", nothing
//! is ever executed) and every event type the mapper does not use. With
//! `--probe-frame` one given JPEG is sent as the screen, once a second.

use std::time::{Duration, Instant};

use serde_json::json;

use std::sync::Arc;

use super::audio::{MicRoute, PRE_ROLL_BYTES};
use super::gemini::{GeminiBackend, Opts, Transport};
use super::pacing::VideoGate;
use super::tools::{delegate_tools, tools};
use super::{KEY_TARGET, LiveBackend, LiveEvent, creds};

/// The PCM16 samples of a 16 kHz mono 16-bit WAV.
pub fn wav_pcm(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut i, mut fmt_ok, mut data) = (12usize, false, None);
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let n = u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        let body = &bytes[i + 8..(i + 8 + n).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            let ch = u16::from_le_bytes([body[2], body[3]]);
            let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let bits = u16::from_le_bytes([body[14], body[15]]);
            if (ch, rate, bits) != (1, 16_000, 16) {
                return Err(format!("WAV must be 16 kHz mono 16-bit (is {rate} Hz, {ch} ch, {bits} bit)"));
            }
            fmt_ok = true;
        } else if id == b"data" {
            data = Some(body.to_vec());
        }
        i += 8 + n + (n & 1);
    }
    match (fmt_ok, data) {
        (true, Some(d)) => Ok(d),
        _ => Err("WAV has no 16 kHz mono PCM data".into()),
    }
}

pub fn run(wav: &str, frame: Option<&str>, model: &str, listen_secs: u64) -> i32 {
    let pcm = match std::fs::read(wav).map_err(|e| e.to_string()).and_then(|b| wav_pcm(&b)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{wav}: {e}");
            return 2;
        }
    };
    let jpeg = match frame.map(std::fs::read).transpose() {
        Ok(j) => j,
        Err(e) => {
            eprintln!("frame: {e}");
            return 2;
        }
    };
    let key = match creds::read(KEY_TARGET) {
        Ok(Some(k)) => k,
        Ok(None) => {
            eprintln!("{}", creds::no_key_message());
            return 1;
        }
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // UPDRAFT_THINKING=none|minimal|low|medium|high overrides the default for the probe.
    let thinking = match std::env::var("UPDRAFT_THINKING").ok().as_deref() {
        None => Opts::default().thinking,
        Some("none") | Some("") => None,
        Some(t) => Some(t.to_string()),
    };
    println!("thinking: {thinking:?}");
    let opts = Opts {
        model: model.into(),
        thinking,
        transport: Transport::for_model(model),
        ..Opts::default()
    };
    // UPDRAFT_PROBE_RESULT=dry answers every act as Live's Dry-run does.
    let dry = std::env::var("UPDRAFT_PROBE_RESULT").ok().as_deref() == Some("dry");
    println!("transport: {}, answers: {}", opts.transport.as_str(), if dry { "DRY-RUN" } else { "ok (not run)" });
    let t0 = Instant::now();
    // The tools and prompt Live gets with delegation on.
    let mut tl = tools();
    if cfg!(feature = "claude") {
        tl.extend(delegate_tools());
    }
    let chunk = 3200; // 100 ms of 16 kHz PCM16
    // UPDRAFT_PROBE_PREBUFFER: the user talks from t0 (the hotkey) while the
    // socket connects, as the session's pre-roll does; else speech starts
    // after the connect (the old way).
    let prebuffer = std::env::var("UPDRAFT_PROBE_PREBUFFER").is_ok();
    let route = MicRoute::new(PRE_ROLL_BYTES);
    let (mut sent, mut next) = (0usize, Instant::now());
    let connecting = {
        let (key, opts, tl) = (key.clone(), opts.clone(), tl.clone());
        let prompt = super::tools::base_prompt(true);
        std::thread::spawn(move || GeminiBackend::connect(&key, &opts, &prompt, &tl))
    };
    while !connecting.is_finished() {
        if prebuffer && Instant::now() >= next && sent < pcm.len() {
            let end = (sent + chunk).min(pcm.len());
            route.push(&pcm[sent..end]);
            sent = end;
            if sent >= pcm.len() {
                println!("[{:5.1}s] (the recorded speech ended, still connecting)", t0.elapsed().as_secs_f64());
            }
            next += Duration::from_millis(100);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let b: Arc<GeminiBackend> = match connecting.join() {
        Ok(Ok(b)) => Arc::new(b),
        Ok(Err(e)) => {
            eprintln!("connect failed: {e}");
            return 1;
        }
        Err(_) => {
            eprintln!("connect failed: the thread panicked");
            return 1;
        }
    };
    let connect_ms = t0.elapsed().as_millis();
    println!("[{:5.1}s] connected to {}", t0.elapsed().as_secs_f64(), b.name());
    if prebuffer {
        let held = route.attach(b.clone());
        println!("[{:5.1}s] pre-roll sent: {} ms of speech", t0.elapsed().as_secs_f64(), held / 32);
        next = Instant::now();
    }
    // UPDRAFT_PROBE_FRAMES=every: the frame every second (the old pump);
    // default: the video gate (the frame is the same picture, so one, plus
    // one owed when speech starts and after each tool call).
    let every = std::env::var("UPDRAFT_PROBE_FRAMES").ok().as_deref() == Some("every");
    let mut gate = VideoGate::default();
    gate.owe();
    let (mut frames, mut changed) = (0u32, 1.0f64);
    let total = Duration::from_millis(pcm.len() as u64 / 32) + Duration::from_secs(listen_secs);
    let mut next_frame = Instant::now();
    let (mut first_tool, mut first_audio, mut tokens_in) = (None::<u128>, None::<u128>, 0u64);
    let (mut said, mut calls) = (String::new(), 0u32);
    let mut announced = false;
    // The coach's verify nudge, as the session's agent sends it (calls at the last heard, nudged).
    let (mut last_call, mut nudged): (Option<Instant>, bool) = (None, false);
    // UPDRAFT_PROBE_INJECT: after a delegate call, a step (context only) at
    // +4 s and "done" (reply asked) at +9 s, as a delegated job would send.
    let inject = std::env::var("UPDRAFT_PROBE_INJECT").is_ok();
    let mut injects: Vec<(Instant, String, bool)> = Vec::new();
    // Round 2: the session's own guards, so the probe answers as the agent does.
    // UPDRAFT_PROBE_FAIL="tool:n[:error][,tool:n[:error]]": the n-th call of that tool fails.
    let fails = fail_script(&std::env::var("UPDRAFT_PROBE_FAIL").unwrap_or_default());
    let mut tool_counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let (mut last_heard, mut heard_n, mut checked_at): (String, u64, Option<u64>) = (String::new(), 0, None);
    let (mut prev_heard, mut partial, mut called_at): (String, String, Option<u64>) = (String::new(), String::new(), None);
    let mut recent: Vec<(String, Instant, u64)> = Vec::new();
    let mut state_nudged: Option<u64> = None;
    while t0.elapsed() < total + Duration::from_secs(2) {
        if Instant::now() >= next {
            let piece = if sent < pcm.len() {
                let end = (sent + chunk).min(pcm.len());
                let p = pcm[sent..end].to_vec();
                sent = end;
                p
            } else {
                vec![0u8; chunk]
            };
            if let Err(e) = b.send_audio(&piece) {
                println!("send audio failed: {e}");
                break;
            }
            next += Duration::from_millis(100);
        }
        if let Some(j) = &jpeg {
            let now = t0.elapsed().as_secs_f64();
            if every {
                if Instant::now() >= next_frame {
                    let _ = b.send_frame(j);
                    frames += 1;
                    next_frame += Duration::from_secs(1);
                }
            } else if gate.want(now, false) && gate.decide(now, changed) {
                let _ = b.send_frame(j);
                frames += 1;
                gate.mark_sent(now);
                changed = 0.0;
            }
        }
        if !announced && sent >= pcm.len() {
            announced = true;
            println!("[{:5.1}s] (the recorded speech ended)", t0.elapsed().as_secs_f64());
        }
        if let Some(i) = injects.iter().position(|(t, _, _)| Instant::now() >= *t) {
            let (_, text, respond) = injects.remove(i);
            let r = b.send_context(&text, respond);
            println!("[{:5.1}s] INJECT (respond={respond}) {text} -> {r:?}", t0.elapsed().as_secs_f64());
        }
        let Some(ev) = b.recv(Duration::from_millis(20)) else { continue };
        let at = t0.elapsed().as_secs_f64();
        match ev {
            LiveEvent::TranscriptIn { text, final_: true } => {
                println!("[{at:5.1}s] heard: {}", text.trim());
                prev_heard = std::mem::replace(&mut last_heard, text.clone());
                partial.clear();
                heard_n += 1;
            }
            LiveEvent::TranscriptIn { text, final_: false } => partial.push_str(&text),
            LiveEvent::TranscriptOut(t) => {
                if said.is_empty() {
                    println!("[{at:5.1}s] (starts speaking)");
                }
                said.push_str(&t)
            }
            LiveEvent::TurnComplete => {
                if !said.trim().is_empty() {
                    println!("[{at:5.1}s] said: {}", said.trim());
                }
                if !nudged
                    && !last_call.is_some_and(|t| t.elapsed() < super::coach::EVIDENCE_WINDOW)
                    && super::coach::claims_done(&said)
                {
                    nudged = true;
                    let r = b.send_context(super::coach::VERIFY_NUDGE, true);
                    println!("[{at:5.1}s] COACH NUDGE -> {r:?}");
                } else if heard_n > 0
                    && checked_at != Some(heard_n)
                    && called_at != Some(heard_n)
                    && state_nudged != Some(heard_n)
                    && super::coach::claims_state(&said)
                {
                    state_nudged = Some(heard_n);
                    let r = b.send_context(super::coach::STATE_NUDGE, true);
                    println!("[{at:5.1}s] COACH STATE NUDGE -> {r:?}");
                }
                said.clear();
            }
            LiveEvent::ToolCall { call_id, name, args } => {
                calls += 1;
                first_tool.get_or_insert(t0.elapsed().as_millis());
                gate.owe();
                last_call = Some(Instant::now());
                println!("[{at:5.1}s] TOOL CALL {name} {args}");
                let lines = super::tools::lines_arg(&args);
                let n = {
                    let e = tool_counts.entry(name.clone()).or_insert(0);
                    *e += 1;
                    *e
                };
                if name == "check" {
                    checked_at = Some(heard_n);
                }
                called_at = Some(heard_n);
                // The agent's guards first: a twin with no new words, the bin unnamed.
                if let Some(key) = super::agent::call_key(&name, &args) {
                    let now = Instant::now();
                    recent.retain(|(_, t, _)| now.duration_since(*t) < super::agent::DUPLICATE_WINDOW);
                    if recent.iter().any(|(k, _, h)| *k == key && *h == heard_n) {
                        println!("[{at:5.1}s] GUARD duplicate (not run)");
                        let _ = b.send_tool_result(&call_id, &name, &super::agent::duplicate_answer(Some(&json!({"ok": true}))));
                        continue;
                    }
                    recent.push((key, now, heard_n));
                }
                if name == "system"
                    && args.get("action").and_then(|v| v.as_str()) == Some("empty_recycle_bin")
                    && !(if partial.trim().is_empty() {
                        super::coach::bin_allowed(&last_heard, &prev_heard)
                    } else {
                        super::coach::bin_allowed(&partial, &last_heard)
                    })
                {
                    println!("[{at:5.1}s] GUARD bin (not run)");
                    let _ = b.send_tool_result(&call_id, &name, &json!({"ok": false, "error": super::coach::BIN_GUARD}));
                    continue;
                }
                if let Some(err) = fails.iter().find(|(t, k, _)| *t == name && *k == n).map(|(_, _, e)| e.clone()) {
                    println!("[{at:5.1}s] SCRIPTED FAIL {name} #{n}: {err}");
                    let _ = b.send_tool_result(&call_id, &name, &json!({"ok": false, "done": [], "error": err}));
                    continue;
                }
                // The confirm pill: a risky click (or emptying the bin) waits for
                // the user's click; in the probe nobody clicks, so it is denied.
                let pill = if name == "act" {
                    lines.iter().find_map(|l| crate::risk::described_risk(l))
                } else if name == "system" && args.get("action").and_then(|v| v.as_str()) == Some("empty_recycle_bin") {
                    Some("empties the Recycle Bin for good".to_string())
                } else {
                    None
                };
                if let Some(why) = pill {
                    println!("[{at:5.1}s] PILL denied ({why})");
                    let _ = b.send_tool_result(&call_id, &name, &json!({"ok": false, "denied": true, "done": [],
                        "error": format!("denied: {why}; the user did not click Yes on the confirm pill, so nothing ran")}));
                    continue;
                }
                let delegated = name == "delegate" || (name == "task" && args.get("op").and_then(|v| v.as_str()) == Some("delegate"));
                if inject && delegated {
                    let now = Instant::now();
                    injects.push((now + Duration::from_secs(4), "[job update] job1 step: typed 25 times 4 in Calculator".into(), false));
                    injects.push((now + Duration::from_secs(9), "[job update] job1 done: Calculator shows 200. Tell the user the result in one short sentence.".into(), true));
                }
                let result = if inject && delegated {
                    json!({"status": "started", "id": "job1", "note": "Claude is doing it in the background; [job update] messages follow. Tell the user in a few words."})
                } else if dry && name == "act" {
                    super::tools::dry_run_result(lines.iter().map(|l| format!("{l} (dry-run: not run)")).collect())
                } else if name == "find" {
                    json!({"ok": true, "found": true, "ref": format!("t{calls}"), "label": "probe", "via": "uia"})
                } else if name == "act" || name == "system" {
                    // As the runner answers now: an opened app's window or a UIA
                    // invoke is confirmed (verified), a typed or posted line is not.
                    let outcome = |l: &str| {
                        let l = l.trim_start();
                        if l.starts_with("open ") || name == "system" {
                            "opened; its window is showing"
                        } else if l.starts_with("click") || l.starts_with("double") {
                            "ok (ax-press)"
                        } else {
                            "ok (posted keys)"
                        }
                    };
                    let lines = if lines.is_empty() { vec![super::agent::system_line(&args)] } else { lines };
                    let done: Vec<String> = lines.iter().map(|l| format!("{l} ({})", outcome(l))).collect();
                    let verified = lines.iter().all(|l| super::tools::confirmed(outcome(l)));
                    json!({"ok": true, "done": done, "verified": verified})
                } else {
                    json!({"ok": true, "done": lines.iter().map(|l| format!("{l} (ok)")).collect::<Vec<_>>()})
                };
                let _ = b.send_tool_result(&call_id, &name, &result);
            }
            LiveEvent::Other(s) => println!("[{at:5.1}s] event: {s}"),
            LiveEvent::Error(e) => println!("[{at:5.1}s] ERROR: {e}"),
            LiveEvent::Usage { input, output } => {
                tokens_in += input;
                println!("[{at:5.1}s] usage +{input} in, +{output} out")
            }
            LiveEvent::Cancelled(ids) => println!("[{at:5.1}s] tool calls cancelled: {ids:?}"),
            LiveEvent::Interrupted => println!("[{at:5.1}s] interrupted"),
            LiveEvent::Closed => {
                println!("[{at:5.1}s] closed by the server");
                break;
            }
            LiveEvent::AudioOut(_) => {
                if first_audio.is_none() {
                    first_audio = Some(t0.elapsed().as_millis());
                    println!("[{at:5.1}s] (first audio)");
                }
            }
            LiveEvent::Activity(_) => {}
        }
    }
    if !said.trim().is_empty() {
        println!("said: {}", said.trim());
    }
    b.close();
    println!("tool calls: {calls}");
    let secs = t0.elapsed().as_secs_f64();
    println!(
        "SUMMARY connect_ms={connect_ms} speech_ms={} first_tool_ms={} first_audio_ms={} tokens_in={tokens_in} secs={secs:.1} tokens_per_min={:.0} frames={frames} calls={calls} prebuffer={prebuffer}",
        pcm.len() / 32,
        first_tool.map(|t| t.to_string()).unwrap_or_else(|| "-".into()),
        first_audio.map(|t| t.to_string()).unwrap_or_else(|| "-".into()),
        tokens_in as f64 * 60.0 / secs.max(1.0)
    );
    0
}

/// `UPDRAFT_PROBE_FAIL`: "tool:n[:error]" items, comma separated.
pub fn fail_script(spec: &str) -> Vec<(String, u32, String)> {
    spec.split(',')
        .filter_map(|item| {
            let mut p = item.trim().splitn(3, ':');
            let tool = p.next()?.trim().to_string();
            let n: u32 = p.next()?.trim().parse().ok()?;
            let err = p
                .next()
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| "failed: nothing changed on the screen".into());
            (!tool.is_empty() && n > 0).then_some((tool, n, err))
        })
        .collect()
}

/// `--ground-probe "target" --probe-frame IMG.jpg`: one grounding call
/// (Gemini, the Live key) on a given image; prints the point and the time.
pub fn ground(target: &str, frame: Option<&str>) -> i32 {
    let Some(path) = frame else {
        eprintln!("--ground-probe needs --probe-frame IMG.jpg");
        return 2;
    };
    let jpeg = match std::fs::read(path) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("{path}: {e}");
            return 2;
        }
    };
    let size = super::ground::jpeg_size(&jpeg).unwrap_or([1280, 800]);
    let key = match creds::read(KEY_TARGET) {
        Ok(Some(k)) => k,
        _ => {
            eprintln!("{}", creds::no_key_message());
            return 1;
        }
    };
    let model = std::env::var("UPDRAFT_GROUNDER").unwrap_or_else(|_| super::ground::DEFAULT_GROUNDER.into());
    let g = super::ground::Grounder { key, model: model.clone() };
    let t0 = Instant::now();
    let r = g.locate(target, &jpeg, size);
    println!(
        "grounder {model} on {}x{}: {:?} in {} ms",
        size[0],
        size[1],
        r,
        t0.elapsed().as_millis()
    );
    if r.is_ok() { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fail_script_parses() {
        let f = fail_script("system:1:no folder by that name, act:2");
        assert_eq!(f[0], ("system".into(), 1, "no folder by that name".into()));
        assert_eq!(f[1].0, "act");
        assert_eq!(f[1].1, 2);
        assert!(f[1].2.contains("nothing changed"));
        assert!(fail_script("").is_empty());
        assert!(fail_script("act:0,x").is_empty());
    }

    #[test]
    fn reads_a_16k_mono_wav() {
        let pcm = [1u8, 0, 2, 0];
        let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        w.extend(16u32.to_le_bytes());
        w.extend(1u16.to_le_bytes()); // PCM
        w.extend(1u16.to_le_bytes()); // mono
        w.extend(16_000u32.to_le_bytes());
        w.extend(32_000u32.to_le_bytes());
        w.extend(2u16.to_le_bytes());
        w.extend(16u16.to_le_bytes());
        w.extend(b"data");
        w.extend((pcm.len() as u32).to_le_bytes());
        w.extend(pcm);
        assert_eq!(wav_pcm(&w).unwrap(), pcm.to_vec());
        assert!(wav_pcm(b"nope").is_err());
    }
}

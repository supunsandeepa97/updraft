//! Updraft: say or type what you want, and it does it on your PC. One Rust
//! .exe; Google Gemini Live (the user's own API key) is the brain. The older
//! Claude CLI brain is behind `--features claude`. See DESIGN.md.
//!
//! - `updraft.exe`: tray icon, Ctrl+Space opens the command box,
//!   Ctrl+Shift+Space talks (the voice picked in the tray).
//! - `updraft.exe --dry-run --text "..." [--expect notepad.exe]`: one turn
//!   without the UI; prints what it observed, each streamed line, the gate
//!   and risk verdicts and the result, then exits.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod act;
mod brain;
mod cards;
mod chain;
mod config;
mod context;
#[cfg(windows)]
mod desktop;
mod drawline;
mod expect;
mod findfile;
mod guards;
mod instant;
mod live;
mod log;
mod memory;
mod observe;
mod office;
mod risk;
mod screendiff;
mod system;
mod task;
mod teach;
#[cfg(windows)]
mod update;
mod usage;
mod voice;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod winsys;

use config::Mode;

#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    pub text: Option<String>,
    pub mode: Option<Mode>,
    pub model: Option<String>,
    pub expect: Option<String>,
    pub max_turns: Option<u32>,
    /// Capture and read the table only (no Claude); saves the frame locally.
    pub observe: bool,
    /// A Live session in this console (Dry-run unless --drive/--guide).
    pub live: bool,
    /// With --live: the scripted fake backend (no network, no key).
    pub fake: bool,
    /// Store the Gemini API key in Windows Credential Manager.
    pub set_gemini_key: bool,
    /// Protocol check: stream this WAV to real Gemini Live (no mic, no screen).
    pub probe: Option<String>,
    /// With --live-probe: one JPEG sent as the screen.
    pub probe_frame: Option<String>,
    /// With --live: play this WAV instead of the microphone (test aid).
    pub audio_file: Option<String>,
    /// Override the Live model for this run.
    pub live_model: Option<String>,
    /// Ask the Live grounder (Gemini) where this target is on --probe-frame.
    pub ground_probe: Option<String>,
    /// Hidden: the overlay alone with a scripted story (no capture, no network).
    pub ui_demo: bool,
    /// Hidden: render the overlay's demo frames to PNG files in this folder.
    pub ui_demo_png: Option<String>,
    /// Hidden test aid: replay this WAV as if it were said after Ctrl+Shift+Space while it
    /// played; the heard text is the request (and the reply is spoken).
    pub voice_file: Option<String>,
    /// Hidden test aid: run these lines in Drive (own pointer) with the
    /// overlay and no network; results go to `act-test.txt` in the data folder.
    pub act_test: Vec<String>,
    /// Hidden test aid (needs --test-lock CalculatorApp.exe): Watch and teach
    /// with synthetic recorded clicks; results in `teach-test.txt`.
    pub teach_test: bool,
    /// Hidden: list the desktop icons (names and places) and exit.
    pub desktop_probe: bool,
    /// Test aid: act only on this app (and open only it); with --live, a
    /// test session (no screen video, no speaker, Gemini's own tools inert).
    pub test_lock: Option<String>,
    pub help: bool,
}

pub const USAGE: &str = if cfg!(feature = "claude") { USAGE_CLAUDE } else { USAGE_GEMINI };

const USAGE_GEMINI: &str = "updraft [--dry-run | --guide | --drive] [--text \"request\"] \
[--expect app.exe] [--observe] [--live [--fake]] [--set-gemini-key]\n\
  no --text: tray app, Ctrl+Space opens the command box, Ctrl+Shift+Space talks (both go to Gemini)\n\
  --text: run one request without the UI and print every step (Dry-run unless --drive); Gemini gets it as a typed request\n\
  --expect: refuse unless the window in front is this executable\n\
  --observe: capture and print the element table only (nothing is sent); the frame is saved to %USERPROFILE%\\Updraft\\last-frame.jpg\n\
  --live: a Live session (Gemini sees the screen, hears and talks) printed here; Dry-run unless --drive/--guide; Esc twice ends it\n\
  --live --fake: the same with a scripted backend (no network, no key, labelled FAKE)\n\
  --set-gemini-key: store the Gemini API key in Windows Credential Manager (typed hidden; the tray's \"Gemini API key...\" does the same)";

const USAGE_CLAUDE: &str = "updraft [--dry-run | --guide | --drive] [--text \"request\"] [--model haiku|sonnet] \
[--expect app.exe] [--max-turns N] [--observe] [--live [--fake]] [--set-gemini-key]\n\
  no --text: tray app, Ctrl+Space opens the command box, Ctrl+Shift+Space talks\n\
  --text: run one request without the UI and print every step (Dry-run unless --drive)\n\
  --expect: refuse unless the window in front is this executable\n\
  --observe: capture and print the element table only (no Claude); the frame is saved to %USERPROFILE%\\Updraft\\last-frame.jpg\n\
  --live: a Live session (Gemini sees the screen, hears and talks) printed here; Dry-run unless --drive/--guide; Esc twice ends it\n\
  --live --fake: the same with a scripted backend (no network, no key, labelled FAKE)\n\
  --set-gemini-key: store the Gemini API key in Windows Credential Manager (typed hidden)";

pub fn parse_cli(args: &[String]) -> Result<Cli, String> {
    let mut c = Cli::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--dry-run" => c.mode = Some(Mode::DryRun),
            "--guide" => c.mode = Some(Mode::Guide),
            "--drive" => c.mode = Some(Mode::Drive),
            "--text" => c.text = Some(val("--text")?),
            "--model" => c.model = Some(val("--model")?),
            "--expect" => c.expect = Some(val("--expect")?),
            "--max-turns" => {
                c.max_turns = Some(
                    val("--max-turns")?
                        .parse()
                        .ok()
                        .filter(|n| (1..=100).contains(n))
                        .ok_or("--max-turns needs 1-100")?,
                )
            }
            "--observe" => c.observe = true,
            "--live" => c.live = true,
            "--fake" => c.fake = true,
            "--set-gemini-key" => c.set_gemini_key = true,
            "--live-probe" => c.probe = Some(val("--live-probe")?),
            "--probe-frame" => c.probe_frame = Some(val("--probe-frame")?),
            "--audio-file" => c.audio_file = Some(val("--audio-file")?),
            "--live-model" => c.live_model = Some(val("--live-model")?),
            "--ground-probe" => c.ground_probe = Some(val("--ground-probe")?),
            "--ui-demo" => c.ui_demo = true,
            "--ui-demo-png" => c.ui_demo_png = Some(val("--ui-demo-png")?),
            "--voice-file" => c.voice_file = Some(val("--voice-file")?),
            "--act-test" => c.act_test.push(val("--act-test")?),
            "--teach-test" => c.teach_test = true,
            "--desktop-probe" => c.desktop_probe = true,
            "--test-lock" => c.test_lock = Some(val("--test-lock")?),
            "-h" | "--help" => c.help = true,
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if c.model.is_some() && !cfg!(feature = "claude") {
        return Err("--model is not in this build (Gemini only; use --live-model)".into());
    }
    if let Some(m) = &c.model {
        let m = m.to_ascii_lowercase();
        if !["haiku", "sonnet", "opus"].contains(&m.as_str()) && !m.starts_with("claude-") {
            return Err(format!("unknown model {m}; use haiku or sonnet"));
        }
        c.model = Some(m);
    }
    if let Some(l) = &c.test_lock {
        // The lock is also the expected app.
        match &c.expect {
            Some(e) if crate::guards::exe_stem(e) != crate::guards::exe_stem(l) => {
                return Err("--test-lock and --expect must name the same app".into());
            }
            _ => c.expect = Some(l.clone()),
        }
    }
    if c.fake && !c.live {
        return Err("--fake only goes with --live".into());
    }
    if c.live && c.observe {
        return Err("--live cannot be combined with --observe".into());
    }
    if c.live && c.text.is_some() && cfg!(feature = "claude") {
        return Err("--live cannot be combined with --text or --observe".into());
    }
    Ok(c)
}

#[cfg(windows)]
fn attach_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    // SAFETY: plain console calls; a GUI-subsystem build has no console of its own.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.map(|h| h.is_invalid() || h.0.is_null()).unwrap_or(true) {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args);
    std::process::exit(code);
}

#[cfg(windows)]
fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        attach_console();
    }
    let cli = match parse_cli(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if cli.help {
        println!("{USAGE}");
        return 0;
    }
    if let Some(l) = &cli.test_lock {
        guards::set_test_lock(l);
        println!("test lock: Updraft acts only on {l}");
    }
    if cli.set_gemini_key {
        return cli::set_gemini_key();
    }
    if let Some(dir) = &cli.ui_demo_png {
        return ui::demo::png_demo(dir);
    }
    if cli.ui_demo {
        return ui::demo::run_demo();
    }
    if cli.desktop_probe {
        // Read-only: which window Updraft would work on now (no titles).
        let fg = winsys::foreground();
        let uw = winsys::user_window();
        let show = |f: &Option<winsys::Foreground>| {
            f.as_ref().map(|f| {
                format!(
                    "{} class={} own={} desktop={}",
                    f.exe_name(),
                    freefall_windows::win::probe::class_name(freefall_windows::win::probe::hwnd(f.hwnd)),
                    f.is_own(),
                    f.is_desktop()
                )
            })
        };
        println!("in front: {:?}\nUpdraft would work on: {:?}", show(&fg), show(&uw));
        return match desktop::icons() {
            Ok((icons, via)) => {
                println!("{} desktop icons (via {via}):", icons.len());
                for i in icons {
                    println!("  {:?} at {:?}", i.name, i.rect);
                }
                0
            }
            Err(e) => {
                println!("desktop icons could not be read: {e}");
                1
            }
        };
    }
    if cli.teach_test {
        if cli.test_lock.as_deref().is_none_or(|l| !l.eq_ignore_ascii_case("CalculatorApp.exe")) {
            eprintln!("--teach-test needs --test-lock CalculatorApp.exe");
            return 2;
        }
        let (cfg, _) = config::load();
        return ui::teach_win::run_teach_test(cfg);
    }
    if !cli.act_test.is_empty() {
        let (cfg, _) = config::load();
        return ui::run_act_test(cfg, cli.act_test.clone());
    }
    let (mut cfg, problems) = config::load();
    for p in &problems {
        eprintln!("config.toml: {p}");
    }
    if let Some(m) = &cli.model {
        cfg.model = m.clone();
    }
    if let Some(n) = cli.max_turns {
        cfg.max_turns = n;
    }
    if let Some(m) = &cli.live_model {
        cfg.live_model = m.clone();
    }
    memory::set_enabled(cfg.memory);
    if cli.observe {
        return cli::observe_only(&cfg, &cli);
    }
    #[cfg(windows)]
    if let Some(t) = &cli.ground_probe {
        return live::probe::ground(t, cli.probe_frame.as_deref());
    }
    #[cfg(windows)]
    if let Some(w) = &cli.probe {
        let secs = std::env::var("UPDRAFT_PROBE_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(40);
        return live::probe::run(w, cli.probe_frame.as_deref(), &cfg.live_model, secs);
    }
    if cli.live {
        return cli::live(&cfg, &cli);
    }
    if let Some(w) = cli.voice_file.clone() {
        if !voice::can_listen() {
            println!("result: Failed: {} (models in {})", voice::NOT_INSTALLED, voice::models().display());
            return 1;
        }
        let heard = match voice::transcribe_file(std::path::Path::new(&w), |p| println!("            hearing: {p}")) {
            Ok(h) => h,
            Err(e) => {
                println!("result: Failed: voice: {e}");
                return 1;
            }
        };
        println!(
            "voice: heard {:?}; audio {} ms, model load {} ms, primer {} ms, real-time factor {:.3}, key release to final text {} ms",
            heard.text, heard.audio_ms, heard.load_ms, heard.prime_ms, heard.rtf, heard.release_ms
        );
        if heard.text.is_empty() {
            println!("result: Failed: nothing was heard");
            return 1;
        }
        return cli::run(&cfg, &cli, &heard.text.to_lowercase());
    }
    match cli.text.clone() {
        // The default build: a request that needs a model goes to Gemini as a
        // typed request (no microphone); local ones (instant commands,
        // routines) run with no model.
        Some(text)
            if !cfg!(feature = "claude")
                && !task::runs_locally(&text, cli.mode.unwrap_or(config::Mode::DryRun)) =>
        {
            cli::live(&cfg, &cli)
        }
        Some(text) => cli::run(&cfg, &cli, &text),
        None => {
            if let Some(m) = cli.mode {
                cfg.mode = m;
            }
            ui::run(cfg)
        }
    }
}

#[cfg(not(windows))]
fn run(_: &[String]) -> i32 {
    eprintln!("Updraft runs on Windows only.");
    1
}

/// The command-line mode: one request, printed step by step.
#[cfg(windows)]
mod cli {
    use std::time::Instant;

    use crate::brain::claude::{Claude, find_claude};
    use crate::brain::prompt::SYSTEM_PROMPT;
    use crate::config::{Config, Mode, data_dir};
    use crate::log::{Log, runs_dir};
    use crate::task::{Note, Outcome, Runner, Surface, TaskOpts};
    use crate::{Cli, instant};

    struct Print {
        started: Instant,
    }

    impl Surface for Print {
        fn note(&mut self, n: Note) {
            let t = self.started.elapsed().as_millis();
            match n {
                Note::Status(s) => println!("[{t:>5} ms] {s}"),
                Note::Observed {
                    turn,
                    elements,
                    total,
                    frame,
                    ms_capture,
                    ms_uia,
                    window,
                } => println!(
                    "[{t:>5} ms] observed turn {turn}: {elements} elements (of {total}), frame {}x{}, capture {ms_capture} ms, uia {ms_uia} ms, window {window}",
                    frame[0], frame[1]
                ),
                Note::Line(l) => println!("[{t:>5} ms] line: {l}"),
                Note::Verdict { action, reason, .. } => {
                    println!(
                        "            verdict: {action}{}",
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" ({reason})")
                        }
                    )
                }
                Note::Ran { outcome, .. } => println!("            result: {outcome}"),
                Note::Ring { x, y } => println!("            ring at screen {x:.0},{y:.0}"),
                Note::Draw(d) => {
                    let at = d.shape.anchor().map(|a| a.rect).unwrap_or_default();
                    println!(
                        "            draw {} ({:?}) at screen {:.0},{:.0} {:.0}x{:.0}",
                        d.shape.kind().word(),
                        d.style,
                        at[0],
                        at[1],
                        at[2],
                        at[3]
                    )
                }
                Note::Clear(c) => println!("            clear {c:?}"),
                Note::Say(s) => println!("[{t:>5} ms] say: {s}"),
                Note::Done(s) => println!("[{t:>5} ms] done: {s}"),
                Note::Prose(p) => println!("            (prose ignored: {p})"),
                Note::Usage {
                    turn,
                    usage,
                    first_line_ms,
                    turn_ms,
                } => println!(
                    "[{t:>5} ms] usage turn {turn}: input {} tokens ({} cached read, {} cache write, {} new), output {}; first line {} ms after send, turn {turn_ms} ms",
                    usage.input_total(),
                    usage.cache_read,
                    usage.cache_write,
                    usage.input,
                    usage.output,
                    first_line_ms.map_or("-".into(), |m| m.to_string())
                ),
                Note::Step(s) => println!("            step: {s}"),
                Note::Warning(w) => println!("            warning: {w}"),
                Note::Title(s) => println!("[{t:>5} ms] title: {s}"),
                Note::Acting(_) | Note::Thinking(_) => {}
            }
        }

        fn confirm(&mut self, line: &str, reason: &str, _: u64) -> bool {
            println!("            confirm needed for {line} ({reason}): no UI here, answered no");
            false
        }

        fn stop(&mut self) -> Option<String> {
            None
        }
    }

    /// Live session output for the console.
    struct LivePrint {
        started: Instant,
        fake: bool,
    }

    impl crate::live::session::Show for LivePrint {
        fn live(&self, n: crate::live::agent::UiNote) {
            use crate::live::agent::UiNote;
            let t = self.started.elapsed().as_millis();
            let tag = if self.fake { "FAKE " } else { "" };
            match n {
                UiNote::User { text, final_: true } => println!("[{t:>5} ms] {tag}you: {text}"),
                UiNote::Agent { text, final_: true } => println!("[{t:>5} ms] {tag}live: {text}"),
                UiNote::User { .. } | UiNote::Agent { .. } => {}
                UiNote::Say(s) => println!("[{t:>5} ms] {tag}say: {s}"),
                UiNote::Doing(s) => println!("[{t:>5} ms] {tag}doing: {s}"),
                UiNote::Interrupted => println!("[{t:>5} ms] {tag}(voice cut)"),
                UiNote::Status(s) => println!("[{t:>5} ms] {tag}{s}"),
                UiNote::Error(e) => println!("[{t:>5} ms] {tag}error: {e}"),
            }
        }
        fn task(&self, n: Note) {
            let mut p = Print { started: self.started };
            p.note(n);
        }
        fn confirm(&self, line: &str, reason: &str, _: u64, _: &crate::live::agent::Flags) -> bool {
            println!("            confirm needed for {line} ({reason}): no pill here, answered no");
            false
        }
        fn clear_marks(&self) {
            println!("            marks cleared");
        }
    }

    /// `--set-gemini-key`: typed hidden, stored in Windows Credential Manager.
    pub fn set_gemini_key() -> i32 {
        use crate::live::{KEY_TARGET, creds};
        let key =
            match creds::prompt_secret("Paste your Gemini API key (nothing shows as you type), then press Enter: ") {
                Ok(k) => k,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
        if key.is_empty() {
            creds::console_message("No key typed; nothing stored.");
            return 1;
        }
        let note = if creds::looks_like_key(&key) {
            ""
        } else {
            " (it does not look like a Gemini key; check it if Live refuses)"
        };
        match creds::write(KEY_TARGET, &key) {
            Ok(()) => {
                creds::console_message(&format!(
                    "Stored in Windows Credential Manager as \"{KEY_TARGET}\"{note}. Start Live with Ctrl+Shift+Space or the tray."
                ));
                0
            }
            Err(e) => {
                creds::console_message(&e);
                1
            }
        }
    }

    /// `--live`: a Live session printed to the console.
    pub fn live(cfg: &Config, cli: &Cli) -> i32 {
        use std::sync::Arc;
        let mode = cli.mode.unwrap_or(Mode::DryRun);
        let started = Instant::now();
        if !cli.fake && !cfg.live_disclosure_accepted {
            println!("{}\n", crate::live::session::DISCLOSURE);
            println!("Type yes and Enter to accept (or start Live once from the tray):");
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if !answer.trim().eq_ignore_ascii_case("yes") {
                println!("result: Refused: the Live notice was not accepted; nothing was sent");
                return 1;
            }
            if let Err(e) = crate::config::accept_live_disclosure() {
                println!("(could not remember the choice: {e})");
            }
        }
        println!(
            "updraft {} Live{}: mode {}, model {}",
            env!("CARGO_PKG_VERSION"),
            if cli.fake {
                " FAKE (scripted backend, no network)"
            } else {
                ""
            },
            mode.as_str(),
            if cli.fake { "fake" } else { cfg.live_model.as_str() }
        );
        let show = Arc::new(LivePrint {
            started,
            fake: cli.fake,
        });
        let flags = Arc::new(crate::live::agent::Flags::default());
        let opts = crate::live::session::LiveOpts {
            fake: cli.fake,
            mode,
            expect: cli.expect.clone(),
            // UPDRAFT_LISTEN_SECS: how long to listen after the clip (default 25).
            audio_file: cli.audio_file.clone().map(|f| {
                let secs = std::env::var("UPDRAFT_LISTEN_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(25);
                (f, secs)
            }),
            test: cli.test_lock.is_some(),
            keep_warm: false,
            mic: cli.text.is_none(),
        };
        if let Some(t) = &cli.text {
            // A typed request: sent as a text turn; the session ends when the job is quiet.
            flags.push_typed(t);
            flags
                .idle_end_secs
                .store(crate::live::agent::TYPED_IDLE_SECS, std::sync::atomic::Ordering::SeqCst);
        }
        match crate::live::session::run(cfg, &opts, show, flags) {
            Ok(s) => {
                println!("backend: {}", s.backend);
                println!(
                    "result: Live ended ({}) after {} s: {} tool calls ({} repeated, {} refused after stop), {} frames, tokens in {} out {}",
                    s.ended,
                    s.seconds,
                    s.stats.tool_calls,
                    s.stats.repeated_calls,
                    s.stats.refused_after_stop,
                    s.frames,
                    s.stats.tokens_in,
                    s.stats.tokens_out
                );
                0
            }
            Err(e) => {
                println!("result: Refused: {e}");
                1
            }
        }
    }

    /// Capture and print what Claude would get, without Claude.
    pub fn observe_only(cfg: &Config, cli: &Cli) -> i32 {
        if let Err(e) = freefall_windows::win::init() {
            println!("result: Failed: {e}");
            return 1;
        }
        let Some(fg) = crate::winsys::foreground() else {
            println!("result: Refused: no window in front");
            return 1;
        };
        println!(
            "foreground: {:?} ({}) elevated={}",
            fg.title,
            fg.exe_name(),
            fg.elevated
        );
        if let Some(p) = crate::risk::blocked(&cfg.block_list, &fg.exe, &fg.title) {
            println!("result: Refused: on the block-list ({p}); nothing captured");
            return 1;
        }
        if let Some(want) = &cli.expect
            && !fg.exe_name().eq_ignore_ascii_case(want)
        {
            println!("result: Refused: the window in front is not {want}; nothing captured");
            return 1;
        }
        let mut obs = match crate::observe::Observer::new() {
            Ok(o) => o,
            Err(e) => {
                println!("result: Failed: {e}");
                return 1;
            }
        };
        match obs.observe(&fg, cfg.long_edge, cfg.max_elements) {
            Ok(o) => {
                println!(
                    "frame {}x{} ({} bytes), capture {} ms, uia {} ms, {} elements (of {})",
                    o.mapping.frame[0],
                    o.mapping.frame[1],
                    o.jpeg.len(),
                    o.ms_capture,
                    o.ms_uia,
                    o.table.len(),
                    o.total_elements
                );
                for r in crate::observe::table_rows(&o.table, cfg.max_elements) {
                    println!("  {r}");
                }
                let path = data_dir().join("last-frame.jpg");
                let _ = std::fs::create_dir_all(data_dir());
                if std::fs::write(&path, &o.jpeg).is_ok() {
                    println!("frame saved: {}", path.display());
                }
                0
            }
            Err(e) => {
                println!("result: Failed: {e}");
                1
            }
        }
    }

    pub fn run(cfg: &Config, cli: &Cli, text: &str) -> i32 {
        let mode = cli.mode.unwrap_or(Mode::DryRun);
        let started = Instant::now();
        let mut surface = Print { started };
        let log = Log::new(Some(runs_dir()));
        log.record(
            "task",
            serde_json::json!({"text": text, "mode": mode.as_str(), "model": cfg.model, "cli": true}),
        );
        println!(
            "updraft {}: mode {}, model {}",
            env!("CARGO_PKG_VERSION"),
            mode.as_str(),
            cfg.model
        );
        if let Some(i) = instant::parse(text) {
            println!("instant command: {i:?} (no model)");
        }
        // Only a request that needs the model needs the Claude CLI.
        let exe = find_claude(&cfg.claude_path);
        if let Err(e) = &exe
            && cfg!(feature = "claude")
        {
            println!("result: Failed: {e}");
            return 1;
        }
        crate::memory::set_enabled(cfg.memory);
        // A job the local memory can replay needs no model: Claude is not
        // even started unless the replay hands over.
        let replay_ready = mode == Mode::Drive && instant::parse(text).is_none() && crate::memory::routine_for(text).is_some();
        // The brain router: an explicit --model wins; else the strong model
        // for multi-step or unclear work, the light one for one clear step.
        let route = crate::brain::router::route(
            text,
            &cfg.model,
            if cli.model.is_some() { &cfg.model } else { &cfg.brain_model },
        );
        if cfg!(feature = "claude") {
            println!("brain: Claude {} ({})", route.model, route.reason);
        }
        log.record("route", serde_json::json!({"routed": route.model, "brain": route.brain, "reason": route.reason}));
        let spawn = || {
            let exe = exe.clone()?;
            Claude::spawn(&exe, &route.model, SYSTEM_PROMPT, &data_dir().join("brain-cwd"))
        };
        // Otherwise start the CLI first: its start-up overlaps the capture.
        let mut claude = if replay_ready || !cfg!(feature = "claude") {
            None
        } else {
            match spawn() {
                Ok(c) => Some(c),
                Err(e) => {
                    println!("result: Failed: {e}");
                    return 1;
                }
            }
        };
        // The window the task works on: the --expect app's, else the one in front.
        let front = match &cli.expect {
            Some(want) => crate::winsys::find_app(want),
            None => crate::winsys::user_window(),
        };
        let start_sensitive = front
            .as_ref()
            .is_some_and(|f| crate::memory::sensitive(&cfg.block_list, &f.exe, &f.title));
        let front_exe = front.map(|f| f.exe_name().to_string()).unwrap_or_default();
        let mut opts = TaskOpts {
            mode,
            expect_exe: cli.expect.clone(),
            max_turns: cfg.max_turns,
            memory: Vec::new(),
        };
        let outcome = {
            let mut runner = match Runner::new(cfg, &mut surface, &log, mode) {
                Ok(r) => r,
                Err(e) => {
                    println!("result: Failed: {e}");
                    return 1;
                }
            };
            runner.utterance = text.to_string();
            let mut notes = Vec::new();
            let o = match instant::parse(text) {
                Some(i) if mode == Mode::Drive => runner.run_instant(&i),
                _ => match crate::task::try_replay(&mut runner, &log, text, &mut notes) {
                    Some(o) => {
                        println!("memory: replayed a learned routine with no model");
                        o
                    }
                    None => {
                        opts.memory = crate::memory::recall_for(&log, text, &front_exe);
                        opts.memory.extend(notes);
                        if !opts.memory.is_empty() {
                            println!("memory: {} lines recalled for the model", opts.memory.len());
                        }
                        if claude.is_none() {
                            claude = spawn().map_err(|e| println!("Claude: {e}")).ok();
                        }
                        match claude.as_mut() {
                            Some(c) => runner.run(c, text, &opts),
                            None if cfg!(feature = "claude") => Outcome::Failed("Claude CLI could not start".into()),
                            None => Outcome::Failed("this request needs Gemini; run it without --text or with --live".into()),
                        }
                    }
                },
            };
            runner.release();
            let u = runner.usage.clone();
            println!(
                "tokens: input {} (cached read {}), output {}",
                u.input_total(),
                u.cache_read,
                u.output
            );
            o
        };
        if let Some(c) = claude.as_mut() {
            c.kill();
        }
        log.record("end", serde_json::json!({"outcome": outcome.text()}));
        println!("result: {} ({} ms)", outcome.text(), started.elapsed().as_millis());
        if instant::parse(text).is_none() {
            let engine = if cfg!(feature = "claude") { format!("Claude {}", cfg.model) } else { "Updraft (no model)".into() };
            crate::memory::after_run(&log, text, &engine, mode == Mode::Drive, Some(&outcome), start_sensitive);
        }
        if cli.voice_file.is_some()
            && cfg.speak_replies
            && let Outcome::Done(t) = &outcome
        {
            let t = crate::voice::speakable(t);
            match crate::voice::speak_blocking(&t) {
                Ok(Some(ms)) => println!("speak: {t:?}; first audio after {ms} ms (Piper)"),
                Ok(None) => println!("speak: {t:?} (Windows voice)"),
                Err(e) => println!("speak: failed: {e}"),
            }
        }
        match outcome {
            Outcome::Done(_) => 0,
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn cli_flags() {
        let c = parse_cli(&a(&["--dry-run", "--text", "save it", "--expect", "notepad.exe"])).unwrap();
        assert_eq!(c.mode, Some(Mode::DryRun));
        assert_eq!(c.text.as_deref(), Some("save it"));
        assert_eq!(c.expect.as_deref(), Some("notepad.exe"));
        if cfg!(feature = "claude") {
            assert_eq!(
                parse_cli(&a(&["--model", "Sonnet"])).unwrap().model.as_deref(),
                Some("sonnet")
            );
        } else {
            assert!(parse_cli(&a(&["--model", "sonnet"])).is_err(), "no Claude models in the Gemini build");
            assert!(!USAGE.contains("Claude") && !USAGE.contains("--model"));
            // A typed request can go to a Live session (no microphone).
            let c = parse_cli(&a(&["--live", "--text", "open notepad"])).unwrap();
            assert!(c.live && c.text.is_some());
        }
        assert!(parse_cli(&a(&["--model", "gpt"])).is_err());
        assert!(parse_cli(&a(&["--text"])).is_err());
        assert!(parse_cli(&a(&["--max-turns", "0"])).is_err());
        assert!(parse_cli(&a(&["--bogus"])).is_err());
        // The hidden UI demo flags.
        assert!(parse_cli(&a(&["--ui-demo"])).unwrap().ui_demo);
        assert_eq!(
            parse_cli(&a(&["--ui-demo-png", "C:/x"])).unwrap().ui_demo_png.as_deref(),
            Some("C:/x")
        );
        assert!(parse_cli(&a(&["--ui-demo-png"])).is_err());
        assert!(!USAGE.contains("ui-demo"), "hidden from --help");
        assert_eq!(parse_cli(&[]).unwrap(), Cli::default());
    }
}

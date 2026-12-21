//! sherpa-onnx v2.0.4 through its C API, loaded at run time
//! (`sherpa-onnx-c-api.dll` with LoadLibraryExW + GetProcAddress, no link
//! step). The structs mirror `sherpa-onnx/c-api/c-api.h` at v2.0.4 member
//! by member (nested structs written flat: every nested struct here holds
//! only pointers, or ends before a pointer, so the layout is the same); each
//! config ends with zeroed padding, so members added later read as 0/NULL,
//! which the library treats as "use the default".

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::sync::OnceLock;

type Ptr = *const c_void;
type Str = *const c_char;

#[repr(C)]
struct OnlineRecognizerConfig {
    // feat_config
    sample_rate: i32,
    feature_dim: i32,
    // model_config.transducer / paraformer / zipformer2_ctc
    encoder: Str,
    decoder: Str,
    joiner: Str,
    para_encoder: Str,
    para_decoder: Str,
    zipformer2_ctc: Str,
    tokens: Str,
    num_threads: i32,
    provider: Str,
    debug: i32,
    model_type: Str,
    modeling_unit: Str,
    bpe_vocab: Str,
    tokens_buf: Str,
    tokens_buf_size: i32,
    nemo_ctc: Str,
    t_one_ctc: Str,
    kaldi_dir: Str,
    // recognizer
    decoding_method: Str,
    max_active_paths: i32,
    enable_endpoint: i32,
    rule1_min_trailing_silence: f32,
    rule2_min_trailing_silence: f32,
    rule3_min_utterance_length: f32,
    hotwords_file: Str,
    hotwords_score: f32,
    fst_graph: Str,
    fst_max_active: i32,
    rule_fsts: Str,
    rule_fars: Str,
    blank_penalty: f32,
    hotwords_buf: Str,
    hotwords_buf_size: i32,
    hr_dict_dir: Str,
    hr_lexicon: Str,
    hr_rule_fsts: Str,
    _later: [u64; 64],
}

#[repr(C)]
struct OnlineRecognizerResult {
    text: Str,
    tokens: Str,
    tokens_arr: *const Str,
    timestamps: *const f32,
    count: i32,
    json: Str,
}

#[repr(C)]
struct OfflineTtsConfig {
    // model.vits
    model: Str,
    lexicon: Str,
    tokens: Str,
    data_dir: Str,
    noise_scale: f32,
    noise_scale_w: f32,
    length_scale: f32,
    dict_dir: Str,
    // model
    num_threads: i32,
    debug: i32,
    provider: Str,
    // matcha, kokoro, kitten, zipvoice, pocket, supertonic, rule_fsts,
    // max_num_sentences, rule_fars, silence_scale: all 0 = defaults.
    _later: [u64; 128],
}

#[repr(C)]
struct GeneratedAudio {
    samples: *const f32,
    n: i32,
    sample_rate: i32,
}

struct Api {
    create_rec: unsafe extern "C" fn(*const OnlineRecognizerConfig) -> Ptr,
    destroy_rec: unsafe extern "C" fn(Ptr),
    create_stream: unsafe extern "C" fn(Ptr) -> Ptr,
    destroy_stream: unsafe extern "C" fn(Ptr),
    accept: unsafe extern "C" fn(Ptr, i32, *const f32, i32),
    input_finished: unsafe extern "C" fn(Ptr),
    is_ready: unsafe extern "C" fn(Ptr, Ptr) -> i32,
    decode: unsafe extern "C" fn(Ptr, Ptr),
    get_result: unsafe extern "C" fn(Ptr, Ptr) -> *const OnlineRecognizerResult,
    destroy_result: unsafe extern "C" fn(*const OnlineRecognizerResult),
    create_tts: unsafe extern "C" fn(*const OfflineTtsConfig) -> Ptr,
    destroy_tts: unsafe extern "C" fn(Ptr),
    tts_generate: unsafe extern "C" fn(Ptr, Str, i32, f32) -> *const GeneratedAudio,
    destroy_audio: unsafe extern "C" fn(*const GeneratedAudio),
}

// SAFETY: function pointers into a DLL that stays loaded for the process.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn api(lib_dir: &Path) -> Result<&'static Api, String> {
    API.get_or_init(|| load(lib_dir)).as_ref().map_err(|e| e.clone())
}

#[allow(clippy::missing_transmute_annotations)] // each target type is the Api field's prototype
fn load(lib_dir: &Path) -> Result<Api, String> {
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    };
    use windows::core::{HSTRING, PCSTR};
    let dll = lib_dir.join("sherpa-onnx-c-api.dll");
    if !dll.exists() {
        return Err(format!("{} is missing", dll.display()));
    }
    // SAFETY: loading a DLL by full path; its own folder (onnxruntime.dll) is searched.
    let h = unsafe {
        LoadLibraryExW(
            &HSTRING::from(dll.as_os_str()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    }
    .map_err(|e| format!("loading {}: {e}", dll.display()))?;
    macro_rules! f {
        ($name:literal) => {{
            // SAFETY: a NUL-terminated name; the pointer is cast to the
            // prototype from c-api.h v2.0.4.
            let p = unsafe { GetProcAddress(h, PCSTR(concat!($name, "\0").as_ptr())) }
                .ok_or(concat!("sherpa-onnx: ", $name, " not found"))?;
            unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(p) }
        }};
    }
    Ok(Api {
        create_rec: f!("SherpaOnnxCreateOnlineRecognizer"),
        destroy_rec: f!("SherpaOnnxDestroyOnlineRecognizer"),
        create_stream: f!("SherpaOnnxCreateOnlineStream"),
        destroy_stream: f!("SherpaOnnxDestroyOnlineStream"),
        accept: f!("SherpaOnnxOnlineStreamAcceptWaveform"),
        input_finished: f!("SherpaOnnxOnlineStreamInputFinished"),
        is_ready: f!("SherpaOnnxIsOnlineStreamReady"),
        decode: f!("SherpaOnnxDecodeOnlineStream"),
        get_result: f!("SherpaOnnxGetOnlineStreamResult"),
        destroy_result: f!("SherpaOnnxDestroyOnlineRecognizerResult"),
        create_tts: f!("SherpaOnnxCreateOfflineTts"),
        destroy_tts: f!("SherpaOnnxDestroyOfflineTts"),
        tts_generate: f!("SherpaOnnxOfflineTtsGenerate"),
        destroy_audio: f!("SherpaOnnxDestroyOfflineTtsGeneratedAudio"),
    })
}

fn cs(p: &Path) -> Result<CString, String> {
    CString::new(p.to_string_lossy().as_bytes()).map_err(|_| "a path with NUL".to_string())
}

fn need(p: &Path) -> Result<CString, String> {
    if p.exists() { cs(p) } else { Err(format!("{} is missing", p.display())) }
}

/// A streaming zipformer transducer (16 kHz).
pub struct Asr {
    api: &'static Api,
    rec: Ptr,
}

// SAFETY: the recognizer is used from one thread at a time (owned).
unsafe impl Send for Asr {}

impl Asr {
    pub fn new(lib_dir: &Path, model_dir: &Path, threads: i32) -> Result<Asr, String> {
        let api = api(lib_dir)?;
        let q = if std::env::var_os("UPDRAFT_VOICE_FP32").is_some() { "" } else { ".int8" };
        let enc = need(&model_dir.join(format!("encoder-epoch-99-avg-1{q}.onnx")))?;
        let dec = need(&model_dir.join(format!("decoder-epoch-99-avg-1{q}.onnx")))?;
        let join = need(&model_dir.join(format!("joiner-epoch-99-avg-1{q}.onnx")))?;
        let tokens = need(&model_dir.join("tokens.txt"))?;
        let cpu = CString::new("cpu").unwrap();
        let greedy = CString::new(std::env::var("UPDRAFT_VOICE_DECODE").unwrap_or("greedy_search".into())).unwrap();
        // SAFETY: an all-zero config is valid (NULL strings, 0 numbers).
        let mut c: OnlineRecognizerConfig = unsafe { std::mem::zeroed() };
        c.sample_rate = 16000;
        c.feature_dim = 80;
        c.encoder = enc.as_ptr();
        c.decoder = dec.as_ptr();
        c.joiner = join.as_ptr();
        c.tokens = tokens.as_ptr();
        c.num_threads = std::env::var("UPDRAFT_VOICE_THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(threads);
        c.provider = cpu.as_ptr();
        c.decoding_method = greedy.as_ptr();
        c.max_active_paths = 4;
        // SAFETY: the config and its strings live across the call.
        let rec = unsafe { (api.create_rec)(&c) };
        if rec.is_null() {
            return Err("sherpa-onnx refused the speech model config".into());
        }
        Ok(Asr { api, rec })
    }

    pub fn stream(&self) -> AsrStream<'_> {
        // SAFETY: a live recognizer.
        let s = unsafe { (self.api.create_stream)(self.rec) };
        AsrStream { asr: self, s }
    }
}

impl Drop for Asr {
    fn drop(&mut self) {
        // SAFETY: created by create_rec; streams borrow self, so none is left.
        unsafe { (self.api.destroy_rec)(self.rec) }
    }
}

pub struct AsrStream<'a> {
    asr: &'a Asr,
    s: Ptr,
}

impl AsrStream<'_> {
    /// 16 kHz samples in -1..1; decodes what is ready.
    pub fn accept(&mut self, samples: &[f32]) {
        let a = self.asr.api;
        // SAFETY: a live stream; the slice is copied by the library.
        unsafe {
            (a.accept)(self.s, 16000, samples.as_ptr(), samples.len() as i32);
            while (a.is_ready)(self.asr.rec, self.s) == 1 {
                (a.decode)(self.asr.rec, self.s);
            }
        }
    }

    /// The end of speech: `tail` padding (quiet noise), then the last decode.
    pub fn finish(&mut self, tail: &[f32]) {
        let a = self.asr.api;
        // SAFETY: as in accept.
        unsafe {
            (a.accept)(self.s, 16000, tail.as_ptr(), tail.len() as i32);
            (a.input_finished)(self.s);
            while (a.is_ready)(self.asr.rec, self.s) == 1 {
                (a.decode)(self.asr.rec, self.s);
            }
        }
    }

    /// The text of the tokens heard at or after `secs` into the stream
    /// (everything when the library gives no timestamps).
    pub fn text_after(&self, secs: f32) -> String {
        let a = self.asr.api;
        // SAFETY: the result's arrays hold `count` entries; copied, then freed.
        unsafe {
            let r = (a.get_result)(self.asr.rec, self.s);
            if r.is_null() {
                return String::new();
            }
            if std::env::var_os("UPDRAFT_VOICE_JSON").is_some() && !(*r).json.is_null() {
                eprintln!("json: skip {secs:.2} {}", CStr::from_ptr((*r).json).to_string_lossy());
            }
            let n = (*r).count.max(0) as usize;
            let out = if n == 0 || (*r).tokens_arr.is_null() || (*r).timestamps.is_null() {
                if (*r).text.is_null() { String::new() } else { CStr::from_ptr((*r).text).to_string_lossy().into_owned() }
            } else {
                let toks = std::slice::from_raw_parts((*r).tokens_arr, n);
                let ts = std::slice::from_raw_parts((*r).timestamps, n);
                let mut s = String::new();
                for (t, &at) in toks.iter().zip(ts) {
                    if at >= secs && !t.is_null() {
                        s.push_str(&CStr::from_ptr(*t).to_string_lossy());
                    }
                }
                s
            };
            (a.destroy_result)(r);
            out.split_whitespace().collect::<Vec<_>>().join(" ")
        }
    }
}

impl Drop for AsrStream<'_> {
    fn drop(&mut self) {
        // SAFETY: created by create_stream.
        unsafe { (self.asr.api.destroy_stream)(self.s) }
    }
}

/// A Piper (VITS) voice.
pub struct Tts {
    api: &'static Api,
    tts: Ptr,
}

// SAFETY: used from one thread at a time (behind a Mutex).
unsafe impl Send for Tts {}

impl Tts {
    pub fn new(lib_dir: &Path, voice_dir: &Path, onnx: &str, threads: i32) -> Result<Tts, String> {
        let api = api(lib_dir)?;
        let model = need(&voice_dir.join(onnx))?;
        let tokens = need(&voice_dir.join("tokens.txt"))?;
        let data = need(&voice_dir.join("espeak-ng-data"))?;
        let cpu = CString::new("cpu").unwrap();
        // SAFETY: an all-zero config is valid.
        let mut c: OfflineTtsConfig = unsafe { std::mem::zeroed() };
        c.model = model.as_ptr();
        c.tokens = tokens.as_ptr();
        c.data_dir = data.as_ptr();
        c.noise_scale = 0.667;
        c.noise_scale_w = 0.8;
        c.length_scale = 1.0;
        c.num_threads = threads;
        c.provider = cpu.as_ptr();
        // SAFETY: the config and its strings live across the call.
        let tts = unsafe { (api.create_tts)(&c) };
        if tts.is_null() {
            return Err("sherpa-onnx refused the voice config".into());
        }
        Ok(Tts { api, tts })
    }

    /// Samples (-1..1) and their rate.
    pub fn speak(&self, text: &str, speed: f32) -> Result<(Vec<f32>, u32), String> {
        let t = CString::new(text.replace('\0', " ")).unwrap_or_default();
        // SAFETY: a live engine; the audio is copied, then freed by the library.
        unsafe {
            let a = (self.api.tts_generate)(self.tts, t.as_ptr(), 0, speed);
            if a.is_null() {
                return Err("the voice produced no audio".into());
            }
            let n = (*a).n.max(0) as usize;
            let v = if n == 0 || (*a).samples.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts((*a).samples, n).to_vec()
            };
            let rate = (*a).sample_rate.max(1) as u32;
            (self.api.destroy_audio)(a);
            Ok((v, rate))
        }
    }
}

impl Drop for Tts {
    fn drop(&mut self) {
        // SAFETY: created by create_tts.
        unsafe { (self.api.destroy_tts)(self.tts) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_offsets_match_the_v2_0_4_header() {
        use std::mem::offset_of;
        // feat 8, transducer 24, paraformer 16, zipformer2 8 -> tokens at 56.
        assert_eq!(offset_of!(OnlineRecognizerConfig, tokens), 56);
        assert_eq!(offset_of!(OnlineRecognizerConfig, num_threads), 64);
        assert_eq!(offset_of!(OnlineRecognizerConfig, provider), 72);
        assert_eq!(offset_of!(OnlineRecognizerConfig, tokens_buf_size), 120);
        assert_eq!(offset_of!(OnlineRecognizerConfig, kaldi_dir), 144);
        assert_eq!(offset_of!(OnlineRecognizerConfig, decoding_method), 152);
        assert_eq!(offset_of!(OnlineRecognizerConfig, hotwords_file), 184);
        assert_eq!(offset_of!(OnlineRecognizerConfig, fst_graph), 200);
        assert_eq!(offset_of!(OnlineRecognizerConfig, rule_fsts), 216);
        // vits: 4 pointers, 3 floats (+4), dict_dir -> 56; then threads.
        assert_eq!(offset_of!(OfflineTtsConfig, dict_dir), 48);
        assert_eq!(offset_of!(OfflineTtsConfig, num_threads), 56);
        assert_eq!(offset_of!(OfflineTtsConfig, provider), 64);
    }
}

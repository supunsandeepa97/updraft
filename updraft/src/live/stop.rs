//! Spoken stop words (port of Freefall's `audio/utterance.py`). Only a whole
//! utterance counts, so "stop the timer" stays a request. Saying one stops
//! the running work (like Esc twice for the work, not for the session) and
//! refuses the model's tool calls until the user speaks again.

/// The spoken words only: noise tags ("[BLANK_AUDIO]", "(coughs)", "*laughs*", "♪") removed.
pub fn clean_transcript(text: &str) -> String {
    let mut out = String::new();
    let mut close: Option<char> = None;
    for c in text.chars() {
        match close {
            Some(end) if c == end => {
                close = None;
                out.push(' ');
            }
            Some(_) => {}
            None => match c {
                '[' => close = Some(']'),
                '(' => close = Some(')'),
                '*' => close = Some('*'),
                '♪' | '♫' => out.push(' '),
                _ => out.push(c),
            },
        }
    }
    if !out.chars().any(char::is_alphanumeric) {
        return String::new();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Combining marks (accents written separately, Arabic short vowels).
fn combining(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x064B..=0x065F | 0x0670 | 0x3099..=0x309A)
}

/// Latin letters with accents to the plain letter (what NFD + dropping marks does).
fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'أ' | 'إ' | 'آ' => 'ا',
        other => other,
    }
}

/// Lower case, accents folded, punctuation (except ' and -) to spaces, single spaces.
pub fn norm(text: &str) -> String {
    let s: String = text
        .replace('’', "'")
        .to_lowercase()
        .chars()
        .filter(|c| !combining(*c))
        .map(fold)
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() || c == '\'' || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches([' ', '\'', '-'])
        .to_string()
}

const STOP_WORDS: &[&str] = &[
    // English
    "stop",
    "stop it",
    "stop now",
    "stop that",
    "stop stop",
    "cancel",
    "cancel that",
    "cancel it",
    "abort",
    "halt",
    "never mind",
    "nevermind",
    "freeze",
    // French
    "arrête",
    "arrete",
    "arrêtez",
    "arretez",
    "arrête-toi",
    "arrête toi",
    "arrête ça",
    "stoppe",
    "annule",
    "annuler",
    // Spanish, Portuguese
    "para",
    "pare",
    "detente",
    "alto",
    "cancela",
    "basta",
    "parar",
    // German
    "stopp",
    "abbrechen",
    "aufhören",
    "hör auf",
    // Arabic
    "توقف",
    "وقف",
    "قف",
    "أوقف",
    "اوقف",
    "كفى",
    "إلغاء",
    "الغاء",
    "ألغ",
    "الغ",
    // Hindi, Chinese, Japanese, Korean, Russian
    "रुको",
    "बंद करो",
    "रुक जाओ",
    "停",
    "停止",
    "停下",
    "别动",
    "取消",
    "止めて",
    "やめて",
    "ストップ",
    "止まれ",
    "멈춰",
    "그만",
    "정지",
    "стоп",
    "остановись",
    "хватит",
    "отмена",
    // Sinhala (Updraft's users)
    "නවත්තන්න",
    "නවත්වන්න",
    "එපා",
];

/// Polite words around a stop word ("ok stop", "stop please").
const POLITE: &[&str] = &[
    "hey",
    "ok",
    "okay",
    "please",
    "updraft",
    "freefall",
    "s'il te plait",
    "por favor",
    "bitte",
    "من فضلك",
];

fn strip_polite(s: &str) -> String {
    let polite: Vec<String> = POLITE.iter().map(|p| norm(p)).collect();
    let mut s = s.to_string();
    loop {
        let before = s.clone();
        for p in &polite {
            if let Some(rest) = s.strip_prefix(&format!("{p} ")) {
                s = rest.trim().to_string();
            }
            if let Some(rest) = s.strip_suffix(&format!(" {p}")) {
                s = rest.trim().to_string();
            }
        }
        if s == before {
            return s;
        }
    }
}

/// True when the whole utterance is a stop word.
pub fn is_stop(text: &str) -> bool {
    let s = strip_polite(&norm(&clean_transcript(text)));
    if s.is_empty() {
        return false;
    }
    let words: Vec<String> = STOP_WORDS.iter().map(|w| norm(w)).collect();
    if words.contains(&s) {
        return true;
    }
    // "stop, stop" / "arrête arrête"
    let parts: Vec<&str> = s.split(' ').collect();
    (parts.len() == 2 || parts.len() == 3)
        && parts.iter().all(|p| *p == parts[0])
        && words.iter().any(|w| w == parts[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_utterances_only() {
        for s in [
            "stop",
            "Stop.",
            "STOP!",
            "stop it",
            "ok stop",
            "stop please",
            "Stop, stop.",
            "never mind",
            "cancel that",
            "Arrête",
            "arrete !",
            "hör auf",
            "стоп",
            "停止",
            "  stop  ",
            "(coughs) stop",
            "Updraft, stop",
        ] {
            assert!(is_stop(s), "{s:?}");
        }
        for s in [
            "stop the timer",
            "don't stop",
            "cancel my meeting",
            "",
            "[BLANK_AUDIO]",
            "yes",
            "open notepad",
            "stopwatch",
        ] {
            assert!(!is_stop(s), "{s:?}");
        }
    }

    #[test]
    fn noise_tags_are_not_words() {
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), "");
        assert_eq!(clean_transcript("(music) ♪ ♪"), "");
        assert_eq!(clean_transcript("*laughs* open it"), "open it");
        assert_eq!(norm("Arrête-toi !"), "arrete-toi");
    }
}

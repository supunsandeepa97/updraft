//! The brain router (Skydive brain, phase 1, 21 Dec 2026): Claude Sonnet
//! (`brain_model`) for multi-step or unclear work, the light model (`model`,
//! haiku) only for a clear one-step request. A cheap local classifier
//! decides from the request's words: how many action verbs, which apps it
//! names, and whether it leans on context or asks about content. No model
//! call, about a microsecond. Pure module.

/// Words that each start one action.
const VERBS: &[&str] = &[
    "open", "close", "click", "press", "type", "write", "save", "send", "delete", "remove", "copy", "paste", "cut",
    "sort", "format", "make", "create", "add", "fill", "reply", "forward", "attach", "move", "rename", "find", "search",
    "select", "scroll", "switch", "minimize", "minimise", "maximize", "maximise", "restore", "play", "pause", "mute",
    "empty", "insert", "bold", "underline", "highlight", "draft", "print", "export", "import", "download", "upload",
    "drag", "resize", "change", "set", "turn", "start", "stop", "run", "go", "show", "hide", "compute", "calculate",
    "summarise", "summarize", "compare", "check", "edit", "update", "fix", "merge", "split", "total", "sum", "count",
];

/// Apps a request can name.
const APPS: &[&str] = &[
    "excel", "word", "outlook", "notepad", "calculator", "calc", "chrome", "edge", "msedge", "brave", "firefox",
    "explorer", "settings", "teams", "powerpoint", "paint", "spotify", "whatsapp", "telegram", "terminal", "powershell",
    "onedrive", "photos", "camera", "clock", "calendar", "mail", "store", "vscode", "code",
];

/// Words that lean on earlier context or on what is on screen: not clear alone.
const VAGUE: &[&str] = &[
    "it", "that", "this", "those", "these", "them", "there", "again", "other", "same", "previous", "last", "bigger",
    "smaller", "one",
];

/// Words that ask for understanding, not a click.
const THINK: &[&str] = &[
    "what", "why", "how", "which", "should", "prioritise", "prioritize", "summarise", "summarize", "explain", "compare",
    "review", "analyse", "analyze", "plan", "figure",
];

/// Words that join several jobs in one sentence.
const JOINS: &[&str] = &["then", "and", "also", "after", "afterwards", "next", "plus"];

/// What the classifier read from a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    /// Action verbs found (each counts as a step), at least 1.
    pub steps: u32,
    pub verbs: Vec<String>,
    pub apps: Vec<String>,
    /// Leans on context ("that one", "again") or the screen.
    pub vague: bool,
    /// Asks a question or wants a summary / plan.
    pub think: bool,
    pub joined: bool,
    pub words: usize,
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(|w| w.trim_matches('\'').to_string())
        .collect()
}

/// Strip quoted text: what the user wants typed is not part of the job's shape.
fn unquoted(text: &str) -> String {
    let mut out = String::new();
    let mut inq = false;
    for c in text.chars() {
        match c {
            '"' | '\u{201C}' | '\u{201D}' => inq = !inq,
            _ if !inq => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn classify(request: &str) -> Class {
    let w = words(&unquoted(request));
    let mut verbs: Vec<String> = Vec::new();
    for x in &w {
        if VERBS.contains(&x.as_str()) {
            verbs.push(x.clone());
        }
    }
    let mut apps: Vec<String> = Vec::new();
    for x in &w {
        if APPS.contains(&x.as_str()) && !apps.contains(x) {
            apps.push(x.clone());
        }
    }
    Class {
        steps: (verbs.len() as u32).max(1),
        vague: w.iter().any(|x| VAGUE.contains(&x.as_str())),
        think: w.iter().any(|x| THINK.contains(&x.as_str())) || request.contains('?'),
        joined: w.iter().any(|x| JOINS.contains(&x.as_str())),
        words: w.len(),
        verbs,
        apps,
    }
}

/// The model a request runs on, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub model: String,
    /// True: the strong brain (multi-step or unclear).
    pub brain: bool,
    pub reason: String,
    pub class: Class,
}

/// Clear one-step: one action verb (or none with one app: "calculator"),
/// at most one app, nothing vague or thoughtful, no joined jobs, short.
pub fn one_step(c: &Class) -> Result<(), String> {
    if c.verbs.len() > 1 {
        return Err(format!("{} actions ({})", c.verbs.len(), c.verbs.join(", ")));
    }
    if c.apps.len() > 1 {
        return Err(format!("{} apps named", c.apps.len()));
    }
    if c.vague {
        return Err("leans on context or the screen".into());
    }
    if c.think {
        return Err("asks a question or for a summary".into());
    }
    if c.joined {
        return Err("joins several jobs".into());
    }
    if c.verbs.is_empty() && c.apps.is_empty() {
        return Err("no clear action".into());
    }
    if c.words > 10 {
        return Err(format!("long request ({} words)", c.words));
    }
    Ok(())
}

/// Route a request: `light` (config `model`) for a clear one-step job,
/// `brain` (config `brain_model`) for everything else.
pub fn route(request: &str, light: &str, brain: &str) -> Route {
    let class = classify(request);
    match one_step(&class) {
        Ok(()) => Route {
            model: light.to_string(),
            brain: false,
            reason: format!(
                "one step ({})",
                class.verbs.first().or(class.apps.first()).cloned().unwrap_or_default()
            ),
            class,
        },
        Err(why) => Route {
            model: brain.to_string(),
            brain: true,
            reason: why,
            class,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(r: &str) -> String {
        route(r, "haiku", "sonnet").model
    }

    #[test]
    fn clear_one_step_requests_get_the_light_model() {
        assert_eq!(m("open calculator"), "haiku");
        assert_eq!(m("Open Notepad"), "haiku");
        assert_eq!(m("minimize this window"), "sonnet", "'this' leans on the screen");
        assert_eq!(m("mute"), "haiku");
        assert_eq!(m("calculator"), "haiku");
        assert_eq!(m("type \"hello and then goodbye\""), "haiku", "quoted text is not the job's shape");
        assert_eq!(m("In Calculator, compute 12 + 30"), "haiku");
    }

    #[test]
    fn multi_step_vague_or_thoughtful_requests_get_the_brain() {
        assert_eq!(m("open excel and sort the sheet by amount"), "sonnet");
        assert_eq!(m("open notepad then type hello"), "sonnet");
        assert_eq!(m("do it again"), "sonnet");
        assert_eq!(m("make it bigger"), "sonnet");
        assert_eq!(m("what should I prioritise in my inbox?"), "sonnet");
        assert_eq!(m("summarise this page"), "sonnet");
        assert_eq!(m("copy the totals from excel into word"), "sonnet");
        assert_eq!(m("hmm"), "sonnet", "no clear action");
        let r = route("open excel, sort by date and add a total row", "haiku", "sonnet");
        assert!(r.brain && r.class.steps >= 3, "{r:?}");
        assert!(r.reason.contains("actions"), "{}", r.reason);
    }

    #[test]
    fn the_class_counts_verbs_and_apps() {
        let c = classify("Open Excel then open Word");
        assert_eq!(c.steps, 2);
        assert_eq!(c.apps, vec!["excel", "word"]);
        assert!(c.joined);
        let r = route("open calculator", "haiku", "sonnet");
        assert!(!r.brain);
        assert_eq!(r.reason, "one step (open)");
    }
}

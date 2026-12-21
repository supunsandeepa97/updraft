//! Draw lines: Updraft's drawing toolkit for Guide and Drive (`arrow`,
//! `circle`, `highlight`, `underline`, `spotlight`, `callout`, `step`, `ink`,
//! `label`, `path`, `clear`). They never act on the PC.
//!
//! Like `expect` and `sys`, these lines are Updraft's own: they are taken out
//! of Claude's stream before the shared line parser (freefall-lines is not
//! changed). One parser reads both syntaxes:
//! - Claude: `#N` (this turn's element table) or `X Y` (frame pixels);
//! - Live: `@"description"` or a find ref `@t1` (resolved by `live::tools`
//!   and rewritten to the Claude form before the Runner sees it).
//!
//! Options follow the target as `key=value` words: `bend=0.3`, `dim=0.48`,
//! `ttl=20`, and the bare words `marker`, `clean`, `loop`. `rect=x,y,w,h`
//! (frame pixels) is written only by Updraft itself for Live targets.
//!
//! The resolved form (`DrawNote`, screen pixels and the window each mark is
//! pinned to) is what the Runner hands the overlay. Pure module.

/// What a draw line points at.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// `#N`: an element of this turn's table.
    El(u32),
    /// `X Y`: frame pixels.
    Px(i64, i64),
    /// Live `@"description"`.
    Desc(String),
    /// Live `@t1`.
    Ref(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Arrow,
    Circle,
    Highlight,
    Underline,
    Spotlight,
    Callout,
    Step,
    Ink,
    Label,
    Path,
    /// An answer card beside the window (no target).
    Card,
}

impl Kind {
    #[cfg(test)]
    pub const ALL: [Kind; 11] = [
        Kind::Arrow,
        Kind::Circle,
        Kind::Highlight,
        Kind::Underline,
        Kind::Spotlight,
        Kind::Callout,
        Kind::Step,
        Kind::Ink,
        Kind::Label,
        Kind::Path,
        Kind::Card,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Kind::Arrow => "arrow",
            Kind::Circle => "circle",
            Kind::Highlight => "highlight",
            Kind::Underline => "underline",
            Kind::Spotlight => "spotlight",
            Kind::Callout => "callout",
            Kind::Step => "step",
            Kind::Ink => "ink",
            Kind::Label => "label",
            Kind::Path => "path",
            Kind::Card => "card",
        }
    }

    fn from_word(w: &str) -> Option<Kind> {
        let w = w.strip_suffix('s').filter(|_| w != "ss").unwrap_or(w);
        Some(match w {
            "arrow" => Kind::Arrow,
            "circle" | "ellipse" => Kind::Circle,
            "highlight" => Kind::Highlight,
            "underline" => Kind::Underline,
            "spotlight" => Kind::Spotlight,
            "callout" => Kind::Callout,
            "step" | "badge" => Kind::Step,
            "ink" => Kind::Ink,
            "label" => Kind::Label,
            "path" => Kind::Path,
            "card" => Kind::Card,
            _ => return None,
        })
    }
}

/// `clean` (crisp geometry) or `marker` (hand-drawn).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    Clean,
    Marker,
}

/// What `clear` removes.
#[derive(Debug, Clone, PartialEq)]
pub enum Clear {
    All,
    /// One mark: a step by its number first, else a mark by its id.
    One(u32),
    /// Every mark of a kind (`clear arrows`).
    Kind(Kind),
    /// One mark by its id only, never a step number (`clear id=7`; Live's
    /// move-last / resize-last).
    Id(u32),
}

/// One parsed draw line.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapeCmd {
    pub kind: Kind,
    pub at: Option<Target>,
    /// `arrow A -> B`: the start.
    pub from: Option<Target>,
    /// `step N`.
    pub n: Option<u32>,
    /// Quoted texts (label, title, body), at most two.
    pub text: Vec<String>,
    /// Claude `ink`: frame pixels.
    pub points: Vec<(i64, i64)>,
    /// `path 1 2 3`.
    pub steps: Vec<u32>,
    pub bend: Option<f32>,
    pub dim: Option<f32>,
    pub ttl: Option<u32>,
    pub style: Option<Style>,
    /// Live `ink @"x" loop`: a loose loop round the target.
    pub ink_loop: bool,
    /// Frame-pixel rect of a Live target (x, y, w, h), written by Updraft.
    pub rect: Option<[i64; 4]>,
}

impl ShapeCmd {
    fn new(kind: Kind) -> ShapeCmd {
        ShapeCmd {
            kind,
            at: None,
            from: None,
            n: None,
            text: Vec::new(),
            points: Vec::new(),
            steps: Vec::new(),
            bend: None,
            dim: None,
            ttl: None,
            style: None,
            ink_loop: false,
            rect: None,
        }
    }

    pub fn title(&self) -> &str {
        self.text.first().map_or("", String::as_str)
    }

    pub fn body(&self) -> &str {
        self.text.get(1).map_or("", String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawCmd {
    Shape(Box<ShapeCmd>),
    Clear(Clear),
}

pub const MAX_TEXT: usize = 120;
pub const MAX_INK_POINTS: usize = 64;
pub const MAX_STEP: u32 = 99;
pub const MAX_TTL: u32 = 600;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Int(i64),
    Num(f64),
    Quoted(String),
    El(u32),
    Desc(String),
    Ref(String),
    To,
    Opt(String, String),
}

fn close_of(c: char) -> Option<char> {
    match c {
        '"' => Some('"'),
        '\u{201C}' => Some('\u{201D}'),
        '\'' => Some('\''),
        _ => None,
    }
}

/// A quoted string starting at `s[0]`: (inner text, bytes used). `\"` escapes.
fn quoted(s: &str) -> Option<(String, usize)> {
    let open = s.chars().next()?;
    let close = close_of(open)?;
    let mut out = String::new();
    let mut esc = false;
    for (i, c) in s.char_indices().skip(1) {
        if esc {
            out.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == close {
            return Some((out, i + c.len_utf8()));
        } else {
            out.push(c);
        }
    }
    None
}

fn tokens(s: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        let c = rest.chars().next().unwrap_or(' ');
        if close_of(c).is_some() {
            let (q, used) = quoted(rest).ok_or("a quote is not closed")?;
            out.push(Tok::Quoted(q.trim().to_string()));
            rest = rest[used..].trim_start();
            continue;
        }
        if let Some(r) = rest.strip_prefix('@') {
            if let Some((q, used)) = quoted(r) {
                out.push(Tok::Desc(q.trim().to_string()));
                rest = r[used..].trim_start();
                continue;
            }
            let word: String = r.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            if word.len() > 1 && word.starts_with('t') && word[1..].chars().all(|c| c.is_ascii_digit()) {
                out.push(Tok::Ref(word.clone()));
                rest = r[word.len()..].trim_start();
                continue;
            }
            return Err("@ needs \"a description\" or a find ref like @t1".into());
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let w = &rest[..end];
        rest = rest[end..].trim_start();
        if w == "->" || w == "\u{2192}" {
            out.push(Tok::To);
        } else if let Some(d) = w.strip_prefix('#') {
            let n: u32 = d.parse().map_err(|_| format!("{w:?} is not an element number"))?;
            out.push(Tok::El(n));
        } else if let Ok(i) = w.parse::<i64>() {
            out.push(Tok::Int(i));
        } else if let Ok(f) = w.parse::<f64>() {
            out.push(Tok::Num(f));
        } else if let Some((k, v)) = w.split_once('=') {
            out.push(Tok::Opt(k.to_ascii_lowercase(), v.to_string()));
        } else {
            out.push(Tok::Word(w.to_ascii_lowercase()));
        }
    }
    Ok(out)
}

/// The draw verb a line starts with (lower case as written; Claude's lines
/// are lower case, so "Step 1: ..." prose is never a draw line).
fn verb(line: &str) -> Option<(&str, &str)> {
    let l = line.trim();
    let l = l.strip_prefix("- ").unwrap_or(l).trim_start();
    let end = l.find(char::is_whitespace).unwrap_or(l.len());
    let v = &l[..end];
    let ok = matches!(
        v,
        "arrow" | "circle" | "ellipse" | "highlight" | "underline" | "spotlight" | "callout" | "step" | "ink" | "label" | "path" | "card" | "clear"
    );
    ok.then(|| (v, &l[end..]))
}

fn take_target(toks: &[Tok], i: &mut usize) -> Option<Target> {
    match (toks.get(*i), toks.get(*i + 1)) {
        (Some(Tok::El(n)), _) => {
            *i += 1;
            Some(Target::El(*n))
        }
        (Some(Tok::Desc(d)), _) => {
            *i += 1;
            Some(Target::Desc(d.clone()))
        }
        (Some(Tok::Ref(r)), _) => {
            *i += 1;
            Some(Target::Ref(r.clone()))
        }
        (Some(Tok::Int(x)), Some(Tok::Int(y))) => {
            *i += 2;
            Some(Target::Px(*x, *y))
        }
        _ => None,
    }
}

fn clip(s: &str) -> String {
    clip_n(s, MAX_TEXT)
}

fn clip_n(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    t.trim().to_string()
}

/// `parse(line)`: None when the line is not a draw line; Some(Err) when it
/// is one but malformed (the reason goes back to the model).
pub fn parse(line: &str) -> Option<Result<DrawCmd, String>> {
    let (v, rest) = verb(line)?;
    Some(parse_verb(v, rest))
}

fn parse_verb(v: &str, rest: &str) -> Result<DrawCmd, String> {
    let toks = tokens(rest)?;
    if v == "clear" {
        return match toks.as_slice() {
            [] => Ok(DrawCmd::Clear(Clear::All)),
            [Tok::Int(n)] if *n >= 0 => Ok(DrawCmd::Clear(Clear::One(*n as u32))),
            [Tok::Word(w)] if w == "all" => Ok(DrawCmd::Clear(Clear::All)),
            [Tok::Opt(k, v)] if k == "id" => v
                .parse::<u32>()
                .map(|n| DrawCmd::Clear(Clear::Id(n)))
                .map_err(|_| "clear id= needs a number".to_string()),
            [Tok::Word(w)] => Kind::from_word(w)
                .map(|k| DrawCmd::Clear(Clear::Kind(k)))
                .ok_or_else(|| format!("clear what? {w:?} is not a mark kind")),
            _ => Err("clear takes nothing, a number or a kind (clear arrows)".into()),
        };
    }
    let kind = Kind::from_word(v).ok_or("not a draw verb")?;
    let mut c = ShapeCmd::new(kind);
    let mut i = 0;
    match kind {
        Kind::Step => {
            match toks.first() {
                Some(Tok::Int(n)) if (1..=MAX_STEP as i64).contains(n) => c.n = Some(*n as u32),
                _ => return Err(format!("step needs its number first (1-{MAX_STEP}): step 2 #6 \"Add a line\"")),
            }
            i = 1;
            c.at = take_target(&toks, &mut i);
        }
        Kind::Path => {
            while let Some(Tok::Int(n)) = toks.get(i) {
                if !(1..=MAX_STEP as i64).contains(n) {
                    return Err(format!("path: step {n} is out of range"));
                }
                c.steps.push(*n as u32);
                i += 1;
            }
            if c.steps.len() < 2 {
                return Err("path needs two step numbers or more: path 1 2 3".into());
            }
        }
        Kind::Ink => {
            let mut nums = Vec::new();
            while let Some(Tok::Int(n)) = toks.get(i) {
                nums.push(*n);
                i += 1;
            }
            if nums.is_empty() {
                c.at = take_target(&toks, &mut i);
                if c.at.is_none() {
                    return Err("ink needs points (x y x y x y ...) or a target and loop".into());
                }
            } else {
                if nums.len() % 2 != 0 {
                    return Err("ink needs x y pairs".into());
                }
                let pts: Vec<(i64, i64)> = nums.chunks(2).map(|p| (p[0], p[1])).collect();
                if pts.len() < 3 {
                    return Err("ink needs at least 3 points".into());
                }
                if pts.len() > MAX_INK_POINTS {
                    return Err(format!("ink takes at most {MAX_INK_POINTS} points"));
                }
                c.points = pts;
            }
        }
        _ => {
            c.at = take_target(&toks, &mut i);
            if kind == Kind::Arrow && matches!(toks.get(i), Some(Tok::To)) {
                i += 1;
                c.from = c.at.take();
                c.at = take_target(&toks, &mut i);
                if c.from.is_none() {
                    return Err("arrow A -> B needs a start".into());
                }
            }
        }
    }
    if kind != Kind::Path && kind != Kind::Ink && kind != Kind::Card && c.at.is_none() {
        return Err(format!("{} needs a target (#N, x y, or @\"description\")", kind.word()));
    }
    for t in &toks[i..] {
        match t {
            Tok::Quoted(q) if c.text.len() < 2 && !q.is_empty() => {
                c.text.push(if kind == Kind::Card { clip_n(q, crate::cards::MAX_TEXT) } else { clip(q) })
            }
            Tok::Quoted(_) => {}
            Tok::Word(w) if w == "marker" => c.style = Some(Style::Marker),
            Tok::Word(w) if w == "clean" => c.style = Some(Style::Clean),
            Tok::Word(w) if w == "loop" && kind == Kind::Ink => c.ink_loop = true,
            Tok::Opt(k, val) => match k.as_str() {
                "bend" => {
                    let b: f32 = val.parse().map_err(|_| format!("bend={val} is not a number"))?;
                    c.bend = Some(b.clamp(-0.5, 0.5));
                }
                "dim" => {
                    let d: f32 = val.parse().map_err(|_| format!("dim={val} is not a number"))?;
                    c.dim = Some(d.clamp(0.40, 0.55));
                }
                "ttl" => {
                    let s: u32 = val.parse().map_err(|_| format!("ttl={val} is not whole seconds"))?;
                    c.ttl = Some(s.clamp(1, MAX_TTL));
                }
                "rect" => {
                    let v: Vec<i64> = val.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                    if v.len() != 4 || v[2] < 0 || v[3] < 0 {
                        return Err(format!("rect={val} needs x,y,w,h"));
                    }
                    c.rect = Some([v[0], v[1], v[2], v[3]]);
                }
                _ => return Err(format!("unknown option {k}=")),
            },
            Tok::To => return Err("-> only goes in an arrow".into()),
            other => return Err(format!("unexpected {}", describe(other))),
        }
    }
    if kind == Kind::Ink && c.at.is_some() && !c.ink_loop {
        return Err("ink on a target needs loop: ink @\"name\" loop".into());
    }
    if kind == Kind::Callout && c.text.is_empty() {
        return Err("callout needs a title: callout #12 \"title\" [\"body\"]".into());
    }
    if kind == Kind::Card && (c.text.is_empty() || c.at.is_some()) {
        return Err("card takes its text only (it goes beside the window): card \"Leah \u{00B7} Oregon hike\" \"Reply about the dates\"".into());
    }
    if kind == Kind::Label && c.text.is_empty() {
        return Err("label needs its text: label #8 \"Due in 30 days\"".into());
    }
    Ok(DrawCmd::Shape(Box::new(c)))
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Word(w) => format!("word {w:?}"),
        Tok::Int(i) => format!("number {i}"),
        Tok::Num(f) => format!("number {f}"),
        Tok::Quoted(q) => format!("text {q:?}"),
        Tok::El(n) => format!("#{n}"),
        Tok::Desc(d) => format!("@{d:?}"),
        Tok::Ref(r) => format!("@{r}"),
        Tok::To => "->".into(),
        Tok::Opt(k, v) => format!("{k}={v}"),
    }
}

fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn target_text(t: &Target) -> String {
    match t {
        Target::El(n) => format!("#{n}"),
        Target::Px(x, y) => format!("{x} {y}"),
        Target::Desc(d) => format!("@{}", q(d)),
        Target::Ref(r) => format!("@{r}"),
    }
}

/// The line again, in the parser's own syntax (`parse(format(c)) == c`).
pub fn format(cmd: &DrawCmd) -> String {
    let c = match cmd {
        DrawCmd::Clear(Clear::All) => return "clear".into(),
        DrawCmd::Clear(Clear::One(n)) => return format!("clear {n}"),
        DrawCmd::Clear(Clear::Kind(k)) => return format!("clear {}s", k.word()),
        DrawCmd::Clear(Clear::Id(n)) => return format!("clear id={n}"),
        DrawCmd::Shape(c) => c,
    };
    let mut out = vec![c.kind.word().to_string()];
    if let Some(n) = c.n {
        out.push(n.to_string());
    }
    for s in &c.steps {
        out.push(s.to_string());
    }
    for (x, y) in &c.points {
        out.push(format!("{x} {y}"));
    }
    if let Some(f) = &c.from {
        out.push(target_text(f));
        out.push("->".into());
    }
    if let Some(t) = &c.at {
        out.push(target_text(t));
    }
    for t in &c.text {
        out.push(q(t));
    }
    if c.ink_loop {
        out.push("loop".into());
    }
    if let Some(b) = c.bend {
        out.push(format!("bend={b}"));
    }
    if let Some(d) = c.dim {
        out.push(format!("dim={d}"));
    }
    if let Some(t) = c.ttl {
        out.push(format!("ttl={t}"));
    }
    match c.style {
        Some(Style::Marker) => out.push("marker".into()),
        Some(Style::Clean) => out.push("clean".into()),
        None => {}
    }
    if let Some([x, y, w, h]) = c.rect {
        out.push(format!("rect={x},{y},{w},{h}"));
    }
    out.join(" ")
}

// ------------------------------------------------------------------ resolved

/// Where a mark sits, in screen pixels, pinned to a window.
#[derive(Debug, Clone, PartialEq)]
pub struct Anchor {
    /// Screen pixels (x, y, w, h). A bare point has w = h = 0.
    pub rect: [f64; 4],
    /// The top-level window it is pinned to (0: none, the desktop).
    pub hwnd: isize,
    /// That window's rect when the mark was made (screen px, x y w h).
    pub win: [f64; 4],
    /// The element's selector (role, automation id, name) for re-finding it.
    pub sel: Option<(String, String, String)>,
}

impl Anchor {
    pub fn point(x: f64, y: f64, hwnd: isize, win: [f64; 4]) -> Anchor {
        Anchor {
            rect: [x, y, 0.0, 0.0],
            hwnd,
            win,
            sel: None,
        }
    }

    pub fn centre(&self) -> (f64, f64) {
        (self.rect[0] + self.rect[2] / 2.0, self.rect[1] + self.rect[3] / 2.0)
    }

    /// A real element box (not a bare point).
    pub fn boxed(&self) -> bool {
        self.rect[2] > 0.0 && self.rect[3] > 0.0
    }
}

/// A resolved shape for the overlay.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Arrow { from: Option<Anchor>, to: Anchor, bend: Option<f32>, text: String },
    Circle { at: Anchor, text: String },
    Highlight { at: Anchor, text: String },
    Underline { at: Anchor },
    Spotlight { at: Anchor, title: String, body: String, dim: f32 },
    Callout { at: Anchor, title: String, body: String },
    Step { at: Anchor, n: u32, label: String },
    /// Screen pixels; `at` is the window it follows (the rect unused).
    Ink { points: Vec<(f64, f64)>, at: Anchor },
    /// `ink @"x" loop`: a loose loop round the target.
    InkLoop { at: Anchor },
    Label { at: Anchor, text: String },
    Path { steps: Vec<u32> },
    /// An answer card: `at` is the window it sits beside (its rect is the window's).
    Card { at: Anchor, title: String, body: String },
}

impl Shape {
    pub fn kind(&self) -> Kind {
        match self {
            Shape::Arrow { .. } => Kind::Arrow,
            Shape::Circle { .. } => Kind::Circle,
            Shape::Highlight { .. } => Kind::Highlight,
            Shape::Underline { .. } => Kind::Underline,
            Shape::Spotlight { .. } => Kind::Spotlight,
            Shape::Callout { .. } => Kind::Callout,
            Shape::Step { .. } => Kind::Step,
            Shape::Ink { .. } | Shape::InkLoop { .. } => Kind::Ink,
            Shape::Label { .. } => Kind::Label,
            Shape::Path { .. } => Kind::Path,
            Shape::Card { .. } => Kind::Card,
        }
    }

    /// The anchor the mark follows (the target), if any.
    pub fn anchor(&self) -> Option<&Anchor> {
        match self {
            Shape::Arrow { to, .. } => Some(to),
            Shape::Circle { at, .. }
            | Shape::Highlight { at, .. }
            | Shape::Underline { at }
            | Shape::Spotlight { at, .. }
            | Shape::Callout { at, .. }
            | Shape::Step { at, .. }
            | Shape::Ink { at, .. }
            | Shape::InkLoop { at }
            | Shape::Label { at, .. }
            | Shape::Card { at, .. } => Some(at),
            Shape::Path { .. } => None,
        }
    }

    pub fn anchors_mut(&mut self) -> Vec<&mut Anchor> {
        match self {
            Shape::Arrow { from, to, .. } => {
                let mut v = vec![to];
                if let Some(f) = from.as_mut() {
                    v.push(f);
                }
                v
            }
            Shape::Circle { at, .. }
            | Shape::Highlight { at, .. }
            | Shape::Underline { at }
            | Shape::Spotlight { at, .. }
            | Shape::Callout { at, .. }
            | Shape::Step { at, .. }
            | Shape::InkLoop { at }
            | Shape::Label { at, .. }
            | Shape::Card { at, .. } => vec![at],
            Shape::Ink { at, .. } => vec![at],
            Shape::Path { .. } => Vec::new(),
        }
    }
}

/// One draw for the overlay: the shape, its style and its time to live.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawNote {
    /// The mark's id (`clear N` matches a step number first, then this).
    pub id: u32,
    pub shape: Shape,
    pub style: Style,
    /// Seconds; None: the kind's default.
    pub ttl: Option<u32>,
    /// Drawn in Guide (step badges stay until clear or the task ends).
    pub guide: bool,
}

static NEXT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// A new mark id (process-wide, so ids never repeat between tasks).
pub fn next_id() -> u32 {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

/// The id the newest mark got (0 before any).
pub fn last_id() -> u32 {
    NEXT_ID.load(std::sync::atomic::Ordering::SeqCst).saturating_sub(1)
}

/// The default style: clean in Drive (and Dry-run), hand-drawn marker in
/// Guide (the owner, 21 Dec 2026). Config `draw_style` "clean" or "marker"
/// overrides; a line's own `marker` / `clean` wins over both.
pub fn style_for(line: Option<Style>, config: &str, guide: bool) -> Style {
    line.unwrap_or(match config {
        "clean" => Style::Clean,
        "marker" => Style::Marker,
        _ if guide => Style::Marker,
        _ => Style::Clean,
    })
}

/// Words that make a click risky enough for the Drive spotlight while the
/// confirm pill shows (decision 2: send, delete, pay, empty).
pub fn risky_for_spotlight(line: &str, reason: &str) -> bool {
    let t = format!("{line} {reason}").to_lowercase();
    ["send", "delete", "pay", "empty", "remove", "purchase", "transfer", "submit"]
        .iter()
        .any(|w| t.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(line: &str) -> ShapeCmd {
        match parse(line) {
            Some(Ok(DrawCmd::Shape(c))) => *c,
            other => panic!("{line}: {other:?}"),
        }
    }

    fn err(line: &str) -> String {
        match parse(line) {
            Some(Err(e)) => e,
            other => panic!("{line}: expected an error, got {other:?}"),
        }
    }

    #[test]
    fn every_verb_parses_in_the_claude_syntax() {
        let a = shape("arrow #4 \"Run the tests\"");
        assert_eq!((a.kind, a.at.clone(), a.from.clone(), a.title()), (Kind::Arrow, Some(Target::El(4)), None, "Run the tests"));
        let a = shape("arrow #2 -> #4");
        assert_eq!((a.from, a.at), (Some(Target::El(2)), Some(Target::El(4))));
        let a = shape("arrow 120 300 -> #4 bend=0.3");
        assert_eq!((a.from, a.at, a.bend), (Some(Target::Px(120, 300)), Some(Target::El(4)), Some(0.3)));
        assert_eq!(shape("circle #7").at, Some(Target::El(7)));
        assert_eq!(shape("ellipse #7 \"this\"").kind, Kind::Circle);
        assert_eq!(shape("highlight #9 \"the totals\"").title(), "the totals");
        assert_eq!(shape("underline #3").kind, Kind::Underline);
        let s = shape("spotlight #5 \"Open this list\" \"Pick your headphones\" dim=0.48");
        assert_eq!((s.title(), s.body(), s.dim), ("Open this list", "Pick your headphones", Some(0.48)));
        assert_eq!(shape("callout #12 \"title\" \"body\"").body(), "body");
        let st = shape("step 2 #6 \"Add a line\"");
        assert_eq!((st.n, st.at.clone(), st.title()), (Some(2), Some(Target::El(6)), "Add a line"));
        let ink = shape("ink 100 200 140 180 190 210");
        assert_eq!(ink.points, vec![(100, 200), (140, 180), (190, 210)]);
        assert_eq!(shape("label #8 \"Due in 30 days\"").title(), "Due in 30 days");
        assert_eq!(shape("label 400 120 \"text\"").at, Some(Target::Px(400, 120)));
        assert_eq!(shape("path 1 2 3").steps, vec![1, 2, 3]);
        assert_eq!(shape("circle #7 marker").style, Some(Style::Marker));
        assert_eq!(shape("circle #7 ttl=20").ttl, Some(20));
    }

    #[test]
    fn every_verb_parses_in_the_live_syntax() {
        assert_eq!(
            shape("arrow @\"Run button\" \"Run the tests\"").at,
            Some(Target::Desc("Run button".into()))
        );
        let a = shape("arrow @\"Month list\" -> @\"Export button\" bend=0.3");
        assert_eq!(a.from, Some(Target::Desc("Month list".into())));
        assert_eq!(a.at, Some(Target::Desc("Export button".into())));
        assert_eq!(shape("circle @\"draw.rs in the file list\"").kind, Kind::Circle);
        assert_eq!(shape("highlight @'the totals'").at, Some(Target::Desc("the totals".into())));
        assert_eq!(shape("underline @t3").at, Some(Target::Ref("t3".into())));
        let s = shape("spotlight @\"output device list\" \"Open this list\" \"Pick your headphones\"");
        assert_eq!(s.text.len(), 2);
        assert_eq!(shape("callout @\"test result\" \"All 214 tests pass\"").title(), "All 214 tests pass");
        assert_eq!(shape("step 2 @\"Add line\" \"Add a line\"").n, Some(2));
        let l = shape("ink @\"draw_arrow\" loop");
        assert!(l.ink_loop && l.points.is_empty());
        assert_eq!(shape("label @\"date field\" \"Due in 30 days\"").title(), "Due in 30 days");
        assert_eq!(shape("- circle @t1").at, Some(Target::Ref("t1".into())));
    }

    #[test]
    fn clear_takes_all_one_or_a_kind() {
        assert_eq!(parse("clear"), Some(Ok(DrawCmd::Clear(Clear::All))));
        assert_eq!(parse("clear 3"), Some(Ok(DrawCmd::Clear(Clear::One(3)))));
        assert_eq!(parse("clear id=7"), Some(Ok(DrawCmd::Clear(Clear::Id(7)))));
        assert_eq!(format(&DrawCmd::Clear(Clear::Id(7))), "clear id=7");
        assert_eq!(parse("clear arrows"), Some(Ok(DrawCmd::Clear(Clear::Kind(Kind::Arrow)))));
        assert_eq!(parse("clear steps"), Some(Ok(DrawCmd::Clear(Clear::Kind(Kind::Step)))));
        assert!(err("clear the screen").contains("clear"));
    }

    #[test]
    fn malformed_lines_say_why_and_prose_is_not_a_draw_line() {
        assert!(err("circle").contains("needs a target"));
        assert!(err("step #6 \"x\"").contains("number first"));
        assert!(err("step 200 #6").contains("number first"));
        assert!(err("ink 1 2 3 4").contains("at least 3"));
        assert!(err("ink 1 2 3").contains("pairs"));
        assert!(err(&format!("ink {}", "1 2 ".repeat(65))).contains("at most"));
        assert!(err("path 1").contains("two step numbers"));
        assert!(err("callout #3").contains("title"));
        assert!(err("label #3").contains("text"));
        assert!(err("circle @x").contains("@"));
        assert!(err("circle #2 wobble=3").contains("unknown option"));
        assert!(err("ink @\"x\"").contains("loop"));
        assert!(err("circle #2 \"a").contains("quote"));
        assert_eq!(parse("Step 1: open the menu"), None, "capitalised prose is not a line");
        assert_eq!(parse("click #3"), None);
        assert_eq!(parse("point #3 \"x\""), None, "point stays with the shared parser");
        assert_eq!(parse("say \"circle #3\""), None);
    }

    #[test]
    fn options_are_clamped() {
        assert_eq!(shape("arrow #1 bend=2").bend, Some(0.5));
        assert_eq!(shape("spotlight #1 dim=0.9").dim, Some(0.55));
        assert_eq!(shape("spotlight #1 dim=0.1").dim, Some(0.40));
        assert_eq!(shape("circle #1 ttl=99999").ttl, Some(MAX_TTL));
        assert_eq!(shape("circle 10 20 rect=1,2,30,40").rect, Some([1, 2, 30, 40]));
    }

    #[test]
    fn lines_round_trip() {
        for l in [
            "arrow #2 -> #4 bend=0.3",
            "arrow 120 300 -> #4 \"go\"",
            "circle #7 \"a \\\"b\\\"\" marker",
            "spotlight #5 \"t\" \"b\" dim=0.48 ttl=20",
            "step 2 #6 \"Add a line\"",
            "ink 100 200 140 180 190 210",
            "ink @\"x\" loop",
            "path 1 2 3",
            "label 400 120 \"text\" rect=390,110,20,20",
            "clear",
            "clear 3",
            "clear arrows",
        ] {
            let c = parse(l).unwrap().unwrap();
            let f = format(&c);
            assert_eq!(parse(&f).unwrap().unwrap(), c, "{l} -> {f}");
        }
    }

    #[test]
    fn style_defaults_follow_the_mode() {
        assert_eq!(style_for(None, "", false), Style::Clean);
        assert_eq!(style_for(None, "", true), Style::Marker);
        assert_eq!(style_for(None, "clean", true), Style::Clean);
        assert_eq!(style_for(None, "marker", false), Style::Marker);
        assert_eq!(style_for(Some(Style::Clean), "marker", true), Style::Clean);
    }

    #[test]
    fn risky_clicks_get_the_spotlight() {
        assert!(risky_for_spotlight("click #14 \"Send\"", "the button says Send"));
        assert!(risky_for_spotlight("sys empty_recycle_bin", ""));
        assert!(risky_for_spotlight("click #3", "the button says Pay now"));
        assert!(!risky_for_spotlight("click #3", "a new window may open"));
    }
}

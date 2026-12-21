//! Office superpowers (Skydive brain, phase 1): Excel, Word and Outlook
//! through their own COM objects, driven by fixed PowerShell scripts.
//! Claude writes `office APP OP ...` lines; Updraft checks the rules of
//! docs/SKYDIVE-LAUNCH-VIDEO.md "Scope decision" before any script runs:
//! - the user's request must name the app or its item ("in Excel", "this
//!   sheet", "the email"): never as a side effect of another job;
//! - Outlook makes drafts: `reply` opens a draft (not saved, not sent);
//!   `send` waits for the user's trigger (the confirm pill);
//! - `save` (overwrites the open file) and `send` ask first; `copy` saves a
//!   copy under a new name (never over a file) and works on it from then on.
//!
//! Every script is a fixed text from this file; the model's values reach it
//! only as JSON on stdin (non-ASCII escaped), never inside the script.
//! The content read (cells, document text, the email) goes to Claude only:
//! the run log keeps the outcome's length, never the content.

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum App {
    Excel,
    Word,
    Outlook,
}

impl App {
    pub fn word(self) -> &'static str {
        match self {
            App::Excel => "excel",
            App::Word => "word",
            App::Outlook => "outlook",
        }
    }
    fn from_word(w: &str) -> Option<App> {
        match w {
            "excel" => Some(App::Excel),
            "word" => Some(App::Word),
            "outlook" | "mail" => Some(App::Outlook),
            _ => None,
        }
    }
    fn prog_id(self) -> &'static str {
        match self {
            App::Excel => "Excel.Application",
            App::Word => "Word.Application",
            App::Outlook => "Outlook.Application",
        }
    }
}

/// Excel formats `format RANGE STYLE` knows.
pub const FORMATS: &[&str] = &["bold", "italic", "money", "percent", "date", "autofit", "wrap"];

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Excel: the used range or the selection; Word: the document; Outlook: the open or selected email.
    Read { selection: bool },
    ExcelWrite { cell: String, value: String },
    ExcelFormula { cell: String, formula: String },
    ExcelSort { range: String, key: String, desc: bool },
    ExcelFormat { range: String, style: String },
    ExcelTotal,
    ExcelTable,
    WordInsert { text: String },
    WordBold { text: String },
    WordHeading { level: u8, text: String },
    WordTable { rows: u32, cols: u32 },
    OutlookReply { text: String, all: bool },
    OutlookAttach { path: String },
    OutlookSend,
    /// Save over the open file (asks first).
    Save,
    /// Save a copy under a new name and work on it.
    Copy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OfficeCmd {
    pub app: App,
    pub op: Op,
}

impl OfficeCmd {
    pub fn describe(&self) -> String {
        let a = match self.app {
            App::Excel => "Excel",
            App::Word => "Word",
            App::Outlook => "Outlook",
        };
        let what = match &self.op {
            Op::Read { selection: true } => "read the selection".to_string(),
            Op::Read { .. } => match self.app {
                App::Excel => "read the sheet".into(),
                App::Word => "read the document".into(),
                App::Outlook => "read the email".into(),
            },
            Op::ExcelWrite { cell, .. } => format!("write {cell}"),
            Op::ExcelFormula { cell, .. } => format!("formula in {cell}"),
            Op::ExcelSort { range, key, desc } => format!("sort {range} by {key}{}", if *desc { " (descending)" } else { "" }),
            Op::ExcelFormat { range, style } => format!("format {range} {style}"),
            Op::ExcelTotal => "add a total row".into(),
            Op::ExcelTable => "make a table".into(),
            Op::WordInsert { .. } => "insert text".into(),
            Op::WordBold { text } => format!("bold \u{201C}{}\u{201D}", clip(text, 30)),
            Op::WordHeading { level, .. } => format!("heading {level}"),
            Op::WordTable { rows, cols } => format!("table {rows}x{cols}"),
            Op::OutlookReply { all, .. } => if *all { "draft a reply to all".into() } else { "draft a reply".into() },
            Op::OutlookAttach { path } => format!("attach {}", path.rsplit(['\\', '/']).next().unwrap_or(path)),
            Op::OutlookSend => "send the open email".into(),
            Op::Save => "save (overwrite the open file)".into(),
            Op::Copy => "work on a copy".into(),
        };
        format!("{a}: {what}")
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n - 1).collect::<String>() + "\u{2026}"
    } else {
        s.to_string()
    }
}

/// Tokens: words and "quoted strings" (`\"` escapes).
fn tokens(s: &str) -> Result<Vec<(bool, String)>, String> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' || c == '\u{201C}' {
            chars.next();
            let mut q = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                match c {
                    // An escape only before ", \\ or n: a Windows path keeps its backslashes.
                    '\\' => match chars.peek().copied() {
                        Some('"') | Some('\\') => q.push(chars.next().unwrap_or('\\')),
                        Some('n') => {
                            chars.next();
                            q.push('\n');
                        }
                        _ => q.push('\\'),
                    },
                    '"' | '\u{201D}' => {
                        closed = true;
                        break;
                    }
                    _ => q.push(c),
                }
            }
            if !closed {
                return Err("a quote is not closed".into());
            }
            out.push((true, q));
        } else {
            let mut w = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                w.push(c);
                chars.next();
            }
            out.push((false, w));
        }
    }
    Ok(out)
}

fn is_cell(s: &str) -> bool {
    let s = s.replace('$', "");
    let letters = s.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    let digits = s[letters..].chars().take_while(|c| c.is_ascii_digit()).count();
    (1..=3).contains(&letters) && (1..=7).contains(&digits) && letters + digits == s.len()
}

fn is_range(s: &str) -> bool {
    match s.split_once(':') {
        Some((a, b)) => is_cell(a) && is_cell(b),
        None => is_cell(s),
    }
}

fn is_column(s: &str) -> bool {
    (1..=3).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphabetic())
}

/// The key cell for a sort: column `col` in the range's first row.
pub fn sort_key(range: &str, col: &str) -> Option<String> {
    if is_cell(col) {
        return Some(col.to_ascii_uppercase());
    }
    if !is_column(col) {
        return None;
    }
    let first = range.split(':').next()?.replace('$', "");
    let row: String = first.chars().skip_while(|c| c.is_ascii_alphabetic()).collect();
    Some(format!("{}{row}", col.to_ascii_uppercase()))
}

/// Longest text one line may carry.
pub const MAX_TEXT: usize = 4000;

/// `office APP OP ...`. None: not an office line.
pub fn parse(line: &str) -> Option<Result<OfficeCmd, String>> {
    let l = line.trim();
    let l = l.strip_prefix("- ").unwrap_or(l).trim_start();
    let rest = l.strip_prefix("office ")?;
    Some(parse_rest(rest))
}

fn parse_rest(rest: &str) -> Result<OfficeCmd, String> {
    let t = tokens(rest)?;
    let word = |i: usize| t.get(i).filter(|(q, _)| !q).map(|(_, w)| w.to_ascii_lowercase());
    let quoted = |i: usize| t.get(i).filter(|(q, _)| *q).map(|(_, w)| w.clone());
    let app = word(0)
        .and_then(|w| App::from_word(&w))
        .ok_or("office needs an app: office excel|word|outlook OP")?;
    let op_word = word(1).ok_or("office needs an operation")?;
    let text_at = |i: usize| -> Result<String, String> {
        let s = quoted(i).ok_or_else(|| format!("{op_word} needs its text in quotes"))?;
        if s.chars().count() > MAX_TEXT {
            return Err(format!("text longer than {MAX_TEXT} characters"));
        }
        Ok(s)
    };
    let op = match (app, op_word.as_str()) {
        (_, "read") => Op::Read { selection: word(2).as_deref() == Some("selection") },
        (_, "save") => Op::Save,
        (App::Excel | App::Word, "copy") => Op::Copy,
        (App::Excel, "write") => {
            let cell = word(2).filter(|c| is_cell(c)).ok_or("write needs a cell: office excel write B2 \"text\"")?;
            Op::ExcelWrite { cell: cell.to_ascii_uppercase(), value: text_at(3)? }
        }
        (App::Excel, "formula") => {
            let cell = word(2).filter(|c| is_cell(c)).ok_or("formula needs a cell: office excel formula B9 \"=SUM(B2:B8)\"")?;
            let f = text_at(3)?;
            if !f.starts_with('=') {
                return Err("a formula starts with =".into());
            }
            Op::ExcelFormula { cell: cell.to_ascii_uppercase(), formula: f }
        }
        (App::Excel, "sort") => {
            let range = word(2).filter(|r| is_range(r)).ok_or("sort needs a range: office excel sort A1:D20 by C [desc]")?;
            if word(3).as_deref() != Some("by") {
                return Err("sort needs by COLUMN: office excel sort A1:D20 by C [desc]".into());
            }
            let col = word(4).ok_or("sort needs a column after by")?;
            let key = sort_key(&range, &col).ok_or("sort by a column letter (C) or a cell (C1)")?;
            Op::ExcelSort { range: range.to_ascii_uppercase(), key, desc: word(5).as_deref() == Some("desc") }
        }
        (App::Excel, "format") => {
            let range = word(2).filter(|r| is_range(r)).ok_or("format needs a range: office excel format A1:D1 bold")?;
            let style = word(3).filter(|s| FORMATS.contains(&s.as_str())).ok_or(format!("format style: {}", FORMATS.join(", ")))?;
            Op::ExcelFormat { range: range.to_ascii_uppercase(), style }
        }
        (App::Excel, "total") => Op::ExcelTotal,
        (App::Excel, "table") => Op::ExcelTable,
        (App::Word, "insert") => Op::WordInsert { text: text_at(2)? },
        (App::Word, "bold") => Op::WordBold { text: text_at(2)? },
        (App::Word, "heading") => {
            let level = word(2).and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=3).contains(n)).ok_or("heading 1, 2 or 3")?;
            Op::WordHeading { level, text: text_at(3)? }
        }
        (App::Word, "table") => {
            let n = |i: usize| word(i).and_then(|x| x.parse::<u32>().ok()).filter(|x| (1..=50).contains(x));
            match (n(2), n(3)) {
                (Some(rows), Some(cols)) if cols <= 20 => Op::WordTable { rows, cols },
                _ => return Err("table ROWS COLS (up to 50 x 20)".into()),
            }
        }
        (App::Outlook, "reply") => Op::OutlookReply { text: text_at(2)?, all: false },
        (App::Outlook, "replyall" | "reply_all") => Op::OutlookReply { text: text_at(2)?, all: true },
        (App::Outlook, "attach") => {
            // A path never holds a line break: "\n" in it was a folder name (C:\notes).
            let p = text_at(2)?.replace('\n', "\\n");
            let abs = p.len() > 3 && (p.as_bytes()[1] == b':' || p.starts_with("\\\\"));
            if !abs {
                return Err("attach needs a full file path".into());
            }
            Op::OutlookAttach { path: p }
        }
        (App::Outlook, "send") => Op::OutlookSend,
        (a, o) => return Err(format!("{} has no operation {o:?}", a.word())),
    };
    Ok(OfficeCmd { app, op })
}

/// Words that name each app or its item in the user's own request.
fn naming_words(app: App) -> &'static [&'static str] {
    match app {
        App::Excel => &["excel", "spreadsheet", "sheet", "workbook", "xlsx", "xls", "csv", "cell", "cells", "column", "columns"],
        App::Word => &["word", "document", "docx", "doc", "letter", "memo"],
        App::Outlook => &["outlook", "email", "emails", "e-mail", "mail", "inbox", "reply", "draft", "message", "attach", "attachment"],
    }
}

/// Rule 1: the request names the app or its item. Driven only then.
pub fn named(request: &str, app: App) -> bool {
    let w: Vec<String> = request
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    naming_words(app).iter().any(|n| w.iter().any(|x| x == n))
}

/// Rule 2: what waits for the user's trigger (the confirm pill).
pub fn confirm_reason(cmd: &OfficeCmd) -> Option<String> {
    match (&cmd.app, &cmd.op) {
        (App::Outlook, Op::OutlookSend) => Some("send this email: it goes out and cannot be called back".into()),
        (_, Op::Save) => Some("save over the open file (the old version is replaced)".into()),
        _ => None,
    }
}

/// Rule 3: content of Outlook and Excel stays away from Gemini's video
/// (the user can allow it in the tray). Some(why) pauses Live's frames.
pub fn live_pause(exe: &str, allow: bool) -> Option<String> {
    if allow {
        return None;
    }
    let stem = crate::memory::exe_stem(exe);
    match stem.as_str() {
        "outlook" | "olk" | "hxoutlook" if cfg!(feature = "claude") => {
            Some("Outlook is in front (its content goes to Claude, not Gemini)".into())
        }
        "excel" if cfg!(feature = "claude") => Some("Excel is in front (its content goes to Claude, not Gemini)".into()),
        "outlook" | "olk" | "hxoutlook" => Some("Outlook is in front (kept private from Gemini; the tray can allow it)".into()),
        "excel" => Some("Excel is in front (kept private from Gemini; the tray can allow it)".into()),
        _ => None,
    }
}

/// The JSON the script reads on stdin.
pub fn args(cmd: &OfficeCmd) -> Value {
    match &cmd.op {
        Op::Read { selection } => json!({"selection": selection}),
        Op::ExcelWrite { cell, value } => json!({"cell": cell, "value": value}),
        Op::ExcelFormula { cell, formula } => json!({"cell": cell, "formula": formula}),
        Op::ExcelSort { range, key, desc } => json!({"range": range, "key": key, "desc": desc}),
        Op::ExcelFormat { range, style } => json!({"range": range, "style": style}),
        Op::WordInsert { text } | Op::WordBold { text } => json!({"text": text}),
        Op::WordHeading { level, text } => json!({"level": level, "text": text}),
        Op::WordTable { rows, cols } => json!({"rows": rows, "cols": cols}),
        Op::OutlookReply { text, all } => json!({"text": text, "all": all}),
        Op::OutlookAttach { path } => json!({"path": path}),
        Op::ExcelTotal | Op::ExcelTable | Op::OutlookSend | Op::Save | Op::Copy => json!({}),
    }
}

/// JSON with every non-ASCII character escaped, so the console code page
/// cannot change it on the way in.
pub fn ascii_json(v: &Value) -> String {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out += &format!("\\u{u:04x}");
            }
        }
    }
    out
}

const EXCEL_READ: &str = r#"
$ws = $app.ActiveSheet
if (-not $ws) { throw 'no workbook is open in Excel' }
# Assigned in each branch: an `if` expression would unroll the Range into cells.
if ($in.selection) { $rg = $app.Selection } else { $rg = $ws.UsedRange }
$rows = [Math]::Min([int]$rg.Rows.Count, 200); $cols = [Math]::Min([int]$rg.Columns.Count, 30)
$sub = $rg.Resize($rows, $cols)
$v = $sub.Value2
$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('Sheet ' + $ws.Name + ', range ' + $rg.Address($false, $false) + ' (' + $rg.Rows.Count + ' rows x ' + $rg.Columns.Count + ' columns; first ' + $rows + ' x ' + $cols + ' shown, tab separated)')
if ($rows -eq 1 -and $cols -eq 1) { [void]$sb.AppendLine([string]$v) } else {
  for ($i = 1; $i -le $rows; $i++) {
    $line = for ($j = 1; $j -le $cols; $j++) { [string]$v[$i, $j] }
    [void]$sb.AppendLine(($line -join "`t"))
    if ($sb.Length -gt 8000) { [void]$sb.AppendLine('(cut at 8000 characters)'); break }
  }
}
$r = $sb.ToString()
"#;

const EXCEL_WRITE: &str = r#"
$ws = $app.ActiveSheet
$d = 0.0
if ([double]::TryParse([string]$in.value, [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$d)) { $ws.Range($in.cell).Value2 = $d } else { $ws.Range($in.cell).Value2 = [string]$in.value }
$r = 'wrote ' + $in.cell + ': ' + $ws.Range($in.cell).Text
"#;

const EXCEL_FORMULA: &str = r#"
$ws = $app.ActiveSheet
$ws.Range($in.cell).Formula = [string]$in.formula
$r = 'formula in ' + $in.cell + ' shows ' + $ws.Range($in.cell).Text
"#;

const EXCEL_SORT: &str = r#"
$ws = $app.ActiveSheet
$rg = $ws.Range($in.range); $key = $ws.Range($in.key)
$order = if ($in.desc) { 2 } else { 1 }
$m = [Type]::Missing
$null = $rg.Sort($key, $order, $m, $m, 1, $m, 1, 1)
$r = 'sorted ' + $in.range + ' by ' + $in.key + $(if ($in.desc) { ' (descending)' } else { '' }) + ', first row kept as the header'
"#;

const EXCEL_FORMAT: &str = r#"
$ws = $app.ActiveSheet
$rg = $ws.Range($in.range)
switch ($in.style) {
  'bold' { $rg.Font.Bold = $true }
  'italic' { $rg.Font.Italic = $true }
  'money' { $rg.NumberFormat = '#,##0.00' }
  'percent' { $rg.NumberFormat = '0.0%' }
  'date' { $rg.NumberFormat = 'dd-mmm-yyyy' }
  'autofit' { $null = $rg.EntireColumn.AutoFit() }
  'wrap' { $rg.WrapText = $true }
  default { throw ('unknown style ' + $in.style) }
}
$r = 'formatted ' + $in.range + ' ' + $in.style
"#;

const EXCEL_TOTAL: &str = r#"
$ws = $app.ActiveSheet
$ur = $ws.UsedRange
$first = [int]$ur.Row; $last = $first + [int]$ur.Rows.Count - 1; $c0 = [int]$ur.Column; $nc = [int]$ur.Columns.Count
if ($last -le $first) { throw 'the sheet needs a header row and data rows' }
$tr = $last + 1
$ws.Cells.Item($tr, $c0).Value2 = 'Total'
$made = @()
for ($j = 1; $j -lt $nc; $j++) {
  $c = $c0 + $j
  $col = $ws.Range($ws.Cells.Item($first + 1, $c), $ws.Cells.Item($last, $c))
  if ($app.WorksheetFunction.Count($col) -gt 0) {
    $ws.Cells.Item($tr, $c).Formula = '=SUM(' + $col.Address($false, $false) + ')'
    $made += ($ws.Cells.Item($tr, $c).Address($false, $false) + ' = ' + $ws.Cells.Item($tr, $c).Text)
  }
}
$ws.Range($ws.Cells.Item($tr, $c0), $ws.Cells.Item($tr, $c0 + $nc - 1)).Font.Bold = $true
$r = 'total row ' + $tr + ': ' + ($made -join ', ')
"#;

const EXCEL_TABLE: &str = r#"
$ws = $app.ActiveSheet
$lo = $ws.ListObjects.Add(1, $ws.UsedRange, $null, 1)
$r = 'table ' + $lo.Name + ' on ' + $lo.Range.Address($false, $false)
"#;

const EXCEL_SAVE: &str = r#"
$wb = $app.ActiveWorkbook
$wb.Save()
$r = 'saved ' + $wb.Name
"#;

const EXCEL_COPY: &str = r#"
$wb = $app.ActiveWorkbook
if (-not $wb.Path) { throw 'the workbook was never saved, so there is no file to copy; save it first' }
$base = [IO.Path]::GetFileNameWithoutExtension($wb.Name); $ext = [IO.Path]::GetExtension($wb.Name)
$p = Join-Path $wb.Path ($base + ' (copy)' + $ext); $k = 2
while (Test-Path -LiteralPath $p) { $p = Join-Path $wb.Path ($base + ' (copy ' + $k + ')' + $ext); $k++ }
$wb.SaveCopyAs($p)
$null = $app.Workbooks.Open($p)
$r = 'working on a copy now: ' + $p + ' (the original is unchanged)'
"#;

const WORD_READ: &str = r#"
$d = $app.ActiveDocument
# Table cells end in char 7, paragraphs in CR: plain tabs and line breaks.
$t = ([string]$d.Content.Text).Replace([string][char]7, "`t").Replace("`r", "`n")
if ($t.Length -gt 8000) { $t = $t.Substring(0, 8000) + ' (cut at 8000 characters)' }
$r = 'Document ' + $d.Name + ":`n" + $t
"#;

const WORD_INSERT: &str = r#"
$null = $app.ActiveDocument
$app.Selection.TypeText([string]$in.text)
$r = 'inserted ' + ([string]$in.text).Length + ' characters at the cursor'
"#;

const WORD_BOLD: &str = r#"
$rg = $app.ActiveDocument.Content
$f = $rg.Find
$f.ClearFormatting()
if ($f.Execute([string]$in.text)) { $rg.Font.Bold = 1; $r = 'made bold: ' + $in.text } else { throw ('text not found in the document: ' + $in.text) }
"#;

const WORD_HEADING: &str = r#"
$d = $app.ActiveDocument
$sel = $app.Selection
if ($sel.Start -ne $sel.Paragraphs.Item(1).Range.Start) { $sel.TypeParagraph() }
$sel.Style = $d.Styles.Item([int](-1 - [int]$in.level))
$sel.TypeText([string]$in.text)
$sel.TypeParagraph()
$r = 'heading ' + $in.level + ': ' + $in.text
"#;

const WORD_TABLE: &str = r#"
$t = $app.ActiveDocument.Tables.Add($app.Selection.Range, [int]$in.rows, [int]$in.cols)
$t.Borders.Enable = 1
$r = 'table ' + $in.rows + ' x ' + $in.cols + ' added at the cursor'
"#;

const WORD_SAVE: &str = r#"
$d = $app.ActiveDocument
$d.Save()
$r = 'saved ' + $d.Name
"#;

const WORD_COPY: &str = r#"
$d = $app.ActiveDocument
if (-not $d.Path) { throw 'the document was never saved, so there is no file to copy; save it first' }
$base = [IO.Path]::GetFileNameWithoutExtension($d.Name); $ext = [IO.Path]::GetExtension($d.Name)
$p = Join-Path $d.Path ($base + ' (copy)' + $ext); $k = 2
while (Test-Path -LiteralPath $p) { $p = Join-Path $d.Path ($base + ' (copy ' + $k + ')' + $ext); $k++ }
$d.SaveAs2($p)
$r = 'working on a copy now: ' + $p + ' (the original is unchanged)'
"#;

/// The mail item: the open one, else the selected one.
const OUTLOOK_ITEM: &str = r#"
$insp = $app.ActiveInspector()
$it = $null
if ($insp) { $it = $insp.CurrentItem } else {
  $sel = $app.ActiveExplorer().Selection
  if ($sel.Count -lt 1) { throw 'no email is selected or open in Outlook' }
  $it = $sel.Item(1)
}
if ($it.Class -ne 43) { throw 'the selected item is not an email' }
"#;

const OUTLOOK_READ: &str = r#"
$b = [string]$it.Body
if ($b.Length -gt 6000) { $b = $b.Substring(0, 6000) + ' (cut at 6000 characters)' }
$r = 'From: ' + $it.SenderName + "`nTo: " + $it.To + "`nSubject: " + $it.Subject + "`nReceived: " + $it.ReceivedTime + "`n`n" + $b
"#;

const OUTLOOK_REPLY: &str = r#"
$rp = if ($in.all) { $it.ReplyAll() } else { $it.Reply() }
$h = [System.Net.WebUtility]::HtmlEncode([string]$in.text) -replace "`r?`n", '<br>'
$rp.HTMLBody = '<p>' + $h + '</p>' + $rp.HTMLBody
$rp.Display()
$r = 'draft reply opened, not sent and not saved: ' + $rp.Subject
"#;

const OUTLOOK_ATTACH: &str = r#"
$insp = $app.ActiveInspector()
if (-not $insp) { throw 'open the draft first (office outlook reply ...)' }
$it = $insp.CurrentItem
if ($it.Class -ne 43 -or $it.Sent) { throw 'the open item is not a draft email' }
if (-not (Test-Path -LiteralPath ([string]$in.path) -PathType Leaf)) { throw ('no such file: ' + $in.path) }
$null = $it.Attachments.Add([string]$in.path)
$r = 'attached ' + (Split-Path ([string]$in.path) -Leaf) + ' to the draft (not sent)'
"#;

const OUTLOOK_SEND: &str = r#"
$insp = $app.ActiveInspector()
if (-not $insp) { throw 'no draft is open' }
$it = $insp.CurrentItem
if ($it.Class -ne 43 -or $it.Sent) { throw 'the open item is not a draft email' }
$s = $it.Subject
$it.Send()
$r = 'sent: ' + $s
"#;

fn body(cmd: &OfficeCmd) -> String {
    let s = match (cmd.app, &cmd.op) {
        (App::Excel, Op::Read { .. }) => EXCEL_READ,
        (App::Excel, Op::ExcelWrite { .. }) => EXCEL_WRITE,
        (App::Excel, Op::ExcelFormula { .. }) => EXCEL_FORMULA,
        (App::Excel, Op::ExcelSort { .. }) => EXCEL_SORT,
        (App::Excel, Op::ExcelFormat { .. }) => EXCEL_FORMAT,
        (App::Excel, Op::ExcelTotal) => EXCEL_TOTAL,
        (App::Excel, Op::ExcelTable) => EXCEL_TABLE,
        (App::Excel, Op::Save) => EXCEL_SAVE,
        (App::Excel, Op::Copy) => EXCEL_COPY,
        (App::Word, Op::Read { .. }) => WORD_READ,
        (App::Word, Op::WordInsert { .. }) => WORD_INSERT,
        (App::Word, Op::WordBold { .. }) => WORD_BOLD,
        (App::Word, Op::WordHeading { .. }) => WORD_HEADING,
        (App::Word, Op::WordTable { .. }) => WORD_TABLE,
        (App::Word, Op::Save) => WORD_SAVE,
        (App::Word, Op::Copy) => WORD_COPY,
        (App::Outlook, Op::Read { .. }) => return format!("{OUTLOOK_ITEM}{OUTLOOK_READ}"),
        (App::Outlook, Op::OutlookReply { .. }) => return format!("{OUTLOOK_ITEM}{OUTLOOK_REPLY}"),
        (App::Outlook, Op::OutlookAttach { .. }) => OUTLOOK_ATTACH,
        (App::Outlook, Op::OutlookSend) => OUTLOOK_SEND,
        (App::Outlook, Op::Save) => "throw 'Outlook drafts are not saved by Updraft'",
        _ => "throw 'this operation does not exist for this app'",
    };
    s.to_string()
}

/// The whole script. `test`: a NEW hidden instance opens the file named in
/// `$in.test_file`, and is closed and quit by its own handle at the end
/// (tests only; never for Outlook, which is single-instance). Otherwise the
/// app the user has open is used and left as it is.
pub fn script(cmd: &OfficeCmd, test: bool) -> Result<String, String> {
    let prog = cmd.app.prog_id();
    let (open, close) = match (cmd.app, test) {
        (_, false) => (
            format!("$app = [Runtime.InteropServices.Marshal]::GetActiveObject('{prog}')"),
            String::new(),
        ),
        (App::Outlook, true) => return Err("Outlook has no test instance: it is single-instance".into()),
        (App::Excel, true) => (
            format!(
                "$app = New-Object -ComObject {prog}; $app.Visible = $false; $app.DisplayAlerts = $false; \
                 $null = $app.Workbooks.Open([string]$in.test_file)"
            ),
            "if ($app) { try { if ($in.test_save) { $app.ActiveWorkbook.Save() } } catch {}; \
             try { foreach ($w in @($app.Workbooks)) { $w.Close($false) } } catch {}; $app.Quit(); \
             [void][Runtime.InteropServices.Marshal]::ReleaseComObject($app) }"
                .to_string(),
        ),
        (App::Word, true) => (
            format!(
                "$app = New-Object -ComObject {prog}; $app.Visible = $false; $app.DisplayAlerts = 0; \
                 $null = $app.Documents.Open([string]$in.test_file)"
            ),
            "if ($app) { try { if ($in.test_save) { $app.ActiveDocument.Save() } } catch {}; \
             try { foreach ($d in @($app.Documents)) { $d.Close(0) } } catch {}; $app.Quit(); \
             [void][Runtime.InteropServices.Marshal]::ReleaseComObject($app) }"
                .to_string(),
        ),
    };
    Ok(format!(
        "$ErrorActionPreference = 'Stop'\n[Console]::OutputEncoding = [Text.Encoding]::UTF8\n\
         $in = [Console]::In.ReadToEnd() | ConvertFrom-Json\n$app = $null; $r = ''\n\
         function Out-R($ok, $text) {{ [Console]::Out.Write((@{{ok = $ok; text = [string]$text}} | ConvertTo-Json -Compress)) }}\n\
         try {{\n{open}\n{}\nOut-R $true $r\n}} catch {{ Out-R $false $_.Exception.Message }} finally {{ {close} }}\n",
        body(cmd)
    ))
}

/// The script's answer: Ok(text) or Err(message).
pub fn read_answer(stdout: &str) -> Result<String, String> {
    let s = stdout.trim().trim_start_matches('\u{feff}');
    let start = s.find('{').ok_or_else(|| format!("no answer from the Office script ({})", clip(s, 120)))?;
    let v: Value = serde_json::from_str(&s[start..]).map_err(|e| format!("bad answer from the Office script: {e}"))?;
    let text = v.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(text)
    } else {
        Err(if text.is_empty() { "the Office script failed".into() } else { text })
    }
}

#[cfg(windows)]
pub mod win {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{OfficeCmd, args, ascii_json, read_answer, script};

    /// Run one Office command. `test_file`: tests only (a new hidden instance).
    pub fn run(cmd: &OfficeCmd, test_file: Option<&std::path::Path>, test_save: bool) -> Result<String, String> {
        let text = script(cmd, test_file.is_some())?;
        let mut a = args(cmd);
        if let Some(f) = test_file {
            a["test_file"] = serde_json::json!(f.display().to_string());
            a["test_save"] = serde_json::json!(test_save);
        }
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = data_encoding::BASE64.encode(&utf16);
        let root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        let ps = root.join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
        let mut c = Command::new(ps);
        c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = c.spawn().map_err(|e| format!("cannot start PowerShell: {e}"))?;
        if let Some(mut si) = child.stdin.take() {
            si.write_all(ascii_json(&a).as_bytes()).map_err(|e| format!("PowerShell input: {e}"))?;
        }
        let mut out = child.stdout.take().ok_or("no output")?;
        let reader = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.read_to_end(&mut b);
            b
        });
        let t0 = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if t0.elapsed() > Duration::from_secs(45) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the Office app did not answer within 45 s".into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(format!("PowerShell: {e}")),
            }
        }
        let bytes = reader.join().unwrap_or_default();
        read_answer(&String::from_utf8_lossy(&bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(line: &str) -> OfficeCmd {
        match parse(line) {
            Some(Ok(c)) => c,
            other => panic!("{line}: {other:?}"),
        }
    }

    fn bad(line: &str) -> String {
        match parse(line) {
            Some(Err(e)) => e,
            other => panic!("{line}: expected an error, got {other:?}"),
        }
    }

    #[test]
    fn office_lines_parse() {
        assert_eq!(cmd("office excel read").op, Op::Read { selection: false });
        assert_eq!(cmd("office excel read selection").op, Op::Read { selection: true });
        assert_eq!(
            cmd("office excel write b2 \"Kate \\\"K\\\" Silva\"").op,
            Op::ExcelWrite { cell: "B2".into(), value: "Kate \"K\" Silva".into() }
        );
        assert_eq!(
            cmd("office excel formula B9 \"=SUM(B2:B8)\"").op,
            Op::ExcelFormula { cell: "B9".into(), formula: "=SUM(B2:B8)".into() }
        );
        assert_eq!(
            cmd("office excel sort A1:D20 by C desc").op,
            Op::ExcelSort { range: "A1:D20".into(), key: "C1".into(), desc: true }
        );
        assert_eq!(cmd("office excel sort A3:D20 by b").op, Op::ExcelSort { range: "A3:D20".into(), key: "B3".into(), desc: false });
        assert_eq!(cmd("office excel format A1:D1 bold").op, Op::ExcelFormat { range: "A1:D1".into(), style: "bold".into() });
        assert_eq!(cmd("office excel total").op, Op::ExcelTotal);
        assert_eq!(cmd("office excel table").op, Op::ExcelTable);
        assert_eq!(cmd("office excel copy").op, Op::Copy);
        assert_eq!(cmd("office word heading 2 \"Results\"").op, Op::WordHeading { level: 2, text: "Results".into() });
        assert_eq!(cmd("office word table 3 4").op, Op::WordTable { rows: 3, cols: 4 });
        assert_eq!(cmd("office word bold \"Total\"").op, Op::WordBold { text: "Total".into() });
        assert_eq!(cmd("office outlook reply \"Thanks, Friday works.\"").op, Op::OutlookReply { text: "Thanks, Friday works.".into(), all: false });
        assert_eq!(cmd("office outlook attach \"C:\\x\\a.pdf\"").op, Op::OutlookAttach { path: "C:\\x\\a.pdf".into() });
        assert_eq!(cmd("office outlook send").op, Op::OutlookSend);
        assert_eq!(cmd("office outlook attach \"C:\\notes\\a.pdf\"").op, Op::OutlookAttach { path: "C:\\notes\\a.pdf".into() });
        assert_eq!(parse("click #3"), None);
        assert!(bad("office excel write Z \"x\"").contains("cell"));
        assert!(bad("office excel formula B2 \"SUM(A1)\"").contains("starts with ="));
        assert!(bad("office excel format A1 sparkle").contains("format style"));
        assert!(bad("office outlook attach \"a.pdf\"").contains("full file path"));
        assert!(bad("office notepad read").contains("needs an app"));
        assert!(bad("office word sort A1 by B").contains("no operation"));
        assert!(bad("office outlook copy").contains("no operation"));
    }

    #[test]
    fn the_app_must_be_named_in_the_request() {
        assert!(named("In Excel, sort this sheet by date", App::Excel));
        assert!(named("add a total row to the spreadsheet", App::Excel));
        assert!(!named("open calculator and add 2 and 3", App::Excel), "no Excel action as a side effect");
        assert!(named("reply to Kate's email saying Friday works", App::Outlook));
        assert!(!named("open the report", App::Outlook));
        assert!(named("make the title bold in the Word document", App::Word));
        assert!(!named("what's on my screen", App::Word));
    }

    #[test]
    fn outlook_is_draft_first_and_save_and_send_ask() {
        assert!(confirm_reason(&cmd("office outlook send")).unwrap().contains("send this email"));
        assert!(confirm_reason(&cmd("office excel save")).unwrap().contains("save over"));
        assert!(confirm_reason(&cmd("office word save")).is_some());
        assert!(confirm_reason(&cmd("office outlook reply \"ok\"")).is_none(), "a reply is only a draft");
        assert!(confirm_reason(&cmd("office excel copy")).is_none(), "a copy never overwrites");
        let reply = script(&cmd("office outlook reply \"ok\""), false).unwrap();
        assert!(reply.contains(".Display()") && !reply.contains(".Send()") && !reply.contains(".Save()"));
        let send = script(&cmd("office outlook send"), false).unwrap();
        assert!(send.contains("$it.Send()"));
        let copy = script(&cmd("office excel copy"), false).unwrap();
        assert!(copy.contains("Test-Path") && copy.contains("SaveCopyAs"), "never over an existing file");
    }

    #[test]
    fn scripts_are_fixed_and_values_go_in_as_json() {
        let c = cmd("office excel write A1 \"'; Remove-Item C:\\ -Recurse; '\"");
        let s = script(&c, false).unwrap();
        assert!(!s.contains("Remove-Item"), "the model's text never enters the script");
        assert!(s.contains("GetActiveObject('Excel.Application')"));
        assert!(!s.contains("New-Object"), "the product attaches; only tests start an instance");
        let a = ascii_json(&args(&c));
        assert!(a.contains("Remove-Item"));
        assert_eq!(ascii_json(&json!({"t": "\u{0d9a}\u{0dda} \u{e9}"})), "{\"t\":\"\\u0d9a\\u0dda \\u00e9\"}");
        let t = script(&c, true).unwrap();
        assert!(t.contains("New-Object -ComObject Excel.Application") && t.contains("$app.Quit()"));
        assert!(script(&cmd("office outlook read"), true).is_err(), "no Outlook test instance");
    }

    #[test]
    fn answers_and_live_pause() {
        assert_eq!(read_answer("{\"ok\":true,\"text\":\"wrote A1\"}"), Ok("wrote A1".into()));
        assert_eq!(read_answer("\u{feff}{\"text\":\"boom\",\"ok\":false}"), Err("boom".into()));
        assert!(read_answer("").is_err());
        assert!(live_pause(r"C:\Office\OUTLOOK.EXE", false).is_some());
        assert!(live_pause("EXCEL.EXE", false).is_some());
        assert!(live_pause("EXCEL.EXE", true).is_none(), "the tray toggle allows it");
        assert!(live_pause("WINWORD.EXE", false).is_none());
        assert_eq!(cmd("office excel sort A1:C9 by C").describe(), "Excel: sort A1:C9 by C1");
    }

    /// Live COM check on scratch files only (`UPDRAFT_OFFICE_TEST_DIR` holds
    /// test.xlsx and test.docx made for the test). Each step is a NEW hidden
    /// instance, closed and quit by its own handle. Never Outlook.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn office_com_live_on_scratch_files() {
        let Ok(dir) = std::env::var("UPDRAFT_OFFICE_TEST_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let xl = dir.join("test.xlsx");
        let run = |line: &str, f: &std::path::Path, save: bool| {
            let r = win::run(&cmd(line), Some(f), save);
            println!("{line} -> {r:?}");
            r
        };
        run("office excel write C2 \"7\"", &xl, true).unwrap();
        run("office excel formula C5 \"=SUM(C2:C4)\"", &xl, true).unwrap();
        let r = run("office excel read", &xl, false).unwrap();
        assert!(r.contains("Banana") && r.contains("26"), "{r}");
        run("office excel sort A1:C4 by A", &xl, true).unwrap();
        run("office excel format A1:C1 bold", &xl, true).unwrap();
        let r = run("office excel read", &xl, false).unwrap();
        let (a, b) = (r.find("Apple").unwrap(), r.find("Cherry").unwrap());
        assert!(a < b, "sorted: {r}");
        run("office excel table", &xl, true).unwrap();
        run("office excel total", &xl, true).unwrap();
        let r = run("office excel read", &xl, false).unwrap();
        println!("after table + total: {r}");
        let c = run("office excel copy", &xl, false).unwrap();
        assert!(c.contains("(copy)"), "{c}");
        let doc = dir.join("test.docx");
        run("office word insert \"Updraft wrote this line.\"", &doc, true).unwrap();
        run("office word heading 1 \"Results\"", &doc, true).unwrap();
        run("office word bold \"Updraft\"", &doc, true).unwrap();
        run("office word table 2 3", &doc, true).unwrap();
        let r = run("office word read", &doc, false).unwrap();
        assert!(r.contains("Updraft wrote this line.") && r.contains("Results"), "{r}");
        assert!(script(&cmd("office outlook read"), true).is_err(), "no Outlook test instance");
    }

}

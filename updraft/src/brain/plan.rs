//! Plan, act, check (Skydive brain, phase 1). Claude writes a short plan
//! before a job of 3 or more steps (`plan "a" "b" "c"`), marks the step it
//! works on (`at 2`), and checks each step against the screen (an `expect`
//! line, or the next turn's fresh screenshot). Updraft enforces the rules
//! Claude is taught:
//! - at most 2 re-plans (a third `plan` line ends the task);
//! - an action that already failed is never run again as it was (same
//!   element, or the same line on the same window);
//! - `done` is refused while an action has no passing check, unless it says
//!   the job could not be done.
//!
//! The pill shows "Step i of n". Pure module.

use std::collections::HashSet;

pub const MAX_REPLANS: u32 = 2;
pub const MAX_STEPS: usize = 12;
const MAX_STEP_TEXT: usize = 80;

#[derive(Debug, Clone, PartialEq)]
pub enum PlanLine {
    Plan(Vec<String>),
    At(u32),
}

/// `plan "open Excel" "sort by date" "check the order"` or `at 2`.
/// None: not a plan line.
pub fn parse(line: &str) -> Option<Result<PlanLine, String>> {
    let l = line.trim();
    let l = l.strip_prefix("- ").unwrap_or(l).trim_start();
    if let Some(rest) = l.strip_prefix("plan ").or_else(|| (l == "plan").then_some("")) {
        let mut steps = Vec::new();
        let mut cur = String::new();
        let mut inq = false;
        for c in rest.chars() {
            match c {
                '"' | '\u{201C}' | '\u{201D}' => {
                    if inq {
                        let s: String = cur.trim().chars().take(MAX_STEP_TEXT).collect();
                        if !s.is_empty() {
                            steps.push(s);
                        }
                        cur.clear();
                    }
                    inq = !inq;
                }
                _ if inq => cur.push(c),
                _ => {}
            }
        }
        if inq {
            return Some(Err("plan: a quote is not closed".into()));
        }
        if steps.is_empty() {
            return Some(Err("plan needs its steps in quotes: plan \"open Excel\" \"sort by date\" \"check\"".into()));
        }
        if steps.len() > MAX_STEPS {
            return Some(Err(format!("plan takes at most {MAX_STEPS} steps")));
        }
        return Some(Ok(PlanLine::Plan(steps)));
    }
    if let Some(rest) = l.strip_prefix("at ") {
        let n = rest.trim();
        if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() {
            return Some(match n.parse::<u32>() {
                Ok(i) if i >= 1 => Ok(PlanLine::At(i)),
                _ => Err("at needs a step number from 1".into()),
            });
        }
    }
    None
}

/// Words in a done summary that say the job was not (fully) done: such a
/// done needs no passing check.
const NOT_DONE: &[&str] = &[
    "cannot", "can't", "could not", "couldn't", "not possible", "unable", "blocked", "refused", "not done", "did not",
    "didn't", "no such", "not found", "is not open", "stopped",
];

pub fn admits_failure(summary: &str) -> bool {
    let t = summary.to_lowercase();
    NOT_DONE.iter().any(|w| t.contains(w))
}

#[derive(Debug, Default, Clone)]
pub struct Planner {
    pub steps: Vec<String>,
    pub at: u32,
    pub replans: u32,
    failed: HashSet<String>,
    /// An action ran and nothing has shown its result since.
    unchecked: bool,
}

impl Planner {
    /// A `plan` line: Ok(pill title) or Err(why it ends the task).
    pub fn plan(&mut self, steps: Vec<String>) -> Result<String, String> {
        if !self.steps.is_empty() {
            if self.replans >= MAX_REPLANS {
                return Err(format!(
                    "re-planned {MAX_REPLANS} times already; stop and tell the user what did not work"
                ));
            }
            self.replans += 1;
        }
        self.steps = steps;
        self.at = 1;
        Ok(self.title())
    }

    /// An `at N` line: the pill title, or Err when there is no plan.
    pub fn at(&mut self, n: u32) -> Result<String, String> {
        if self.steps.is_empty() {
            return Err("at needs a plan first".into());
        }
        self.at = n.min(self.steps.len() as u32);
        Ok(self.title())
    }

    /// "Step 2 of 4: sort by date" (re-plans counted).
    pub fn title(&self) -> String {
        let n = self.steps.len();
        let i = (self.at.max(1) as usize).min(n.max(1));
        let text = self.steps.get(i - 1).map(String::as_str).unwrap_or("");
        let again = if self.replans > 0 { format!(" (re-plan {})", self.replans) } else { String::new() };
        format!("Step {i} of {n}: {text}{again}")
    }

    /// A line that acts ran (or was tried).
    pub fn acted(&mut self) {
        self.unchecked = true;
    }

    /// Its result was seen: a passing expect, or a fresh screenshot at the
    /// start of the next turn.
    pub fn checked(&mut self) {
        self.unchecked = false;
    }

    /// An action went wrong: the same action is refused from now on.
    pub fn failed(&mut self, sig: &str) {
        self.failed.insert(sig.to_string());
    }

    pub fn failed_before(&self, sig: &str) -> bool {
        self.failed.contains(sig)
    }

    /// Ok when `done "summary"` may end the task.
    pub fn done_ok(&self, summary: &str) -> Result<(), String> {
        if !self.unchecked || admits_failure(summary) {
            return Ok(());
        }
        Err("not done yet: no check shows the result. Add an expect line that proves it (or look again \
             next turn), then write done"
            .into())
    }
}

/// The signature of an action for the never-repeat rule: its element's
/// selector when it has one (a `#N` means another element each turn),
/// else the line with its element numbers dropped, on that window.
pub fn signature(line: &str, selector: Option<&str>, window: &str) -> String {
    let norm: String = line
        .split_whitespace()
        .filter(|w| !(w.starts_with('#') && w[1..].chars().all(|c| c.is_ascii_digit())))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    match selector {
        Some(s) => format!("{norm}|{s}"),
        None => format!("{norm}|{window}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_and_at_lines_parse() {
        assert_eq!(
            parse("plan \"open Excel\" \"sort by date\" \"check the order\""),
            Some(Ok(PlanLine::Plan(vec!["open Excel".into(), "sort by date".into(), "check the order".into()])))
        );
        assert_eq!(parse("at 2"), Some(Ok(PlanLine::At(2))));
        assert!(matches!(parse("plan"), Some(Err(_))));
        assert!(matches!(parse("plan \"a"), Some(Err(_))));
        assert!(matches!(parse("at 0"), Some(Err(_))));
        assert_eq!(parse("at the top"), None, "prose is not a plan line");
        assert_eq!(parse("click #3"), None);
        assert_eq!(parse("planet"), None);
    }

    #[test]
    fn the_pill_shows_step_i_of_n_and_replans_are_capped() {
        let mut p = Planner::default();
        assert!(p.at(1).is_err(), "no plan yet");
        let t = p.plan(vec!["open".into(), "sort".into(), "check".into()]).unwrap();
        assert_eq!(t, "Step 1 of 3: open");
        assert_eq!(p.at(2).unwrap(), "Step 2 of 3: sort");
        assert_eq!(p.at(9).unwrap(), "Step 3 of 3: check");
        assert_eq!(p.plan(vec!["a".into(), "b".into()]).unwrap(), "Step 1 of 2: a (re-plan 1)");
        assert!(p.plan(vec!["c".into()]).is_ok());
        let e = p.plan(vec!["d".into()]).unwrap_err();
        assert!(e.contains("re-planned 2 times"));
    }

    #[test]
    fn never_done_without_a_passing_check() {
        let mut p = Planner::default();
        assert!(p.done_ok("42").is_ok(), "nothing acted: a pure answer");
        p.acted();
        assert!(p.done_ok("12 + 30 = 42").is_err());
        assert!(p.done_ok("Could not find the Save button").is_ok(), "admitting failure needs no proof");
        p.checked();
        assert!(p.done_ok("12 + 30 = 42").is_ok());
    }

    #[test]
    fn a_failed_action_is_never_repeated_as_it_was() {
        let mut p = Planner::default();
        let a = signature("click #12", Some("button|equals|Equals"), "Calculator");
        let same_next_turn = signature("click #7", Some("button|equals|Equals"), "Calculator");
        assert_eq!(a, same_next_turn, "a #N differs per turn; the element does not");
        p.failed(&a);
        assert!(p.failed_before(&same_next_turn));
        assert!(!p.failed_before(&signature("press enter", None, "Calculator")));
        let k = signature("press ctrl+s", None, "Untitled - Notepad");
        p.failed(&k);
        assert!(p.failed_before(&signature("press  ctrl+s", None, "Untitled - Notepad")));
        assert!(!p.failed_before(&signature("press ctrl+s", None, "Other")));
    }
}

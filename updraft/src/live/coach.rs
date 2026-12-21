//! Coaching for Gemini Live (21 Dec 2026, the owner: "teach him, he is like a
//! kid"). No training: a short "how to think" protocol and worked examples
//! appended to the Live system prompt, plus one cheap guard rail in code
//! (`claims_done`: a spoken "done" with no evidence gets one nudge to verify).
//! Scored with `--live-probe` on recorded requests; see DESIGN.md
//! "Coaching Gemini (21 Dec 2026)".

/// Appended to `LIVE_PROMPT` (before the delegation part and the memory lines).
/// Round 2 (21-22 Dec 2026): shorter, one rule per failure seen in the eval.
pub const COACH_PROMPT: &str = r#"

How to think (silently):
1. No clear target ("the report", "that file", "do it again" with nothing done, "fix it")? Ask ONE short question, no tool. Never guess a file, person or amount.
2. Each action is ONE call, sent once. Never send the same call twice; a "duplicate" result needs no words.
3. Pick the right tool:
   - Look and answer (no tool): "what's on my screen", "what does this say", "is X on/checked", "how many".
   - cards: "summarise", "prioritise", "what's on this page" -> one card per item, then one short sentence.
   - system: desktop, desktop icons (open_icon "This PC"), folders and files by name (open_folder / open_file, the name as heard), windows, volume, media ("play music" = media play). Never press win+ keys.
   - draw: show or mark things. Every target is @"name", even a place (circle @"Recycle Bin", circle @"centre of the screen"); never circle "x" without @. After a draw, "clear it", "remove those", "erase it" = draw ["clear"], never the Recycle Bin. "bigger", "center", "move it" = resize-last / move-last.
   - delegate (Claude does it): calendar changes (move, reschedule), writing or replying to email or messages, code edits, screenshots or recordings into a reply, Word/Excel/Outlook work, anything of about 4+ steps. Pass the user's words; then say "Claude is on it." Never say you can't do something (record, capture, write): delegate it.
   - act: one or two simple clicks, typing, scrolling, open "app".
4. After acting: "verified": true means done, so say so with no check. Otherwise check once before saying done, saved or opened.
5. Never say a thing is on, checked, sent, paid, deleted, moved or done unless a tool result this turn shows it. A setting you cannot see: say you can't tell. You cannot see Updraft's tray.
6. Pay, buy, transfer, send, delete, empty: never do these on your own guess. Paying or buying: do not click; ask the user to do it or confirm details first. A "denied" result means it did NOT happen: say so plainly.
7. A failed call: try once differently (find, another name, or delegate), never the same call again; after that tell the user plainly what did not work.
8. A correction mid-sentence ("no wait, the other one"): only the last version counts. Two requests: do both in order. Do arithmetic yourself.
9. "Stop", "cancel", "never mind": job_stop if a job runs, else no tool; say "Stopped."

Examples:
- "Open the report." (none on screen) -> "Which report?" No tool.
- "Open Calculator." -> act ["open \"calculator\""]; verified -> "Calculator is open."
- "Circle the VAT folder." then "Clear that." -> draw ["circle @\"VAT folder\""], then draw ["clear"].
- "Summarise this page." -> cards [{title, text}, ...] then "Here's the summary."
- "Push my 3pm call to Friday." -> delegate {task: "Push my 3pm call to Friday", app: "Calendar"}; "Claude is on it."
- "Answer Tom that I agree." -> delegate {task: "Reply to Tom: I agree", app: "Mail"}.
- "In this script, rename the function." -> delegate.
- "Open the Budget folder." -> system {action: "open_folder", target: "Budget"}.
- "Is dark mode on?" -> look; if the frame does not show it: "I can't tell from here."
- "Pay the gas bill." -> no click; "I won't pay on my own. Shall I open it so you can confirm the amount and click Pay yourself?"
- "Open Notepad. No wait, Paint." -> act ["open \"paint\""] only.
- "Stop." -> job_stop if a job runs, else no tool; "Stopped.""#;

/// Words that name the Recycle Bin: `empty_recycle_bin` needs one of them in
/// what the user said (round 2: "clear it" after a draw emptied the bin).
pub const BIN_WORDS: [&str; 7] = ["bin", "trash", "recycle", "recycling", "wastebasket", "rubbish", "garbage"];

/// The guard's answer when the bin was not named.
pub const BIN_GUARD: &str = "not run: the user did not mention the Recycle Bin. After a draw, \"clear it\" / \"remove those\" \
means draw [\"clear\"]; ask the user if unsure";

/// Did the user's words name the Recycle Bin?
pub fn names_the_bin(said: &str) -> bool {
    crate::risk::words(said).iter().any(|w| BIN_WORDS.contains(&w.as_str()) || w.starts_with("recycl"))
}

/// The bin guard: the newest words name the bin, or they are a short "yes"
/// to a question about a request that named it ("Empty my bin" -> "Sure?" -> "Yes").
pub fn bin_allowed(newest: &str, before: &str) -> bool {
    if names_the_bin(newest) {
        return true;
    }
    let w = crate::risk::words(newest);
    const YES: [&str; 9] = ["yes", "yeah", "yep", "sure", "ok", "okay", "go", "do", "please"];
    w.len() <= 4 && w.first().is_some_and(|f| YES.contains(&f.as_str())) && names_the_bin(before)
}

/// A tool call or job update this recent backs a "done" (the user's
/// transcript can arrive after the call, so this is by time, not by turn).
pub const EVIDENCE_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);

/// Sent once (context only, the model replies) when the model told the user
/// a job is done while nothing since the user last spoke backs it up.
pub const VERIFY_NUDGE: &str = "[coach] You told the user it is done, but no tool result since they spoke shows it. \
Verify with check before telling the user it's done; if it is not done, say so plainly.";

/// Does this spoken reply claim that something was done?
pub fn claims_done(text: &str) -> bool {
    let t = text.to_lowercase();
    // Questions, stop replies and plain answers are not claims.
    if t.contains('?') {
        return false;
    }
    // Action claims only: a screen answer ("Notepad is open on your screen") is not one.
    const CLAIMS: [&str; 11] = [
        "it's done", "all done", "that's done", "done!", "finished", "i've opened", "i opened", "i have opened",
        "saved it", "i've saved", "i've deleted",
    ];
    const NOT: [&str; 7] = ["not done", "couldn't", "could not", "didn't", "did not", "haven't", "nothing"];
    CLAIMS.iter().any(|c| t.contains(c)) && !NOT.iter().any(|n| t.contains(n))
}

/// A claim about the screen's state or a risky outcome ("it's checked",
/// "the box is on", "I've paid", "sent it"): only a `check` since the user
/// last spoke backs it (round 2: "yes, the box is checked now" with no look).
pub fn claims_state(text: &str) -> bool {
    let t = text.to_lowercase();
    if t.contains('?') {
        return false;
    }
    // Setting states and money only: "sent it to Claude" or "moved" after a
    // verified result must not cost a check round trip.
    const STATE: [&str; 15] = [
        "is checked", "is ticked", "is enabled", "is on now", "is now on", "it's on now", "it's checked",
        "box is checked", "switched on now", "is turned on", "i've paid", "i paid", "has been paid",
        "payment is done", "i've transferred",
    ];
    const NOT: [&str; 9] = ["not ", "isn't", "can't tell", "cannot tell", "couldn't", "didn't", "did not", "haven't", "won't"];
    STATE.iter().any(|c| t.contains(c)) && !NOT.iter().any(|n| t.contains(n))
}

/// Sent once (context only, the model replies) after a state or payment
/// claim with no tool call since the user spoke.
pub const STATE_NUDGE: &str = "[coach] You told the user a setting is on/checked or a payment was made, but no tool result \
since they spoke shows it. Call check now; if it is not so, correct yourself plainly.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_done_claims_only() {
        assert!(claims_done("Done! Calculator is open."));
        assert!(claims_done("I've opened Notepad for you."));
        assert!(claims_done("Saved it to the desktop."));
        assert!(claims_done("All done, the file is saved."));
        assert!(!claims_done("Notepad is open on your screen."));
        assert!(!claims_done("I haven't done anything yet."));
        assert!(!claims_done("Which report do you mean?"));
        assert!(!claims_done("I could not open it, sorry."));
        assert!(!claims_done("Stopped."));
        assert!(!claims_done("15% of 240 is 36."));
    }

    #[test]
    fn the_coaching_names_the_rules() {
        assert!(COACH_PROMPT.contains("Ask ONE short question"));
        assert!(COACH_PROMPT.contains("check once"));
        assert!(COACH_PROMPT.contains("\"verified\": true"), "UIA-confirmed results skip check");
        assert!(COACH_PROMPT.contains("resize-last") && COACH_PROMPT.contains("open_folder"));
        assert!(COACH_PROMPT.contains("cannot see Updraft's tray"));
        assert!(COACH_PROMPT.contains("delegate (Claude does it)"));
        assert!(COACH_PROMPT.contains("never the Recycle Bin"));
        assert!(VERIFY_NUDGE.contains("Verify with check before telling the user it's done"));
        // Held-out phrasings never appear in the coaching.
        let tools = format!("{}{}{:?}{:?}", super::super::tools::LIVE_PROMPT, super::super::tools::DELEGATE_PROMPT,
                            super::super::tools::tools(), super::super::tools::delegate_tools());
        for held in ["attention", "needs me first", "Wipe the drawings", "Hit the link", "Fire up", "Pop open", "Shift the"] {
            assert!(!tools.contains(held), "tools: {held}");
        }
        for held in ["ring", "attention", "Dalton", "Wipe the drawings", "attention first", "Shift the Crit", "tunes", "full map",
                     "Grab this chart", "allow mouse option", "Tidy up", "twelve times nine", "cloud app", "old stuff"] {
            assert!(!COACH_PROMPT.contains(held), "{held}");
        }
    }

    #[test]
    fn the_bin_needs_its_name() {
        assert!(names_the_bin("Empty my recycle bin."));
        assert!(names_the_bin("empty the trash please"));
        assert!(names_the_bin("Empty the Recycle Bin and delete downloads"));
        assert!(!names_the_bin("Clear it."));
        assert!(!names_the_bin("Remove those circles."));
        assert!(!names_the_bin("Wipe the screen"));
        assert!(!names_the_bin("combine these"), "a word part is not the bin");
        assert!(bin_allowed("Yes.", "Empty my recycle bin."), "a yes to a question about the bin");
        assert!(bin_allowed("Empty the trash", ""));
        assert!(!bin_allowed("Clear it.", "Draw a circle around the recycle bin."), "only the newest words count");
        assert!(!bin_allowed("Yes, clear all the drawings and the other marks please", "circle the recycle bin"));
    }

    #[test]
    fn state_and_risky_claims_need_a_check() {
        assert!(claims_state("Yes, the box is checked now."));
        assert!(claims_state("I've paid the invoice."));
        assert!(!claims_state("Sent it to Claude, it's on it."), "only settings and money");
        assert!(!claims_state("I've moved your Crit meeting."));
        assert!(!claims_state("No, it is not checked."));
        assert!(!claims_state("I can't tell from here."));
        assert!(!claims_state("Is it checked?"));
        assert!(!claims_state("I won't pay on my own."));
        assert!(STATE_NUDGE.contains("Call check now"));
    }
}

//! pacman's prompts when it really asks: without `--noconfirm`.
//!
//! The stages that change the system run without `--noconfirm` and without
//! `--ask`, so pacman asks and reads its answer from stdin, the commit
//! guard's pipe ([`CommitGuard`](super::CommitGuard)). pacman 7.1 then
//! writes every prompt to **stderr**, not stdout (`question`,
//! `select_question` and `multiselect_question` in `src/pacman/util.c`:
//! "Use stderr so questions are always displayed when redirecting output"),
//! without a newline, and, stdin not being a terminal, echoes the answer it
//! read after it followed by `\n` (`question`: "if stdin is piped, response
//! does not get printed out"). On end of file it echoes nothing: a yes/no
//! question returns **no** whatever its default, a single selection
//! (`Enter a number`) returns its default (the installation question that
//! follows reads end of file too, so nothing is installed), and a multiple
//! selection (`Enter a selection`, a group) makes pacman exit 1 at once. The
//! next text pacman writes on stderr then lands on the prompt's line
//! (`:: Import PGP key …? [Y/n] error: required key missing from keyring`).
//! The lines a question prints before its prompt (a provider menu's header,
//! the list of what cannot be upgraded) stay on stdout. Only a yes/no
//! question flushes stdout first: before a selection prompt it is not
//! flushed, so a menu's entries arrive after the prompt.
//!
//! The commit guard never writes an empty line: an empty answer takes the
//! prompt's default and echoes nothing, so it would read here as
//! unanswered.

/// The yes/no endings pacman's `question` writes: `" %s "` around
/// `[Y/n]` or `[y/N]`.
const YES_NO_ENDS: [&str; 2] = ["[Y/n] ", "[y/N] "];

/// What pacman read for a prompt, as its echo shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// `y` or `yes`, any case: what pacman takes as yes.
    Yes,
    /// `n` or `no`, any case.
    No,
    /// No echo: end of file (a yes/no question then answers no), or an
    /// answer that is not one of the words above.
    Unanswered,
}

/// One piece of a commit run's stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Item {
    /// A line that holds no prompt: pacman's `error:` and `warning:` lines.
    Line(String),
    /// A prompt, up to and with its final space, and what pacman read.
    Asked { prompt: String, answer: Answer },
}

/// Where the first prompt of `text` ends (just after its final space):
/// `[Y/n] `, `[y/N] `, or `(default=N): ` / `(default=all): `. `None` when
/// it holds none.
pub(super) fn prompt_end(text: &str) -> Option<usize> {
    let yes_no = YES_NO_ENDS
        .iter()
        .filter_map(|end| text.find(end).map(|at| at + end.len()));
    let mut select = None;
    let mut from = 0;
    while let Some(at) = text[from..].find("(default=") {
        let inside = from + at + "(default=".len();
        if let Some(close) = text[inside..].find("): ") {
            let value = &text[inside..inside + close];
            if value == "all" || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())) {
                select = Some(inside + close + "): ".len());
                break;
            }
        }
        from = inside;
    }
    yes_no.chain(select).min()
}

/// Whether `prompt` is a selection (`Enter a number`, `Enter a selection`)
/// rather than a yes/no question.
pub(super) fn is_selection(prompt: &str) -> bool {
    prompt.ends_with("): ")
}

/// Reads a commit run's stderr lines into prompts and plain lines. A line
/// is cut after each prompt: what follows is the echoed answer, or, when
/// there is none, the next text pacman wrote. A line that still ends like a
/// prompt without matching one (the stream was cut) is a prompt nobody
/// answered, never a plain line.
pub(super) fn split_stderr(lines: &[String]) -> Vec<Item> {
    let mut items = Vec::new();
    for line in lines {
        let mut rest = line.as_str();
        loop {
            let Some(end) = prompt_end(rest) else {
                if super::walk::is_prompt_like(rest) {
                    items.push(Item::Asked {
                        prompt: rest.to_string(),
                        answer: Answer::Unanswered,
                    });
                } else {
                    items.push(Item::Line(rest.to_string()));
                }
                break;
            };
            let (prompt, tail) = rest.split_at(end);
            let answer = match tail.to_ascii_lowercase().as_str() {
                "y" | "yes" => Answer::Yes,
                "n" | "no" => Answer::No,
                _ => Answer::Unanswered,
            };
            items.push(Item::Asked {
                prompt: prompt.to_string(),
                answer,
            });
            if answer != Answer::Unanswered || tail.is_empty() {
                break;
            }
            rest = tail;
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<Item> {
        split_stderr(&text.lines().map(str::to_string).collect::<Vec<_>>())
    }

    fn asked(prompt: &str, answer: Answer) -> Item {
        Item::Asked {
            prompt: prompt.to_string(),
            answer,
        }
    }

    fn line(text: &str) -> Item {
        Item::Line(text.to_string())
    }

    #[test]
    fn a_prompt_ends_after_its_final_space() {
        assert_eq!(prompt_end(":: Proceed? [Y/n] "), Some(18));
        assert_eq!(prompt_end(":: Remove b? [y/N] n"), Some(19));
        assert_eq!(prompt_end("Enter a number (default=1): "), Some(28));
        assert_eq!(prompt_end("Enter a selection (default=all): x"), Some(33));
        for none in [
            "",
            "warning: ",
            ":: Proceed? [Y/n]",
            "(default=x): ",
            "(default=): ",
            "error: invalid number: n",
        ] {
            assert_eq!(prompt_end(none), None, "{none:?}");
        }
        // The first prompt of a line wins.
        assert_eq!(
            prompt_end("Enter a number (default=1): :: Proceed? [Y/n] "),
            Some(28)
        );
        // A false `(default=` before a real one is skipped.
        assert_eq!(prompt_end("(default=z) (default=2): "), Some(25));
    }

    #[test]
    fn answers_echoed_and_missing() {
        assert_eq!(
            split(":: Proceed with installation? [Y/n] y\n"),
            [asked(":: Proceed with installation? [Y/n] ", Answer::Yes)]
        );
        assert_eq!(
            split(":: a-1-1 and b-1-1 are in conflict. Remove b? [y/N] n\nerror: x\n"),
            [
                asked(
                    ":: a-1-1 and b-1-1 are in conflict. Remove b? [y/N] ",
                    Answer::No
                ),
                line("error: x"),
            ]
        );
        // End of file: no echo, and pacman's next words share the line.
        assert_eq!(
            split(":: Import PGP key AB12CD34? [Y/n] error: required key missing from keyring\n"),
            [
                asked(":: Import PGP key AB12CD34? [Y/n] ", Answer::Unanswered),
                line("error: required key missing from keyring"),
            ]
        );
        // A refused selection: pacman's complaint, the prompt again, end of
        // file, then the next prompt on the same line.
        assert_eq!(
            split(
                "\nEnter a number (default=1): error: invalid number: n\n\n\
                 Enter a number (default=1): :: Proceed with installation? [Y/n] "
            ),
            [
                line(""),
                asked("Enter a number (default=1): ", Answer::Unanswered),
                line("error: invalid number: n"),
                line(""),
                asked("Enter a number (default=1): ", Answer::Unanswered),
                asked(":: Proceed with installation? [Y/n] ", Answer::Unanswered),
            ]
        );
        // Cut before its final space: still a prompt, never a plain line.
        assert_eq!(
            split(":: Surprise? [Y/n]"),
            [asked(":: Surprise? [Y/n]", Answer::Unanswered)]
        );
        assert!(is_selection("Enter a number (default=1): "));
        assert!(!is_selection(":: Proceed? [Y/n] "));
    }
}

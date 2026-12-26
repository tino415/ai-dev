use serde::{Deserialize, Serialize};

use crate::core::Result;

pub const ANOTHER_QUESTION_WAITS: &str = "another question is waiting for its answer";
pub const PASSKEY_CHECK_FAILED: &str = "the passkey check failed";
const LONGEST_TEXT: usize = 200;
const LONGEST_CHOICE: usize = 40;
const CHOICES: std::ops::RangeInclusive<usize> = 2..=8;
const LONGEST_TEXT_FROM_GPG: usize = 1000;
const LONGEST_LABEL: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub asks: Asks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asks {
    YesOrNo {
        passkey: bool,
        labels: Option<Labels>,
    },
    Pick(Vec<String>),
    Passphrase {
        prompt: String,
        error: Option<String>,
    },
    Notice {
        ok: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Labels {
    pub ok: String,
    pub not_ok: Option<String>,
    pub cancel: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Passphrase(pub String);

impl std::fmt::Debug for Passphrase {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Passphrase(not shown)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    Picked(String),
    Passphrase(Passphrase),
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageReply {
    Yes,
    No,
    Picked(String),
    Passphrase(Passphrase),
    Dismissed,
    PasskeyFailed,
}

impl Question {
    pub fn yes_or_no(text: &str, passkey: bool) -> Result<Question> {
        check_text(text)?;
        Ok(Question {
            text: text.to_string(),
            asks: Asks::YesOrNo {
                passkey,
                labels: None,
            },
        })
    }

    pub fn yes_or_no_from_gpg(text: &str, labels: Labels) -> Question {
        Question {
            text: text_from_gpg(text),
            asks: Asks::YesOrNo {
                passkey: false,
                labels: Some(Labels {
                    ok: label_from_gpg(&labels.ok),
                    not_ok: labels.not_ok.as_deref().map(label_from_gpg),
                    cancel: label_from_gpg(&labels.cancel),
                }),
            },
        }
    }

    pub fn passphrase(text: &str, prompt: &str, error: Option<&str>) -> Question {
        Question {
            text: text_from_gpg(text),
            asks: Asks::Passphrase {
                prompt: label_from_gpg(prompt),
                error: error.map(|error| one_line_of_at_most(error, LONGEST_TEXT)),
            },
        }
    }

    pub fn notice(text: &str, ok: &str) -> Question {
        Question {
            text: text_from_gpg(text),
            asks: Asks::Notice {
                ok: label_from_gpg(ok),
            },
        }
    }

    pub fn pick(text: &str, choices: &[String]) -> Result<Question> {
        check_text(text)?;
        if !CHOICES.contains(&choices.len()) {
            return Err("a pick has two to eight choices".into());
        }
        if !choices
            .iter()
            .all(|choice| is_one_line_of_at_most(choice, LONGEST_CHOICE))
        {
            return Err("a choice is one line of 1 to 40 characters".into());
        }
        Ok(Question {
            text: text.to_string(),
            asks: Asks::Pick(choices.to_vec()),
        })
    }

    pub fn needs_the_passkey(&self) -> bool {
        matches!(self.asks, Asks::YesOrNo { passkey: true, .. })
    }

    pub fn settled_by(&self, reply: PageReply) -> Option<Result<Reply>> {
        match (&self.asks, reply) {
            (Asks::YesOrNo { passkey: false, .. }, PageReply::Yes) => Some(Ok(Reply::Yes)),
            (Asks::YesOrNo { labels, .. }, PageReply::No)
                if labels.as_ref().is_none_or(|labels| labels.not_ok.is_some()) =>
            {
                Some(Ok(Reply::No))
            }
            (
                Asks::YesOrNo {
                    labels: Some(_), ..
                },
                PageReply::Dismissed,
            ) => Some(Ok(Reply::Dismissed)),
            (Asks::YesOrNo { passkey: true, .. }, PageReply::PasskeyFailed) => {
                Some(Err(PASSKEY_CHECK_FAILED.into()))
            }
            (Asks::Pick(choices), PageReply::Picked(choice)) if choices.contains(&choice) => {
                Some(Ok(Reply::Picked(choice)))
            }
            (Asks::Passphrase { .. }, PageReply::Passphrase(passphrase)) => {
                Some(Ok(Reply::Passphrase(passphrase)))
            }
            (Asks::Pick(_) | Asks::Passphrase { .. }, PageReply::Dismissed) => {
                Some(Ok(Reply::Dismissed))
            }
            (Asks::Notice { .. }, PageReply::Yes) => Some(Ok(Reply::Yes)),
            _ => None,
        }
    }

    pub fn settled_by_a_passed_passkey_check(&self) -> Option<Result<Reply>> {
        self.needs_the_passkey().then_some(Ok(Reply::Yes))
    }
}

fn text_from_gpg(text: &str) -> String {
    text.chars()
        .filter(|&character| character == '\n' || !breaks_or_controls_a_line(character))
        .take(LONGEST_TEXT_FROM_GPG)
        .collect()
}

fn label_from_gpg(label: &str) -> String {
    one_line_of_at_most(label, LONGEST_LABEL)
}

fn one_line_of_at_most(text: &str, characters: usize) -> String {
    text.replace('\n', " ")
        .chars()
        .filter(|&character| !breaks_or_controls_a_line(character))
        .take(characters)
        .collect()
}

fn check_text(text: &str) -> Result<()> {
    if is_one_line_of_at_most(text, LONGEST_TEXT) {
        Ok(())
    } else {
        Err("the text is one line of 1 to 200 characters".into())
    }
}

fn is_one_line_of_at_most(text: &str, characters: usize) -> bool {
    let count = text.chars().count();
    (1..=characters).contains(&count)
        && !text.trim().is_empty()
        && !text.chars().any(breaks_or_controls_a_line)
}

fn breaks_or_controls_a_line(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_text_is_one_line_of_up_to_two_hundred_characters() {
        let refused = Err("the text is one line of 1 to 200 characters".to_string());

        assert!(Question::yes_or_no(&"é".repeat(200), false).is_ok());
        assert_eq!(Question::yes_or_no(&"a".repeat(201), false), refused);
        assert_eq!(Question::yes_or_no("", false), refused);
        assert_eq!(Question::yes_or_no("deploy?\nnow", false), refused);
        assert_eq!(Question::yes_or_no("deploy?\u{2028}now", false), refused);
        assert_eq!(Question::yes_or_no("   ", false), refused);
    }

    #[test]
    fn a_pick_has_two_to_eight_choices_of_up_to_forty_characters() {
        let eight = choices(&["a", "b", "c", "d", "e", "f", "g", "h"]);
        let nine = choices(&["a", "b", "c", "d", "e", "f", "g", "h", "i"]);

        assert!(Question::pick("Where?", &eight).is_ok());
        assert_eq!(
            Question::pick("Where?", &nine),
            Err("a pick has two to eight choices".into())
        );
        assert_eq!(
            Question::pick("Where?", &choices(&["test"])),
            Err("a pick has two to eight choices".into())
        );
        assert_eq!(
            Question::pick("Where?", &[String::from("test"), "x".repeat(41)]),
            Err("a choice is one line of 1 to 40 characters".into())
        );
        assert_eq!(
            Question::pick("Where?", &choices(&["test", ""])),
            Err("a choice is one line of 1 to 40 characters".into())
        );
        assert_eq!(
            Question::pick("Where?", &choices(&[" ", "  "])),
            Err("a choice is one line of 1 to 40 characters".into())
        );
    }

    #[test]
    fn a_page_says_yes_to_a_passkey_question_only_through_the_passkey_check() {
        let question = Question::yes_or_no("Drop it?", true).unwrap();

        assert_eq!(question.settled_by(PageReply::Yes), None);
        assert_eq!(question.settled_by(PageReply::No), Some(Ok(Reply::No)));
        assert_eq!(
            question.settled_by(PageReply::PasskeyFailed),
            Some(Err("the passkey check failed".into()))
        );
        assert_eq!(
            question.settled_by_a_passed_passkey_check(),
            Some(Ok(Reply::Yes))
        );
    }

    #[test]
    fn a_passed_passkey_check_settles_no_question_that_did_not_ask_for_it() {
        let question = Question::yes_or_no("Deploy?", false).unwrap();

        assert_eq!(question.settled_by_a_passed_passkey_check(), None);
        assert_eq!(question.settled_by(PageReply::PasskeyFailed), None);
    }

    #[test]
    fn a_pick_is_settled_only_by_one_of_its_choices_or_dismiss() {
        let question = Question::pick("Where?", &choices(&["test", "staging"])).unwrap();

        assert_eq!(
            question.settled_by(PageReply::Picked("staging".into())),
            Some(Ok(Reply::Picked("staging".into())))
        );
        assert_eq!(question.settled_by(PageReply::Picked("prod".into())), None);
        assert_eq!(question.settled_by(PageReply::Yes), None);
        assert_eq!(
            question.settled_by(PageReply::Dismissed),
            Some(Ok(Reply::Dismissed))
        );
    }

    fn labels(not_ok: Option<&str>) -> Labels {
        Labels {
            ok: "Delete key".into(),
            not_ok: not_ok.map(str::to_string),
            cancel: "Cancel".into(),
        }
    }

    #[test]
    fn a_text_from_gpg_keeps_its_lines_and_loses_control_characters_and_what_is_over_a_thousand() {
        let question = Question::passphrase("Unlock\r\n\x1b[2Jthe key\u{2028}now", "", None);
        let long = Question::passphrase(&"é".repeat(1001), "", None);

        assert_eq!(question.text, "Unlock\n[2Jthe keynow");
        assert_eq!(long.text, "é".repeat(1000));
    }

    #[test]
    fn labels_and_the_error_from_gpg_are_one_line() {
        let question = Question::passphrase("", &"p".repeat(41), Some("Bad\nPassphrase\x07"));

        assert_eq!(
            question.asks,
            Asks::Passphrase {
                prompt: "p".repeat(40),
                error: Some("Bad Passphrase".into())
            }
        );
    }

    #[test]
    fn a_passphrase_question_is_settled_by_a_passphrase_or_dismiss() {
        let question = Question::passphrase("Unlock", "Passphrase", None);
        let typed = Passphrase("correct horse".into());

        assert_eq!(
            question.settled_by(PageReply::Passphrase(typed.clone())),
            Some(Ok(Reply::Passphrase(typed.clone())))
        );
        assert_eq!(
            question.settled_by(PageReply::Dismissed),
            Some(Ok(Reply::Dismissed))
        );
        assert_eq!(question.settled_by(PageReply::Yes), None);
        assert_eq!(
            Question::yes_or_no("Deploy?", false)
                .unwrap()
                .settled_by(PageReply::Passphrase(typed)),
            None
        );
    }

    #[test]
    fn a_labelled_question_takes_no_only_when_it_shows_a_button_for_it() {
        let three = Question::yes_or_no_from_gpg("Delete?", labels(Some("No")));
        let two = Question::yes_or_no_from_gpg("Delete?", labels(None));

        assert_eq!(three.settled_by(PageReply::Yes), Some(Ok(Reply::Yes)));
        assert_eq!(three.settled_by(PageReply::No), Some(Ok(Reply::No)));
        assert_eq!(
            three.settled_by(PageReply::Dismissed),
            Some(Ok(Reply::Dismissed))
        );
        assert_eq!(two.settled_by(PageReply::No), None);
        assert_eq!(
            Question::yes_or_no("Deploy?", false)
                .unwrap()
                .settled_by(PageReply::Dismissed),
            None
        );
    }

    #[test]
    fn a_notice_is_settled_by_its_one_button() {
        let notice = Question::notice("The card was removed.", "OK");

        assert_eq!(notice.settled_by(PageReply::Yes), Some(Ok(Reply::Yes)));
        assert_eq!(notice.settled_by(PageReply::No), None);
        assert_eq!(notice.settled_by(PageReply::Dismissed), None);
    }

    #[test]
    fn a_passphrase_prints_nothing_of_itself_in_debug() {
        let reply = Reply::Passphrase(Passphrase("correct horse".into()));

        assert_eq!(format!("{reply:?}"), "Passphrase(Passphrase(not shown))");
    }
}

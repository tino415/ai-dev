use crate::core::Result;

pub const ANOTHER_QUESTION_WAITS: &str = "another question is waiting for its answer";
pub const PASSKEY_CHECK_FAILED: &str = "the passkey check failed";
const LONGEST_TEXT: usize = 200;
const LONGEST_CHOICE: usize = 40;
const CHOICES: std::ops::RangeInclusive<usize> = 2..=8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub asks: Asks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asks {
    YesOrNo { passkey: bool },
    Pick(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    Picked(String),
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageReply {
    Yes,
    No,
    Picked(String),
    Dismissed,
    PasskeyFailed,
}

impl Question {
    pub fn yes_or_no(text: &str, passkey: bool) -> Result<Question> {
        check_text(text)?;
        Ok(Question {
            text: text.to_string(),
            asks: Asks::YesOrNo { passkey },
        })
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
        self.asks == Asks::YesOrNo { passkey: true }
    }

    pub fn settled_by(&self, reply: PageReply) -> Option<Result<Reply>> {
        match (&self.asks, reply) {
            (Asks::YesOrNo { passkey: false }, PageReply::Yes) => Some(Ok(Reply::Yes)),
            (Asks::YesOrNo { .. }, PageReply::No) => Some(Ok(Reply::No)),
            (Asks::YesOrNo { passkey: true }, PageReply::PasskeyFailed) => {
                Some(Err(PASSKEY_CHECK_FAILED.into()))
            }
            (Asks::Pick(choices), PageReply::Picked(choice)) if choices.contains(&choice) => {
                Some(Ok(Reply::Picked(choice)))
            }
            (Asks::Pick(_), PageReply::Dismissed) => Some(Ok(Reply::Dismissed)),
            _ => None,
        }
    }

    pub fn settled_by_a_passed_passkey_check(&self) -> Option<Result<Reply>> {
        self.needs_the_passkey().then_some(Ok(Reply::Yes))
    }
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
}

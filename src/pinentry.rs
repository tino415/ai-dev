use std::io::{BufRead, Write};
use std::path::Path;

use crate::core::Result;
use crate::page_asks;
use crate::question::{Labels, Question, Reply};

pub const USER_DATA: &str = "PINENTRY_USER_DATA";
const USER_DATA_PREFIX: &str = "ai-dev:";

const CANCELLED: Response = Response::Error("83886179 Operation cancelled");
const NOT_CONFIRMED: Response = Response::Error("83886194 Not confirmed");
const COULD_NOT_ASK: Response = Response::Error("83886081 General error");
const UNKNOWN_COMMAND: Response = Response::Error("536871187 Unknown IPC command");

const DEFAULT_OK: &str = "OK";
const DEFAULT_CANCEL: &str = "Cancel";
const LONGEST_LINE: usize = 1000;
const DATA: &str = "D ";

pub fn user_data_naming(session: &str) -> String {
    format!("{USER_DATA_PREFIX}{session}")
}

pub fn session_named_in(user_data: &str) -> Option<&str> {
    user_data
        .strip_prefix(USER_DATA_PREFIX)
        .filter(|session| !session.is_empty())
}

pub fn ask_on_the_page_of(
    data_dir: &Path,
    session: Option<&str>,
    question: &Question,
) -> Result<Reply> {
    let session = session.ok_or_else(|| format!("{USER_DATA} names no session"))?;
    page_asks::ask_the_page(data_dir, session, question)
}

pub fn answer_gpg_agent(
    mut commands: impl BufRead,
    mut responses: impl Write,
    ask: impl Fn(&Question) -> Result<Reply>,
) -> std::io::Result<()> {
    let mut texts = Texts::default();
    writeln!(responses, "OK Pleased to meet you")?;
    responses.flush()?;
    let mut line = Vec::new();
    while commands.read_until(b'\n', &mut line)? > 0 {
        let command = Command::from(line.trim_ascii_end());
        line.clear();
        if command.is_blank_or_a_comment() {
            continue;
        }
        let response = texts.respond_to(&command, &ask);
        response.write_to(&mut responses)?;
        responses.flush()?;
        if response == Response::Bye {
            break;
        }
    }
    Ok(())
}

struct Command {
    name: String,
    argument: String,
}

impl From<&[u8]> for Command {
    fn from(line: &[u8]) -> Self {
        let name_ends = line
            .iter()
            .position(|byte| byte.is_ascii_whitespace())
            .unwrap_or(line.len());
        let (name, argument) = line.split_at(name_ends);
        Command {
            name: String::from_utf8_lossy(name).to_ascii_uppercase(),
            argument: percent_decoded(argument.trim_ascii_start()),
        }
    }
}

impl Command {
    fn is_blank_or_a_comment(&self) -> bool {
        self.name.is_empty() || self.name.starts_with('#')
    }
}

#[derive(Default)]
struct Texts {
    description: String,
    prompt: String,
    error: Option<String>,
    ok: Option<String>,
    not_ok: Option<String>,
    cancel: Option<String>,
}

impl Texts {
    fn respond_to(
        &mut self,
        command: &Command,
        ask: impl Fn(&Question) -> Result<Reply>,
    ) -> Response {
        let argument = command.argument.as_str();
        match command.name.as_str() {
            "GETPIN" => self.passphrase_from(ask),
            "CONFIRM" if argument.contains("--one-button") => self.notice_through(ask),
            "CONFIRM" => self.confirmation_from(ask),
            "MESSAGE" => self.notice_through(ask),
            "GETINFO" => information_about(argument),
            "BYE" => Response::Bye,
            "SETDESC" => keep(&mut self.description, argument.to_string()),
            "SETPROMPT" => keep(&mut self.prompt, without_its_colon(argument)),
            "SETERROR" => keep(&mut self.error, unless_empty(argument.to_string())),
            "SETOK" => keep(&mut self.ok, unless_empty(without_accelerators(argument))),
            "SETNOTOK" => keep(
                &mut self.not_ok,
                unless_empty(without_accelerators(argument)),
            ),
            "SETCANCEL" => keep(
                &mut self.cancel,
                unless_empty(without_accelerators(argument)),
            ),
            "RESET" => keep(self, Texts::default()),
            "OPTION" | "NOP" | "SETTITLE" | "SETKEYINFO" | "SETREPEAT" | "SETREPEATERROR"
            | "SETREPEATOK" | "SETQUALITYBAR" | "SETQUALITYBAR_TT" | "SETGENPIN"
            | "SETGENPIN_TT" | "SETTIMEOUT" | "CLEARPASSPHRASE" => Response::Ok,
            _ => UNKNOWN_COMMAND,
        }
    }

    fn passphrase_from(&mut self, ask: impl Fn(&Question) -> Result<Reply>) -> Response {
        let error = self.error.take();
        let question = Question::passphrase(&self.description, &self.prompt, error.as_deref());
        match ask(&question) {
            Ok(Reply::Passphrase(passphrase)) => Response::Data(passphrase.0),
            Ok(Reply::Dismissed) => CANCELLED,
            _ => COULD_NOT_ASK,
        }
    }

    fn confirmation_from(&self, ask: impl Fn(&Question) -> Result<Reply>) -> Response {
        let labels = Labels {
            ok: self.ok_label(),
            not_ok: self.not_ok.clone(),
            cancel: self.cancel.clone().unwrap_or(DEFAULT_CANCEL.into()),
        };
        match ask(&Question::yes_or_no_from_gpg(&self.description, labels)) {
            Ok(Reply::Yes) => Response::Ok,
            Ok(Reply::No) => NOT_CONFIRMED,
            Ok(Reply::Dismissed) => CANCELLED,
            _ => COULD_NOT_ASK,
        }
    }

    fn notice_through(&self, ask: impl Fn(&Question) -> Result<Reply>) -> Response {
        match ask(&Question::notice(&self.description, &self.ok_label())) {
            Ok(Reply::Yes) => Response::Ok,
            _ => COULD_NOT_ASK,
        }
    }

    fn ok_label(&self) -> String {
        self.ok.clone().unwrap_or(DEFAULT_OK.into())
    }
}

fn keep<T>(kept: &mut T, given: T) -> Response {
    *kept = given;
    Response::Ok
}

fn information_about(what: &str) -> Response {
    match what {
        "flavor" => Response::Data("ai-dev".into()),
        "version" => Response::Data(env!("CARGO_PKG_VERSION").into()),
        "ttyinfo" => {
            let (user, group) = unsafe { (libc::geteuid(), libc::getegid()) };
            Response::Data(format!("- - - - {user}/{group} -"))
        }
        "pid" => Response::Data(std::process::id().to_string()),
        _ => UNKNOWN_COMMAND,
    }
}

fn unless_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn without_its_colon(prompt: &str) -> String {
    prompt.trim_end().trim_end_matches(':').to_string()
}

fn without_accelerators(label: &str) -> String {
    let mut characters = label.chars();
    let mut shown = String::new();
    while let Some(character) = characters.next() {
        match character {
            '_' => shown.extend(characters.next()),
            _ => shown.push(character),
        }
    }
    shown
}

fn percent_decoded(escaped: &[u8]) -> String {
    let mut decoded = Vec::new();
    let mut rest = escaped;
    while let [first, after @ ..] = rest {
        match (first, after.split_at_checked(2).and_then(hex_byte)) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                rest = &after[2..];
            }
            _ => {
                decoded.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_byte((digits, _): (&[u8], &[u8])) -> Option<u8> {
    let mut byte = [0];
    hex::decode_to_slice(digits, &mut byte).ok()?;
    Some(byte[0])
}

#[derive(PartialEq, Eq)]
enum Response {
    Ok,
    Bye,
    Data(String),
    Error(&'static str),
}

impl Response {
    fn write_to(&self, responses: &mut impl Write) -> std::io::Result<()> {
        match self {
            Response::Ok => writeln!(responses, "OK"),
            Response::Bye => writeln!(responses, "OK closing connection"),
            Response::Error(error) => writeln!(responses, "ERR {error}"),
            Response::Data(data) => {
                for line in data_lines(data) {
                    writeln!(responses, "{line}")?;
                }
                writeln!(responses, "OK")
            }
        }
    }
}

fn data_lines(data: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::from(DATA);
    for character in data.chars() {
        let escaped = percent_escaped(character);
        if line.len() + escaped.len() + "\n".len() >= LONGEST_LINE {
            lines.push(std::mem::replace(&mut line, DATA.into()));
        }
        line.push_str(&escaped);
    }
    if line != DATA {
        lines.push(line);
    }
    lines
}

fn percent_escaped(character: char) -> String {
    match character {
        '%' => "%25".into(),
        '\r' => "%0D".into(),
        '\n' => "%0A".into(),
        _ => character.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::Passphrase;

    #[test]
    fn a_text_is_percent_decoded_and_a_stray_percent_stays() {
        assert_eq!(percent_decoded(b"key:%0A%22Dev%22"), "key:\n\"Dev\"");
        assert_eq!(percent_decoded(b"na%C3%AFve"), "naïve");
        assert_eq!(percent_decoded(b"100% sure %"), "100% sure %");
    }

    #[test]
    fn a_label_loses_its_accelerator_underscore() {
        assert_eq!(without_accelerators("_OK"), "OK");
        assert_eq!(without_accelerators("Delete _key"), "Delete key");
        assert_eq!(without_accelerators("snake__case"), "snake_case");
    }

    #[test]
    fn a_long_passphrase_is_split_into_lines_under_a_thousand_bytes() {
        let typed = "%é".repeat(900);

        let lines = data_lines(&typed);

        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| line.len() + "\n".len() < 1000));
        let joined: String = lines.iter().map(|line| &line[DATA.len()..]).collect();
        assert_eq!(percent_decoded(joined.as_bytes()), typed);
    }

    #[test]
    fn a_passphrase_with_a_line_break_or_nothing_in_it_stays_one_answer() {
        let answer = |typed: &str| {
            let mut responses = Vec::new();
            answer_gpg_agent(&b"GETPIN\n"[..], &mut responses, |_| {
                Ok(Reply::Passphrase(Passphrase(typed.into())))
            })
            .unwrap();
            String::from_utf8(responses).unwrap()
        };

        assert_eq!(answer("a\r\nb"), "OK Pleased to meet you\nD a%0D%0Ab\nOK\n");
        assert_eq!(answer(""), "OK Pleased to meet you\nOK\n");
    }

    #[test]
    fn user_data_names_a_session_only_after_ai_devs_prefix() {
        assert_eq!(session_named_in(&user_data_naming("dev")), Some("dev"));
        assert_eq!(session_named_in("ai-dev:"), None);
        assert_eq!(session_named_in("other"), None);
    }
}

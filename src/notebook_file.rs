use crate::core::valid_name;
use crate::model::Block;

const NAME: &str = "Name:";
const DESCRIPTION: &str = "Description:";
const WHY: &str = "Why:";

pub struct SavedBlock {
    pub id: String,
    pub session: String,
    pub author: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub why: Option<String>,
    pub code: String,
}

pub fn serialize(notebook: &str, blocks: &[Block]) -> String {
    let mut text = format!("# {notebook}\n");
    for block in blocks.iter().filter(|block| !block.state.is_dropped()) {
        text.push('\n');
        let labels = [
            (NAME, &block.name),
            (DESCRIPTION, &block.description),
            (WHY, &block.why),
        ];
        for (label, value) in labels {
            if let Some(value) = value {
                text.push_str(&format!("{label} {}\n", one_line(value)));
            }
        }
        let fence = "`".repeat(longest_backtick_run(&block.code).max(2) + 1);
        text.push_str(&format!(
            "{fence}sh session={} author={} id={}\n{}\n{fence}\n",
            block.session, block.author, block.id, block.code
        ));
    }
    text
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileError {
    BlockWithoutId,
    RepeatedId(String),
    UnsafeId(String),
    RepeatedName(String),
    UnsafeName(String),
}

impl FileError {
    pub fn message(&self, notebook: &str) -> String {
        match self {
            FileError::BlockWithoutId => format!("{notebook}.md: a block has no id"),
            FileError::RepeatedId(id) => format!("{notebook}.md: block id {id} is used twice"),
            FileError::UnsafeId(id) => {
                format!("{notebook}.md: block id {id} uses more than a-z, A-Z, 0-9, - and _")
            }
            FileError::RepeatedName(name) => {
                format!("{notebook}.md: block name {name} is used twice")
            }
            FileError::UnsafeName(name) => format!(
                "{notebook}.md: block name {name} uses more than a-z, 0-9, - and _, or is over 40 characters"
            ),
        }
    }
}

pub fn parse(text: &str) -> Result<Vec<SavedBlock>, FileError> {
    let blocks = parse_blocks(text);
    check_ids(&blocks)?;
    check_names(&blocks)?;
    Ok(blocks)
}

fn check_names(blocks: &[SavedBlock]) -> Result<(), FileError> {
    let mut seen = std::collections::HashSet::new();
    for name in blocks.iter().filter_map(|block| block.name.as_deref()) {
        if !valid_name(name) {
            return Err(FileError::UnsafeName(name.to_string()));
        }
        if !seen.insert(name) {
            return Err(FileError::RepeatedName(name.to_string()));
        }
    }
    Ok(())
}

fn check_ids(blocks: &[SavedBlock]) -> Result<(), FileError> {
    let mut seen = std::collections::HashSet::new();
    for block in blocks {
        if block.id.is_empty() {
            return Err(FileError::BlockWithoutId);
        }
        if !block
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(FileError::UnsafeId(block.id.clone()));
        }
        if !seen.insert(block.id.as_str()) {
            return Err(FileError::RepeatedId(block.id.clone()));
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct Labels {
    pub name: Option<String>,
    pub description: Option<String>,
    pub why: Option<String>,
}

impl Labels {
    fn read(mut self, line: &str) -> Labels {
        let slots = [
            (NAME, &mut self.name),
            (DESCRIPTION, &mut self.description),
            (WHY, &mut self.why),
        ];
        let Some((slot, value)) = slots
            .into_iter()
            .find_map(|(label, slot)| line.strip_prefix(label).map(|value| (slot, value)))
        else {
            return Labels::default();
        };
        *slot = Some(value.trim().to_string()).filter(|value| !value.is_empty());
        self
    }
}

fn parse_blocks(text: &str) -> Vec<SavedBlock> {
    let mut blocks = Vec::new();
    let mut lines = text.lines();
    let mut labels = Labels::default();
    while let Some(line) = lines.next() {
        let fence_len = line.chars().take_while(|c| *c == '`').count();
        let info = &line[fence_len..];
        if fence_len < 3 || !info.starts_with("sh ") {
            labels = labels.read(line);
            continue;
        }
        let Labels {
            name,
            description,
            why,
        } = std::mem::take(&mut labels);
        let fence = "`".repeat(fence_len);
        let code: Vec<&str> = lines
            .by_ref()
            .take_while(|inner| inner.trim_end() != fence)
            .collect();
        blocks.push(SavedBlock {
            id: field(info, "id"),
            session: field(info, "session"),
            author: field(info, "author"),
            name,
            description,
            why,
            code: code.join("\n"),
        });
    }
    blocks
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn field(info: &str, name: &str) -> String {
    let prefix = format!("{name}=");
    info.split_whitespace()
        .find_map(|part| part.strip_prefix(&prefix))
        .unwrap_or_default()
        .to_string()
}

fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Home;

    fn nb() -> Home {
        Home::Notebook("nb".to_string())
    }

    #[test]
    fn round_trips_blocks_including_fences_in_code() {
        let mut block = Block::new(nb(), "prod", "echo '```'\nls", "claude-1");
        block.id = "abc".into();
        let parsed = parse(&serialize("nb", &[block])).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].code, "echo '```'\nls");
        assert_eq!(
            (
                parsed[0].session.as_str(),
                parsed[0].author.as_str(),
                parsed[0].id.as_str()
            ),
            ("prod", "claude-1", "abc")
        );
    }

    #[test]
    fn holds_no_output() {
        let mut block = Block::new(nb(), "prod", "ls", "human");
        block.output = Some("SECRET OUTPUT".into());
        assert!(!serialize("nb", &[block]).contains("SECRET OUTPUT"));
    }

    #[test]
    fn keeps_the_why_on_one_line_above_its_block_only() {
        let mut explained = Block::new(nb(), "prod", "ls", "claude-1");
        explained.why = Some("check the\nlogs".into());
        let plain = Block::new(nb(), "prod", "pwd", "human");
        let parsed = parse(&serialize("nb", &[explained, plain])).unwrap();
        assert_eq!(parsed[0].why.as_deref(), Some("check the logs"));
        assert_eq!(parsed[1].why, None);
    }

    #[test]
    fn loads_a_file_written_before_blocks_had_a_why() {
        let parsed = parse("# nb\n\n```sh session=prod author=human id=abc\nls\n```\n").unwrap();
        assert_eq!(
            (parsed[0].code.as_str(), parsed[0].why.as_deref()),
            ("ls", None)
        );
    }

    const NAMED: &str = "# nb\n\nName: pod-restarts\nDescription: Lists the pods.\nWhy: check the logs\n```sh session=prod author=claude-1 id=abc\nls\n```\n";

    #[test]
    fn a_named_block_round_trips_through_the_file() {
        let mut block = Block::new(nb(), "prod", "ls", "claude-1");
        block.id = "abc".into();
        block.name = Some("pod-restarts".into());
        block.description = Some("Lists the pods.".into());
        block.why = Some("check the logs".into());
        assert_eq!(serialize("nb", &[block]), NAMED);
        let parsed = parse(NAMED).unwrap();
        assert_eq!(
            (
                parsed[0].name.as_deref(),
                parsed[0].description.as_deref(),
                parsed[0].why.as_deref(),
                parsed[0].code.as_str(),
            ),
            (
                Some("pod-restarts"),
                Some("Lists the pods."),
                Some("check the logs"),
                "ls"
            )
        );
    }

    #[test]
    fn reads_the_labels_above_a_fence_in_any_order() {
        let text = "# nb\n\nWhy: check the logs\nName: pod-restarts\nDescription: Lists the pods.\n```sh session=prod author=claude-1 id=abc\nls\n```\n";
        let parsed = parse(text).unwrap();
        assert_eq!(
            (
                parsed[0].name.as_deref(),
                parsed[0].description.as_deref(),
                parsed[0].why.as_deref()
            ),
            (
                Some("pod-restarts"),
                Some("Lists the pods."),
                Some("check the logs")
            )
        );
    }

    #[test]
    fn another_line_between_the_labels_and_the_fence_drops_them() {
        let text = "# nb\n\nName: pod-restarts\nWhy: check the logs\n\n```sh session=prod author=claude-1 id=abc\nls\n```\n";
        let parsed = parse(text).unwrap();
        assert_eq!(
            (parsed[0].name.as_deref(), parsed[0].why.as_deref()),
            (None, None)
        );
    }

    #[test]
    fn a_label_with_an_empty_value_is_not_set() {
        let text =
            "# nb\n\nName:\nDescription: \n```sh session=prod author=human id=abc\nls\n```\n";
        let parsed = parse(text).unwrap();
        assert_eq!(
            (parsed[0].name.as_deref(), parsed[0].description.as_deref()),
            (None, None)
        );
    }

    #[test]
    fn loads_a_file_written_before_blocks_had_a_name() {
        let parsed = parse(
            "# nb\n\nWhy: check the logs\n```sh session=prod author=claude-1 id=abc\nls\n```\n",
        )
        .unwrap();
        assert_eq!(
            (
                parsed[0].name.as_deref(),
                parsed[0].description.as_deref(),
                parsed[0].why.as_deref()
            ),
            (None, None, Some("check the logs"))
        );
    }

    #[test]
    fn a_name_used_twice_is_an_error() {
        let text = "# nb\n\nName: pod-restarts\n```sh session=prod author=human id=abc\nls\n```\n\nName: pod-restarts\n```sh session=prod author=human id=def\npwd\n```\n";
        assert_eq!(
            parse(text).err().unwrap().message("nb"),
            "nb.md: block name pod-restarts is used twice"
        );
    }

    #[test]
    fn a_name_valid_name_refuses_is_an_error() {
        let text = "# nb\n\nName: Pod Restarts\n```sh session=prod author=human id=abc\nls\n```\n";
        assert_eq!(
            parse(text).err().unwrap().message("nb"),
            "nb.md: block name Pod Restarts uses more than a-z, 0-9, - and _, or is over 40 characters"
        );
    }

    #[test]
    fn a_block_without_an_id_is_an_error() {
        let error = parse("# nb\n\n```sh session=prod author=human\nls\n```\n")
            .err()
            .unwrap();
        assert_eq!(error.message("nb"), "nb.md: a block has no id");
    }

    #[test]
    fn an_id_used_twice_is_an_error() {
        let text = "# nb\n\n```sh session=prod author=human id=abc\nls\n```\n\n```sh session=prod author=human id=abc\npwd\n```\n";
        assert_eq!(
            parse(text).err().unwrap().message("nb"),
            "nb.md: block id abc is used twice"
        );
    }

    #[test]
    fn an_id_that_could_break_out_of_an_html_attribute_is_an_error() {
        let text =
            "# nb\n\n```sh session=prod author=human id=x\"onmouseover=\"alert(1)\nls\n```\n";
        assert_eq!(
            parse(text).err().unwrap().message("nb"),
            "nb.md: block id x\"onmouseover=\"alert(1) uses more than a-z, A-Z, 0-9, - and _"
        );
    }
}

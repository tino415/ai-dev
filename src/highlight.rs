use std::sync::LazyLock;

use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

use crate::html::esc;
use crate::model::Preset;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Shell,
    Elixir,
    Sql,
}

impl Language {
    pub fn of(preset: Preset) -> Language {
        match preset {
            Preset::Bash => Language::Shell,
            Preset::Iex => Language::Elixir,
            Preset::Psql | Preset::Mysql => Language::Sql,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Language::Shell => "bash",
            Language::Elixir => "elixir",
            Language::Sql => "sql",
        }
    }

    fn configuration(self) -> &'static HighlightConfiguration {
        match self {
            Language::Shell => &SHELL,
            Language::Elixir => &ELIXIR,
            Language::Sql => &SQL,
        }
    }
}

pub fn code_html(language: Option<Language>, code: &str) -> String {
    let mut classes = language
        .and_then(|language| classes_by_byte(language, code))
        .unwrap_or_else(|| vec![None; code.len()]);
    let variables = variable_ranges(code);
    for range in &variables {
        let outer = classes[range.start];
        classes[range.clone()].fill(outer);
    }
    runs_of_one_class(&classes)
        .map(|run| match classes[run.start] {
            Some(class) => format!(
                "<span class=\"{class}\">{}</span>",
                with_variables_marked(code, run, &variables)
            ),
            None => with_variables_marked(code, run, &variables),
        })
        .collect()
}

const CLASSES: [(&str, Option<&str>); 11] = [
    ("keyword", Some("k")),
    ("conditional", Some("k")),
    ("storageclass", Some("k")),
    ("type.qualifier", Some("k")),
    ("string", Some("s")),
    ("string.special.symbol", Some("n")),
    ("comment", Some("c")),
    ("comment.unused", None),
    ("number", Some("n")),
    ("float", Some("n")),
    ("boolean", Some("n")),
];

static SHELL: LazyLock<HighlightConfiguration> = LazyLock::new(|| {
    configured(
        "bash",
        HighlightConfiguration::new(
            tree_sitter_bash::LANGUAGE.into(),
            "bash",
            tree_sitter_bash::HIGHLIGHT_QUERY,
            "",
            "",
        ),
    )
});

static ELIXIR: LazyLock<HighlightConfiguration> = LazyLock::new(|| {
    configured(
        "elixir",
        HighlightConfiguration::new(
            tree_sitter_elixir::LANGUAGE.into(),
            "elixir",
            tree_sitter_elixir::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
    )
});

static SQL: LazyLock<HighlightConfiguration> = LazyLock::new(|| {
    configured(
        "sql",
        HighlightConfiguration::new(
            tree_sitter_sequel::LANGUAGE.into(),
            "sql",
            &tree_sitter_sequel::HIGHLIGHTS_QUERY.replace(" @spell", ""),
            "",
            "",
        ),
    )
});

fn configured(
    name: &str,
    compiled: Result<HighlightConfiguration, impl std::fmt::Display>,
) -> HighlightConfiguration {
    let mut configuration = compiled
        .unwrap_or_else(|error| panic!("the {name} highlight query does not compile: {error}"));
    configuration.configure(&CLASSES.map(|(name, _)| name));
    configuration
}

fn classes_by_byte(language: Language, code: &str) -> Option<Vec<Option<&'static str>>> {
    let mut highlighter = Highlighter::new();
    let events = highlighter
        .highlight(
            language.configuration(),
            code.as_bytes(),
            None,
            None,
            |_| None,
        )
        .ok()?;
    let mut classes = vec![None; code.len()];
    let mut open: Vec<Option<&'static str>> = Vec::new();
    for event in events {
        match event.ok()? {
            HighlightEvent::HighlightStart(highlight) => open.push(CLASSES[highlight.0].1),
            HighlightEvent::HighlightEnd => {
                open.pop();
            }
            HighlightEvent::Source { start, end } => {
                let innermost = open.iter().rev().find_map(|class| *class);
                classes[start..end].fill(innermost);
            }
        }
    }
    Some(classes)
}

fn variable_ranges(code: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut from = 0;
    while let Some(start) = code[from..].find("{{").map(|at| from + at) {
        let Some(length) = code[start..].find("}}") else {
            break;
        };
        let end = start + length + 2;
        ranges.push(start..end);
        from = end;
    }
    ranges
}

fn runs_of_one_class(
    classes: &[Option<&'static str>],
) -> impl Iterator<Item = std::ops::Range<usize>> {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start == classes.len() {
            return None;
        }
        let length = classes[start..]
            .iter()
            .take_while(|class| **class == classes[start])
            .count();
        let run = start..start + length;
        start = run.end;
        Some(run)
    })
}

fn with_variables_marked(
    code: &str,
    run: std::ops::Range<usize>,
    variables: &[std::ops::Range<usize>],
) -> String {
    let mut html = String::new();
    let mut at = run.start;
    for variable in variables
        .iter()
        .filter(|variable| variable.start >= run.start && variable.end <= run.end)
    {
        html.push_str(&esc(&code[at..variable.start]));
        html.push_str(&format!(
            "<span class=\"var\">{}</span>",
            esc(&code[variable.clone()])
        ));
        at = variable.end;
    }
    html.push_str(&esc(&code[at..run.end]));
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_colours_a_keyword_a_string_a_number_and_a_comment() {
        assert_eq!(
            code_html(
                Some(Language::Shell),
                "if true; then echo \"hi\" 2>&1; fi # done"
            ),
            "<span class=\"k\">if</span> true; <span class=\"k\">then</span> echo <span class=\"s\">&quot;hi&quot;</span> \
<span class=\"n\">2</span>&gt;&amp;1; <span class=\"k\">fi</span> <span class=\"c\"># done</span>"
        );
    }

    #[test]
    fn elixir_colours_a_keyword_a_string_a_number_and_a_comment() {
        assert_eq!(
            code_html(
                Some(Language::Elixir),
                "import Ecto.Query\nlimit(\"stuck\", 50) # one per line"
            ),
            "<span class=\"k\">import</span> Ecto.Query\nlimit(<span class=\"s\">&quot;stuck&quot;</span>, \
<span class=\"n\">50</span>) <span class=\"c\"># one per line</span>"
        );
    }

    #[test]
    fn sql_colours_a_keyword_a_string_a_number_and_a_comment() {
        assert_eq!(
            code_html(
                Some(Language::Sql),
                "SELECT queue FROM oban_jobs WHERE state = 'available' LIMIT 50; -- per queue"
            ),
            "<span class=\"k\">SELECT</span> queue <span class=\"k\">FROM</span> oban_jobs <span class=\"k\">WHERE</span> state = \
<span class=\"s\">'available'</span> <span class=\"k\">LIMIT</span> <span class=\"n\">50</span>; <span class=\"c\">-- per queue</span>"
        );
    }

    #[test]
    fn a_variable_keeps_its_mark_inside_an_elixir_string() {
        assert_eq!(
            code_html(Some(Language::Elixir), "j.queue == \"{{queue}}\""),
            "j.queue == <span class=\"s\">&quot;<span class=\"var\">{{queue}}</span>&quot;</span>"
        );
    }

    #[test]
    fn a_script_whose_session_is_gone_stays_plain_and_escaped() {
        assert_eq!(
            code_html(None, "SCAN 0 MATCH <session:*> COUNT {{count}} & \"x\""),
            "SCAN 0 MATCH &lt;session:*&gt; COUNT <span class=\"var\">{{count}}</span> &amp; &quot;x&quot;"
        );
    }

    #[test]
    fn each_preset_names_its_language() {
        assert_eq!(Language::of(Preset::Bash), Language::Shell);
        assert_eq!(Language::of(Preset::Iex), Language::Elixir);
        assert_eq!(Language::of(Preset::Psql), Language::Sql);
        assert_eq!(Language::of(Preset::Mysql), Language::Sql);
    }
}

//! Cloud-init's user data: the text that sets up an instance on its first
//! start. It can hold passwords and keys, so no error quotes it.

pub mod snippets;

use std::collections::{HashMap, HashSet};

use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

/// The longest text, in bytes.
const MAX: usize = 64 * 1024;

/// Lists and mappings inside each other. No real text comes near it.
const MAX_DEPTH: usize = 100;

/// Whether cloud-init would take the text. The error is fit for the user.
pub fn check(text: &str) -> Result<(), String> {
    check_length(text)?;
    let first = text
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', '\t', '\r']);
    if first.starts_with("#!") || first == "## template: jinja" {
        return Ok(());
    }
    if first != "#cloud-config" {
        return Err("has to start with #cloud-config or #!".into());
    }
    check_yaml(text)
}

/// Whether cloud-init would take the text as network config: YAML like the
/// user data, without the header. The error is fit for the user.
pub fn check_network(text: &str) -> Result<(), String> {
    check_length(text)?;
    check_yaml(text)
}

fn check_length(text: &str) -> Result<(), String> {
    if text.len() > MAX {
        return Err("at most 64 KiB".into());
    }
    Ok(())
}

/// Whether the YAML is one mapping without a key given twice, or empty. Only its
/// events are read: a tree would expand the aliases, and take a stack frame for
/// each level.
fn check_yaml(text: &str) -> Result<(), String> {
    // Never with the parser's own text, which can quote the YAML.
    let at = |mark: &Marker, why: &str| {
        let (line, column) = (mark.line(), mark.col() + 1);
        format!("line {line}, column {column}: {why}")
    };
    let invalid = |mark: &Marker| at(mark, "not valid YAML");
    let too_deep = || "nested too deeply".to_owned();
    // For each line, its first tab if that is in the indent, and the indent's end.
    let tabs: Vec<Option<(usize, usize)>> = text
        .split('\n')
        .map(|line| {
            let mut indent = line.chars().take_while(|c| c.is_whitespace());
            let end = indent.clone().count();
            Some((indent.position(|c| c == '\t')?, end))
        })
        .collect();
    let mut parser = Parser::new_from_str(text);
    let (mut depth, mut documents) = (0, 0);
    let mut scalars = HashMap::new();
    // In the root mapping, a key and a value take turns.
    let (mut keys, mut is_key) = (HashSet::new(), true);
    loop {
        let (event, mark) = parser.next_token().map_err(|e| {
            // Its own limit, met while it looks ahead inside `[` or `{`.
            if e.info() == "recursion limit exceeded" {
                too_deep()
            } else {
                invalid(e.marker())
            }
        })?;
        if let Event::Scalar(value, style, ..) = &event
            && let Some(scalar) = Scalar::new(*style, value)
        {
            scalars.insert((mark.line(), mark.col()), scalar);
        }
        if depth == 1 && event != Event::MappingEnd {
            if let Event::Scalar(key, ..) = &event
                && is_key
                && !keys.insert(key.clone())
            {
                return Err(at(&mark, "given twice"));
            }
            is_key = !is_key;
        }
        let is_root = depth == 0;
        let fits_root = match event {
            Event::StreamEnd => {
                return match stray_tab(text, &scalars) {
                    Some((line, column)) => {
                        Err(format!("line {line}, column {column}: not valid YAML"))
                    }
                    None => Ok(()),
                };
            }
            Event::DocumentStart => {
                documents += 1;
                // cloud-init drops a text with more than one.
                documents == 1
            }
            Event::MappingStart(..) => {
                depth += 1;
                true
            }
            Event::SequenceStart(..) => {
                depth += 1;
                false
            }
            Event::MappingEnd | Event::SequenceEnd => {
                depth -= 1;
                true
            }
            Event::Scalar(value, TScalarStyle::Plain, ..) => value.is_empty(),
            Event::Scalar(..) | Event::Alias(_) => false,
            Event::Nothing | Event::StreamStart | Event::DocumentEnd => true,
        };
        if is_root && !fits_root {
            return Err("has to be a list of settings (key: value)".into());
        }
        if depth > MAX_DEPTH {
            return Err(too_deep());
        }
        // This parser lets some tabs pass as indent; cloud-init's doesn't.
        if let Some(Some((tab, end))) = tabs.get(mark.line() - 1)
            && (tab + 1..=*end).contains(&mark.col())
        {
            return Err(invalid(&mark));
        }
    }
}

/// A scalar that can have tabs in it.
enum Scalar {
    /// Starts at the quote.
    Quoted(char),
    /// Starts at its first line's text, not at the `|` or `>`: its column is the
    /// indent of the whole block.
    Block,
}

impl Scalar {
    fn new(style: TScalarStyle, value: &str) -> Option<Scalar> {
        Some(match style {
            TScalarStyle::Plain => return None,
            TScalarStyle::SingleQuoted => Scalar::Quoted('\''),
            TScalarStyle::DoubleQuoted => Scalar::Quoted('"'),
            // Without text, it starts at whatever comes next.
            TScalarStyle::Literal | TScalarStyle::Folded => {
                return value.contains(|c: char| c != '\n').then_some(Scalar::Block);
            }
        })
    }
}

/// The line and column of the first tab that is neither in a comment nor in one
/// of the `scalars`, given by the line and column (from 0) each starts at.
/// cloud-init's parser refuses such a tab, also after a value or on a line of
/// its own, and cloud-init then ignores the whole text. This one takes it.
fn stray_tab(text: &str, scalars: &HashMap<(usize, usize), Scalar>) -> Option<(usize, usize)> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<Vec<char>> = text.split('\n').map(|l| l.chars().collect()).collect();
    let (mut row, mut col) = (0, 0);
    while let Some(line) = lines.get(row) {
        match scalars.get(&(row + 1, col)) {
            Some(Scalar::Quoted(quote)) => {
                (row, col) = end_of_quoted(&lines, row, col + 1, *quote)?;
                continue;
            }
            Some(Scalar::Block) => {
                (row, col) = (end_of_block(&lines, row, col), 0);
                continue;
            }
            None => {}
        }
        let is_comment = line.get(col) == Some(&'#')
            && (col == 0
                || matches!(
                    line[col - 1],
                    ' ' | ',' | '[' | ']' | '{' | '}' | '\'' | '"'
                ));
        if col >= line.len() || is_comment {
            (row, col) = (row + 1, 0);
            continue;
        }
        if line[col] == '\t' {
            return Some((row + 1, col + 1));
        }
        col += 1;
    }
    None
}

/// Where the text goes on after a quoted scalar whose content is at `row`, `col`.
fn end_of_quoted(
    lines: &[Vec<char>],
    mut row: usize,
    mut col: usize,
    quote: char,
) -> Option<(usize, usize)> {
    loop {
        let line = lines.get(row)?;
        match line.get(col) {
            None => (row, col) = (row + 1, 0),
            Some('\\') if quote == '"' => col += 2,
            Some(c) if *c != quote => col += 1,
            // Twice, it is a quote in the text.
            Some(_) if quote == '\'' && line.get(col + 1) == Some(&quote) => col += 2,
            Some(_) => return Some((row, col + 1)),
        }
    }
}

/// The first line after the block scalar that starts on line `row`.
fn end_of_block(lines: &[Vec<char>], row: usize, indent: usize) -> usize {
    let ends = |line: &Vec<char>| {
        line.iter()
            .position(|c| *c != ' ')
            .is_some_and(|i| i < indent)
    };
    let after = lines.iter().skip(row + 1).position(ends);
    after.map_or(lines.len(), |n| row + 1 + n)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn accepts() {
        for text in [
            "#cloud-config",
            "#cloud-config\n",
            "#cloud-config \n",
            "#cloud-config\t \r\n",
            "#cloud-config\n# nothing yet\n",
            "#cloud-config\n---\n",
            "#cloud-config\n---\n...\n",
            "#cloud-config\nuser:\n  name: harumi\npackages: [git, htop]\n",
            "#cloud-config\r\nuser:\r\n  name: harumi\r\n",
            "#cloud-config\n{\"packages\": [\"git\"]}",
            "#cloud-config\nwrite_files:\n- path: /a\n  content: |\n    a: [\n    \tb\n",
            // Tabs in text and in comments.
            "#cloud-config\na: \"b\tc\\\"\t\" #\td\ne: 'f''\tg\n  \th'\n",
            "#cloud-config\r\na: |2 #\tb\r\n\r\n   c\r\n  \td\r\n\r\ne: >-\r\n f\r\n \tf\r\n#\tg\r\n",
            "#cloud-config\na: |\n  b\tc\n\n  \td\ne: >1-\n  #\tf\n \tg\nh: |1\n \ti\n",
            "#cloud-config\na: |\nb: \"\t\"\nc: |+\n\n",
            "#cloud-config\na: [&x \"b\tc\", !!str 'd\te']\n",
            // Only the settings themselves have to differ.
            "#cloud-config\na: &x {b: b, c: c}\nb: a\nc: *x\nd: [a, a]\ne:\n",
            "#!/bin/sh\necho 'a: ['\n",
            "#!/bin/sh\r\n",
            "## template: jinja\n#cloud-config\n{% if a %}[{% endif %}\n",
            "## template: jinja \t\r\n#cloud-config\n",
        ] {
            assert_eq!(check(text), Ok(()), "{text:?}");
        }
        let longest = format!("#!/bin/sh\n{}", "#".repeat(MAX - 10));
        assert_eq!(check(&longest), Ok(()));
    }

    #[test]
    fn refuses() {
        let header = "has to start with #cloud-config or #!";
        let root = "has to be a list of settings (key: value)";
        for (text, why) in [
            ("", header),
            ("packages: [git]\n", header),
            ("\n#cloud-config\n", header),
            (" #cloud-config\n", header),
            ("#cloud-config-archive\n- a\n", header),
            ("#cloud-config\n- git\n", root),
            ("#cloud-config\n[git]\n", root),
            ("#cloud-config\ngit\n", root),
            ("#cloud-config\n'~'\n", root),
            // cloud-init reads one document and drops a text with more.
            ("#cloud-config\na: 1\n---\nb: 2\n", root),
            (
                "#cloud-config\nuser:\n\tname: x\n",
                "line 3, column 2: not valid YAML",
            ),
            (
                "#cloud-config\n\tuser: harumi\n",
                "line 2, column 2: not valid YAML",
            ),
            (
                "#cloud-config\nuser:\n \tname: x\n",
                "line 3, column 3: not valid YAML",
            ),
            (
                "#cloud-config\nuser: harumi\npackages: git]\nb: c: d\n",
                "line 4, column 5: not valid YAML",
            ),
            // cloud-init would take the last one without a word.
            (
                "#cloud-config\nuser: a\nruncmd: [user, user]\n\"user\": b\n",
                "line 4, column 1: given twice",
            ),
            (
                "#cloud-config\n{a: {b: 1}, c: [], a: 2}\n",
                "line 2, column 20: given twice",
            ),
            (
                "#cloud-config\na: *nobody\n",
                "line 2, column 4: not valid YAML",
            ),
        ] {
            assert_eq!(check(text), Err(why.to_owned()), "{text:?}");
        }
        let too_long = format!("#!/bin/sh\n{}", "#".repeat(MAX - 9));
        assert_eq!(check(&too_long), Err("at most 64 KiB".to_owned()));
    }

    /// PyYAML refuses each of these, and yaml-rust2 takes them.
    #[test]
    fn refuses_tabs_that_cloud_init_does() {
        for text in [
            "a: 1\n\t# c\nb: 2\n",
            "a: 1\n\t\nb: 2\n",
            "a: x\t\n",
            "a: x\t# c\n",
            "a: x\ty\n",
            "a:\tx\n",
            "a: \"x\"\t\n",
            "a: |\t\n  x\n",
            "a: |\n  x\n\t\nb: 1\n",
            "a: |\n  x\n \ty\nb: 1\n",
            "user:\n  name: harumi\n\t# note\npackages: [git]\n",
        ] {
            let Err(why) = check(&format!("#cloud-config\n{text}")) else {
                panic!("{text:?} was accepted");
            };
            assert!(why.ends_with(": not valid YAML"), "{text:?}: {why}");
        }
    }

    #[test]
    fn errors_never_quote_the_text() {
        for text in [
            "hunter2",
            "#hunter2",
            "#cloud-config\nhunter2",
            "#cloud-config\n- hunter2",
            "#cloud-config\npassword: hunter2: x",
            "#cloud-config\npassword: *hunter2",
            "#cloud-config\npassword: \"hunter2",
            "#cloud-config\npassword: \"hunter2\\q\"",
            "#cloud-config\npassword: !hunter2!x y",
            "#cloud-config\nhunter2: [",
            "#cloud-config\nhunter2: 1\nhunter2: 2",
        ] {
            let why = check(text).unwrap_err();
            assert!(!why.contains("hunter2"), "{text:?}: {why}");
        }
    }

    #[test]
    fn deep_nesting_is_refused() {
        let nested = |n| format!("#cloud-config\na: {}", "[".repeat(n));
        let deep = Err("nested too deeply".to_owned());
        assert_eq!(check(&nested(60_000)), deep);
        assert_eq!(check(&nested(100)), deep);
        let fits = format!("{}{}", nested(99), "]".repeat(99));
        assert_eq!(check(&fits), Ok(()));
    }

    #[test]
    fn aliases_are_not_expanded() {
        let mut text = "#cloud-config\na0: &a0 [x]\n".to_owned();
        for i in 1..=9 {
            let ten = vec![format!("*a{}", i - 1); 10].join(", ");
            text += &format!("a{i}: &a{i} [{ten}]\n");
        }
        let began = Instant::now();
        assert_eq!(check(&text), Ok(()));
        assert!(began.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_wide_indent_is_read_once() {
        let (indent, items) = (" ".repeat(32_000), "a,".repeat(15_000));
        let text = format!("#cloud-config\na: [\n{indent}{items}]\n");
        let began = Instant::now();
        assert_eq!(check(&text), Ok(()));
        assert!(began.elapsed() < Duration::from_secs(1));
    }
}

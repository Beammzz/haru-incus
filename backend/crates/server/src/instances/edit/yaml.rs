//! A [`Draft`] as YAML, for "Edit as YAML". The text can hold passwords, and
//! comes from a request, so no error quotes any of it.

use std::collections::BTreeMap;
use std::str::Chars;

use yaml_rust2::Yaml;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

use crate::instances::edit::draft::{Draft, hidden};
use crate::oci::create::has_control;

/// The root, `devices` and one device: nothing of a draft is deeper.
const MAX_DEPTH: usize = 3;

/// Keys whose values Incus takes more than one line in. `raw.*` is written line
/// by line into the config of what runs the instance, and asks for a fresh code
/// by itself; none of the others is. Credentials and SMBIOS data go to files; of
/// base64, line ends are skipped. `initial.*` is a VM's, for its NVRAM, and in no
/// LXC config.
pub(crate) const MORE_LINES: [&str; 9] = [
    "raw.",
    "cloud-init.",
    "user.",
    "security.syscalls.",
    "systemd.credential.",
    "systemd.credential-binary.",
    "smbios11.",
    "initial.secureboot.",
    "initial.nvram.",
];

/// What YAML takes for null, unquoted.
const NULLS: [&str; 5] = ["", "~", "null", "Null", "NULL"];

const EMPTY: &str = "a value is empty; write \"\" for an empty text";

/// A top-level key of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Description,
    Ephemeral,
    Profiles,
    Config,
    Devices,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Self::Description => "description",
            Self::Ephemeral => "ephemeral",
            Self::Profiles => "profiles",
            Self::Config => "config",
            Self::Devices => "devices",
        }
    }
}

/// What the text of an instance has.
pub const INSTANCE: &[Section] = &[
    Section::Description,
    Section::Ephemeral,
    Section::Profiles,
    Section::Config,
    Section::Devices,
];

/// What the text of a profile has.
pub const PROFILE: &[Section] = &[Section::Description, Section::Config, Section::Devices];

/// The names of the sections, for a message.
fn listed(sections: &[Section]) -> String {
    let names: Vec<String> = sections
        .iter()
        .map(|section| format!("`{}`", section.name()))
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// The text of a draft, with these sections of it. [`from_yaml`] gives them
/// back as they were.
pub fn to_yaml(draft: &Draft, sections: &[Section]) -> String {
    // Not yaml-rust2's emitter: its block strings lose line ends at the end
    // and break on a leading space.
    let mut out = String::new();
    for section in sections {
        match section {
            Section::Description => {
                entry(&mut out, "", "description", &draft.description);
            }
            Section::Ephemeral => out += &format!("ephemeral: {}\n", draft.ephemeral),
            Section::Profiles if draft.profiles.is_empty() => out += "profiles: []\n",
            Section::Profiles => {
                out += "profiles:\n";
                for name in &draft.profiles {
                    out += &format!("- {}\n", scalar(name));
                }
            }
            Section::Config if draft.config.is_empty() => out += "config: {}\n",
            Section::Config => {
                out += "config:\n";
                for (key, value) in &draft.config {
                    entry(&mut out, "  ", key, value);
                }
            }
            Section::Devices if draft.devices.is_empty() => out += "devices: {}\n",
            Section::Devices => {
                out += "devices:\n";
                for (name, device) in &draft.devices {
                    out += &key("  ", name);
                    out.push('\n');
                    for (name, value) in device {
                        entry(&mut out, "    ", name, value);
                    }
                }
            }
        }
    }
    out
}

/// Whether the character is only written as an escape.
fn escaped(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
        )
}

/// A string on one line: as it is where no YAML reader takes it for anything
/// else, else in quotes.
fn scalar(text: &str) -> String {
    let plain = text.starts_with(|c: char| c.is_alphanumeric() || c == '/')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-/:".contains(c))
        && !text.ends_with([' ', ':'])
        && !text.contains(": ")
        // Not a number, a boolean or null.
        && matches!(Yaml::from_str(text), Yaml::String(_))
        && !NULLS.contains(&text);
    if plain {
        return text.to_owned();
    }
    let mut quoted = String::from('"');
    for c in text.chars() {
        match c {
            '"' => quoted += "\\\"",
            '\\' => quoted += "\\\\",
            '\n' => quoted += "\\n",
            '\r' => quoted += "\\r",
            '\t' => quoted += "\\t",
            c if escaped(c) => quoted += &format!("\\u{:04x}", u32::from(c)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// `key:`, indented by `pad`.
fn key(pad: &str, name: &str) -> String {
    let name = scalar(name);
    // YAML takes no longer key without the `?`.
    if name.len() > 1000 {
        format!("{pad}? {name}\n{pad}:")
    } else {
        format!("{pad}{name}:")
    }
}

/// `key: value`, with text of more lines as a block where that keeps all of it.
fn entry(out: &mut String, pad: &str, name: &str, value: &str) {
    *out += &key(pad, name);
    // A block's indent is that of its first line.
    let block = value.contains('\n')
        && !value.starts_with([' ', '\t', '\n'])
        && value
            .chars()
            .all(|c| matches!(c, '\n' | '\t') || !escaped(c));
    if !block {
        *out += &format!(" {}\n", scalar(value));
        return;
    }
    // How many line ends it has at its end: none, one or all are kept.
    let (text, chomping) = match value.strip_suffix('\n') {
        None => (value, "-"),
        Some(text) if text.ends_with('\n') => (text, "+"),
        Some(text) => (text, ""),
    };
    *out += &format!(" |{chomping}\n");
    for line in text.split('\n') {
        if !line.is_empty() {
            *out += &format!("{pad}  {line}");
        }
        out.push('\n');
    }
}

/// What the text holds, with the line it is on: that of its key, in a mapping.
struct Node {
    line: usize,
    value: Value,
}

enum Value {
    /// As written, quoted or not.
    Text(String),
    /// YAML's null: nothing, `~` or `null`.
    Null,
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
}

fn at(line: usize, why: &str) -> String {
    format!("line {line}: {why}")
}

/// The line of an empty value. The parser marks it at what comes after it: in a
/// block list, behind the `-` of the next entry.
fn line_of_empty(text: &str, mark: Marker) -> usize {
    let lines: Vec<&str> = text.split('\n').take(mark.line()).collect();
    let found = lines.iter().enumerate().rev().find(|(i, line)| {
        let marked = i + 1 == mark.line();
        let end = if marked { mark.col() } else { line.len() };
        let part: String = line.chars().take(end).collect();
        let part = part.trim();
        !(part.is_empty() || part.starts_with('#') || (marked && part == "-"))
    });
    found.map_or(mark.line(), |(i, _)| i + 1)
}

/// The parser's events, one by one. Not yaml-rust2's loader: it makes numbers
/// of text, expands aliases and takes a stack frame for each level.
struct Reader<'a> {
    text: &'a str,
    parser: Parser<Chars<'a>>,
}

impl Reader<'_> {
    fn next(&mut self) -> Result<(Event, Marker), String> {
        // Never with the parser's own text, which can quote the YAML.
        let (event, mark) = self.parser.next_token().map_err(|e| {
            let why = match e.info() {
                "recursion limit exceeded" => "nested too deeply",
                _ => "not valid YAML",
            };
            at(e.marker().line(), why)
        })?;
        let (anchor, tag) = match &event {
            Event::Alias(_) => (true, false),
            Event::Scalar(_, _, anchor, tag) => (*anchor > 0, tag.is_some()),
            Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) => {
                (*anchor > 0, tag.is_some())
            }
            _ => (false, false),
        };
        if anchor {
            return Err(at(mark.line(), "anchors and aliases aren't taken"));
        }
        if tag {
            return Err(at(mark.line(), "tags (`!`) aren't taken"));
        }
        Ok((event, mark))
    }

    /// The value that `event` starts, `depth` lists and mappings down.
    fn node(&mut self, event: Event, mark: Marker, depth: usize) -> Result<Node, String> {
        let line = mark.line();
        let value = match event {
            Event::Scalar(text, style, ..) => {
                if style == TScalarStyle::Plain && NULLS.contains(&text.as_str()) {
                    Value::Null
                } else {
                    Value::Text(text)
                }
            }
            _ if depth >= MAX_DEPTH => return Err(at(line, "nested too deeply")),
            Event::SequenceStart(..) => {
                let mut items = Vec::new();
                loop {
                    let (event, mark) = self.next()?;
                    if event == Event::SequenceEnd {
                        break;
                    }
                    // Refused at once: finding its line reads the whole text.
                    if matches!(&event, Event::Scalar(t, TScalarStyle::Plain, ..) if t.is_empty()) {
                        return Err(at(line_of_empty(self.text, mark), EMPTY));
                    }
                    items.push(self.node(event, mark, depth + 1)?);
                }
                Value::List(items)
            }
            Event::MappingStart(..) => {
                let mut entries = BTreeMap::new();
                loop {
                    let (event, mark) = self.next()?;
                    let line = mark.line();
                    let key = match event {
                        Event::MappingEnd => break,
                        Event::Scalar(..) => self.node(event, mark, depth + 1)?.value,
                        _ => Value::Null,
                    };
                    let Value::Text(key) = key else {
                        return Err(at(line, "a key has to be a name"));
                    };
                    let (event, mark) = self.next()?;
                    let mut value = self.node(event, mark, depth + 1)?;
                    value.line = line;
                    if entries.insert(key, value).is_some() {
                        return Err(at(line, "given twice"));
                    }
                }
                Value::Map(entries.into_iter().collect())
            }
            _ => return Err(at(line, "not valid YAML")),
        };
        Ok(Node { line, value })
    }

    /// The one document of the text.
    fn document(&mut self) -> Result<Option<Node>, String> {
        let mut document = None;
        loop {
            let (event, mark) = self.next()?;
            match event {
                Event::StreamEnd => return Ok(document),
                Event::DocumentStart if document.is_some() => {
                    return Err(at(mark.line(), "only one document is taken"));
                }
                Event::StreamStart | Event::DocumentStart | Event::DocumentEnd => {}
                event => document = Some(self.node(event, mark, 0)?),
            }
        }
    }
}

/// A single value, as text.
fn text(node: Node) -> Result<String, String> {
    let why = match node.value {
        Value::Text(text) => return Ok(text),
        Value::Null => EMPTY,
        Value::List(_) | Value::Map(_) => "a value is a single value, not a list or a map",
    };
    Err(at(node.line, why))
}

fn device(node: Node) -> Result<BTreeMap<String, String>, String> {
    let entries = match node.value {
        Value::Map(entries) => entries,
        Value::Null => Vec::new(),
        _ => return Err(at(node.line, "a device is a list of settings (key: value)")),
    };
    let mut device = BTreeMap::new();
    for (key, value) in entries {
        device.insert(key, text(value)?);
    }
    if device.get("type").is_none_or(String::is_empty) {
        return Err(at(node.line, "a device needs a `type`"));
    }
    Ok(device)
}

/// `ephemeral`, which is nothing but `true` or `false`.
fn flag(node: Node) -> Result<bool, String> {
    match &node.value {
        Value::Text(text) if ["true", "True", "TRUE"].contains(&text.as_str()) => Ok(true),
        Value::Text(text) if ["false", "False", "FALSE"].contains(&text.as_str()) => Ok(false),
        _ => Err(at(node.line, "`ephemeral` is `true` or `false`")),
    }
}

fn names(node: Node) -> Result<Vec<String>, String> {
    let Value::List(items) = node.value else {
        return Err(at(node.line, "`profiles` is a list of names"));
    };
    items.into_iter().map(text).collect()
}

/// The entries of `config` or `devices`.
fn settings(node: Node, name: &str) -> Result<Vec<(String, Node)>, String> {
    match node.value {
        Value::Map(entries) => Ok(entries),
        _ => {
            let why = format!("`{name}` is a list of settings (key: value)");
            Err(at(node.line, &why))
        }
    }
}

/// The draft that the text says, which has each of these `sections` and no
/// other; what has no section is empty. The message has the line, and is fit
/// for the user.
pub fn from_yaml(yaml: &str, sections: &[Section]) -> Result<Draft, String> {
    let mut reader = Reader {
        text: yaml,
        parser: Parser::new_from_str(yaml),
    };
    let entries = match reader.document()? {
        None
        | Some(Node {
            value: Value::Null, ..
        }) => Vec::new(),
        Some(Node {
            value: Value::Map(entries),
            ..
        }) => entries,
        Some(node) => {
            let why = format!("has to be {}", listed(sections));
            return Err(at(node.line, &why));
        }
    };
    let mut entries: BTreeMap<String, Node> = entries.into_iter().collect();
    let unknown = entries
        .iter()
        .filter(|(key, _)| sections.iter().all(|section| section.name() != *key))
        .map(|(_, node)| node.line)
        .min();
    if let Some(line) = unknown {
        let why = format!("unknown key; only {} are taken", listed(sections));
        return Err(at(line, &why));
    }

    let mut draft = Draft::default();
    for &section in sections {
        let name = section.name();
        let hint = match section {
            Section::Description => "write `description: \"\"` for none".into(),
            Section::Ephemeral => "write `ephemeral: false`".into(),
            Section::Profiles => "write `profiles: []` to remove all".into(),
            Section::Config | Section::Devices => format!("write `{name}: {{}}` to remove all"),
        };
        // A section left out, or left empty by accident, doesn't say "none".
        let node = match entries.remove(name) {
            None => return Err(format!("`{name}` is missing; {hint}")),
            Some(Node {
                line,
                value: Value::Null,
            }) if section != Section::Ephemeral => {
                return Err(at(line, &format!("`{name}` is empty; {hint}")));
            }
            Some(node) => node,
        };
        match section {
            Section::Description => draft.description = text(node)?,
            Section::Ephemeral => draft.ephemeral = flag(node)?,
            Section::Profiles => draft.profiles = names(node)?,
            Section::Config => {
                for (key, value) in settings(node, name)? {
                    if hidden(&key) {
                        let why = "`volatile.`, `image.` and `user.incusui.` keys are the hub's \
                                   and can't be set";
                        return Err(at(value.line, why));
                    }
                    draft.config.insert(key, text(value)?);
                }
            }
            Section::Devices => {
                for (name, node) in settings(node, name)? {
                    draft.devices.insert(name, device(node)?);
                }
            }
        }
    }
    Ok(draft)
}

/// A key for a message. It can be a value typed into the name, so only what can
/// be a key's name is quoted.
pub(crate) fn named(key: &str) -> &str {
    let name = key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if name { key } else { "one of the keys" }
}

/// Refuse a change that would add lines to a container's config: Incus writes
/// these line by line into its LXC config, so a line end in a value adds a
/// setting of its own, `raw.lxc` in effect. What the instance has stays.
pub fn check_lines(before: &Draft, after: &Draft) -> Result<(), String> {
    let why =
        |what: &str, key: &str| Err(format!("{what}: {}: has control characters", named(key)));
    for (key, value) in &after.config {
        if before.config.get(key) == Some(value) {
            continue;
        }
        let more = MORE_LINES.iter().any(|prefix| key.starts_with(prefix));
        if has_control(key, false) || (!more && has_control(value, true)) {
            return why("config", key);
        }
    }
    for (name, device) in &after.devices {
        let old = before.devices.get(name);
        if old == Some(device) {
            continue;
        }
        if has_control(name, false) {
            return why("devices", name);
        }
        for (key, value) in device {
            let same = old.and_then(|old| old.get(key)) == Some(value);
            if !same && (has_control(key, false) || has_control(value, true)) {
                return why("devices", name);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    use super::*;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        let entries = entries.iter();
        entries
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// A whole document, with `section` in the place of the one of its name.
    fn with(section: &str) -> String {
        let name = section.split(':').next().unwrap();
        let sections = [
            "description: \"\"",
            "ephemeral: false",
            "profiles: []",
            "config: {}",
            "devices: {}",
        ];
        let kept = sections.iter().filter(|s| !s.starts_with(name));
        let mut text: Vec<&str> = kept.copied().collect();
        // Last, so that its line is 5.
        text.push(section);
        text.join("\n")
    }

    #[test]
    fn yaml_round_trip() {
        let draft = Draft {
            description: "the web server: #1".into(),
            ephemeral: true,
            profiles: vec!["default".into(), "true".into()],
            config: map(&[
                ("boot.autostart", "true"),
                ("environment.PIN", "007"),
                ("environment.EMPTY", ""),
                (
                    "cloud-init.user-data",
                    "#cloud-config\npackages:\n\n- git\n",
                ),
            ]),
            devices: [(
                "eth0".to_owned(),
                map(&[("type", "nic"), ("network", "incusbr0")]),
            )]
            .into(),
        };
        let text = to_yaml(&draft, INSTANCE);
        assert_eq!(from_yaml(&text, INSTANCE), Ok(draft), "{text}");

        let empty = Draft::default();
        assert_eq!(
            to_yaml(&empty, INSTANCE),
            "description: \"\"\nephemeral: false\nprofiles: []\nconfig: {}\ndevices: {}\n"
        );
        assert_eq!(from_yaml(&to_yaml(&empty, INSTANCE), INSTANCE), Ok(empty));
    }

    /// What is shown to the user: block strings for text of more lines, quotes
    /// only where needed.
    #[test]
    fn yaml_is_readable() {
        let draft = Draft {
            description: "my site".into(),
            profiles: vec!["default".into()],
            config: map(&[
                ("cloud-init.user-data", "#cloud-config\nruncmd:\n\n  - ls\n"),
                ("limits.cpu", "2"),
            ]),
            devices: [(
                "web".to_owned(),
                map(&[("listen", "tcp:0.0.0.0:8080"), ("type", "proxy")]),
            )]
            .into(),
            ..Draft::default()
        };
        assert_eq!(
            to_yaml(&draft, INSTANCE),
            "description: my site\n\
             ephemeral: false\n\
             profiles:\n\
             - default\n\
             config:\n  \
             cloud-init.user-data: |\n    \
             #cloud-config\n    \
             runcmd:\n\n      \
             - ls\n  \
             limits.cpu: \"2\"\n\
             devices:\n  \
             web:\n    \
             listen: tcp:0.0.0.0:8080\n    \
             type: proxy\n"
        );
    }

    /// Every text of up to three of these characters, and some longer ones, as a
    /// value, a key and each other string of a draft.
    #[test]
    fn yaml_round_trip_of_awkward_text() {
        const CHARS: [char; 20] = [
            'a', '1', ' ', '\n', '\r', '\t', ':', '#', '-', '"', '\'', '|', '\\', '~', 'é',
            '\u{0}', '\u{1b}', '\u{85}', '\u{2028}', '\u{feff}',
        ];
        let mut texts = vec![String::new()];
        let mut from = 0;
        for _ in 0..3 {
            let to = texts.len();
            for i in from..to {
                for c in CHARS {
                    let text = format!("{}{c}", texts[i]);
                    texts.push(text);
                }
            }
            from = to;
        }
        let longer = [
            "true",
            "False",
            "null",
            "Null",
            "0x1F",
            "0o17",
            "+5",
            "1.50",
            "1e5",
            ".inf",
            "-.inf",
            "[a]",
            "{a: 1}",
            "- a",
            "? a",
            "&a b",
            "*a",
            "!a",
            "%a",
            "@a",
            "`a",
            "> a",
            "| a",
            "--- ",
            "...",
            "a: b",
            "a :b",
            "a #b",
            "key:",
            "<<",
            "ไทย 日本",
            "😀",
            "a\n\n\n",
            "a\n---\nb\n...\n",
            "a\n  \n",
            "a\n\t\n",
            "a \nb \n",
            "a\n  b\n c",
            "#!/bin/sh\r\n",
            "\n\n  a",
            "  a\n b\n",
            "\ta\nb",
        ];
        texts.extend(longer.map(str::to_owned));
        texts.push("k".repeat(3000));
        for chunk in texts.chunks(500) {
            let config: BTreeMap<_, _> = chunk
                .iter()
                .flat_map(|text| {
                    [
                        (format!("v{text}"), text.clone()),
                        (text.clone(), "x".into()),
                    ]
                })
                .collect();
            let mut device = config.clone();
            device.insert("type".into(), "none".into());
            let draft = Draft {
                description: chunk[chunk.len() - 1].clone(),
                ephemeral: false,
                profiles: chunk.to_vec(),
                config,
                devices: chunk
                    .iter()
                    .take(3)
                    .map(|text| (text.clone(), device.clone()))
                    .collect(),
            };
            let text = to_yaml(&draft, INSTANCE);
            let back = from_yaml(&text, INSTANCE).unwrap_or_else(|why| panic!("{why}\n{text:?}"));
            for (key, value) in &draft.config {
                assert_eq!(back.config.get(key), Some(value), "{key:?}");
            }
            assert_eq!(back, draft);
        }
        // Each last, where the document ends right after it.
        for text in texts.iter().step_by(97) {
            let draft = Draft {
                devices: [("d".to_owned(), map(&[("type", "none"), ("z", text)]))].into(),
                ..Draft::default()
            };
            assert_eq!(
                from_yaml(&to_yaml(&draft, INSTANCE), INSTANCE),
                Ok(draft),
                "{text:?}"
            );
        }
    }

    #[test]
    fn unquoted_values_become_text() {
        let text = "description: 2024\n\
                    ephemeral: True\n\
                    profiles: [1]\n\
                    config:\n  \
                    boot.autostart: true\n  \
                    limits.cpu: 2\n  \
                    a: 007\n  \
                    b: 0x1F\n  \
                    c: +5\n  \
                    d: 1.50\n  \
                    e: False\n  \
                    f: yes\n\
                    devices:\n  \
                    web: {type: proxy, port: 80}\n";
        let draft = from_yaml(text, INSTANCE).unwrap();
        assert_eq!(draft.description, "2024");
        assert!(draft.ephemeral);
        assert_eq!(draft.profiles, ["1"]);
        assert_eq!(
            draft.config,
            map(&[
                ("boot.autostart", "true"),
                ("limits.cpu", "2"),
                ("a", "007"),
                ("b", "0x1F"),
                ("c", "+5"),
                ("d", "1.50"),
                ("e", "False"),
                ("f", "yes"),
            ])
        );
        assert_eq!(
            draft.devices["web"],
            map(&[("type", "proxy"), ("port", "80")])
        );
    }

    /// Text typed or pasted by hand, with a browser's or Windows's line ends.
    #[test]
    fn hand_written_yaml() {
        let text = "# mine\r\n---\r\ndescription: 'it''s'\r\nephemeral: \"false\"\r\n\
                    profiles:\r\n  - default # first\r\nconfig:\r\n  a: >-\r\n    one\r\n    two\r\n  \
                    b: |\r\n    x\r\n    y\r\ndevices: {}\r\n...\r\n";
        let draft = from_yaml(text, INSTANCE).unwrap();
        assert_eq!(draft.description, "it's");
        assert_eq!(draft.config, map(&[("a", "one two"), ("b", "x\ny\n")]));
    }

    #[test]
    fn all_five_sections_are_needed() {
        let all = [
            (
                "description",
                "description: \"\"",
                "write `description: \"\"` for none",
            ),
            ("ephemeral", "ephemeral: false", "write `ephemeral: false`"),
            (
                "profiles",
                "profiles: []",
                "write `profiles: []` to remove all",
            ),
            ("config", "config: {}", "write `config: {}` to remove all"),
            (
                "devices",
                "devices: {}",
                "write `devices: {}` to remove all",
            ),
        ];
        for (name, _, hint) in all {
            let others = all.iter().filter(|(other, ..)| *other != name);
            let text: Vec<&str> = others.map(|(_, line, _)| *line).collect();
            let why = format!("`{name}` is missing; {hint}");
            assert_eq!(from_yaml(&text.join("\n"), INSTANCE), Err(why));
            // Its content deleted by accident isn't "remove all" either.
            let why = match name {
                "ephemeral" => "line 5: `ephemeral` is `true` or `false`".into(),
                _ => format!("line 5: `{name}` is empty; {hint}"),
            };
            assert_eq!(from_yaml(&with(&format!("{name}:")), INSTANCE), Err(why));
        }
        let first = "`description` is missing; write `description: \"\"` for none";
        for text in ["", "# nothing\n", "---\n", "~"] {
            assert_eq!(from_yaml(text, INSTANCE), Err(first.to_owned()), "{text:?}");
        }
    }

    #[test]
    fn refused() {
        let root = "has to be `description`, `ephemeral`, `profiles`, `config` and `devices`";
        let unknown = "unknown key; only `description`, `ephemeral`, `profiles`, `config` and \
                       `devices` are taken";
        let single = "a value is a single value, not a list or a map";
        let empty = "a value is empty; write \"\" for an empty text";
        let kept = "`volatile.`, `image.` and `user.incusui.` keys are the hub's and can't be set";
        let no_type = "a device needs a `type`";
        let device = "a device is a list of settings (key: value)";
        for (text, why) in [
            ("- hunter2".to_owned(), format!("line 1: {root}")),
            ("hunter2".to_owned(), format!("line 1: {root}")),
            (with("hunter2: x"), format!("line 6: {unknown}")),
            (
                with("profiles: hunter2"),
                "line 5: `profiles` is a list of names".into(),
            ),
            (with("profiles: [[hunter2]]"), format!("line 5: {single}")),
            (with("profiles:\n- a\n- \n- b"), format!("line 7: {empty}")),
            (with("profiles:\n-\n# c\n\n- b"), format!("line 6: {empty}")),
            (with("profiles:\n- a\n- ~"), format!("line 7: {empty}")),
            (with("profiles:\n- a\n-"), format!("line 7: {empty}")),
            (with("description: [hunter2]"), format!("line 5: {single}")),
            (
                with("ephemeral: hunter2"),
                "line 5: `ephemeral` is `true` or `false`".into(),
            ),
            (
                with("config: [hunter2]"),
                "line 5: `config` is a list of settings (key: value)".into(),
            ),
            (with("config:\n  a: [hunter2]"), format!("line 6: {single}")),
            (
                with("config:\n  a: {hunter2: 1}"),
                format!("line 6: {single}"),
            ),
            (
                with("config:\n  a:\n    b: hunter2"),
                format!("line 6: {single}"),
            ),
            (
                with("config:\n  a:\n  b: hunter2"),
                format!("line 6: {empty}"),
            ),
            (with("config:\n  a: ~"), format!("line 6: {empty}")),
            (with("config:\n  a: null\n"), format!("line 6: {empty}")),
            (
                with("config:\n  volatile.uuid: hunter2"),
                format!("line 6: {kept}"),
            ),
            (
                with("config:\n  image.os: hunter2"),
                format!("line 6: {kept}"),
            ),
            (
                with("config:\n  user.incusui.image: hunter2"),
                format!("line 6: {kept}"),
            ),
            (
                with("config:\n  a: hunter2\n  a: x"),
                "line 7: given twice".into(),
            ),
            (
                with("config:\n  ~: hunter2"),
                "line 6: a key has to be a name".into(),
            ),
            (
                with("config:\n  [hunter2]: x"),
                "line 6: a key has to be a name".into(),
            ),
            (
                with("devices: hunter2"),
                "line 5: `devices` is a list of settings (key: value)".into(),
            ),
            (
                with("devices:\n  eth0: hunter2"),
                format!("line 6: {device}"),
            ),
            (with("devices:\n  eth0:"), format!("line 6: {no_type}")),
            (
                with("devices:\n  eth0: {network: hunter2}"),
                format!("line 6: {no_type}"),
            ),
            (
                with("devices:\n  eth0: {type: \"\"}"),
                format!("line 6: {no_type}"),
            ),
            (
                with("devices:\n  eth0:\n    type: nic\n    mtu:"),
                format!("line 8: {empty}"),
            ),
            (
                with("devices: {}\n---\na: hunter2"),
                "line 6: only one document is taken".into(),
            ),
            (
                with("config:\n  a: hunter2: x"),
                "line 6: not valid YAML".into(),
            ),
            (
                with("config:\n  a: \"hunter2"),
                "line 6: not valid YAML".into(),
            ),
            (
                with("config:\n\ta: hunter2"),
                "line 6: not valid YAML".into(),
            ),
        ] {
            assert_eq!(from_yaml(&text, INSTANCE), Err(why), "{text:?}");
        }
    }

    #[test]
    fn anchors_aliases_and_tags_are_refused() {
        let anchors = "anchors and aliases aren't taken";
        let tags = "tags (`!`) aren't taken";
        for (text, why) in [
            (
                with("config:\n  a: &x hunter2\n  b: *x"),
                format!("line 6: {anchors}"),
            ),
            (with("config: &x {}"), format!("line 5: {anchors}")),
            (with("profiles: &x []"), format!("line 5: {anchors}")),
            (with("config:\n  &x a: 1"), format!("line 6: {anchors}")),
            (with("config:\n  a: *x"), "line 6: not valid YAML".into()),
            (
                with("config:\n  a: !!str hunter2"),
                format!("line 6: {tags}"),
            ),
            (with("config: !x {}"), format!("line 5: {tags}")),
        ] {
            assert_eq!(from_yaml(&text, INSTANCE), Err(why), "{text:?}");
        }
        // Ten times ten aliases: refused at the first anchor, nothing expanded.
        let mut bomb = "a0: &a0 [x]\n".to_owned();
        for i in 1..=9 {
            let ten = vec![format!("*a{}", i - 1); 10].join(", ");
            bomb += &format!("a{i}: &a{i} [{ten}]\n");
        }
        assert_eq!(
            from_yaml(&bomb, INSTANCE),
            Err(format!("line 1: {anchors}"))
        );
    }

    /// As much text as a request can have.
    #[test]
    fn deep_nesting_is_refused() {
        const SIZE: usize = 2 * 1024 * 1024;
        let began = Instant::now();
        for open in ["[", "{", "- ", "? ", "{a: ", "[{"] {
            let many = open.repeat(SIZE / open.len());
            for text in [many.clone(), format!("config: {many}"), with(&many)] {
                let why = from_yaml(&text, INSTANCE).unwrap_err();
                assert!(why.starts_with("line "), "{open:?}: {why}");
            }
        }
        let indented: String = (0..2000)
            .map(|i| format!("{}a:\n", " ".repeat(i)))
            .collect();
        let why = from_yaml(&indented, INSTANCE).unwrap_err();
        assert_eq!(why, "line 4: nested too deeply");
        let nested = with("devices:\n  a:\n    type:\n      b: 1");
        assert_eq!(
            from_yaml(&nested, INSTANCE),
            Err("line 8: nested too deeply".into())
        );
        assert!(began.elapsed() < Duration::from_secs(20));
    }

    /// Much in one request is read once, also what is refused.
    #[test]
    fn a_long_text_is_read_in_time() {
        const SIZE: usize = 2 * 1024 * 1024;
        let many = |part: &str| part.repeat(SIZE / part.len());
        let keys = |open: &str, part: &str, close: &str| {
            let keys: String = (0..SIZE / 12)
                .map(|i| part.replace('#', &i.to_string()))
                .collect();
            format!("config:{open}{keys}{close}")
        };
        for text in [
            format!("profiles:\n{}", many("- \n")),
            format!("profiles:\n{}", many("- a\n")),
            format!("profiles: [{}]", many("a,")),
            keys("\n", "  k#:\n", ""),
            keys(" {", "k#: ,", "}"),
            keys(" {", "k#: 1,", "}"),
            many("\n"),
        ] {
            let began = Instant::now();
            assert!(from_yaml(&text, INSTANCE).is_err());
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "{:?}",
                &text[..20]
            );
        }
    }

    #[test]
    fn a_profile_has_three_sections() {
        let draft = Draft {
            description: "web".into(),
            config: map(&[("limits.cpu", "2")]),
            devices: [("d".to_owned(), map(&[("type", "none")]))].into(),
            ..Draft::default()
        };
        let text = to_yaml(&draft, PROFILE);
        assert_eq!(
            text,
            "description: web\nconfig:\n  limits.cpu: \"2\"\ndevices:\n  d:\n    type: none\n"
        );
        assert_eq!(from_yaml(&text, PROFILE), Ok(draft));

        let taken = "`description`, `config` and `devices`";
        let unknown = format!("unknown key; only {taken} are taken");
        for more in ["ephemeral: false", "profiles: []"] {
            let why = format!("line 4: {unknown}");
            let text = format!("description: \"\"\nconfig: {{}}\ndevices: {{}}\n{more}\n");
            assert_eq!(from_yaml(&text, PROFILE), Err(why), "{more}");
        }
        assert_eq!(
            from_yaml("- a", PROFILE),
            Err(format!("line 1: has to be {taken}"))
        );
        let why = "`devices` is missing; write `devices: {}` to remove all";
        assert_eq!(
            from_yaml("description: \"\"\nconfig: {}", PROFILE),
            Err(why.into())
        );
    }

    #[test]
    fn a_change_adds_no_lines_to_the_config() {
        let config = |key: &str, value: &str| Draft {
            config: map(&[(key, value)]),
            ..Draft::default()
        };
        let device = |key: &str, value: &str| Draft {
            devices: [("d".to_owned(), map(&[(key, value)]))].into(),
            ..Draft::default()
        };
        let none = Draft::default();
        for draft in [
            config("environment.A", "x\nhunter2"),
            config("environment.A", "x\rhunter2"),
            config("environment.A\nlxc.x", "1"),
            config("systemd.credential.a\nb", "1"),
            config("smbios11.a\nb", "1"),
            config("linux.sysctl.net.core.somaxconn", "1\nhunter2"),
            config("limits.cpu", "1\n"),
            device("source", "/a\nhunter2"),
            device("a\nb", "x"),
        ] {
            let why = check_lines(&none, &draft).unwrap_err();
            assert!(why.ends_with("has control characters"), "{why}");
            assert!(!why.contains("hunter2") && !why.contains('\n'), "{why}");
            // What the instance already has stays.
            assert_eq!(check_lines(&draft, &draft), Ok(()));
        }
        let named = Draft {
            devices: [("a\nb".to_owned(), map(&[("type", "none")]))].into(),
            ..Draft::default()
        };
        assert!(check_lines(&none, &named).is_err());
        // Incus takes more lines in these.
        for draft in [
            config("raw.lxc", "a\nb"),
            config("raw.idmap", "uid 1 1\ngid 1 1"),
            config("cloud-init.user-data", "#cloud-config\n"),
            config("user.note", "a\nb"),
            config("security.syscalls.deny", "a\nb"),
            // Files or SMBIOS data, not lines of the LXC config.
            config("systemd.credential.tls", "-----BEGIN-----\nabc\n"),
            config("systemd.credential-binary.key", "aGFy\ndW1p\n"),
            config("smbios11.note", "a\nb"),
            // PEM certificates and JSON for a VM's NVRAM.
            config(
                "initial.secureboot.db",
                "-----BEGIN CERTIFICATE-----\nabc\n",
            ),
            config(
                "initial.nvram.8be4df61-93ca-11d2-aa0d-00e098032b8c.Name",
                "{\n}",
            ),
            config("environment.A", "a\tb"),
            Draft {
                description: "a\nb".into(),
                ..Draft::default()
            },
        ] {
            assert_eq!(check_lines(&none, &draft), Ok(()));
        }
    }
}

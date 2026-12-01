use std::collections::HashSet;

use html5ever::{Attribute, ns, parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

#[path = "web_markdown/table.rs"]
mod table;

// Keep recursive formatting and repeated descendant reads bounded. The existing
// renderer handles pages outside this path, including foreign DOMs.
const MAX_DEPTH: usize = 64;

pub(super) fn render(html: &str) -> Option<String> {
    if html
        .as_bytes()
        .windows(10)
        .any(|bytes| bytes.eq_ignore_ascii_case(b"x-turndown"))
    {
        return None;
    }
    let wrapped = format!("<x-turndown id=\"turndown-root\">{html}</x-turndown>");
    let document = parse_document(RcDom::default(), Default::default())
        .one(wrapped)
        .document;
    let root = child(&child(&child(&document, "html")?, "body")?, "x-turndown")?;
    if !supported(&root, 0) {
        return None;
    }
    let mut whitespace = Whitespace::default();
    whitespace.children(&root);
    whitespace.boundary(false);

    let output = render_children(&root, false);
    Some(
        output
            .trim_start_matches(['\t', '\r', '\n'])
            .trim_end_matches(js_space)
            .to_owned(),
    )
}

fn child(node: &Handle, name: &str) -> Option<Handle> {
    node.children
        .borrow()
        .iter()
        .find(|child| tag(child) == name)
        .cloned()
}

fn tag(node: &Handle) -> &str {
    match &node.data {
        NodeData::Element { name, .. } => &name.local,
        _ => "",
    }
}

fn attribute<'a>(attrs: &'a [Attribute], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|attr| attr.name.ns == ns!() && attr.name.local.as_ref() == key)
        .map(|attr| attr.value.as_ref())
}

fn supported(node: &Handle, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    if let NodeData::Element { name, attrs, .. } = &node.data {
        let name_local = name.local.as_ref();
        let attrs = attrs.borrow();
        if name_local == "table" {
            return name.ns == ns!(html) && table::supported(node, depth);
        }
        let normal_tag = block(name_local)
            || void(name_local)
            || hidden_tag(name_local)
            || matches!(
                name_local,
                "x-turndown"
                    | "html"
                    | "body"
                    | "title"
                    | "a"
                    | "b"
                    | "code"
                    | "del"
                    | "em"
                    | "i"
                    | "kbd"
                    | "label"
                    | "mark"
                    | "s"
                    | "samp"
                    | "small"
                    | "span"
                    | "strike"
                    | "strong"
                    | "sub"
                    | "sup"
                    | "summary"
                    | "time"
                    | "u"
                    | "var"
                    | "video"
            );
        if name.ns != ns!(html) || !normal_tag {
            return false;
        }
        if matches!(name_local, "a" | "img")
            && ["href", "src", "title", "alt"].iter().any(|name| {
                attribute(&attrs, name).is_some_and(|value| value.contains(['\r', '\n']))
            })
        {
            return false;
        }
        if name_local == "ol"
            && attribute(&attrs, "start")
                .is_some_and(|value| !value.is_empty() && value.parse::<i32>().is_err())
        {
            return false;
        }
    }
    node.children
        .borrow()
        .iter()
        .all(|child| supported(child, depth + 1))
}

fn block(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "audio"
            | "blockquote"
            | "body"
            | "canvas"
            | "center"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "li"
            | "main"
            | "menu"
            | "nav"
            | "noscript"
            | "ol"
            | "output"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn void(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn hidden_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "noscript" | "template" | "iframe" | "object" | "embed"
    )
}

fn hidden(tag: &str, attrs: &[Attribute]) -> bool {
    hidden_tag(tag)
        || attribute(attrs, "hidden").is_some()
        || attribute(attrs, "aria-hidden").is_some_and(|value| value.eq_ignore_ascii_case("true"))
        || tag == "input"
            && attribute(attrs, "type").is_some_and(|value| value.eq_ignore_ascii_case("hidden"))
        || attribute(attrs, "style").is_some_and(|style| {
            style
                .split(';')
                .filter_map(|part| part.split_once(':'))
                .any(|(key, value)| {
                    let key = key.trim_matches(js_space).to_ascii_lowercase();
                    let value = value.trim_matches(js_space).to_ascii_lowercase();
                    let value = value
                        .strip_suffix("!important")
                        .unwrap_or(&value)
                        .trim_end_matches(js_space);
                    matches!(
                        (key.as_str(), value),
                        ("display", "none") | ("visibility", "hidden" | "collapse")
                    )
                })
        })
}

fn html_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n')
}

fn js_space(ch: char) -> bool {
    matches!(ch,
        '\t'..='\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}'
        | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

#[derive(Default)]
struct Whitespace {
    last_text: Option<Handle>,
    keep_leading: bool,
}

impl Whitespace {
    fn boundary(&mut self, keep_leading: bool) {
        if !keep_leading
            && let Some(node) = &self.last_text
            && let NodeData::Text { contents } = &node.data
        {
            let mut text = contents.borrow_mut();
            if text.ends_with(' ') {
                text.pop_back(1);
            }
        }
        self.last_text = None;
        self.keep_leading = keep_leading;
    }

    fn children(&mut self, parent: &Handle) {
        let mut children = parent.children.borrow_mut();
        children.retain(|node| match &node.data {
            NodeData::Text { contents } => {
                let mut last_space = self.last_text.as_ref().is_none_or(|previous| {
                    matches!(&previous.data, NodeData::Text { contents } if contents.borrow().ends_with(' '))
                }) && !self.keep_leading;
                let normalized: String = contents.borrow().chars().filter_map(|ch| {
                    let space = html_space(ch);
                    let include = !space || !last_space;
                    last_space = space;
                    include.then_some(if space { ' ' } else { ch })
                }).collect();
                let has_text = !normalized.is_empty();
                if has_text {
                    *contents.borrow_mut() = normalized.into();
                    self.last_text = Some(node.clone());
                }
                has_text
            }
            NodeData::Element { .. } => {
                let name = tag(node);
                if block(name) || name == "br" {
                    self.boundary(false);
                } else if void(name) {
                    self.boundary(true);
                } else if self.last_text.is_some() {
                    self.keep_leading = false;
                }
                if name != "pre" {
                    self.children(node);
                    if block(name) || name == "br" {
                        self.boundary(false);
                    } else if !node.children.borrow().is_empty() && self.last_text.is_some() {
                        self.keep_leading = false;
                    }
                }
                true
            }
            _ => false,
        });
    }
}

fn text_content(node: &Handle) -> String {
    fn append(node: &Handle, text: &mut String) {
        if let NodeData::Text { contents } = &node.data {
            text.push_str(&contents.borrow());
        } else {
            for child in node.children.borrow().iter() {
                append(child, text);
            }
        }
    }
    let mut text = String::new();
    append(node, &mut text);
    text
}

fn has_meaning(node: &Handle) -> bool {
    matches!(
        tag(node),
        "a" | "iframe"
            | "script"
            | "audio"
            | "video"
            | "table"
            | "td"
            | "th"
            | "thead"
            | "tbody"
            | "tfoot"
    ) || void(tag(node))
        || node.children.borrow().iter().any(has_meaning)
}

fn render_children(parent: &Handle, in_code: bool) -> String {
    let children = parent.children.borrow();
    let mut output = String::new();
    for (index, node) in children.iter().enumerate() {
        let part = match &node.data {
            NodeData::Text { contents } if in_code => contents.borrow().to_string(),
            NodeData::Text { contents } => escape_text(&contents.borrow()),
            NodeData::Element { attrs, .. } if tag(node) == "table" => {
                if hidden("table", &attrs.borrow()) {
                    String::new()
                } else {
                    table::render(node)
                }
            }
            NodeData::Element { attrs, .. } => {
                let name = tag(node);
                let full_text = text_content(node);
                let mut content = render_children(node, in_code || name == "code");
                let (leading, trailing) = if block(name) {
                    ("", "")
                } else {
                    let middle = full_text.trim_matches(js_space);
                    let leading = &full_text
                        [..full_text.len() - full_text.trim_start_matches(js_space).len()];
                    let trailing = if middle.is_empty() {
                        ""
                    } else {
                        &full_text[full_text.trim_end_matches(js_space).len()..]
                    };
                    (
                        if neighboring_space(
                            index.checked_sub(1).and_then(|i| children.get(i)),
                            false,
                        ) {
                            leading.trim_start_matches(html_space)
                        } else {
                            leading
                        },
                        if neighboring_space(children.get(index + 1), true) {
                            trailing.trim_end_matches(html_space)
                        } else {
                            trailing
                        },
                    )
                };
                if !leading.is_empty() || !trailing.is_empty() {
                    content = content.trim_matches(js_space).to_owned();
                }
                let replacement = if full_text.chars().all(js_space) && !has_meaning(node) {
                    if block(name) {
                        "\n\n".into()
                    } else {
                        String::new()
                    }
                } else {
                    render_element(name, &attrs.borrow(), node, parent, index, content)
                };
                format!("{leading}{replacement}{trailing}")
            }
            _ => continue,
        };
        join(&mut output, &part);
    }
    output
}

fn neighboring_space(sibling: Option<&Handle>, leading: bool) -> bool {
    sibling.is_some_and(|node| {
        if block(tag(node)) {
            return false;
        }
        let text = text_content(node);
        if leading {
            text.starts_with(' ')
        } else {
            text.ends_with(' ')
        }
    })
}

fn join(output: &mut String, next: &str) {
    let first = output.trim_end_matches('\n').len();
    let rest = next.trim_start_matches('\n');
    let count = (output.len() - first).max(next.len() - rest.len()).min(2);
    output.truncate(first);
    output.push_str(&"\n\n"[..count]);
    output.push_str(rest);
}

fn render_element(
    name: &str,
    attrs: &[Attribute],
    node: &Handle,
    parent: &Handle,
    index: usize,
    content: String,
) -> String {
    if hidden(name, attrs) {
        return String::new();
    }
    let wrap = |text: &str| format!("\n\n{text}\n\n");
    let delimited = |delimiter| {
        if content.trim_matches(js_space).is_empty() {
            String::new()
        } else {
            format!("{delimiter}{content}{delimiter}")
        }
    };
    match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => wrap(&format!(
            "{} {content}",
            "#".repeat((name.as_bytes()[1] - b'0') as usize)
        )),
        "b" | "strong" => delimited("**"),
        "em" | "i" => delimited("_"),
        "s" | "del" | "strike" => delimited("~~"),
        "br" => "  \n".into(),
        "hr" => wrap("* * *"),
        "blockquote" => wrap(
            &content
                .trim_matches('\n')
                .split('\n')
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        "a" => match attribute(attrs, "href").filter(|href| !href.is_empty()) {
            Some(href) => link(&content, href, attribute(attrs, "title")),
            None => content,
        },
        "img" => {
            let src = attribute(attrs, "src").unwrap_or_default();
            if src.is_empty() {
                String::new()
            } else {
                let alt = escape_text(attribute(attrs, "alt").unwrap_or_default());
                format!("!{}", link(&alt, src, attribute(attrs, "title")))
            }
        }
        "ol" | "ul"
            if tag(parent) == "li"
                && parent.children.borrow()[index + 1..]
                    .iter()
                    .all(|node| tag(node).is_empty()) =>
        {
            format!("\n{content}")
        }
        "li" => {
            let children = parent.children.borrow();
            let prefix = if tag(parent) == "ol" {
                let NodeData::Element { attrs, .. } = &parent.data else {
                    unreachable!()
                };
                let start = attribute(&attrs.borrow(), "start")
                    .and_then(|start| start.parse::<i32>().ok())
                    .unwrap_or(1);
                let offset = children[..index]
                    .iter()
                    .filter(|node| !tag(node).is_empty())
                    .count() as i64;
                format!("{}.  ", i64::from(start) + offset)
            } else {
                "-   ".into()
            };
            let paragraph = if content.ends_with('\n') { "\n" } else { "" };
            let text = format!("{}{paragraph}", content.trim_matches('\n'))
                .replace('\n', &format!("\n{}", " ".repeat(prefix.len())));
            let next = if index + 1 < children.len() { "\n" } else { "" };
            format!("{prefix}{text}{next}")
        }
        "input"
            if tag(parent) == "li"
                && attribute(attrs, "type")
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("checkbox")) =>
        {
            if attribute(attrs, "checked").is_some() {
                "[x] ".into()
            } else {
                "[ ] ".into()
            }
        }
        "pre" => {
            let children = node.children.borrow();
            if let Some(first) = children.first().filter(|child| tag(child) == "code") {
                let NodeData::Element { attrs, .. } = &first.data else {
                    unreachable!()
                };
                let attrs = attrs.borrow();
                let class = attribute(&attrs, "class").unwrap_or_default();
                let language = class
                    .match_indices("language-")
                    .find_map(|(start, prefix)| {
                        let suffix = &class[start + prefix.len()..];
                        let name = suffix.split(js_space).next()?;
                        (!name.is_empty()).then_some(name)
                    })
                    .unwrap_or_default();
                let code = text_content(first);
                let size = code
                    .split('\n')
                    .map(|line| {
                        line.bytes()
                            .take_while(|&byte| byte == BACKTICK_BYTE)
                            .count()
                    })
                    .max()
                    .unwrap_or_default()
                    .max(2)
                    + 1;
                let fence = BACKTICK.repeat(size);
                let code = code.strip_suffix('\n').unwrap_or(&code);
                wrap(&format!("{fence}{language}\n{code}\n{fence}"))
            } else {
                wrap(&content)
            }
        }
        "code" if tag(parent) == "pre" && parent.children.borrow().len() == 1 => content,
        "code" => inline_code(&content),
        _ if block(name) => wrap(&content),
        _ => content,
    }
}

fn link(text: &str, destination: &str, title: Option<&str>) -> String {
    let mut escaped = String::new();
    for ch in destination.chars() {
        if matches!(ch, '<' | '>' | '(' | ')') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    if destination.contains(' ') {
        escaped.insert(0, '<');
        escaped.push('>');
    }
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        format!("[{text}]({escaped} \"{}\")", title.replace('"', "\\\""))
    } else {
        format!("[{text}]({escaped})")
    }
}

const BACKTICK: &str = "\x60";
const BACKTICK_BYTE: u8 = b'\x60';

fn inline_code(content: &str) -> String {
    if content.is_empty() {
        return String::new();
    }
    let content = content.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let extra = if content.starts_with(BACKTICK)
        || content.ends_with(BACKTICK)
        || content.starts_with(' ')
            && content.ends_with(' ')
            && content.bytes().any(|byte| byte != b' ')
    {
        " "
    } else {
        ""
    };
    let mut used = HashSet::new();
    let mut run = 0;
    for byte in content.bytes().chain([0]) {
        if byte == BACKTICK_BYTE {
            run += 1;
        } else if run > 0 {
            used.insert(run);
            run = 0;
        }
    }
    let size = (1..).find(|size| !used.contains(size)).unwrap();
    let delimiter = BACKTICK.repeat(size);
    format!("{delimiter}{extra}{content}{extra}{delimiter}")
}

fn escape_text(text: &str) -> String {
    let hashes = text.bytes().take_while(|&byte| byte == b'#').count();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let escape_start = text.starts_with(['-', '=', '>'])
        || text.starts_with("+ ")
        || text.starts_with("~~~")
        || (1..=6).contains(&hashes) && text.as_bytes().get(hashes) == Some(&b' ');
    let escape_dot = digits > 0 && text[digits..].starts_with(". ");
    let mut escaped = String::with_capacity(text.len());
    for (index, ch) in text.char_indices() {
        if matches!(ch, '\\' | '*' | '[' | ']' | '_' | '\x60')
            || index == 0 && escape_start
            || index == digits && escape_dot
        {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

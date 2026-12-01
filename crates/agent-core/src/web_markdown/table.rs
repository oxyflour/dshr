use std::fmt::Write as _;

use html5ever::{
    ns,
    serialize::{SerializeOpts, TraversalScope, serialize},
};
use markup5ever_rcdom::{Handle, NodeData, SerializableHandle};

use super::{attribute, hidden, html_space, js_space, render_children, tag, text_content};

struct Table {
    caption: Option<Handle>,
    rows: Vec<Row>,
}

struct Row {
    in_head: bool,
    cells: Vec<Handle>,
}

pub(super) fn supported(node: &Handle, depth: usize) -> bool {
    let Some(table) = shape(node) else {
        return false;
    };
    let valid = table.rows.iter().all(|row| {
        row.cells
            .iter()
            .all(|cell| super::supported(cell, depth + 3))
    });
    valid && (!retains_html(node) || !contains(node, concealed))
}

fn shape(table: &Handle) -> Option<Table> {
    let mut caption = None;
    let mut rows = Vec::new();
    let mut section_order = 0;
    for section in elements(table)? {
        let name = tag(&section);
        match name {
            "caption" if caption.is_none() && section_order == 0 => {
                if !section.children.borrow().iter().all(|node| {
                    matches!(node.data, NodeData::Text { .. } | NodeData::Comment { .. })
                }) {
                    return None;
                }
                caption = Some(section);
                continue;
            }
            "colgroup" if section_order == 0 => {
                if !elements(&section)?.iter().all(|col| tag(col) == "col") {
                    return None;
                }
                continue;
            }
            _ => {}
        }
        section_order = match name {
            "thead" if section_order == 0 => 1,
            "tbody" if section_order <= 2 => 2,
            "tfoot" if section_order <= 2 => 3,
            _ => return None,
        };
        if concealed(&section) {
            return None;
        }
        for row in elements(&section)? {
            if tag(&row) != "tr" || concealed(&row) {
                return None;
            }
            let cells = elements(&row)?;
            if cells.is_empty()
                || cells
                    .iter()
                    .any(|cell| !matches!(tag(cell), "th" | "td") || concealed(cell))
            {
                return None;
            }
            rows.push(Row {
                in_head: name == "thead",
                cells,
            });
        }
    }
    (!rows.is_empty()).then_some(Table { caption, rows })
}

fn elements(parent: &Handle) -> Option<Vec<Handle>> {
    let mut nodes = Vec::new();
    for child in parent.children.borrow().iter() {
        match &child.data {
            NodeData::Element { name, .. } if name.ns == ns!(html) => nodes.push(child.clone()),
            NodeData::Text { contents } if contents.borrow().chars().all(html_space) => {}
            NodeData::Comment { .. } => {}
            _ => return None,
        }
    }
    Some(nodes)
}

fn concealed(node: &Handle) -> bool {
    matches!(&node.data, NodeData::Element { attrs, .. } if hidden(tag(node), &attrs.borrow()))
}

fn contains(node: &Handle, matches: fn(&Handle) -> bool) -> bool {
    node.children
        .borrow()
        .iter()
        .any(|child| matches(child) || contains(child, matches))
}

fn retains_html(node: &Handle) -> bool {
    contains(node, |child| {
        matches!(
            tag(child),
            "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" | "blockquote"
        )
    })
}

fn inside_table_wrapper(node: &Handle) -> bool {
    fn parent(node: &Handle) -> Option<Handle> {
        let weak = node.parent.take();
        let parent = weak.as_ref().and_then(std::rc::Weak::upgrade);
        node.parent.set(weak);
        parent
    }

    std::iter::successors(parent(node), parent)
        .find(|ancestor| tag(ancestor) == "div")
        .is_some_and(|ancestor| {
            let NodeData::Element { attrs, .. } = &ancestor.data else {
                return false;
            };
            attribute(&attrs.borrow(), "class").is_some_and(|class| {
                class
                    .split_ascii_whitespace()
                    .any(|name| name == "joplin-table-wrapper")
            })
        })
}

fn render_html(node: &Handle) -> String {
    let mut bytes = Vec::new();
    serialize(
        &mut bytes,
        &SerializableHandle::from(node.clone()),
        SerializeOpts {
            traversal_scope: TraversalScope::IncludeNode,
            ..Default::default()
        },
    )
    .expect("in-memory HTML serialization");
    let html = String::from_utf8(bytes).expect("HTML serializer emits UTF-8");
    if inside_table_wrapper(node) {
        html
    } else {
        format!("\n\n<div class=\"joplin-table-wrapper\">{html}</div>\n\n")
    }
}

pub(super) fn render(node: &Handle) -> String {
    if retains_html(node) {
        return render_html(node);
    }
    // Whitespace normalization preserves the element structure checked by supported().
    let table = shape(node).expect("validated HTML table");
    let mut lines = String::new();
    for (index, row) in table.rows.iter().enumerate() {
        lines.push('\n');
        lines.push('|');
        for cell in &row.cells {
            let content = render_children(cell, false);
            let trimmed = content.trim_matches(js_space);
            let mut column = String::with_capacity(trimmed.len());
            let mut escaped_pipe = false;
            let mut chars = trimmed.chars().peekable();
            while let Some(ch) = chars.next() {
                match ch {
                    '|' if !escaped_pipe => column.push_str("\\|"),
                    '|' => (),
                    '\n' => {
                        column.push_str("<br>");
                        chars.next_if_eq(&'\r');
                    }
                    _ => column.push(ch),
                }
                escaped_pipe = ch == '|';
            }
            let padding = "   ";
            let missing = 3usize.saturating_sub(column.encode_utf16().count());
            let _ = write!(lines, " {column}{} |", &padding[..missing]);
        }
        if (index == 0 || row.in_head) && row.cells.iter().all(|cell| tag(cell) == "th") {
            lines.push_str("\n|");
            for cell in &row.cells {
                border(&mut lines, alignment(cell).unwrap_or(0));
            }
        }
    }
    if table.rows.len() == 1 && table.rows[0].cells.len() == 1
        || contains(node, |child| tag(child) == "table")
    {
        return lines;
    }

    let mut result = String::from("\n\n");
    if let Some(caption) = table.caption {
        let caption = text_content(&caption);
        if !caption.is_empty() {
            result.push_str(&caption);
            result.push_str("\n\n");
        }
    }
    let mut content = lines.trim_matches(js_space).lines();
    let first = content.next().unwrap_or_default();
    let divider = content.next().unwrap_or(first);
    if !divider.contains("| ---") && !divider.contains("| :---") {
        let mut votes = Vec::<([usize; 4], usize)>::new();
        for row in &table.rows {
            if votes.len() < row.cells.len() {
                votes.resize(row.cells.len(), ([0; 4], 0));
            }
            for (cell, (counts, leader)) in row.cells.iter().zip(&mut votes) {
                if let Some(alignment) = alignment(cell) {
                    counts[alignment] += 1;
                    if counts[alignment] > counts[*leader] {
                        *leader = alignment;
                    }
                }
            }
        }
        result.push('|');
        for _ in &votes {
            result.push_str("     |");
        }
        result.push_str("\n|");
        for (_, leader) in votes {
            border(&mut result, leader);
        }
        result.push_str(&lines);
    } else {
        result.push_str(lines.trim_start_matches(js_space));
    }
    result.push_str("\n\n");
    result
}

fn alignment(cell: &Handle) -> Option<usize> {
    let NodeData::Element { attrs, .. } = &cell.data else {
        return None;
    };
    let attrs = attrs.borrow();
    let value = attribute(&attrs, "align")
        .filter(|value| !value.is_empty())
        .or_else(|| {
            attribute(&attrs, "style")?
                .split(';')
                .filter_map(|declaration| {
                    let (name, value) = declaration.split_once(':')?;
                    name.trim_matches(js_space)
                        .eq_ignore_ascii_case("text-align")
                        .then(|| css_value(value))
                })
                .next_back()
        })
        .unwrap_or_default();
    match value.to_ascii_lowercase().as_str() {
        "" => Some(0),
        "left" => Some(1),
        "right" => Some(2),
        "center" => Some(3),
        _ => None,
    }
}

fn css_value(value: &str) -> &str {
    let value = value.trim_matches(js_space);
    if let Some((value, priority)) = value.rsplit_once('!')
        && priority
            .trim_matches(js_space)
            .eq_ignore_ascii_case("important")
    {
        return value.trim_end_matches(js_space);
    }
    value
}

fn border(row: &mut String, alignment: usize) {
    row.push(' ');
    row.push_str(["---", ":---", "---:", ":---:"][alignment]);
    row.push_str(" |");
}

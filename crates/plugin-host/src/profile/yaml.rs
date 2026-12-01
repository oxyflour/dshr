use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::str::Chars;

use serde_json::{Map, Number, Value, json};
use yaml_rust2::Yaml;
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::{Marker, TScalarStyle};

use super::invalid;

const YAML_TAG: &str = "tag:yaml.org,2002:";
pub(super) const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DOCUMENT_WEIGHT: usize = 32 * 1024 * 1024;
pub(super) const MAX_DEPTH: usize = 64;

pub(super) fn parse(path: &Path, text: &str) -> io::Result<Vec<(Value, Order)>> {
    let (value, order) = read_document(path, text, true)?;
    let Value::Array(patches) = value else {
        return Err(invalid(path, "expected a top-level YAML patch array"));
    };
    Ok(order.items(patches).collect())
}

pub(super) fn document(path: &Path, text: &str, profile: bool) -> io::Result<Value> {
    read_document(path, text, profile).map(|(value, _)| value)
}

// serde_json's canonical map order stays intact. Carry source order alongside
// the parsed profile for the preset table, where declaration order is semantic.
#[derive(Clone, Default)]
pub(super) enum Order {
    #[default]
    Empty,
    Items(Vec<(usize, Order)>),
    Fields(Vec<String>, HashMap<String, Order>),
}

impl Order {
    pub(super) fn take_field(&mut self, key: &str) -> Self {
        match self {
            Self::Fields(_, children) => children.remove(key).unwrap_or_default(),
            _ => Self::Empty,
        }
    }

    pub(super) fn field(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Fields(_, children) => children.get(key),
            _ => None,
        }
    }

    pub(super) fn keys(&self) -> Option<&[String]> {
        match self {
            Self::Fields(keys, _) => Some(keys),
            _ => None,
        }
    }

    pub(super) fn items(self, values: Vec<Value>) -> impl Iterator<Item = (Value, Self)> {
        let mut orders = match self {
            Self::Items(orders) => orders,
            _ => Vec::new(),
        }
        .into_iter()
        .peekable();
        values.into_iter().enumerate().map(move |(index, value)| {
            let order = if orders
                .peek()
                .is_some_and(|(position, _)| *position == index)
            {
                orders.next().expect("peeked order").1
            } else {
                Self::Empty
            };
            (value, order)
        })
    }
}

fn read_document(path: &Path, text: &str, profile: bool) -> io::Result<(Value, Order)> {
    let mut reader = Reader {
        path,
        parser: Parser::new_from_str(text.trim_start_matches('\u{feff}')),
        anchors: HashMap::new(),
        remaining: MAX_DOCUMENT_WEIGHT,
        profile,
    };
    reader.expect(Event::StreamStart)?;
    reader.expect(Event::DocumentStart)?;
    let value = reader.value(0, false)?;
    reader.expect(Event::DocumentEnd)?;
    reader.expect(Event::StreamEnd)?;
    Ok(value)
}

struct Reader<'a> {
    path: &'a Path,
    parser: Parser<Chars<'a>>,
    anchors: HashMap<usize, (Value, Order, usize)>,
    remaining: usize,
    profile: bool,
}

impl Reader<'_> {
    fn spend(&mut self, weight: usize) -> io::Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(weight)
            .ok_or_else(|| invalid(self.path, "expanded YAML patch is too large"))?;
        Ok(())
    }

    fn next(&mut self) -> io::Result<(Event, Marker)> {
        self.parser
            .next_token()
            .map_err(|err| invalid(self.path, err))
    }

    fn expect(&mut self, expected: Event) -> io::Result<()> {
        let (actual, mark) = self.next()?;
        if actual == expected {
            return Ok(());
        }
        Err(invalid(
            self.path,
            format!("expected {expected:?} at line {}", mark.line()),
        ))
    }

    fn peek_is(&mut self, expected: Event) -> io::Result<bool> {
        let (actual, _) = self.parser.peek().map_err(|err| invalid(self.path, err))?;
        Ok(*actual == expected)
    }

    fn value(&mut self, depth: usize, capture_keys: bool) -> io::Result<(Value, Order)> {
        if depth > MAX_DEPTH {
            return Err(invalid(self.path, "YAML patch nesting is too deep"));
        }
        let before = self.remaining;
        self.spend(32)?;
        let (event, mark) = self.next()?;
        let (value, order, anchor) = match event {
            Event::Scalar(text, style, anchor, tag) => {
                self.spend(text.len())?;
                let value = scalar(text, style, tag.as_ref(), self.profile).ok_or_else(|| {
                    invalid(
                        self.path,
                        format!("unsupported scalar at line {}", mark.line()),
                    )
                })?;
                (value, Order::Empty, anchor)
            }
            Event::SequenceStart(anchor, tag) => {
                self.collection_tag(tag.as_ref(), "seq", mark)?;
                let mut values = Vec::new();
                let mut orders = Vec::new();
                while !self.peek_is(Event::SequenceEnd)? {
                    let (value, order) = self.value(depth + 1, false)?;
                    if !matches!(order, Order::Empty) {
                        orders.push((values.len(), order));
                    }
                    values.push(value);
                }
                self.next()?;
                let order = if orders.is_empty() {
                    Order::Empty
                } else {
                    Order::Items(orders)
                };
                (Value::Array(values), order, anchor)
            }
            Event::MappingStart(anchor, tag) => {
                self.collection_tag(tag.as_ref(), "map", mark)?;
                let mut fields = Map::new();
                let capture_keys = self.profile && (capture_keys || anchor != 0);
                let mut keys = Vec::new();
                let mut children = HashMap::new();
                while !self.peek_is(Event::MappingEnd)? {
                    let key = match self.value(depth + 1, false)?.0 {
                        Value::String(key) => key,
                        value @ (Value::Null | Value::Bool(_) | Value::Number(_)) => {
                            value.to_string()
                        }
                        _ => return Err(invalid(self.path, "mapping keys must be scalars")),
                    };
                    if fields.contains_key(&key) {
                        return Err(invalid(self.path, format!("duplicate YAML key {key:?}")));
                    }
                    let (value, order) = self.value(depth + 1, key == "presets")?;
                    if capture_keys {
                        keys.push(key.clone());
                    }
                    if !matches!(order, Order::Empty) {
                        children.insert(key.clone(), order);
                    }
                    fields.insert(key, value);
                }
                self.next()?;
                let order = if capture_keys || !children.is_empty() {
                    Order::Fields(keys, children)
                } else {
                    Order::Empty
                };
                (Value::Object(fields), order, anchor)
            }
            Event::Alias(anchor) => {
                let Some((_, _, weight)) = self.anchors.get(&anchor) else {
                    return Err(invalid(self.path, "recursive or unresolved YAML alias"));
                };
                self.spend(*weight)?;
                let (value, order, _) = &self.anchors[&anchor];
                return Ok((value.clone(), order.clone()));
            }
            _ => {
                return Err(invalid(
                    self.path,
                    format!("expected a value at line {}", mark.line()),
                ));
            }
        };
        if anchor != 0 {
            let weight = before - self.remaining;
            self.spend(weight)?;
            self.anchors
                .insert(anchor, (value.clone(), order.clone(), weight));
        }
        Ok((value, order))
    }

    fn collection_tag(&self, tag: Option<&Tag>, expected: &str, mark: Marker) -> io::Result<()> {
        if tag.is_some_and(|tag| tag.handle != YAML_TAG || tag.suffix != expected) {
            return Err(invalid(
                self.path,
                format!("unsupported collection tag at line {}", mark.line()),
            ));
        }
        Ok(())
    }
}

fn scalar(text: String, style: TScalarStyle, tag: Option<&Tag>, profile: bool) -> Option<Value> {
    let kind = match tag {
        Some(tag) if tag.handle == YAML_TAG => tag.suffix.as_str(),
        Some(_) => return None,
        None if style != TScalarStyle::Plain => "str",
        None => "",
    };
    match kind {
        "js" if profile => return Some(json!({"__jsExpr": text})),
        "str" => return Some(Value::String(text)),
        _ => {}
    }
    let value = match Yaml::from_str(&text) {
        Yaml::Null => Value::Null,
        Yaml::Boolean(boolean) => Value::Bool(boolean),
        Yaml::Integer(number) => Value::Number(number.into()),
        Yaml::Real(number) => number
            .parse()
            .ok()
            .and_then(Number::from_f64)
            .map_or(Value::Null, Value::Number),
        _ if ["Null", "NULL"].contains(&text.as_str()) => Value::Null,
        _ => Value::String(text),
    };
    match kind {
        "" => Some(value),
        "null" if value.is_null() => Some(value),
        "bool" if value.is_boolean() => Some(value),
        "int" if value.as_i64().is_some() => Some(value),
        "float" if value.is_number() => Some(value),
        _ => None,
    }
}

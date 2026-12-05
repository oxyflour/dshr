use gpui::{AnyElement, FontWeight, Hsla, div, prelude::*, px, rgb};
use roxmltree::{Document, Node, ParsingOptions};

const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

pub(super) enum Formula {
    Row(Vec<Formula>),
    Glyph {
        text: String,
        variant: Variant,
        operator: bool,
    },
    Fraction {
        numerator: Box<Formula>,
        denominator: Box<Formula>,
        rule: bool,
    },
    Radical {
        body: Box<Formula>,
        index: Option<Box<Formula>>,
    },
    Scripts {
        body: Box<Formula>,
        under: Option<Box<Formula>>,
        over: Option<Box<Formula>>,
        stack: bool,
    },
    Matrix(Vec<Vec<Formula>>),
    Space(f32),
    Style {
        body: Box<Formula>,
        color: Option<Hsla>,
        variant: Option<Variant>,
    },
    Phantom(Box<Formula>),
}

#[derive(Clone, Copy, Default)]
pub(super) struct Variant {
    bold: bool,
    italic: bool,
    monospace: bool,
    sans: bool,
    double_struck: bool,
}

impl Variant {
    fn parse(value: &str) -> Self {
        Self {
            bold: value.contains("bold"),
            italic: value.contains("italic"),
            monospace: value == "monospace",
            sans: value.contains("sans-serif"),
            double_struck: value == "double-struck",
        }
    }
}

impl Formula {
    pub(super) fn parse(markup: &str) -> Option<Self> {
        let doc = Document::parse_with_options(
            markup,
            ParsingOptions {
                nodes_limit: 4096,
                ..Default::default()
            },
        )
        .ok()?;
        let math = doc
            .root_element()
            .descendants()
            .find(|node| node.has_tag_name((MATHML, "math")))?;
        Self::from_node(math, 0)
    }

    fn from_node(node: Node<'_, '_>, depth: usize) -> Option<Self> {
        if depth >= 32 || node.tag_name().namespace() != Some(MATHML) {
            return None;
        }
        let tag = node.tag_name().name();
        let children = || node.children().filter(|child| child.is_element());
        let parse = |child| Self::from_node(child, depth + 1);
        let boxed = |child| parse(child).map(Box::new);
        Some(match tag {
            "mi" | "mn" | "mo" | "mtext" | "ms" => {
                let text: String = node
                    .children()
                    .filter(Node::is_text)
                    .filter_map(|part| part.text())
                    .collect();
                let variant =
                    node.attribute("mathvariant")
                        .map(Variant::parse)
                        .unwrap_or(Variant {
                            italic: tag == "mi"
                                && text.chars().count() == 1
                                && text.chars().all(char::is_alphabetic),
                            ..Default::default()
                        });
                Self::Glyph {
                    text,
                    variant,
                    operator: tag == "mo",
                }
            }
            "math" | "mrow" | "mtd" | "mpadded" => {
                Self::Row(children().map(parse).collect::<Option<_>>()?)
            }
            "semantics" => return parse(children().next()?),
            "mfrac" => {
                let mut parts = children();
                let numerator = boxed(parts.next()?)?;
                let denominator = boxed(parts.next()?)?;
                let rule = node
                    .attribute("linethickness")
                    .is_none_or(|width| !matches!(width, "0" | "0px" | "0em"));
                Self::Fraction {
                    numerator,
                    denominator,
                    rule,
                }
            }
            "msqrt" => Self::Radical {
                body: Box::new(Self::Row(children().map(parse).collect::<Option<_>>()?)),
                index: None,
            },
            "mroot" => {
                let mut parts = children();
                Self::Radical {
                    body: boxed(parts.next()?)?,
                    index: Some(boxed(parts.next()?)?),
                }
            }
            "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover" => {
                let mut parts = children();
                let body = boxed(parts.next()?)?;
                let under = if matches!(tag, "msub" | "msubsup" | "munder" | "munderover") {
                    Some(boxed(parts.next()?)?)
                } else {
                    None
                };
                let over = if matches!(tag, "msup" | "msubsup" | "mover" | "munderover") {
                    Some(boxed(parts.next()?)?)
                } else {
                    None
                };
                Self::Scripts {
                    body,
                    under,
                    over,
                    stack: matches!(tag, "munder" | "mover" | "munderover"),
                }
            }
            "mtable" => {
                let rows = children()
                    .map(|row| {
                        if !row.has_tag_name((MATHML, "mtr")) {
                            return None;
                        }
                        row.children()
                            .filter(Node::is_element)
                            .map(parse)
                            .collect::<Option<Vec<_>>>()
                    })
                    .collect::<Option<Vec<_>>>()?;
                if rows.len() > 64 || rows.iter().any(|row| row.len() > 64) {
                    return None;
                }
                Self::Matrix(rows)
            }
            "mspace" => Self::Space(
                node.attribute("width")
                    .and_then(em_length)
                    .unwrap_or_default(),
            ),
            "mstyle" => {
                let body = Box::new(Self::Row(children().map(parse).collect::<Option<_>>()?));
                let color = node.attribute("mathcolor").and_then(|value| {
                    let hex = value.strip_prefix('#')?;
                    (hex.len() == 6)
                        .then(|| {
                            u32::from_str_radix(hex, 16)
                                .ok()
                                .map(|color| rgb(color).into())
                        })
                        .flatten()
                });
                Self::Style {
                    body,
                    color,
                    variant: node.attribute("mathvariant").map(Variant::parse),
                }
            }
            "mphantom" => Self::Phantom(Box::new(Self::Row(
                children().map(parse).collect::<Option<_>>()?,
            ))),
            _ => return None,
        })
    }

    pub(super) fn render(&self, size: f32, display: bool, color: Hsla) -> AnyElement {
        self.layout(LayoutStyle {
            size,
            display,
            color,
            variant: None,
        })
        .into_any_element()
    }

    fn layout(&self, style: LayoutStyle) -> gpui::Div {
        let LayoutStyle {
            size,
            display,
            color,
            ..
        } = style;
        let row = || div().flex().flex_none().items_baseline();
        let column = || div().flex().flex_none().flex_col().items_center();
        match self {
            Self::Row(parts) => row().children(parts.iter().map(|part| part.layout(style))),
            Self::Glyph {
                text,
                variant,
                operator,
            } => {
                let variant = style.variant.unwrap_or(*variant);
                let large = display
                    && *operator
                    && matches!(text.as_str(), "∑" | "∏" | "∫" | "∮" | "⋃" | "⋂");
                let space = *operator
                    && matches!(
                        text.as_str(),
                        "+" | "−" | "=" | "×" | "±" | "÷" | "→" | "≤" | "≥" | "≠" | "∈"
                    );
                let glyph_size = if large { size * 1.32 } else { size };
                div()
                    .flex_none()
                    .font_family(if variant.monospace {
                        "Consolas"
                    } else if variant.sans {
                        "Segoe UI"
                    } else {
                        "Cambria Math"
                    })
                    .text_color(color)
                    .text_size(px(glyph_size))
                    .line_height(px(glyph_size * 1.12))
                    .when(space, |glyph| glyph.px(px(size * 0.12)))
                    .when(variant.italic, |glyph| glyph.italic())
                    .when(variant.bold, |glyph| glyph.font_weight(FontWeight::BOLD))
                    .whitespace_nowrap()
                    .child(if variant.double_struck {
                        text.chars().map(double_struck).collect()
                    } else {
                        text.clone()
                    })
            }
            Self::Fraction {
                numerator,
                denominator,
                rule,
            } => {
                let script = style.scaled(if display { 0.9 } else { 0.78 });
                column()
                    .gap(px(size * 0.07))
                    .px(px(size * 0.15))
                    .child(numerator.layout(script))
                    .when(*rule, |fraction| {
                        fraction.child(div().w_full().h(px(1.)).bg(color))
                    })
                    .child(denominator.layout(script))
            }
            Self::Radical { body, index } => row()
                .children(index.as_ref().map(|index| index.layout(style.scaled(0.55))))
                .child(
                    div()
                        .font_family("Cambria Math")
                        .text_color(color)
                        .text_size(px(size * 1.14))
                        .child("√"),
                )
                .child(
                    div()
                        .border_t_1()
                        .border_color(color)
                        .pt(px(size * 0.06))
                        .child(body.layout(style)),
                ),
            Self::Scripts {
                body,
                under,
                over,
                stack,
            } => {
                let script = style.scaled(0.72);
                if *stack {
                    column()
                        .children(over.as_ref().map(|part| part.layout(script)))
                        .child(body.layout(style))
                        .children(under.as_ref().map(|part| part.layout(script)))
                } else {
                    let both = over.is_some() && under.is_some();
                    row().child(body.layout(style)).child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_col()
                            .items_start()
                            .ml(px(size * 0.03))
                            .when(over.is_none(), |scripts| scripts.pt(px(size * 0.33)))
                            .when(under.is_none(), |scripts| scripts.pb(px(size * 0.45)))
                            .when(both, |scripts| scripts.gap(px(size * 0.06)))
                            .children(over.as_ref().map(|part| part.layout(script)))
                            .children(under.as_ref().map(|part| part.layout(script))),
                    )
                }
            }
            Self::Matrix(rows) => {
                let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                div()
                    .grid()
                    .grid_cols(cols as u16)
                    .items_center()
                    .gap_x(px(size * 0.55))
                    .gap_y(px(size * 0.2))
                    .children(rows.iter().flat_map(|cells| {
                        (0..cols).map(move |index| {
                            div().flex().justify_center().children(
                                cells.get(index).map(|cell| cell.layout(style.scaled(0.9))),
                            )
                        })
                    }))
            }
            Self::Space(em) => div()
                .flex_none()
                .w(px((em * size).max(0.)))
                .ml(px((em * size).min(0.))),
            Self::Style {
                body,
                color,
                variant,
            } => body.layout(LayoutStyle {
                color: color.unwrap_or(style.color),
                variant: variant.or(style.variant),
                ..style
            }),
            Self::Phantom(body) => body.layout(style).opacity(0.),
        }
    }
}

#[derive(Clone, Copy)]
struct LayoutStyle {
    size: f32,
    display: bool,
    color: Hsla,
    variant: Option<Variant>,
}

impl LayoutStyle {
    fn scaled(self, factor: f32) -> Self {
        Self {
            size: (self.size * factor).max(7.),
            display: false,
            ..self
        }
    }
}

fn em_length(value: &str) -> Option<f32> {
    let number: f32 = value.strip_suffix("em")?.parse().ok()?;
    number.is_finite().then_some(number.clamp(-4., 24.))
}

fn double_struck(ch: char) -> char {
    let code = match ch {
        'C' => 0x2102,
        'H' => 0x210d,
        'N' => 0x2115,
        'P' => 0x2119,
        'Q' => 0x211a,
        'R' => 0x211d,
        'Z' => 0x2124,
        'A'..='Z' => 0x1d538 + u32::from(ch) - u32::from('A'),
        'a'..='z' => 0x1d552 + u32::from(ch) - u32::from('a'),
        '0'..='9' => 0x1d7d8 + u32::from(ch) - u32::from('0'),
        _ => return ch,
    };
    char::from_u32(code).unwrap_or(ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dshr_plugin_host::DesktopCodeHighlighter;
    use std::io;

    #[test]
    #[ignore = "runs the locked official Desktop KaTeX renderer"]
    fn installed_frontend_typesets_native_markdown_formulas() -> io::Result<()> {
        let desktop = crate::compatibility_host::desktop_installation()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let worker = DesktopCodeHighlighter::open(&desktop).await?;
            let inline = worker
                .mathml(r"\frac{a_1}{\sqrt{x^2}}\in\mathbb{R}", false)
                .await?
                .unwrap();
            let formula = Formula::parse(&inline).expect("supported inline MathML");
            let Formula::Row(root) = &formula else {
                panic!("missing MathML row")
            };
            let [Formula::Row(parts)] = root.as_slice() else {
                panic!("missing formula row")
            };
            let [
                Formula::Fraction {
                    numerator,
                    denominator,
                    rule: true,
                },
                Formula::Glyph { text: operator, .. },
                Formula::Glyph {
                    text: set, variant, ..
                },
            ] = parts.as_slice()
            else {
                panic!("invalid formula structure")
            };
            assert!(matches!(
                numerator.as_ref(),
                Formula::Scripts { under: Some(_), .. }
            ));
            assert!(matches!(denominator.as_ref(), Formula::Radical { .. }));
            assert_eq!(
                (
                    operator.as_str(),
                    set.as_str(),
                    variant.double_struck,
                    double_struck('R')
                ),
                ("∈", "R", true, 'ℝ')
            );
            let _ = formula.render(14., false, rgb(0x161616).into());

            let display = worker
                .mathml(
                    r"\sum_{n=0}^{\infty} \frac1{n!} + \begin{pmatrix}1&2\\3&4\end{pmatrix}",
                    true,
                )
                .await?
                .unwrap();
            assert!(
                display.contains("display=\"block\"")
                    && display.contains("<munderover>")
                    && display.contains("<mtable")
            );
            let formula = Formula::parse(&display).expect("supported display MathML");
            let _ = formula.render(16., true, rgb(0xf3f3f3).into());

            let invalid = worker.mathml(r"\frac{", true).await?.unwrap();
            assert!(Formula::parse(&invalid).is_none());
            let link = worker
                .mathml(r"\href{javascript:alert(1)}{x}", false)
                .await?
                .unwrap();
            assert!(!link.contains("href="));
            assert!(Formula::parse(&link).is_some());
            Ok(())
        })
    }
}

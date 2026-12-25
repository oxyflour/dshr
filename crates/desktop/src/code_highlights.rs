use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use async_channel::Sender;
use dshr_plugin_host::{CodeDiffRow, CodeSpan, decode_diff, decode_syntax};
use gpui::{
    App, FontStyle, FontWeight, Global, HighlightStyle, StrikethroughStyle, UnderlineStyle, px, rgb,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io;

use super::markdown_math::Formula;

const MAX_SOURCE_BYTES: usize = 32 * 1024;
const MAX_DIFF_BYTES: usize = 256 * 1024;
const MAX_FORMULA_BYTES: usize = 8 * 1024;
const MAX_CACHE_ENTRIES: usize = 512;
const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) enum CodeContent {
    #[default]
    Plain,
    Syntax(Vec<CodeSpan>),
    Diff(Vec<CodeDiffRow>),
    Math(Formula, usize),
}

impl CodeContent {
    fn retained_bytes(&self) -> usize {
        let spans_size = |spans: &[CodeSpan]| {
            size_of_val(spans)
                + spans
                    .iter()
                    .map(|(_, _, color, _)| color.capacity())
                    .sum::<usize>()
        };
        match self {
            Self::Plain => 0,
            Self::Syntax(spans) => spans_size(spans),
            Self::Diff(rows) => {
                size_of_val(rows.as_slice())
                    + rows.iter().map(|row| spans_size(&row.spans)).sum::<usize>()
            }
            Self::Math(_, bytes) => *bytes * 2,
        }
    }
}

fn is_diff_language(language: &str) -> bool {
    language.eq_ignore_ascii_case("diff") || language.eq_ignore_ascii_case("patch")
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    kind: ContentKind,
    digest: [u8; 32],
}

#[derive(Clone, Hash, PartialEq, Eq)]
enum ContentKind {
    Syntax(String),
    Diff,
    Math { display: bool },
}

struct Request {
    key: Key,
    source: String,
}

#[derive(Default)]
struct Cache {
    clock: u64,
    pending: HashSet<Key>,
    results: HashMap<Key, (Arc<CodeContent>, usize, u64)>,
    retained_bytes: usize,
}

// A single consumer owns the request/reply sequence. The context lives on
// the shared JS thread and opens only for the first visible code or formula.
pub(super) struct Syntax {
    commands: Sender<Value>,
    replies: async_channel::Receiver<io::Result<Value>>,
}

impl Syntax {
    pub(super) fn open() -> io::Result<Self> {
        let (commands, replies) = super::react_host::open_syntax()?;
        Ok(Self { commands, replies })
    }

    async fn request(&self, operation: &str, args: Value) -> io::Result<Value> {
        self.commands
            .send(json!({ "operation":operation, "args":args }))
            .await
            .map_err(|_| io::Error::other("syntax context closed"))?;
        let mut reply = self.replies.recv().await.map_err(io::Error::other)??;
        if let Some(error) = reply["error"].as_str() {
            return Err(io::Error::other(error.to_owned()));
        }
        Ok(reply["value"].take())
    }

    async fn highlight(&self, code: &str, language: &str) -> io::Result<Vec<CodeSpan>> {
        decode_syntax(
            code,
            self.request(
                "code/highlight",
                json!({ "code":code, "language":language }),
            )
            .await?,
        )
    }

    async fn diff(&self, code: &str) -> io::Result<Option<Vec<CodeDiffRow>>> {
        decode_diff(
            code,
            self.request("code/diff", json!({ "code":code })).await?,
        )
    }

    pub(super) async fn mathml(&self, tex: &str, display: bool) -> io::Result<Option<String>> {
        Ok(serde_json::from_value(
            self.request("code/math", json!({ "tex":tex, "display":display }))
                .await?,
        )?)
    }
}

pub(super) struct CodeHighlights {
    requests: Sender<Request>,
    cache: RefCell<Cache>,
}

impl Global for CodeHighlights {}

impl CodeHighlights {
    pub(super) fn install(app: &mut App) {
        if app.has_global::<Self>() {
            return;
        }
        let (requests, queue) = async_channel::bounded::<Request>(32);
        let (complete, updates) = async_channel::bounded(16);
        app.set_global(Self {
            requests,
            cache: RefCell::default(),
        });
        app.background_executor()
            .spawn(async move {
                let Ok(first) = queue.recv().await else {
                    return;
                };
                let worker = match Syntax::open() {
                    Ok(worker) => worker,
                    Err(error) => {
                        eprintln!("dshr: cannot open embedded syntax context: {error}");
                        return;
                    }
                };
                let mut next = Some(first);
                while let Some(Request { key, source }) = next {
                    let content = async {
                        match &key.kind {
                            ContentKind::Diff => worker
                                .diff(&source)
                                .await
                                .map(|rows| rows.map_or(CodeContent::Plain, CodeContent::Diff)),
                            ContentKind::Syntax(language) => worker
                                .highlight(&source, language)
                                .await
                                .map(CodeContent::Syntax),
                            ContentKind::Math { display } => {
                                worker.mathml(&source, *display).await.map(|markup| {
                                    markup
                                        .and_then(|markup| {
                                            Formula::parse(&markup).map(|formula| {
                                                CodeContent::Math(formula, markup.len())
                                            })
                                        })
                                        .unwrap_or_default()
                                })
                            }
                        }
                    }
                    .await
                    .unwrap_or_else(|error| {
                        eprintln!("dshr: embedded syntax failed: {error}");
                        CodeContent::Plain
                    });
                    if complete.send((key, content)).await.is_err() {
                        break;
                    }
                    next = queue.recv().await.ok();
                }
            })
            .detach();
        app.spawn(async move |cx| {
            while let Ok((key, content)) = updates.recv().await {
                let mut batch = vec![(key, content)];
                while let Ok(more) = updates.try_recv() {
                    batch.push(more);
                }
                if cx
                    .update(|app| {
                        let cache = app.global_mut::<Self>();
                        for (key, content) in batch {
                            cache.finish(key, content);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn digest(source: &str) -> [u8; 32] {
        Sha256::digest(source).into()
    }

    pub(super) fn request(&self, code: &str, language: &str) -> Option<Arc<CodeContent>> {
        self.request_with_digest(code, Self::digest(code), language)
    }

    pub(super) fn request_with_digest(
        &self,
        code: &str,
        digest: [u8; 32],
        language: &str,
    ) -> Option<Arc<CodeContent>> {
        if language.is_empty() || language.len() > 32 {
            return None;
        }
        let (kind, limit) = if is_diff_language(language) {
            (ContentKind::Diff, MAX_DIFF_BYTES)
        } else {
            (
                ContentKind::Syntax(language.to_ascii_lowercase()),
                MAX_SOURCE_BYTES,
            )
        };
        self.get_or_request(code, digest, kind, limit)
    }

    pub(super) fn math(&self, tex: &str, display: bool) -> Option<Arc<CodeContent>> {
        self.math_with_digest(tex, Self::digest(tex), display)
    }

    pub(super) fn math_with_digest(
        &self,
        tex: &str,
        digest: [u8; 32],
        display: bool,
    ) -> Option<Arc<CodeContent>> {
        self.get_or_request(
            tex,
            digest,
            ContentKind::Math { display },
            MAX_FORMULA_BYTES,
        )
    }

    fn get_or_request(
        &self,
        code: &str,
        digest: [u8; 32],
        kind: ContentKind,
        limit: usize,
    ) -> Option<Arc<CodeContent>> {
        if code.is_empty() || code.len() > limit {
            return None;
        }
        let key = Key { kind, digest };
        let mut cache = self.cache.borrow_mut();
        cache.clock = cache.clock.wrapping_add(1);
        let stamp = cache.clock;
        if let Some((content, _, last_used)) = cache.results.get_mut(&key) {
            *last_used = stamp;
            return Some(Arc::clone(content));
        }
        if !cache.pending.contains(&key)
            && !self.requests.is_full()
            && self
                .requests
                .try_send(Request {
                    key: key.clone(),
                    source: code.into(),
                })
                .is_ok()
        {
            cache.pending.insert(key);
        }
        None
    }

    fn finish(&mut self, key: Key, content: CodeContent) {
        let cache = self.cache.get_mut();
        cache.pending.remove(&key);
        let bytes = content.retained_bytes();
        if let Some((_, old_bytes, _)) = cache.results.remove(&key) {
            cache.retained_bytes -= old_bytes;
        }
        while cache.results.len() >= MAX_CACHE_ENTRIES
            || cache.retained_bytes + bytes > MAX_CACHE_BYTES
        {
            let Some(oldest) = cache
                .results
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((_, removed, _)) = cache.results.remove(&oldest) {
                cache.retained_bytes -= removed;
            }
        }
        cache.clock = cache.clock.wrapping_add(1);
        let stamp = cache.clock;
        cache.retained_bytes += bytes;
        cache.results.insert(key, (Arc::new(content), bytes, stamp));
    }
}

pub(super) fn styles(spans: &[CodeSpan], dark: bool) -> Vec<(Range<usize>, HighlightStyle)> {
    spans
        .iter()
        .map(|(start, end, token, flags)| {
            // Locked dsh-client-ui-theme/src/styles/shiki.css.
            let colors = match token.as_str() {
                "constant" => Some((0x1c7ed6, 0x4dabf7)),
                "string" => Some((0x2f9e44, 0x69db7c)),
                "comment" => Some((0x868e96, 0xadb5bd)),
                "keyword" => Some((0xd6336c, 0xfaa2c1)),
                "parameter" => Some((0xe8590c, 0xffa94d)),
                "function" => Some((0x6741d9, 0xb197fc)),
                "string-expression" => Some((0x2b8a3e, 0x8ce99a)),
                "punctuation" => Some((0x495057, 0xced4da)),
                "link" => Some((0x1971c2, 0x74c0fc)),
                _ => None,
            };
            (
                *start..*end,
                HighlightStyle {
                    color: colors
                        .map(|(light, night)| rgb(if dark { night } else { light }).into()),
                    font_style: (flags & 1 != 0).then_some(FontStyle::Italic),
                    font_weight: (flags & 2 != 0).then_some(FontWeight::BOLD),
                    underline: (flags & 4 != 0).then(|| UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: false,
                    }),
                    strikethrough: (flags & 8 != 0).then(|| StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    #[ignore = "compares embedded grammar output against the isolated locked Node renderer"]
    fn installed_frontend_matches_node_projection() -> io::Result<()> {
        let desktop = crate::compatibility_host::desktop_installation()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let reference = dshr_plugin_host::DesktopCodeHighlighter::open(&desktop).await?;
            let embedded = Syntax::open()?;
            for (language, code) in [
                ("json", r#"{"status":"ready","count":42,"active":true}"#),
                ("rust", "/* 中\n文 */ let x = 42;"),
                ("python", "def f(x):\n    return '你好😀' + str(x)"),
                ("html", "<span>说明</span>"),
                ("js", "const smile = '😀'; // note"),
                ("typescript", "const answer: number = 42"),
                ("cpp", "int main() {return 0;}"),
                ("go", "type Record struct { ID int }"),
                ("vue", "<template><span>{{ name }}</span></template>"),
                ("http", "GET /index HTTP/1.1"),
                ("graphql", "query { user { name } }"),
                ("ruby", "puts 'hello'"),
                ("shellscript", "printf '%s' \"$HOME\""),
            ] {
                // The upstream tokenizer can exhaust its line budget compiling
                // cold C++ rules. Compare a cold embedded request to warm Node.
                if language == "cpp" {
                    reference.highlight(code, language).await?;
                    reference.highlight(code, language).await?;
                }
                let expected = reference.highlight(code, language).await?;
                if language == "cpp" {
                    assert!(
                        expected
                            .iter()
                            .any(|(a, b, _, _)| &code[*a..*b] == "return"),
                        "{expected:?}"
                    );
                }
                assert!(!expected.is_empty(), "reference: {language}");
                assert_eq!(
                    embedded.highlight(code, language).await?,
                    expected,
                    "{language}"
                );
            }
            for display in [true, false] {
                let tex = r"\frac{a_1}{\sqrt{x^2}}\in\mathbb{R}";
                assert_eq!(
                    embedded.mathml(tex, display).await?,
                    reference.mathml(tex, display).await?
                );
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "uses the locked official Desktop frontend and its language grammars"]
    fn installed_frontend_grammar_colors_native_markdown_fences() -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let worker = Syntax::open()?;
            let code = "/* 注释\n继续 */\nlet 一 = 42;\n";
            let rust = worker.highlight(code, "rs").await?;
            assert_eq!(rust, worker.highlight(code, "RUST").await?);
            let has = |spans: &[CodeSpan], source: &str, token: &str, text: &str| {
                spans.iter().any(|(start, end, kind, _)| {
                    kind == token && source[*start..*end].contains(text)
                })
            };
            assert!(has(&rust, code, "comment", "继续"), "{rust:?}");
            assert!(has(&rust, code, "keyword", "let"), "{rust:?}");
            assert!(has(&rust, code, "constant", "42"), "{rust:?}");
            for (language, sample, token, part) in [
                ("js", "const answer = 42", "keyword", "const"),
                ("py", "# 说明\nvalue = '图'", "string-expression", "图"),
                ("jsonc", "{\"ready\":true}", "constant", "true"),
                ("html", "<span>说明</span>", "string-expression", "span"),
            ] {
                let spans = worker.highlight(sample, language).await?;
                assert!(has(&spans, sample, token, part), "{language}: {spans:?}");
            }
            assert!(
                worker
                    .highlight("plain 示例", "unregistered")
                    .await?
                    .is_empty()
            );
            let (keyword, _) = styles(&[(0, 3, "keyword".into(), 1)], false).pop().unwrap();
            assert_eq!(keyword, 0..3);
            assert_eq!(
                styles(&[(0, 3, "keyword".into(), 1)], true)[0].1.color,
                Some(rgb(0xfaa2c1).into())
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "uses the original Desktop unified diff and language projection"]
    fn installed_frontend_projects_unified_diff_fences() -> io::Result<()> {
        use dshr_plugin_host::{CodeDiffKind::*, code_diff_lines};

        assert!(is_diff_language("Diff") && is_diff_language("PATCH"));
        assert!(!is_diff_language("patches"));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let worker = Syntax::open()?;
            let patch = concat!(
                "diff --git a/demo.rs b/demo.rs\n",
                "--- a/demo.rs\n+++ b/demo.rs\n@@ -1,3 +1,3 @@\n",
                "-/* 之前\n+let 一 = 42;\n 保留\n-结束 */\n+let y = 7;\n",
                "\\ No newline at end of file\n",
                "diff --git a/demo.py b/demo.py\n",
                "--- a/demo.py\n+++ b/demo.py\n@@ -4 +4 @@\n",
                "--- old\n+++ new\n",
            );
            let rows = worker
                .diff(patch)
                .await?
                .expect("original patch projection");
            assert_eq!(
                rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
                [
                    Meta, Meta, Meta, Hunk, Del, Add, Context, Del, Add, Meta, Meta, Meta, Meta,
                    Hunk, Del, Add
                ]
            );
            let mut lines = code_diff_lines(patch);
            assert_eq!(rows[5].body(lines.nth(5).unwrap()), "let 一 = 42;");
            assert!(rows[5].spans.iter().any(|(start, end, color, _)| (
                *start,
                *end,
                color.as_str()
            ) == (0, 3, "keyword")));
            assert!(
                rows[6]
                    .spans
                    .iter()
                    .any(|(_, _, color, _)| color == "comment"),
                "context uses the original old-side comment state"
            );
            assert_eq!(rows[15].marker, Some('+'));
            let large = format!("+{}", "a".repeat(MAX_SOURCE_BYTES));
            let line = worker
                .diff(&large)
                .await?
                .expect("structured rows above the syntax budget");
            assert_eq!((line[0].kind, line[0].spans.len()), (Add, 0));
            assert!(
                worker
                    .diff(&"a".repeat(MAX_DIFF_BYTES + 1))
                    .await?
                    .is_none()
            );
            Ok(())
        })
    }
}

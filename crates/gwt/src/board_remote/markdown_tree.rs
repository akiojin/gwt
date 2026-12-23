//! Typed Markdown node tree for the web UI (SPEC #5016 AC-019, T-HTML-3).
//!
//! The host parses Markdown with pulldown-cmark (tables, strikethrough and
//! task lists enabled) and sends only an allow-listed
//! node tree. The frontend maps each node to a React element, so no HTML
//! string is ever assembled for a view and no client sanitizer is needed.
//! Raw HTML is kept as literal text and link targets are limited to
//! http, https and mailto.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

/// A block-level node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MarkdownBlock {
    Paragraph {
        children: Vec<MarkdownInline>,
    },
    Heading {
        level: u8,
        children: Vec<MarkdownInline>,
    },
    List {
        ordered: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
        items: Vec<MarkdownListItem>,
    },
    CodeBlock {
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        text: String,
    },
    BlockQuote {
        children: Vec<MarkdownBlock>,
    },
    Table {
        head: Vec<Vec<MarkdownInline>>,
        rows: Vec<Vec<Vec<MarkdownInline>>>,
    },
    ThematicBreak,
}

/// One list item. `checked` is present only for task-list items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownListItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    /// One-based line of the task marker in the original Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_line: Option<usize>,
    pub children: Vec<MarkdownBlock>,
}

/// An inline node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MarkdownInline {
    Text {
        text: String,
    },
    Code {
        text: String,
    },
    Strong {
        children: Vec<MarkdownInline>,
    },
    Emphasis {
        children: Vec<MarkdownInline>,
    },
    Strikethrough {
        children: Vec<MarkdownInline>,
    },
    Link {
        href: String,
        children: Vec<MarkdownInline>,
    },
    SoftBreak,
    HardBreak,
}

/// Parse Markdown into the typed node tree.
pub fn markdown_to_tree(markdown: &str) -> Vec<MarkdownBlock> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let mut builder = TreeBuilder {
        stack: vec![Frame::Blocks {
            kind: BlockContainer::Root,
            blocks: Vec::new(),
            pending: Vec::new(),
        }],
    };
    // Task markers arrive in source order. Scan each intervening byte once,
    // including for CRLF input, without indexing every line of large bodies.
    let mut offset = 0;
    let mut task_line = 1;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        if matches!(event, Event::TaskListMarker(_)) {
            task_line += markdown[offset..range.start].matches('\n').count();
            offset = range.start;
        }
        builder.event(event, task_line);
    }
    while builder.stack.len() > 1 {
        builder.close();
    }
    match builder.stack.pop() {
        Some(Frame::Blocks {
            mut blocks,
            pending,
            ..
        }) => {
            flush_paragraph(&mut blocks, pending);
            blocks
        }
        _ => Vec::new(),
    }
}

/// Link targets the web UI may open.
fn safe_href(href: &str) -> Option<String> {
    let url = reqwest::Url::parse(href).ok()?;
    let allowed = match url.scheme() {
        "http" | "https" => url.has_host(),
        "mailto" => true,
        _ => false,
    };
    allowed.then(|| href.to_owned())
}

enum BlockContainer {
    Root,
    BlockQuote,
    ListItem { task: Option<(bool, usize)> },
}

enum InlineContainer {
    Paragraph,
    Heading(u8),
    Strong,
    Emphasis,
    Strikethrough,
    Link(String),
    /// Unsupported or unsafe wrappers: children move to the parent.
    Transparent,
    TableCell,
}

enum Frame {
    Blocks {
        kind: BlockContainer,
        blocks: Vec<MarkdownBlock>,
        pending: Vec<MarkdownInline>,
    },
    Inlines {
        kind: InlineContainer,
        children: Vec<MarkdownInline>,
    },
    List {
        ordered: bool,
        start: Option<u64>,
        items: Vec<MarkdownListItem>,
    },
    CodeBlock {
        language: Option<String>,
        text: String,
    },
    Table {
        head: Vec<Vec<MarkdownInline>>,
        rows: Vec<Vec<Vec<MarkdownInline>>>,
        in_head: bool,
    },
}

fn flush_paragraph(blocks: &mut Vec<MarkdownBlock>, pending: Vec<MarkdownInline>) {
    if !pending.is_empty() {
        blocks.push(MarkdownBlock::Paragraph { children: pending });
    }
}

struct TreeBuilder {
    stack: Vec<Frame>,
}

impl TreeBuilder {
    fn event(&mut self, event: Event<'_>, task_line: usize) {
        match event {
            Event::Start(tag) => self.open(tag),
            Event::End(TagEnd::TableHead) => {
                if let Some(Frame::Table { in_head, .. }) = self.stack.last_mut() {
                    *in_head = false;
                }
            }
            Event::End(TagEnd::TableRow) => {}
            Event::End(_) => self.close(),
            Event::Text(text) => {
                if let Some(Frame::CodeBlock { text: code, .. }) = self.stack.last_mut() {
                    code.push_str(&text);
                } else {
                    self.inline(MarkdownInline::Text {
                        text: text.into_string(),
                    });
                }
            }
            Event::Code(text) => self.inline(MarkdownInline::Code {
                text: text.into_string(),
            }),
            // Raw HTML is never markup: it stays visible as literal text.
            Event::Html(text) | Event::InlineHtml(text) => self.inline(MarkdownInline::Text {
                text: text.into_string(),
            }),
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                self.inline(MarkdownInline::Text {
                    text: text.into_string(),
                })
            }
            Event::FootnoteReference(label) => self.inline(MarkdownInline::Text {
                text: format!("[^{label}]"),
            }),
            Event::SoftBreak => self.inline(MarkdownInline::SoftBreak),
            Event::HardBreak => self.inline(MarkdownInline::HardBreak),
            Event::Rule => self.block(MarkdownBlock::ThematicBreak),
            Event::TaskListMarker(checked) => {
                for frame in self.stack.iter_mut().rev() {
                    if let Frame::Blocks {
                        kind: BlockContainer::ListItem { task },
                        ..
                    } = frame
                    {
                        *task = Some((checked, task_line));
                        break;
                    }
                }
            }
        }
    }

    fn open(&mut self, tag: Tag<'_>) {
        let frame = match tag {
            Tag::Paragraph | Tag::HtmlBlock => inline_frame(InlineContainer::Paragraph),
            Tag::Heading { level, .. } => inline_frame(InlineContainer::Heading(level as u8)),
            Tag::BlockQuote(_) => block_frame(BlockContainer::BlockQuote),
            Tag::CodeBlock(kind) => Frame::CodeBlock {
                language: match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .map(str::to_owned)
                        .filter(|language| !language.is_empty()),
                    CodeBlockKind::Indented => None,
                },
                text: String::new(),
            },
            Tag::List(start) => Frame::List {
                ordered: start.is_some(),
                start: start.filter(|start| *start != 1),
                items: Vec::new(),
            },
            Tag::Item => block_frame(BlockContainer::ListItem { task: None }),
            Tag::Table(_) => Frame::Table {
                head: Vec::new(),
                rows: Vec::new(),
                in_head: false,
            },
            Tag::TableHead => {
                if let Some(Frame::Table { in_head, .. }) = self.stack.last_mut() {
                    *in_head = true;
                }
                return;
            }
            Tag::TableRow => {
                if let Some(Frame::Table { rows, .. }) = self.stack.last_mut() {
                    rows.push(Vec::new());
                }
                return;
            }
            Tag::TableCell => inline_frame(InlineContainer::TableCell),
            Tag::Emphasis => inline_frame(InlineContainer::Emphasis),
            Tag::Strong => inline_frame(InlineContainer::Strong),
            Tag::Strikethrough => inline_frame(InlineContainer::Strikethrough),
            Tag::Link { dest_url, .. } => inline_frame(match safe_href(&dest_url) {
                Some(href) => InlineContainer::Link(href),
                None => InlineContainer::Transparent,
            }),
            _ => inline_frame(InlineContainer::Transparent),
        };
        if matches!(
            frame,
            Frame::List { .. } | Frame::CodeBlock { .. } | Frame::Table { .. }
        ) || matches!(
            frame,
            Frame::Blocks { .. }
                | Frame::Inlines {
                    kind: InlineContainer::Paragraph | InlineContainer::Heading(_),
                    ..
                }
        ) {
            self.flush_pending();
        }
        self.stack.push(frame);
    }

    fn close(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        let Some(frame) = self.stack.pop() else {
            return;
        };
        match frame {
            Frame::Blocks {
                kind,
                mut blocks,
                pending,
            } => {
                flush_paragraph(&mut blocks, pending);
                match kind {
                    BlockContainer::Root => {}
                    BlockContainer::BlockQuote => {
                        self.block(MarkdownBlock::BlockQuote { children: blocks })
                    }
                    BlockContainer::ListItem { task } => {
                        if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                            items.push(MarkdownListItem {
                                checked: task.map(|(checked, _)| checked),
                                source_line: task.map(|(_, line)| line),
                                children: blocks,
                            });
                        }
                    }
                }
            }
            Frame::Inlines { kind, children } => match kind {
                InlineContainer::Paragraph => self.block(MarkdownBlock::Paragraph { children }),
                InlineContainer::Heading(level) => {
                    self.block(MarkdownBlock::Heading { level, children })
                }
                InlineContainer::Strong => self.inline(MarkdownInline::Strong { children }),
                InlineContainer::Emphasis => self.inline(MarkdownInline::Emphasis { children }),
                InlineContainer::Strikethrough => {
                    self.inline(MarkdownInline::Strikethrough { children })
                }
                InlineContainer::Link(href) => self.inline(MarkdownInline::Link { href, children }),
                InlineContainer::Transparent => {
                    for child in children {
                        self.inline(child);
                    }
                }
                InlineContainer::TableCell => {
                    if let Some(Frame::Table {
                        head,
                        rows,
                        in_head,
                    }) = self.stack.last_mut()
                    {
                        if *in_head {
                            head.push(children);
                        } else if let Some(row) = rows.last_mut() {
                            row.push(children);
                        }
                    }
                }
            },
            Frame::List {
                ordered,
                start,
                items,
            } => self.block(MarkdownBlock::List {
                ordered,
                start,
                items,
            }),
            Frame::CodeBlock { language, text } => {
                self.block(MarkdownBlock::CodeBlock { language, text })
            }
            Frame::Table { head, rows, .. } => self.block(MarkdownBlock::Table { head, rows }),
        }
    }

    fn flush_pending(&mut self) {
        if let Some(Frame::Blocks {
            blocks, pending, ..
        }) = self.stack.last_mut()
        {
            let pending = std::mem::take(pending);
            flush_paragraph(blocks, pending);
        }
    }

    fn block(&mut self, block: MarkdownBlock) {
        self.flush_pending();
        if let Some(Frame::Blocks { blocks, .. }) = self.stack.last_mut() {
            blocks.push(block);
        }
    }

    fn inline(&mut self, node: MarkdownInline) {
        let children = match self.stack.last_mut() {
            Some(Frame::Inlines { children, .. }) => children,
            Some(Frame::Blocks { pending, .. }) => pending,
            _ => return,
        };
        // pulldown-cmark splits text around raw HTML and entities; adjacent
        // text is one node.
        if let (Some(MarkdownInline::Text { text: last }), MarkdownInline::Text { text }) =
            (children.last_mut(), &node)
        {
            last.push_str(text);
            return;
        }
        children.push(node);
    }
}

fn inline_frame(kind: InlineContainer) -> Frame {
    Frame::Inlines {
        kind,
        children: Vec::new(),
    }
}

fn block_frame(kind: BlockContainer) -> Frame {
    Frame::Blocks {
        kind,
        blocks: Vec::new(),
        pending: Vec::new(),
    }
}

/// Bounded memo of serialized trees keyed by the Markdown source. Board
/// snapshots resend the same bodies on every emit, so each body is parsed
/// once (the tree depends only on the text).
#[derive(Default)]
pub(crate) struct MarkdownTreeMemo {
    trees: std::collections::HashMap<String, serde_json::Value>,
}

impl MarkdownTreeMemo {
    const CAPACITY: usize = gwt_core::coordination::HOT_PROJECTION_ENTRY_LIMIT * 4;

    pub(crate) fn tree_for(
        &mut self,
        markdown: &str,
        render: impl FnOnce(&str) -> serde_json::Value,
    ) -> serde_json::Value {
        if let Some(tree) = self.trees.get(markdown) {
            return tree.clone();
        }
        let tree = render(markdown);
        if self.trees.len() >= Self::CAPACITY {
            self.trees.clear();
        }
        self.trees.insert(markdown.to_string(), tree.clone());
        tree
    }
}

/// The serialized tree for `markdown`, memoized across emits.
pub fn memoized_tree_value(markdown: &str) -> serde_json::Value {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<MarkdownTreeMemo>> =
        std::sync::OnceLock::new();
    MEMO.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .tree_for(markdown, |markdown| {
            serde_json::to_value(markdown_to_tree(markdown)).unwrap_or_default()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> MarkdownInline {
        MarkdownInline::Text { text: value.into() }
    }

    #[test]
    fn issue8905_task_source_lines_follow_the_parser_across_code_and_comments() {
        for example in [
            "    - [ ] AC-1: example",
            "10. sample\n    ```md\n    - [ ] AC-1: example\n    ```",
            "<!--\n- [ ] AC-1: example\n-->",
            "- sample\n  ```\n  - [ ] AC-1: example",
            "- ```\n  - [ ] AC-1: example\n  ```",
            "- sample\r\n  ~~~\r\n  - [ ] AC-1: example\r\n  ~~~",
        ] {
            let body = format!("{example}\n\n- [ ] AC-1: **actual**\n- [x] AC-2: `next`");
            let tree = serde_json::to_value(markdown_to_tree(&body)).unwrap();
            let tasks = tree
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|block| block["items"].as_array())
                .flatten()
                .filter(|item| item["checked"].is_boolean())
                .collect::<Vec<_>>();
            let line = example.lines().count() + 2;
            assert_eq!(tasks.len(), 2, "{body}");
            assert_eq!(tasks[0]["source_line"], line, "{body}");
            assert_eq!(tasks[1]["source_line"], line + 1, "{body}");
        }
    }

    #[test]
    fn release_note_items_become_a_list_of_inline_nodes() {
        let tree = markdown_to_tree("- **gui:** Keep `tao::Window` alive\n- Plain item\n");
        assert_eq!(
            tree,
            vec![MarkdownBlock::List {
                ordered: false,
                start: None,
                items: vec![
                    MarkdownListItem {
                        checked: None,
                        source_line: None,
                        children: vec![MarkdownBlock::Paragraph {
                            children: vec![
                                MarkdownInline::Strong {
                                    children: vec![text("gui:")]
                                },
                                text(" Keep "),
                                MarkdownInline::Code {
                                    text: "tao::Window".into()
                                },
                                text(" alive"),
                            ],
                        }],
                    },
                    MarkdownListItem {
                        checked: None,
                        source_line: None,
                        children: vec![MarkdownBlock::Paragraph {
                            children: vec![text("Plain item")],
                        }],
                    },
                ],
            }]
        );
    }

    #[test]
    fn raw_html_stays_literal_text() {
        let tree = markdown_to_tree("payload <script>alert(1)</script> end\n\n<div>block</div>\n");
        let json = serde_json::to_string(&tree).unwrap();
        assert!(json.contains("<script>alert(1)</script>"), "{json}");
        assert!(json.contains("<div>block</div>"), "{json}");
        for block in &tree {
            assert!(
                matches!(block, MarkdownBlock::Paragraph { .. }),
                "raw HTML must not become its own node kind: {block:?}"
            );
        }
    }

    #[test]
    fn links_keep_only_safe_schemes() {
        let tree = markdown_to_tree(
            "[web](https://example.com/a?b=1&c=2) [mail](mailto:a@example.com) \
             [bad](javascript:alert(1)) [rel](/relative) <https://auto.example.com>",
        );
        let MarkdownBlock::Paragraph { children } = &tree[0] else {
            panic!("{tree:?}")
        };
        let links = children
            .iter()
            .filter_map(|node| match node {
                MarkdownInline::Link { href, .. } => Some(href.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            links,
            [
                "https://example.com/a?b=1&c=2",
                "mailto:a@example.com",
                "https://auto.example.com"
            ]
        );
        let json = serde_json::to_string(&tree).unwrap();
        assert!(!json.contains("javascript:"), "{json}");
        assert!(
            children.contains(&text(" bad rel ")),
            "the labels of dropped links stay as text: {json}"
        );
    }

    #[test]
    fn blocks_cover_headings_code_quotes_tables_tasks_and_breaks() {
        let tree = markdown_to_tree(
            "# Title\n\n> quoted *em* ~~gone~~\n\n```sh\ncargo test\n```\n\n\
             | a | b |\n|---|---|\n| 1 | **2** |\n\n- [x] done\n- [ ] todo\n\n\
             3. three\n\n---\n\nline one\nline two  \nline three\n",
        );
        let json = serde_json::to_value(&tree).unwrap();
        let kinds = json
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                "heading",
                "block_quote",
                "code_block",
                "table",
                "list",
                "list",
                "thematic_break",
                "paragraph"
            ]
        );
        assert_eq!(json[0]["level"], 1);
        assert_eq!(json[1]["children"][0]["children"][1]["type"], "emphasis");
        assert_eq!(
            json[1]["children"][0]["children"][3]["type"],
            "strikethrough"
        );
        assert_eq!(json[2]["language"], "sh");
        assert_eq!(json[2]["text"], "cargo test\n");
        assert_eq!(json[3]["head"][0][0]["text"], "a");
        assert_eq!(json[3]["rows"][0][1][0]["type"], "strong");
        assert_eq!(json[4]["items"][0]["checked"], true);
        assert_eq!(json[4]["items"][1]["checked"], false);
        assert_eq!(json[5]["ordered"], true);
        assert_eq!(json[5]["start"], 3);
        let breaks = json[7]["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(breaks, ["text", "soft_break", "text", "hard_break", "text"]);
        assert!(!serde_json::to_string(&tree).unwrap().contains("_html"));
    }

    #[test]
    fn tree_memo_reuses_unchanged_bodies_and_renders_changed_ones() {
        let mut memo = MarkdownTreeMemo::default();
        let render = |markdown: &str| serde_json::to_value(markdown_to_tree(markdown)).unwrap();
        let first = memo.tree_for("**old**", render);
        assert_eq!(
            memo.tree_for("**old**", |_| panic!("unchanged body parsed again")),
            first
        );
        let next = memo.tree_for("**new**", render);
        assert_eq!(next[0]["children"][0]["type"], "strong");
        assert_eq!(next[0]["children"][0]["children"][0]["text"], "new");
    }
}

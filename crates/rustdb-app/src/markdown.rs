//! Markdown: parsing into blocks, drawing them, and a block level diff of two
//! documents for the "rendered" view of a changed `.md` file.
use crate::theme::{Palette, Radius, TextSize};
use crate::fonts::semibold;
use egui::epaint::text::TextFormat;
use egui::text::LayoutJob;
use egui::{FontFamily, FontId, Margin, RichText, Stroke, vec2};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// A run of text with one style.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

pub type Inline = Vec<Span>;

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(u8, Inline),
    Para(Inline),
    Code { lang: String, text: String },
    Quote(Vec<Block>),
    /// One list item. Nested lists are items inside `blocks`.
    Item { marker: String, blocks: Vec<Block> },
    Rule,
    Table { head: Vec<Inline>, rows: Vec<Vec<Inline>> },
    Html(String),
}

enum Frame {
    Quote(Vec<Block>),
    Item(String, Vec<Block>),
}

#[derive(Default)]
struct Builder {
    root: Vec<Block>,
    frames: Vec<Frame>,
    inline: Inline,
    bold: u32,
    italic: u32,
    strike: u32,
    link: Option<String>,
    lists: Vec<Option<u64>>,
    code: Option<(String, String)>,
    head: Vec<Inline>,
    rows: Vec<Vec<Inline>>,
    row: Vec<Inline>,
}

impl Builder {
    fn push(&mut self, block: Block) {
        match self.frames.last_mut() {
            Some(Frame::Quote(b)) | Some(Frame::Item(_, b)) => b.push(block),
            None => self.root.push(block),
        }
    }

    fn text(&mut self, text: &str, code: bool) {
        self.inline.push(Span {
            text: text.to_string(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: self.link.clone(),
        });
    }

    /// Text of a tight list item has no paragraph around it.
    fn flush(&mut self) {
        if !self.inline.is_empty() {
            let inline = std::mem::take(&mut self.inline);
            self.push(Block::Para(inline));
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(end) => self.end(end),
            Event::Text(t) => match &mut self.code {
                Some((_, buf)) => buf.push_str(&t),
                None => self.text(&t, false),
            },
            Event::Code(t) => self.text(&t, true),
            Event::InlineHtml(t) => self.text(&t, false),
            Event::Html(t) => {
                if !t.trim_start().starts_with("<!--") {
                    self.flush();
                    self.push(Block::Html(t.trim_end().to_string()));
                }
            }
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak => self.text("\n", false),
            Event::Rule => {
                self.flush();
                self.push(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item(marker, _)) = self.frames.last_mut() {
                    *marker = if done { "☑" } else { "☐" }.to_string();
                }
            }
            Event::FootnoteReference(t) => self.text(&format!("[^{t}]"), false),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph | Tag::Heading { .. } => self.flush(),
            Tag::BlockQuote(_) => {
                self.flush();
                self.frames.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush();
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n += 1;
                        m
                    }
                    _ => "•".to_string(),
                };
                self.frames.push(Frame::Item(marker, Vec::new()));
            }
            Tag::Table(_) => {
                self.flush();
                (self.head, self.rows, self.row) = Default::default();
            }
            Tag::TableHead | Tag::TableRow => self.row.clear(),
            Tag::TableCell => self.inline.clear(),
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => self.link = Some(dest_url.to_string()),
            Tag::Image { dest_url, .. } => {
                self.link = Some(dest_url.to_string());
                self.text("🖼 ", false);
            }
            _ => {}
        }
    }

    fn end(&mut self, end: TagEnd) {
        match end {
            TagEnd::Paragraph => {
                let inline = std::mem::take(&mut self.inline);
                self.push(Block::Para(inline));
            }
            TagEnd::Heading(level) => {
                let inline = std::mem::take(&mut self.inline);
                let level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.push(Block::Heading(level, inline));
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                if let Some(Frame::Quote(blocks)) = self.frames.pop() {
                    self.push(Block::Quote(blocks));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((lang, text)) = self.code.take() {
                    self.push(Block::Code { lang, text: text.trim_end_matches('\n').to_string() });
                }
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush();
                if let Some(Frame::Item(marker, blocks)) = self.frames.pop() {
                    self.push(Block::Item { marker, blocks });
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.inline);
                self.row.push(cell);
            }
            TagEnd::TableHead => self.head = std::mem::take(&mut self.row),
            TagEnd::TableRow => {
                let row = std::mem::take(&mut self.row);
                self.rows.push(row);
            }
            TagEnd::Table => {
                let (head, rows) = (std::mem::take(&mut self.head), std::mem::take(&mut self.rows));
                self.push(Block::Table { head, rows });
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link | TagEnd::Image => self.link = None,
            _ => {}
        }
    }
}

pub fn parse(source: &str) -> Vec<Block> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut builder = Builder::default();
    for event in Parser::new_ext(source, options) {
        builder.event(event);
    }
    builder.flush();
    builder.root
}

// ---- diff -------------------------------------------------------------------

// ---- drawing ----------------------------------------------------------------

/// Widest text column; wider windows get empty margins.
const MAX_WIDTH: f32 = 900.0;

fn inline_job(ui: &egui::Ui, inline: &[Span], size: f32, bold: bool, dim: bool) -> LayoutJob {
    let p = Palette::of(ui);
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    for s in inline {
        let font = if s.code {
            FontId::new(size - 1.0, FontFamily::Monospace)
        } else if s.bold || bold {
            semibold(size)
        } else {
            FontId::proportional(size)
        };
        let mut format = TextFormat::simple(font, if dim { p.text_dim } else { p.text });
        format.italics = s.italic;
        if s.strike {
            format.strikethrough = Stroke::new(1.0, format.color);
        }
        if s.code {
            format.background = p.control;
        }
        if s.link.is_some() {
            format.color = p.accent;
            format.underline = Stroke::new(1.0, p.accent);
        }
        job.append(&s.text, 0.0, format);
    }
    job
}

/// A paragraph of styled text. Links can be clicked.
fn inline_label(ui: &mut egui::Ui, inline: &[Span], size: f32, bold: bool, dim: bool) {
    if inline.is_empty() {
        return;
    }
    let job = inline_job(ui, inline, size, bold, dim);
    let (pos, galley, response) =
        egui::Label::new(job).sense(egui::Sense::click()).layout_in_ui(ui);
    if ui.is_rect_visible(response.rect) {
        ui.painter().galley(pos, galley.clone(), Palette::of(ui).text);
    }
    // Which span is under the pointer?
    let link_at = |at: egui::Pos2| {
        let index = galley.cursor_from_pos(at - pos).index.0;
        let mut seen = 0;
        inline.iter().find_map(|s| {
            let from = seen;
            seen += s.text.chars().count();
            (index >= from && index < seen).then(|| s.link.clone()).flatten()
        })
    };
    if let Some(at) = response.hover_pos() {
        if link_at(at).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if response.clicked()
        && let Some(url) = response.interact_pointer_pos().and_then(link_at)
        && ["http://", "https://", "mailto:"].iter().any(|s| url.starts_with(s))
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

fn heading_size(level: u8) -> f32 {
    match level {
        1 => 26.0,
        2 => 21.0,
        3 => 17.0,
        4 => 15.0,
        _ => TextSize::MD,
    }
}

fn show_block(ui: &mut egui::Ui, block: &Block, dim: bool) {
    let p = Palette::of(ui);
    match block {
        Block::Heading(level, inline) => {
            ui.add_space(if *level <= 2 { 8.0 } else { 4.0 });
            inline_label(ui, inline, heading_size(*level), true, dim);
            if *level <= 2 {
                ui.add_space(2.0);
                let y = ui.cursor().top();
                ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.border));
            }
            ui.add_space(4.0);
        }
        Block::Para(inline) => {
            inline_label(ui, inline, TextSize::MD + 1.0, false, dim);
            ui.add_space(6.0);
        }
        Block::Code { text, .. } => {
            egui::Frame::new()
                .fill(p.control)
                .corner_radius(Radius::MD)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let mut text = RichText::new(text).monospace().size(TextSize::MD);
                    if dim {
                        text = text.color(p.text_dim);
                    }
                    ui.add(egui::Label::new(text).wrap());
                });
            ui.add_space(6.0);
        }
        Block::Quote(blocks) => {
            let top = ui.cursor().top();
            let response = egui::Frame::new().inner_margin(Margin { left: 14, ..Default::default() }).show(ui, |ui| {
                for b in blocks {
                    show_block(ui, b, true);
                }
            });
            let x = response.response.rect.left() + 3.0;
            ui.painter().vline(x, top..=response.response.rect.bottom(), Stroke::new(3.0, p.border));
        }
        Block::Item { marker, blocks } => {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_sized(
                    vec2(22.0, 18.0),
                    egui::Label::new(RichText::new(marker).color(p.text_dim).size(TextSize::MD + 1.0)),
                );
                ui.vertical(|ui| {
                    for b in blocks {
                        show_block(ui, b, dim);
                    }
                });
            });
        }
        Block::Rule => {
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
        }
        Block::Table { head, rows } => {
            let id = ui.scope_id().with(("md-table", head.len(), rows.len()));
            egui::Grid::new(id).striped(true).spacing(vec2(16.0, 4.0)).show(ui, |ui| {
                for cell in head {
                    inline_label(ui, cell, TextSize::MD, true, dim);
                }
                ui.end_row();
                for row in rows {
                    for cell in row {
                        inline_label(ui, cell, TextSize::MD, false, dim);
                    }
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
        }
        Block::Html(html) => {
            ui.add(egui::Label::new(RichText::new(html).monospace().size(TextSize::SM).color(p.text_dim)).wrap());
            ui.add_space(4.0);
        }
    }
}

/// The document as formatted text.
pub fn show(ui: &mut egui::Ui, blocks: &[Block]) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - 16.0).min(MAX_WIDTH));
                for b in blocks {
                    show_block(ui, b, false);
                }
            });
        });
        ui.add_space(24.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(blocks: &[Block]) -> Vec<&'static str> {
        blocks
            .iter()
            .map(|b| match b {
                Block::Heading(..) => "h",
                Block::Para(_) => "p",
                Block::Code { .. } => "code",
                Block::Quote(_) => "quote",
                Block::Item { .. } => "item",
                Block::Rule => "rule",
                Block::Table { .. } => "table",
                Block::Html(_) => "html",
            })
            .collect()
    }

    #[test]
    fn parses_the_common_blocks() {
        let src = "# Title\n\nSome **bold** and `code` and [a link](https://x.y).\n\n- one\n- [x] two\n  - nested\n\n1. first\n2. second\n\n> quoted\n\n```rust\nlet a = 1;\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n";
        let blocks = parse(src);
        assert_eq!(
            kinds(&blocks),
            ["h", "p", "item", "item", "item", "item", "quote", "code", "table", "rule"]
        );
        let Block::Para(inline) = &blocks[1] else { panic!() };
        assert!(inline.iter().any(|s| s.bold && s.text == "bold"));
        assert!(inline.iter().any(|s| s.code && s.text == "code"));
        assert!(inline.iter().any(|s| s.link.as_deref() == Some("https://x.y")));
        let Block::Item { marker, .. } = &blocks[3] else { panic!() };
        assert_eq!(marker, "☑");
        let Block::Item { marker, blocks: inner } = &blocks[4] else { panic!() };
        assert_eq!((marker.as_str(), kinds(inner)), ("1.", vec!["p"]));
        let Block::Table { head, rows } = &blocks[8] else { panic!() };
        assert_eq!((head.len(), rows.len()), (2, 1));
    }
}

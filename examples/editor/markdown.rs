use iocraft::prelude::{Color, MixedTextContent, Weight};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

#[derive(Default)]
struct Preview {
    spans: Vec<MixedTextContent>,
    breaks: usize,
    heading: bool,
    strong: usize,
    emphasis: usize,
}

impl Preview {
    fn text(&mut self, text: &str, inline_code: bool) {
        if let Some(last) = self.spans.last() {
            let trailing = last
                .text
                .bytes()
                .rev()
                .take_while(|&byte| byte == b'\n')
                .count();
            let needed = self.breaks.saturating_sub(trailing);
            if needed > 0 {
                self.spans.push(MixedTextContent::new("\n".repeat(needed)));
            }
        }
        self.breaks = 0;
        let mut span = MixedTextContent::new(text);
        if self.heading || self.strong > 0 {
            span = span.weight(Weight::Bold);
        }
        if self.emphasis > 0 {
            span = span.italic();
        }
        if inline_code {
            span = span.color(Color::Yellow);
        }
        self.spans.push(span);
    }
}

pub(super) fn spans(markdown: &str) -> Vec<MixedTextContent> {
    let mut preview = Preview::default();
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading { .. }) => preview.heading = true,
            Event::End(TagEnd::Heading(_)) => {
                preview.heading = false;
                preview.breaks = 2;
            }
            Event::Start(Tag::Strong) => preview.strong += 1,
            Event::End(TagEnd::Strong) => preview.strong -= 1,
            Event::Start(Tag::Emphasis) => preview.emphasis += 1,
            Event::End(TagEnd::Emphasis) => preview.emphasis -= 1,
            Event::End(TagEnd::Paragraph) => preview.breaks = 2,
            Event::Text(text) | Event::InlineHtml(text) | Event::Html(text) => {
                preview.text(&text, false);
            }
            Event::Code(text) => preview.text(&text, true),
            Event::SoftBreak => preview.text(" ", false),
            Event::HardBreak => preview.breaks = 1,
            _ => {}
        }
    }
    preview.spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[MixedTextContent]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn styles_inline_content_and_keeps_block_spacing() {
        let rendered = spans("# Title\n\n**Bold and *italic*** then `let x`\nnext line");
        assert_eq!(
            text(&rendered),
            "Title\n\nBold and italic then let x next line"
        );
        assert_eq!(rendered[0].weight, Weight::Bold);
        assert!(
            rendered
                .iter()
                .any(|s| s.text == "italic" && s.italic && s.weight == Weight::Bold)
        );
        assert!(
            rendered
                .iter()
                .any(|s| s.text == "let x" && s.color == Some(Color::Yellow))
        );
    }
}

use iced::widget::{Text, container, text};
use iced::{Border, Element, Fill, Font, font};

use super::Message;
use super::theme::{EDGE, MUTED, PANEL};

pub fn milliseconds(samples: u32, rate: u32) -> String {
    if rate == 0 {
        return "–".into();
    }
    format!("{:.1} ms", samples as f32 * 1000.0 / rate as f32)
}

pub fn plural(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub fn heading<'a>(content: &'a str) -> Text<'a> {
    text(content).size(17).font(Font {
        weight: font::Weight::Bold,
        ..Font::DEFAULT
    })
}

pub fn muted<'a>(content: impl text::IntoFragment<'a>) -> Text<'a> {
    text(content).size(13).color(MUTED)
}

pub fn panel<'a>(content: impl Into<Element<'a, Message>>) -> container::Container<'a, Message> {
    container(content).padding(16).width(Fill).style(|_| {
        container::Style::default()
            .background(PANEL)
            .border(Border {
                color: EDGE,
                width: 1.0,
                radius: 8.0.into(),
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_samples_as_time() {
        assert_eq!(milliseconds(1024, 48000), "21.3 ms");
        assert_eq!(milliseconds(10, 0), "–");
        assert_eq!(plural(1, "error", "errors"), "1 error");
    }
}

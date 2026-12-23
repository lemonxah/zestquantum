use iced::{Color, Theme, color, theme::Palette};

use crate::timeline::Kind;

pub const PANEL: Color = color!(0x1d2126);
pub const EDGE: Color = color!(0x323840);
pub const MUTED: Color = color!(0x9aa4b0);
pub const ACCENT: Color = color!(0xf2c14e);
pub const GOOD: Color = color!(0x6fcf97);
pub const BAD: Color = color!(0xff7a70);

pub fn theme() -> Theme {
    Theme::custom(
        "ZestQuantum".to_string(),
        Palette {
            background: color!(0x14171b),
            text: color!(0xe8ecf0),
            primary: ACCENT,
            success: GOOD,
            warning: color!(0xf0a35e),
            danger: BAD,
        },
    )
}

pub fn kind_color(kind: Kind) -> Color {
    match kind {
        Kind::Xrun => BAD,
        Kind::Resync => color!(0xf0a35e),
        Kind::DeviceLost => color!(0xd98cf0),
        Kind::UsbDrop | Kind::UsbConnect => color!(0x6db3f2),
        Kind::ClockChange | Kind::QuantumChange => ACCENT,
    }
}

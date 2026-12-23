use iced::widget::canvas::{self, Geometry, Text};
use iced::{Pixels, Point, Rectangle, Renderer, Size, Theme, mouse};

use super::theme::{EDGE, MUTED, kind_color};
use super::{App, Message, Span};
use crate::timeline::Kind;

const LABEL_WIDTH: f32 = 130.0;
const AXIS_HEIGHT: f32 = 20.0;
const LANES: [(&str, &[Kind]); 5] = [
    ("Xruns", &[Kind::Xrun]),
    ("Resyncs", &[Kind::Resync]),
    ("Device lost", &[Kind::DeviceLost]),
    ("USB", &[Kind::UsbDrop, Kind::UsbConnect]),
    (
        "Clock and quantum",
        &[Kind::ClockChange, Kind::QuantumChange],
    ),
];

pub fn ago(micros: i64) -> String {
    let seconds = micros.max(0) / 1_000_000;
    match seconds {
        0..=59 => format!("{seconds} s ago"),
        60..=3599 => format!("{} min ago", seconds / 60),
        _ => format!("{} h {} min ago", seconds / 3600, seconds % 3600 / 60),
    }
}

impl App {
    pub fn range_start(&self) -> i64 {
        let now = self.snapshot.now;
        let minute = 60_000_000;
        match self.span {
            Span::Minutes => now - 5 * minute,
            Span::Hour => now - 60 * minute,
            Span::Everything => self
                .snapshot
                .timeline
                .first_at()
                .unwrap_or(now)
                .min(now - 5 * minute),
        }
    }
}

fn label(content: String, position: Point, align: iced::widget::text::Alignment) -> Text {
    Text {
        content,
        position,
        color: MUTED,
        size: Pixels(12.0),
        align_x: align,
        ..Text::default()
    }
}

impl canvas::Program<Message> for App {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        use iced::widget::text::Alignment;
        let geometry = self.chart.draw(renderer, bounds.size(), |frame| {
            let start = self.range_start();
            let length = (self.snapshot.now - start).max(1) as f32;
            let width = (frame.width() - LABEL_WIDTH).max(1.0);
            let lane = (frame.height() - AXIS_HEIGHT) / LANES.len() as f32;
            for (index, (name, kinds)) in LANES.iter().enumerate() {
                let top = index as f32 * lane;
                let floor = top + lane - 3.0;
                frame.fill_text(label(
                    (*name).to_string(),
                    Point::new(0.0, top + lane / 2.0 - 7.0),
                    Alignment::Left,
                ));
                frame.fill_rectangle(Point::new(LABEL_WIDTH, floor), Size::new(width, 1.0), EDGE);
                for event in self.snapshot.timeline.iter() {
                    if event.last < start || !kinds.contains(&event.kind) {
                        continue;
                    }
                    let place =
                        |at: i64| LABEL_WIDTH + (at - start).max(0) as f32 / length * (width - 3.0);
                    let left = place(event.at);
                    let strength = 0.35 + (event.count as f32).log10() * 0.22;
                    let height = (lane - 8.0) * strength.clamp(0.35, 1.0);
                    frame.fill_rectangle(
                        Point::new(left, floor - height),
                        Size::new((place(event.last) - left).max(3.0), height),
                        kind_color(event.kind),
                    );
                }
            }
            let bottom = frame.height() - AXIS_HEIGHT + 4.0;
            let middle = (self.snapshot.now - start) / 2;
            frame.fill_text(label(
                ago(self.snapshot.now - start),
                Point::new(LABEL_WIDTH, bottom),
                Alignment::Left,
            ));
            frame.fill_text(label(
                ago(middle),
                Point::new(LABEL_WIDTH + width / 2.0, bottom),
                Alignment::Center,
            ));
            frame.fill_text(label(
                "now".into(),
                Point::new(frame.width(), bottom),
                Alignment::Right,
            ));
        });
        vec![geometry]
    }
}

mod chart;
mod parts;
mod theme;
mod view;

#[cfg(test)]
mod screenshot;

use std::collections::BTreeSet;
use std::time::Duration;

use iced::{Size, Subscription, Theme, window};

use crate::collector::{Handle, Snapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    Minutes,
    Hour,
    Everything,
}

impl Span {
    pub const ALL: [Self; 3] = [Self::Minutes, Self::Hour, Self::Everything];

    pub fn label(self) -> &'static str {
        match self {
            Self::Minutes => "5 minutes",
            Self::Hour => "1 hour",
            Self::Everything => "Since boot",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    Goal(u32),
    Choose(String, bool),
    Tune,
    Cancel,
    Undo,
    Range(Span),
    ShowAll(bool),
    ShowConfig(bool),
}

pub struct App {
    handle: Option<Handle>,
    snapshot: Snapshot,
    goal: u32,
    span: Span,
    show_all: bool,
    show_config: bool,
    skipped: BTreeSet<String>,
    chart: iced::widget::canvas::Cache,
}

impl App {
    fn new(handle: Option<Handle>, snapshot: Snapshot) -> Self {
        Self {
            handle,
            snapshot,
            goal: 64,
            span: Span::Hour,
            show_all: false,
            show_config: false,
            skipped: BTreeSet::new(),
            chart: iced::widget::canvas::Cache::new(),
        }
    }

    fn chosen(&self) -> BTreeSet<String> {
        self.snapshot
            .lines
            .iter()
            .filter_map(|line| line.device.as_ref())
            .filter(|device| !self.skipped.contains(&device.name))
            .map(|device| device.name.clone())
            .collect()
    }

    fn refresh(&mut self) {
        if let Some(handle) = &self.handle {
            self.snapshot = handle.snapshot();
        }
        self.chart.clear();
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Tick => {}
            Message::Goal(goal) => self.goal = goal,
            Message::Choose(name, true) => {
                self.skipped.remove(&name);
            }
            Message::Choose(name, false) => {
                self.skipped.insert(name);
            }
            Message::Range(span) => self.span = span,
            Message::ShowAll(show) => self.show_all = show,
            Message::ShowConfig(show) => self.show_config = show,
            Message::Tune | Message::Cancel | Message::Undo => {
                if let Some(handle) = &self.handle {
                    match message {
                        Message::Tune => handle.tune(self.goal, self.chosen()),
                        Message::Cancel => handle.cancel(),
                        _ => handle.undo(),
                    }
                }
            }
        }
        self.refresh();
    }
}

pub fn run(handle: Handle) -> iced::Result {
    iced::application(
        move || App::new(Some(handle.clone()), handle.snapshot()),
        App::update,
        App::view,
    )
    .title("ZestQuantum")
    .theme(|_: &App| -> Theme { theme::theme() })
    .subscription(|_: &App| -> Subscription<Message> {
        iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick)
    })
    .window(window::Settings {
        size: Size::new(1100.0, 860.0),
        min_size: Some(Size::new(760.0, 560.0)),
        platform_specific: window::settings::PlatformSpecific {
            application_id: "zestquantum".into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .run()
}

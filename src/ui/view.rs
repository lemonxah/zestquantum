use iced::widget::{
    button, canvas, checkbox, column, container, pick_list, progress_bar, row, scrollable, space,
    text,
};
use iced::{Center, Element, Fill, FillPortion};

use super::chart::ago;
use super::parts::{heading, milliseconds, muted, panel, plural};
use super::theme::{ACCENT, BAD, GOOD, MUTED, kind_color};
use super::{App, Message, Span};
use crate::collector::Line;
use crate::tuner::{Outcome, Step};

const GOALS: [u32; 7] = [16, 32, 64, 128, 256, 512, 1024];
const EVENT_ROWS: usize = 200;

fn cell<'a>(content: impl Into<Element<'a, Message>>, share: u16) -> Element<'a, Message> {
    container(content).width(FillPortion(share)).into()
}

impl App {
    pub fn view(&self) -> Element<'_, Message> {
        let mut page = column![self.summary()].spacing(12);
        for problem in &self.snapshot.problems {
            page = page.push(text(problem).size(14).color(BAD));
        }
        page = page
            .push(self.tuning())
            .push(self.devices())
            .push(self.events());
        scrollable(container(page).padding(16)).height(Fill).into()
    }

    fn summary(&self) -> Element<'_, Message> {
        let snapshot = &self.snapshot;
        let Some(clock) = &snapshot.clock else {
            return panel(
                column![
                    heading("No sound is playing"),
                    muted("PipeWire picks a clock and a quantum once a device is in use."),
                ]
                .spacing(4),
            )
            .into();
        };
        let forced = if snapshot.settings.force_quantum > 0 {
            "forced for every app"
        } else {
            "chosen from what the apps ask for"
        };
        let fact = |name: &'static str, value: String, note: String| {
            column![muted(name), text(value).size(22), muted(note)]
                .spacing(2)
                .width(FillPortion(1))
        };
        panel(
            row![
                fact(
                    "Quantum",
                    format!("{} samples", snapshot.quantum),
                    format!(
                        "{} per cycle, {forced}",
                        milliseconds(snapshot.quantum, snapshot.rate)
                    ),
                ),
                fact(
                    "Clock",
                    clock.clone(),
                    format!("sets the timing, {} Hz", snapshot.rate),
                )
                .width(FillPortion(2)),
            ]
            .spacing(24),
        )
        .into()
    }

    fn tuning(&self) -> Element<'_, Message> {
        let snapshot = &self.snapshot;
        let tuner = &snapshot.tuner;
        let mut content = column![heading("Automatic tuning")].spacing(10);
        if let Some((progress, part)) = tuner.progress(snapshot.now) {
            content = content.push(
                row![
                    text(progress).width(Fill),
                    button("Stop and restore")
                        .style(button::danger)
                        .on_press(Message::Cancel),
                ]
                .align_y(Center),
            );
            content = content.push(progress_bar(0.0..=1.0, part).girth(6));
        } else {
            content = content.push(muted(
                "Tests the devices you tick at the same time, works out the clock, scheduling, \
                 period and headroom each one needs, then saves the lowest quantum that runs without errors. \
                 Idle devices play silence and microphones are opened, but nothing is recorded. \
                 Takes about two to eight minutes. Sound will crackle and may cut out briefly.",
            ));
            content = content.push(text("Devices to tune").size(14));
            for device in snapshot
                .lines
                .iter()
                .filter_map(|line| line.device.as_ref())
            {
                let name = device.name.clone();
                content = content.push(
                    checkbox(!self.skipped.contains(&device.name))
                        .label(&device.label)
                        .on_toggle(move |chosen| Message::Choose(name.clone(), chosen))
                        .size(16)
                        .text_size(14),
                );
            }
            let goals: Vec<u32> = GOALS
                .into_iter()
                .filter(|goal| *goal >= snapshot.settings.min_quantum.min(32))
                .collect();
            let ready = !snapshot.busy && !self.chosen().is_empty();
            let mut controls = row![
                text("Lowest quantum to try"),
                pick_list(goals, Some(self.goal), Message::Goal),
                button("Tune my hardware").on_press_maybe(ready.then_some(Message::Tune)),
            ]
            .spacing(10)
            .align_y(Center);
            if let Some(quantum) = snapshot.saved.quantum {
                controls = controls
                    .push(space::horizontal())
                    .push(muted(format!("Saved tuning: {quantum} samples")))
                    .push(
                        button("Undo tuning")
                            .style(button::secondary)
                            .on_press_maybe((!snapshot.busy).then_some(Message::Undo)),
                    );
            }
            content = content.push(controls);
            if snapshot.saved.quantum.is_some() && !snapshot.untuned.is_empty() {
                content = content.push(
                    text(format!(
                        "Not tuned yet: {}. Tune again to include them.",
                        snapshot.untuned.join(", ")
                    ))
                    .size(14)
                    .color(ACCENT),
                );
            }
        }
        match &tuner.outcome {
            Some(Outcome::Tuned {
                quantum,
                changes,
                untested,
            }) => {
                content = content.push(
                    text(format!(
                        "Tuned to {quantum} samples ({}) and saved.",
                        milliseconds(*quantum, snapshot.rate)
                    ))
                    .color(GOOD),
                );
                if changes.is_empty() {
                    content = content.push(muted("No device needed special settings."));
                }
                for change in changes {
                    content = content.push(text(change).size(14));
                }
                if !untested.is_empty() {
                    content = content.push(
                        text(format!("Could not be started: {}", untested.join(", ")))
                            .size(14)
                            .color(ACCENT),
                    );
                }
            }
            Some(Outcome::Failed(reason)) => {
                content = content.push(text(reason).color(BAD));
            }
            None => {}
        }
        if !snapshot.files.is_empty() && !tuner.running() {
            content = content.push(
                checkbox(self.show_config)
                    .label("Show the configuration files")
                    .on_toggle(Message::ShowConfig)
                    .size(16)
                    .text_size(13),
            );
            if self.show_config {
                for (path, contents) in &snapshot.files {
                    content = content.push(muted(path));
                    content = content.push(text(contents).size(13).font(iced::Font::MONOSPACE));
                }
            }
        }
        for step in &tuner.steps {
            content = content.push(step_line(step));
        }
        panel(content).into()
    }

    fn devices(&self) -> Element<'_, Message> {
        let snapshot = &self.snapshot;
        let header = row![
            cell(muted("Device"), 6),
            cell(muted("Period"), 2),
            cell(muted("Headroom"), 2),
            cell(muted("Waiting in buffer"), 3),
            cell(muted("New errors"), 2),
        ]
        .spacing(8);
        let mut content = column![
            row![
                heading("Devices"),
                space::horizontal(),
                checkbox(self.show_all)
                    .label("Show apps and virtual devices")
                    .on_toggle(Message::ShowAll)
                    .size(16)
                    .text_size(13),
            ]
            .align_y(Center),
            header
        ]
        .spacing(8);
        let shown = snapshot
            .lines
            .iter()
            .filter(|line| line.device.is_some() || (self.show_all && line.running));
        for line in shown {
            content = content.push(device_line(line, snapshot.rate));
        }
        panel(content).into()
    }

    fn events(&self) -> Element<'_, Message> {
        let mut ranges = row![heading("What went wrong, and when"), space::horizontal()]
            .spacing(6)
            .align_y(Center);
        for span in Span::ALL {
            let style = if span == self.span {
                button::primary
            } else {
                button::secondary
            };
            ranges = ranges.push(
                button(text(span.label()).size(13))
                    .style(style)
                    .on_press(Message::Range(span)),
            );
        }
        let start = self.range_start();
        let recent = self
            .snapshot
            .timeline
            .iter()
            .rev()
            .filter(|event| event.last >= start)
            .take(EVENT_ROWS);
        let mut list = column![].spacing(6);
        let mut empty = true;
        for event in recent {
            empty = false;
            let times = if event.count > 1 {
                plural(event.count, "time", "times")
            } else {
                String::new()
            };
            list = list.push(
                row![
                    cell(muted(ago(self.snapshot.now - event.last)), 2),
                    cell(
                        text(event.kind.label())
                            .size(14)
                            .color(kind_color(event.kind)),
                        2
                    ),
                    cell(text(&event.source).size(14), 5),
                    cell(muted(&event.detail), 5),
                    cell(muted(times), 2),
                ]
                .spacing(8),
            );
        }
        if empty {
            list = list.push(muted("Nothing in this period."));
        }
        panel(
            column![
                ranges,
                canvas(self).width(Fill).height(170),
                scrollable(list.padding(iced::Padding::ZERO.right(14))).height(220),
            ]
            .spacing(12),
        )
        .into()
    }
}

fn step_line(step: &Step) -> Element<'_, Message> {
    let (verdict, color) = if step.clean() {
        ("no errors".to_string(), GOOD)
    } else {
        let blamed: Vec<_> = step
            .failures
            .values()
            .map(|failure| {
                format!(
                    "{} ({})",
                    failure.label,
                    plural(failure.count, "error", "errors")
                )
            })
            .collect();
        (blamed.join(", "), BAD)
    };
    let settings = if step.adjusted { "new settings" } else { "" };
    row![
        cell(text(format!("{} samples", step.quantum)).size(14), 2),
        cell(muted(settings), 2),
        cell(text(verdict).size(14).color(color), 10),
    ]
    .spacing(8)
    .into()
}

fn device_line(line: &Line, rate: u32) -> Element<'_, Message> {
    let color = if line.running {
        iced::Color::WHITE
    } else {
        MUTED
    };
    let mut name = row![text(&line.label).size(14).color(color)].spacing(8);
    if line.clock {
        name = name.push(text("clock").size(13).color(ACCENT));
    } else if !line.running {
        name = name.push(muted("idle"));
    }
    let samples = |pick: fn(&crate::graph::Device) -> u32| {
        line.device
            .as_ref()
            .map(pick)
            .filter(|_| line.running)
            .map_or_else(|| "–".to_string(), |value| value.to_string())
    };
    let queued = line.queued.map_or_else(
        || "–".to_string(),
        |queued| format!("{queued} ({})", milliseconds(queued, rate)),
    );
    let errors = text(line.new_errors.to_string())
        .size(14)
        .color(if line.new_errors > 0 { BAD } else { MUTED });
    row![
        cell(name, 6),
        cell(text(samples(|device| device.period)).size(14), 2),
        cell(text(samples(|device| device.headroom)).size(14), 2),
        cell(text(queued).size(14), 3),
        cell(errors, 2),
    ]
    .spacing(8)
    .into()
}

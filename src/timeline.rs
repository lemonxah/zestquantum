use std::collections::VecDeque;

const MERGE_WINDOW: i64 = 3_000_000;
const LIMIT: usize = 5000;
const LOOK_BACK: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Xrun,
    Resync,
    DeviceLost,
    UsbDrop,
    UsbConnect,
    ClockChange,
    QuantumChange,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Xrun => "Xrun",
            Self::Resync => "Resync",
            Self::DeviceLost => "Device lost",
            Self::UsbDrop => "USB unplugged",
            Self::UsbConnect => "USB connected",
            Self::ClockChange => "New clock",
            Self::QuantumChange => "New quantum",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub at: i64,
    pub last: i64,
    pub kind: Kind,
    pub source: String,
    pub detail: String,
    pub count: u64,
}

#[derive(Debug, Default, Clone)]
pub struct Timeline {
    events: VecDeque<Event>,
}

impl Timeline {
    pub fn push(&mut self, at: i64, kind: Kind, source: &str, detail: &str, count: u64) {
        let merged = self.events.iter_mut().rev().take(LOOK_BACK).find(|event| {
            event.kind == kind
                && event.source == source
                && at >= event.at
                && at - event.last <= MERGE_WINDOW
        });
        if let Some(event) = merged {
            event.count += count;
            event.last = event.last.max(at);
            event.detail = detail.to_string();
            return;
        }
        let place = self.events.partition_point(|event| event.at <= at);
        self.events.insert(
            place,
            Event {
                at,
                last: at,
                kind,
                source: source.to_string(),
                detail: detail.to_string(),
                count,
            },
        );
        if self.events.len() > LIMIT {
            self.events.pop_front();
        }
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Event> {
        self.events.iter()
    }

    pub fn first_at(&self) -> Option<i64> {
        self.events.front().map(|event| event.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_bursts_and_keeps_time_order() {
        let mut timeline = Timeline::default();
        timeline.push(10_000_000, Kind::Xrun, "a", "", 1);
        timeline.push(11_000_000, Kind::Xrun, "a", "", 4);
        timeline.push(5_000_000, Kind::UsbDrop, "b", "", 1);
        timeline.push(20_000_000, Kind::Xrun, "a", "", 1);
        let seen: Vec<_> = timeline
            .iter()
            .map(|event| (event.at, event.count))
            .collect();
        assert_eq!(seen, [(5_000_000, 1), (10_000_000, 5), (20_000_000, 1)]);
    }
}

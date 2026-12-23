use iced::{Settings, Size};
use iced_test::Simulator;

use super::{App, Span, theme};
use crate::collector::{Line, Snapshot};
use crate::graph::Device;
use crate::timeline::{Kind, Timeline};

fn device(label: &str, capture: bool, headroom: u32) -> Device {
    Device {
        name: label.into(),
        label: label.into(),
        capture,
        period: 512,
        headroom,
        ..Device::default()
    }
}

fn line(label: &str, clock: bool, headroom: u32, queued: Option<u32>, errors: u64) -> Line {
    Line {
        label: label.into(),
        running: queued.is_some(),
        clock,
        load: 0.05,
        new_errors: errors,
        device: Some(device(label, clock, headroom)),
        queued,
    }
}

fn demo() -> Snapshot {
    let minute = 60_000_000;
    let now = 1_000 * minute;
    let mut timeline = Timeline::default();
    for (ago, kind, source, detail, count) in [
        (
            52,
            Kind::UsbConnect,
            "Wireless Earbuds",
            "USB port 5-1.4",
            1,
        ),
        (
            51,
            Kind::ClockChange,
            "Wireless Earbuds (input)",
            "now sets the timing for the graph",
            1,
        ),
        (
            50,
            Kind::Resync,
            "Wireless Earbuds (output)",
            "held 240 samples, wanted 640",
            412,
        ),
        (
            50,
            Kind::Resync,
            "Studio Interface (output)",
            "held 128 samples, wanted 640",
            380,
        ),
        (
            49,
            Kind::Xrun,
            "Wireless Earbuds (input)",
            "missed its deadline",
            37,
        ),
        (
            47,
            Kind::ClockChange,
            "Studio Interface (input)",
            "now sets the timing for the graph",
            1,
        ),
        (18, Kind::UsbDrop, "Gaming Headset", "USB port 8-1", 1),
        (
            18,
            Kind::DeviceLost,
            "Gaming Headset (output)",
            "the device disappeared",
            1061,
        ),
        (6, Kind::QuantumChange, "Graph", "128 to 64 samples", 1),
    ] {
        timeline.push(now - ago * minute, kind, source, detail, count);
    }
    Snapshot {
        now,
        quantum: 64,
        rate: 48000,
        clock: Some("Studio Interface (input)".into()),
        lines: vec![
            line("Studio Interface (input)", true, 0, Some(70), 0),
            line("Studio Interface (output)", false, 0, Some(142), 0),
            line("Wireless Earbuds (output)", false, 1024, Some(1096), 0),
            line("Monitor Speakers (output)", false, 0, None, 0),
        ],
        timeline,
        ..Snapshot::default()
    }
}

#[test]
fn screenshot() {
    let mut app = App::new(None, demo());
    app.span = Span::Hour;
    let mut simulator =
        Simulator::with_size(Settings::default(), Size::new(1100.0, 900.0), app.view());
    assert!(simulator.find("Automatic tuning").is_ok());
    if std::env::var_os("ZESTQUANTUM_SCREENSHOT").is_some() {
        let snapshot = simulator.snapshot(&theme::theme()).unwrap();
        assert!(snapshot.matches_image("images/zestquantum.png").unwrap());
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde::{Deserialize, Serialize};

use crate::graph::Device;
use crate::tuner::Failure;

pub const FOLLOWER_PRIORITY: i64 = 100;
const HEADROOM_STEP: u32 = 64;
const HEADROOM_START: u32 = 256;
const HEADROOM_LIMIT: u32 = 4096;
const PERIOD_FLOOR: u32 = 128;
const PERIOD_CEILING: u32 = 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Fix {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headroom: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timer: bool,
}

pub type Fixes = BTreeMap<String, Fix>;

fn more_headroom(device: &Device, shortfall: u32) -> u32 {
    let current = device.headroom_set;
    let needed = current + shortfall.div_ceil(HEADROOM_STEP) * HEADROOM_STEP;
    let wanted = needed.max(current * 2).max(HEADROOM_START);
    wanted.min(HEADROOM_LIMIT.max(current))
}

fn clock_is_suspect(clock: &Device, failures: &BTreeMap<String, Failure>) -> bool {
    let hardware = failures.values().filter(|failure| failure.hardware).count();
    failures.contains_key(&clock.name) || hardware >= 2
}

fn can_replace(clock: &Device, other: &Device, fixes: &Fixes) -> bool {
    let demoted = fixes
        .get(&other.name)
        .is_some_and(|fix| fix.priority.is_some());
    other.name != clock.name && !demoted
}

pub fn improve(
    fixes: &Fixes,
    failures: &BTreeMap<String, Failure>,
    devices: &[Device],
    clock: Option<&str>,
    may_move_clock: bool,
) -> Fixes {
    let mut next = fixes.clone();
    let on_interrupts: BTreeSet<_> = devices
        .iter()
        .filter(|device| device.interrupts && failures.contains_key(&device.name))
        .filter(|device| !fixes.get(&device.name).is_some_and(|fix| fix.timer))
        .map(|device| device.card.as_str())
        .collect();
    if !on_interrupts.is_empty() {
        for device in devices {
            if device.interrupts && on_interrupts.contains(device.card.as_str()) {
                next.entry(device.name.clone()).or_default().timer = true;
            }
        }
        return next;
    }
    let clock = devices
        .iter()
        .find(|device| Some(device.name.as_str()) == clock);
    if let Some(clock) = clock.filter(|clock| may_move_clock && clock_is_suspect(clock, failures)) {
        let others: Vec<_> = devices
            .iter()
            .filter(|other| can_replace(clock, other, fixes))
            .collect();
        let other_card = others.iter().any(|other| other.card != clock.card);
        if !others.is_empty() {
            for device in devices {
                let same_card = other_card && device.card == clock.card;
                if device.name == clock.name || same_card {
                    let shortfall = failures.get(&device.name).map_or(0, |fail| fail.shortfall);
                    let fix = next.entry(device.name.clone()).or_default();
                    fix.priority = Some(FOLLOWER_PRIORITY);
                    fix.headroom = Some(more_headroom(device, shortfall));
                }
            }
            return next;
        }
    }
    for device in devices {
        if let Some(failure) = failures.get(&device.name) {
            next.entry(device.name.clone()).or_default().headroom =
                Some(more_headroom(device, failure.shortfall));
        }
    }
    next
}

fn period_adds_delay(device: &Device) -> bool {
    let batch = device.headroom >= device.headroom_set + device.period;
    device.period > 0 && (device.interrupts || batch)
}

pub fn shorten(fixes: &Fixes, devices: &[Device], locked: &BTreeSet<String>) -> Fixes {
    let mut next = fixes.clone();
    for device in devices {
        if locked.contains(&device.name) || !period_adds_delay(device) {
            continue;
        }
        let in_use = if device.interrupts {
            device.period
        } else {
            device.period * 2
        };
        let current = fixes
            .get(&device.name)
            .and_then(|fix| fix.period)
            .unwrap_or(in_use.max(device.period_set))
            .min(PERIOD_CEILING);
        if current / 2 >= PERIOD_FLOOR {
            next.entry(device.name.clone()).or_default().period = Some(current / 2);
        }
    }
    next
}

fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}

pub fn wireplumber_config(fixes: &Fixes) -> String {
    let mut out = String::from("monitor.alsa.rules = [\n");
    for (name, fix) in fixes {
        let _ = write!(
            out,
            "  {{\n    matches = [\n      {{ node.name = {} }}\n    ]\n    actions = {{\n      update-props = {{\n",
            quoted(name)
        );
        if let Some(priority) = fix.priority {
            let _ = writeln!(out, "        priority.driver = {priority}");
        }
        if fix.timer {
            out.push_str("        api.alsa.disable-tsched = false\n");
        }
        if let Some(period) = fix.period {
            let _ = writeln!(out, "        api.alsa.period-size = {period}");
        }
        if let Some(headroom) = fix.headroom {
            let _ = writeln!(out, "        api.alsa.headroom = {headroom}");
        }
        out.push_str("      }\n    }\n  }\n");
    }
    out.push_str("]\n");
    out
}

pub fn pipewire_config(quantum: u32) -> String {
    format!(
        "context.properties = {{\n  default.clock.quantum = {quantum}\n  default.clock.min-quantum = {quantum}\n  default.clock.max-quantum = {quantum}\n}}\n"
    )
}

pub fn describe(fixes: &Fixes, before: &Fixes, devices: &[Device]) -> Vec<String> {
    let names: BTreeSet<_> = fixes.keys().collect();
    names
        .into_iter()
        .filter(|name| before.get(*name) != fixes.get(*name))
        .map(|name| {
            let label = devices
                .iter()
                .find(|device| &device.name == name)
                .map_or(name.as_str(), |device| device.label.as_str());
            let fix = &fixes[name];
            let mut parts = Vec::new();
            if fix.timer {
                parts.push("timer scheduling instead of interrupts".to_string());
            }
            if fix.priority.is_some() {
                parts.push("no longer preferred as the clock".to_string());
            }
            if let Some(period) = fix.period {
                parts.push(format!("period of {period} samples"));
            }
            if let Some(headroom) = fix.headroom {
                parts.push(format!("{headroom} samples of extra headroom"));
            }
            format!("{label}: {}", parts.join(", "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, card: &str, headroom_set: u32) -> Device {
        Device {
            name: name.into(),
            label: name.into(),
            card: card.into(),
            headroom_set,
            ..Device::default()
        }
    }

    fn failed(entries: &[(&str, u32)]) -> BTreeMap<String, Failure> {
        entries
            .iter()
            .map(|(name, shortfall)| {
                let failure = Failure {
                    label: name.to_string(),
                    hardware: true,
                    count: 1,
                    shortfall: *shortfall,
                };
                (name.to_string(), failure)
            })
            .collect()
    }

    #[test]
    fn a_clock_that_upsets_everyone_is_replaced() {
        let devices = [
            device("razer_in", "4", 0),
            device("razer_out", "4", 0),
            device("maxwell_out", "0", 0),
        ];
        let failures = failed(&[("razer_out", 400), ("maxwell_out", 512)]);
        let fixes = improve(&Fixes::new(), &failures, &devices, Some("razer_in"), true);
        assert_eq!(fixes["razer_in"].priority, Some(FOLLOWER_PRIORITY));
        assert_eq!(fixes["razer_out"].headroom, Some(448));
        assert!(!fixes.contains_key("maxwell_out"));
    }

    #[test]
    fn interrupt_scheduling_is_the_first_thing_to_go() {
        let mut devices = [
            device("razer_in", "4", 0),
            device("razer_out", "4", 0),
            device("maxwell_in", "0", 0),
        ];
        devices[0].interrupts = true;
        devices[1].interrupts = true;
        let failures = failed(&[("razer_out", 300)]);
        let first = improve(&Fixes::new(), &failures, &devices, Some("maxwell_in"), true);
        assert!(first["razer_in"].timer && first["razer_out"].timer);
        assert_eq!(first["razer_out"].headroom, None);
        let second = improve(&first, &failures, &devices, Some("maxwell_in"), true);
        assert_eq!(second["razer_out"].headroom, Some(320));
    }

    #[test]
    fn a_single_slow_output_only_gets_headroom() {
        let devices = [device("mic", "0", 0), device("out", "1", 512)];
        let fixes = improve(
            &Fixes::new(),
            &failed(&[("out", 100)]),
            &devices,
            Some("mic"),
            true,
        );
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes["out"].headroom, Some(1024));
        assert_eq!(fixes["out"].priority, None);
    }

    #[test]
    fn a_lone_clock_gets_headroom_and_stops_at_the_limit() {
        let only = [device("mic", "0", HEADROOM_LIMIT)];
        let fixes = improve(
            &Fixes::new(),
            &failed(&[("mic", 9000)]),
            &only,
            Some("mic"),
            true,
        );
        assert_eq!(fixes["mic"].headroom, Some(HEADROOM_LIMIT));
        assert_eq!(fixes["mic"].priority, None);
    }

    #[test]
    fn periods_shrink_until_the_floor_or_a_lock() {
        let mut slow = device("slow", "0", 0);
        slow.period = 512;
        slow.headroom = 512;
        let mut plain = device("plain", "1", 0);
        plain.period = 512;
        let devices = [slow, plain];
        let open = BTreeSet::new();
        let mut fixes = Fixes::new();
        for expected in [512, 256, 128, 128] {
            fixes = shorten(&fixes, &devices, &open);
            assert_eq!(fixes["slow"].period, Some(expected));
        }
        assert!(!fixes.contains_key("plain"));
        let locked = BTreeSet::from(["slow".to_string()]);
        assert!(shorten(&Fixes::new(), &devices, &locked).is_empty());
    }

    #[test]
    fn writes_rules_for_wireplumber() {
        let mut fixes = Fixes::new();
        fixes.insert(
            "alsa_output.usb-Razer".into(),
            Fix {
                headroom: Some(512),
                priority: Some(100),
                timer: true,
                period: Some(256),
            },
        );
        let config = wireplumber_config(&fixes);
        assert!(config.contains("node.name = \"alsa_output.usb-Razer\""));
        assert!(config.contains("api.alsa.headroom = 512"));
        assert!(config.contains("priority.driver = 100"));
        assert!(config.contains("api.alsa.period-size = 256"));
        assert!(config.contains("api.alsa.disable-tsched = false"));
    }
}

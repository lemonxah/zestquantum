use std::collections::HashMap;

use serde_json::Value;

use crate::timeline::Kind;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub at: i64,
    pub uptime: i64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub kind: Kind,
    pub source: String,
    pub detail: String,
    pub count: u32,
    pub shortfall: u32,
}

pub fn parse_entry(line: &str) -> Option<Entry> {
    let value: Value = serde_json::from_str(line).ok()?;
    let micros = |key: &str| value.get(key)?.as_str()?.parse::<i64>().ok();
    Some(Entry {
        at: micros("__REALTIME_TIMESTAMP")?,
        uptime: micros("__MONOTONIC_TIMESTAMP").unwrap_or(0),
        message: value.get("MESSAGE")?.as_str()?.to_string(),
    })
}

fn labelled(message: &str, label: &str) -> Option<i64> {
    let start = message.find(label)? + label.len();
    let tail = &message[start..];
    let end = tail
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(tail.len());
    tail[..end].parse().ok()
}

fn suppressed(message: &str) -> u32 {
    message
        .split('(')
        .skip(1)
        .find_map(|part| part.split_once(" suppressed)")?.0.parse().ok())
        .unwrap_or(0)
}

pub fn audio_fact(message: &str) -> Option<Fact> {
    let rest = message.strip_prefix("spa.alsa: ")?;
    let (source, body) = rest.split_once(": ")?;
    if !source.starts_with("hw:") {
        return None;
    }
    let count = 1 + suppressed(body);
    let fact = |kind, detail: String, shortfall| {
        Some(Fact {
            kind,
            source: source.to_string(),
            detail,
            count,
            shortfall,
        })
    };
    if body.contains("resync") {
        let target = labelled(body, "target:")?;
        let level = labelled(body, "avail:").or_else(|| labelled(body, "delay:"))?;
        let shortfall = (target - level).unsigned_abs().min(u64::from(u32::MAX)) as u32;
        return fact(
            Kind::Resync,
            format!("held {level} samples, wanted {target}"),
            shortfall,
        );
    }
    if body.contains("Broken pipe") {
        return fact(Kind::Xrun, "the hardware buffer ran out".into(), 0);
    }
    if body.contains("No such device") {
        return fact(Kind::DeviceLost, "the device disappeared".into(), 0);
    }
    None
}

#[derive(Debug, Default)]
pub struct UsbNames {
    ports: HashMap<String, String>,
}

const BOOT_SETTLE: i64 = 60_000_000;

impl UsbNames {
    pub fn fact(&mut self, entry: &Entry) -> Option<Fact> {
        let rest = entry.message.strip_prefix("usb ")?;
        let (port, body) = rest.split_once(": ")?;
        let fact = |kind, source: String| {
            Some(Fact {
                kind,
                source,
                detail: format!("USB port {port}"),
                count: 1,
                shortfall: 0,
            })
        };
        if let Some(product) = body.strip_prefix("Product: ") {
            self.ports.insert(port.to_string(), product.to_string());
            if entry.uptime < BOOT_SETTLE {
                return None;
            }
            return fact(Kind::UsbConnect, product.to_string());
        }
        if body.starts_with("USB disconnect") {
            let source = self
                .ports
                .remove(port)
                .unwrap_or_else(|| format!("USB device on {port}"));
            return fact(Kind::UsbDrop, source);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(uptime: i64, message: &str) -> Entry {
        Entry {
            at: 1,
            uptime,
            message: message.into(),
        }
    }

    #[test]
    fn measures_resync_shortfall() {
        let fact = audio_fact(
            "spa.alsa: hw:4,0p: follower avail:240 delay:240 target:640 thr:128, resync (83 suppressed)",
        )
        .unwrap();
        assert_eq!(fact.kind, Kind::Resync);
        assert_eq!(fact.source, "hw:4,0p");
        assert_eq!((fact.count, fact.shortfall), (84, 400));

        let capture = audio_fact(
            "spa.alsa: hw:4,0c: follower delay:522 target:1536 thr:1024 resample:1, resync (248 suppressed)",
        )
        .unwrap();
        assert_eq!((capture.count, capture.shortfall), (249, 1014));
    }

    #[test]
    fn separates_lost_devices_from_underruns() {
        let lost = audio_fact("spa.alsa: hw:4,0c: snd_pcm_start: No such device").unwrap();
        assert_eq!(lost.kind, Kind::DeviceLost);
        let empty = audio_fact(
            "spa.alsa: hw:0,0p: (8 suppressed) snd_pcm_avail after recover: Broken pipe",
        )
        .unwrap();
        assert_eq!((empty.kind, empty.count), (Kind::Xrun, 9));
        assert!(audio_fact("mod.profiler: 0x1: queue full 1 < 2").is_none());
    }

    #[test]
    fn names_usb_drops_after_the_last_product_on_the_port() {
        let mut names = UsbNames::default();
        assert!(names.fact(&entry(5, "usb 8-1: Product: Headset")).is_none());
        let drop = names
            .fact(&entry(
                BOOT_SETTLE * 2,
                "usb 8-1: USB disconnect, device number 3",
            ))
            .unwrap();
        assert_eq!(
            (drop.kind, drop.source.as_str()),
            (Kind::UsbDrop, "Headset")
        );
        let back = names
            .fact(&entry(BOOT_SETTLE * 2, "usb 8-1: Product: Headset"))
            .unwrap();
        assert_eq!(back.kind, Kind::UsbConnect);
    }

    #[test]
    fn reads_journal_json() {
        let parsed = parse_entry(
            r#"{"__REALTIME_TIMESTAMP":"12","__MONOTONIC_TIMESTAMP":"3","MESSAGE":"hi"}"#,
        )
        .unwrap();
        assert_eq!((parsed.at, parsed.uptime), (12, 3));
        assert!(parse_entry("-- No entries --").is_none());
    }
}

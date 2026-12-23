use std::collections::BTreeMap;

use serde_json::{Map, Value};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    pub name: String,
    pub label: String,
    pub capture: bool,
    pub card: String,
    pub path: String,
    pub period: u32,
    pub headroom: u32,
    pub headroom_set: u32,
    pub period_set: u32,
    pub priority: i64,
    pub interrupts: bool,
}

impl Device {
    pub fn alsa_key(&self) -> String {
        format!("{}{}", self.path, if self.capture { "c" } else { "p" })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub label: String,
    pub device: Option<Device>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub min_quantum: u32,
    pub force_quantum: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_quantum: 32,
            force_quantum: 0,
        }
    }
}

#[derive(Debug, Default)]
pub struct Graph {
    pub nodes: BTreeMap<u32, Node>,
    pub settings: Settings,
    settings_id: Option<u64>,
}

fn text(props: &Map<String, Value>, key: &str) -> Option<String> {
    match props.get(key)? {
        Value::String(value) => Some(value.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn number(props: &Map<String, Value>, key: &str) -> i64 {
    match props.get(key) {
        Some(Value::Number(value)) => value.as_i64().unwrap_or(0),
        Some(Value::String(value)) => value.parse().unwrap_or(0),
        _ => 0,
    }
}

fn configured(info: &Value, key: &str) -> Option<u32> {
    let sets = info.pointer("/params/Props")?.as_array()?;
    sets.iter()
        .filter_map(|set| set.get("params")?.as_array())
        .flat_map(|list| list.as_chunks::<2>().0)
        .find(|pair| pair[0] == key)
        .and_then(|pair| pair[1].as_u64())
        .map(|value| value as u32)
}

fn read_node(info: &Value) -> Option<Node> {
    let props = info.get("props")?.as_object()?;
    let name = text(props, "node.name")?;
    let class = text(props, "media.class").unwrap_or_default();
    let capture = class.starts_with("Audio/Source");
    let description = text(props, "node.description").unwrap_or_else(|| name.clone());
    let hardware = text(props, "api.alsa.path")
        .filter(|_| class == "Audio/Sink" || class == "Audio/Source" || class == "Audio/Duplex");
    let label = match (&hardware, capture) {
        (Some(_), true) => format!("{description} (input)"),
        (Some(_), false) => format!("{description} (output)"),
        _ => description,
    };
    let device = hardware.map(|path| Device {
        label: label.clone(),
        capture,
        card: text(props, "api.alsa.pcm.card")
            .or_else(|| text(props, "alsa.card"))
            .unwrap_or_default(),
        path,
        period: number(props, "api.alsa.period-size").max(0) as u32,
        headroom: number(props, "api.alsa.headroom").max(0) as u32,
        headroom_set: configured(info, "api.alsa.headroom").unwrap_or(0),
        period_set: configured(info, "api.alsa.period-size").unwrap_or(0),
        priority: number(props, "priority.driver"),
        interrupts: text(props, "api.alsa.disable-tsched").is_some_and(|value| value == "true"),
        name,
    });
    Some(Node { label, device })
}

impl Graph {
    pub fn apply(&mut self, batch: &Value) {
        for object in batch.as_array().into_iter().flatten() {
            self.apply_object(object);
        }
    }

    fn apply_object(&mut self, object: &Value) {
        let Some(id) = object.get("id").and_then(Value::as_u64) else {
            return;
        };
        let kind = object.get("type").and_then(Value::as_str);
        let named_settings = object
            .pointer("/props/metadata.name")
            .is_some_and(|name| name == "settings");
        if named_settings {
            self.settings_id = Some(id);
        }
        if self.settings_id == Some(id) {
            self.read_settings(object);
            return;
        }
        match (kind, object.get("info")) {
            (Some("PipeWire:Interface:Node"), Some(info)) if !info.is_null() => {
                if let Some(node) = read_node(info) {
                    self.nodes.insert(id as u32, node);
                }
            }
            (_, Some(Value::Null)) => {
                self.nodes.remove(&(id as u32));
            }
            _ => {}
        }
    }

    fn read_settings(&mut self, object: &Value) {
        for entry in object
            .get("metadata")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(value) = entry.get("value").and_then(|value| match value {
                Value::Number(number) => number.as_u64(),
                Value::String(text) => text.parse().ok(),
                _ => None,
            }) else {
                continue;
            };
            let value = value as u32;
            match entry.get("key").and_then(Value::as_str) {
                Some("clock.min-quantum") => self.settings.min_quantum = value,
                Some("clock.force-quantum") => self.settings.force_quantum = value,
                _ => {}
            }
        }
    }

    pub fn hardware(&self) -> impl Iterator<Item = (u32, &Device)> {
        self.nodes
            .iter()
            .filter_map(|(id, node)| Some((*id, node.device.as_ref()?)))
    }

    pub fn device_by_alsa(&self, key: &str) -> Option<&Device> {
        self.nodes
            .values()
            .filter_map(|node| node.device.as_ref())
            .find(|device| device.alsa_key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn follows_devices_and_settings() {
        let mut graph = Graph::default();
        graph.apply(&json!([
            {"id": 39, "type": "PipeWire:Interface:Metadata", "props": {"metadata.name": "settings"},
             "metadata": [{"subject": 0, "key": "clock.force-quantum", "value": 32},
                          {"subject": 0, "key": "clock.min-quantum", "value": 16}]},
            {"id": 7, "type": "PipeWire:Interface:Node", "info": {
                "props": {"node.name": "alsa_output.x", "node.description": "Headset",
                          "media.class": "Audio/Sink", "api.alsa.path": "hw:0,0",
                          "api.alsa.pcm.card": 0, "api.alsa.period-size": 512,
                          "api.alsa.headroom": 512, "priority.driver": 1600,
                          "api.alsa.disable-tsched": true},
                "params": {"Props": [{"volume": 1.0},
                    {"params": ["api.alsa.period-size", 1024, "api.alsa.headroom", 0]}]}}}
        ]));
        assert_eq!(graph.settings.force_quantum, 32);
        assert_eq!(graph.settings.min_quantum, 16);
        let device = graph.device_by_alsa("hw:0,0p").unwrap();
        assert_eq!((device.headroom, device.headroom_set), (512, 0));
        assert!(device.interrupts);
        assert_eq!(device.period_set, 1024);
        graph.apply(&json!([{"id": 7, "info": null}]));
        assert!(graph.nodes.is_empty());
    }
}

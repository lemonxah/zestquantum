use std::collections::HashMap;
use std::io;
use std::process::{Child, Command, Stdio};
use std::thread;

use crate::graph::Device;

pub const NAME: &str = "zestquantum-probe";

const PROPERTIES: &str = r#"{ node.name = "zestquantum-probe" node.description = "ZestQuantum test" node.group = "zestquantum" node.dont-fallback = true node.dont-move = true state.restore-props = false state.restore-target = false }"#;

#[derive(Default)]
pub struct Probes {
    running: HashMap<u32, Child>,
}

fn start(device: &Device) -> io::Result<Child> {
    let mut command = Command::new("pw-cat");
    command
        .arg(if device.capture {
            "--record"
        } else {
            "--playback"
        })
        .args(["--raw", "--target", &device.name, "-P", PROPERTIES, "-"])
        .stderr(Stdio::null());
    if device.capture {
        command.stdin(Stdio::null()).stdout(Stdio::piped());
    } else {
        command.stdin(Stdio::piped()).stdout(Stdio::null());
    }
    let mut child = command.spawn()?;
    if let Some(mut input) = child.stdin.take() {
        thread::spawn(move || io::copy(&mut io::repeat(0), &mut input));
    }
    if let Some(mut output) = child.stdout.take() {
        thread::spawn(move || io::copy(&mut output, &mut io::sink()));
    }
    Ok(child)
}

fn end(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Probes {
    pub fn keep(&mut self, wanted: &[(u32, Device)]) {
        self.running.retain(|id, child| {
            let needed = wanted.iter().any(|(other, _)| other == id);
            let alive = matches!(child.try_wait(), Ok(None));
            if !needed {
                end(child);
            }
            needed && alive
        });
        for (id, device) in wanted {
            if !self.running.contains_key(id)
                && let Ok(child) = start(device)
            {
                self.running.insert(*id, child);
            }
        }
    }
}

impl Drop for Probes {
    fn drop(&mut self) {
        for child in self.running.values_mut() {
            end(child);
        }
    }
}

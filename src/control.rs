use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::plan::{self, Fixes};
use crate::tuner::Action;

const RULES_FILE: &str = "wireplumber/wireplumber.conf.d/90-zestquantum.conf";
const QUANTUM_FILE: &str = "pipewire/pipewire.conf.d/90-zestquantum.conf";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub quantum: Option<u32>,
    pub fixes: Fixes,
    #[serde(default)]
    pub force_before: u32,
    #[serde(default)]
    pub devices: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Pending {
    force_quantum: u32,
    saved: Saved,
}

#[derive(Debug, Clone)]
pub struct Control {
    config: PathBuf,
    state: PathBuf,
}

fn base(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback)
        })
}

fn write_file(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, text)?;
    fs::rename(&temporary, path)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn run(program: &str, arguments: &[&str]) -> Result<(), String> {
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(format!("{program} failed: {}", reason.trim()))
}

fn force_quantum(quantum: u32) -> Result<(), String> {
    let value = quantum.to_string();
    run(
        "pw-metadata",
        &["-n", "settings", "0", "clock.force-quantum", &value],
    )
}

fn restart_session() -> Result<(), String> {
    run("systemctl", &["--user", "restart", "wireplumber.service"])
}

impl Control {
    pub fn from_env() -> Self {
        Self {
            config: base("XDG_CONFIG_HOME", ".config"),
            state: base("XDG_STATE_HOME", ".local/state").join("zestquantum"),
        }
    }

    fn saved_path(&self) -> PathBuf {
        self.config.join("zestquantum/tuning.json")
    }

    fn pending_path(&self) -> PathBuf {
        self.state.join("unfinished.json")
    }

    pub fn written_files(&self) -> Vec<(String, String)> {
        [RULES_FILE, QUANTUM_FILE]
            .into_iter()
            .filter_map(|file| {
                let path = self.config.join(file);
                let text = fs::read_to_string(&path).ok()?;
                Some((path.display().to_string(), text))
            })
            .collect()
    }

    pub fn load(&self) -> Saved {
        fs::read_to_string(self.saved_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write_rules(&self, fixes: &Fixes) -> Result<bool, String> {
        let path = self.config.join(RULES_FILE);
        let old = fs::read_to_string(&path).unwrap_or_default();
        let new = if fixes.is_empty() {
            String::new()
        } else {
            plan::wireplumber_config(fixes)
        };
        if old == new {
            return Ok(false);
        }
        let result = if new.is_empty() {
            remove_file(&path)
        } else {
            write_file(&path, &new)
        };
        result.map_err(|error| format!("Could not update {}: {error}", path.display()))?;
        Ok(true)
    }

    fn write_quantum(&self, quantum: Option<u32>) -> Result<(), String> {
        let path = self.config.join(QUANTUM_FILE);
        let result = match quantum {
            Some(quantum) => write_file(&path, &plan::pipewire_config(quantum)),
            None => remove_file(&path),
        };
        result.map_err(|error| format!("Could not update {}: {error}", path.display()))
    }

    fn store<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), String> {
        let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
        write_file(path, &text)
            .map_err(|error| format!("Could not write {}: {error}", path.display()))
    }

    fn save(&self, saved: &Saved) -> Result<(), String> {
        self.write_quantum(saved.quantum)?;
        self.store(&self.saved_path(), saved)
    }

    fn finish(&self) -> Result<(), String> {
        remove_file(&self.pending_path()).map_err(|error| error.to_string())
    }

    pub fn perform(&self, action: Action) -> Result<(), String> {
        match action {
            Action::Begin {
                force_quantum,
                fixes,
            } => {
                let saved = Saved {
                    fixes,
                    ..self.load()
                };
                self.store(
                    &self.pending_path(),
                    &Pending {
                        force_quantum,
                        saved,
                    },
                )
            }
            Action::ForceQuantum(quantum) => force_quantum(quantum),
            Action::ApplyFixes(fixes) => {
                if self.write_rules(&fixes)? {
                    restart_session()?;
                }
                Ok(())
            }
            Action::Commit {
                quantum,
                fixes,
                devices,
            } => {
                let earlier = self.load();
                let force_before = match earlier.quantum {
                    Some(_) => earlier.force_before,
                    None => self.pending().map_or(0, |pending| pending.force_quantum),
                };
                self.save(&Saved {
                    quantum: Some(quantum),
                    fixes,
                    force_before,
                    devices: earlier.devices.union(&devices).cloned().collect(),
                })?;
                self.finish()
            }
            Action::Revert => self.recover().map(|_| ()),
        }
    }

    fn pending(&self) -> Option<Pending> {
        let text = fs::read_to_string(self.pending_path()).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn recover(&self) -> Result<bool, String> {
        let Ok(text) = fs::read_to_string(self.pending_path()) else {
            return Ok(false);
        };
        let pending: Pending = serde_json::from_str(&text)
            .map_err(|error| format!("The recovery file is damaged: {error}"))?;
        let rules = self.write_rules(&pending.saved.fixes);
        let quantum = force_quantum(pending.force_quantum);
        let restart = match rules {
            Ok(true) => restart_session(),
            Ok(false) => Ok(()),
            Err(error) => Err(error),
        };
        quantum.and(restart)?;
        self.finish()?;
        Ok(true)
    }

    pub fn undo(&self) -> Result<(), String> {
        let force_before = self.load().force_before;
        let changed = self.write_rules(&Fixes::new())?;
        self.write_quantum(None)?;
        remove_file(&self.saved_path()).map_err(|error| error.to_string())?;
        force_quantum(force_before)?;
        if changed {
            restart_session()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Fix;

    #[test]
    fn writes_and_removes_only_its_own_files() {
        let root = std::env::temp_dir().join(format!("zestquantum-test-{}", std::process::id()));
        let control = Control {
            config: root.join("config"),
            state: root.join("state"),
        };
        let mut fixes = Fixes::new();
        fixes.insert(
            "alsa_output.a".into(),
            Fix {
                headroom: Some(512),
                priority: None,
                timer: false,
                period: None,
            },
        );
        assert!(control.write_rules(&fixes).unwrap());
        assert!(!control.write_rules(&fixes).unwrap());
        let saved = Saved {
            quantum: Some(64),
            fixes,
            force_before: 32,
            devices: BTreeSet::new(),
        };
        control.save(&saved).unwrap();
        assert_eq!(control.load(), saved);
        assert!(root.join("config").join(QUANTUM_FILE).exists());

        assert!(control.write_rules(&Fixes::new()).unwrap());
        control.write_quantum(None).unwrap();
        assert!(!root.join("config").join(RULES_FILE).exists());
        assert!(!root.join("config").join(QUANTUM_FILE).exists());
        fs::remove_dir_all(root).unwrap();
    }
}

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::control::{Control, Saved};
use crate::graph::{Device, Graph, Settings};
use crate::journal::{self, Fact, UsbNames};
use crate::probe;
use crate::pwtop::{self, Row};
use crate::timeline::{Kind, Timeline};
use crate::tuner::{Action, Context, Fault, Tuner};

const RETRY: Duration = Duration::from_secs(2);
const RESYNC_WINDOW: i64 = 2_000_000;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros() as i64)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub label: String,
    pub running: bool,
    pub clock: bool,
    pub load: f32,
    pub new_errors: u64,
    pub device: Option<Device>,
    pub queued: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub now: i64,
    pub quantum: u32,
    pub rate: u32,
    pub clock: Option<String>,
    pub settings: Settings,
    pub lines: Vec<Line>,
    pub timeline: Timeline,
    pub tuner: Tuner,
    pub saved: Saved,
    pub untuned: Vec<String>,
    pub files: Vec<(String, String)>,
    pub busy: bool,
    pub problems: Vec<String>,
}

#[derive(Default)]
struct State {
    graph: Graph,
    rows: Vec<Row>,
    queued: HashMap<String, u32>,
    seen_errors: HashMap<(u32, String), u64>,
    new_errors: HashMap<(u32, String), u64>,
    clock: Option<String>,
    quantum: u32,
    rate: u32,
    timeline: Timeline,
    faults: Vec<Fault>,
    tuner: Tuner,
    chosen: BTreeSet<String>,
    chosen_paths: BTreeSet<String>,
    saved: Saved,
    files: Vec<(String, String)>,
    problems: BTreeMap<&'static str, String>,
    jobs: usize,
}

type Children = Arc<Mutex<Vec<Child>>>;

enum Job {
    Tune(Action),
    Undo,
}

#[derive(Clone)]
pub struct Handle {
    state: Arc<Mutex<State>>,
    jobs: Sender<Job>,
}

pub struct Collector {
    pub handle: Handle,
    stop: Arc<AtomicBool>,
    children: Children,
    workers: Vec<JoinHandle<()>>,
    control: Control,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn clock_row(rows: &[Row]) -> Option<&Row> {
    let mut best: Option<(usize, &Row)> = None;
    for (index, row) in rows.iter().enumerate() {
        if row.follower || !row.running || row.quantum == 0 {
            continue;
        }
        let followers = rows[index + 1..]
            .iter()
            .take_while(|row| row.follower)
            .count();
        if best.is_none_or(|(most, _)| followers > most) {
            best = Some((followers, row));
        }
    }
    best.map(|(_, row)| row)
}

fn queued_samples(device: &Device) -> Option<u32> {
    let (card, unit) = device.path.strip_prefix("hw:")?.split_once(',')?;
    let direction = if device.capture { 'c' } else { 'p' };
    let path = format!("/proc/asound/card{card}/pcm{unit}{direction}/sub0/status");
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        line.strip_prefix("delay")?
            .split(':')
            .nth(1)?
            .trim()
            .parse()
            .ok()
    })
}

impl State {
    fn active_devices(&self) -> Vec<Device> {
        self.rows
            .iter()
            .filter(|row| row.running)
            .filter_map(|row| self.graph.nodes.get(&row.id)?.device.clone())
            .collect()
    }

    fn label_of(&self, name: &str) -> String {
        self.graph
            .nodes
            .values()
            .find(|node| {
                node.device
                    .as_ref()
                    .is_some_and(|device| device.name == name)
            })
            .map_or_else(|| name.to_string(), |node| node.label.clone())
    }

    fn take_frame(&mut self, rows: Vec<Row>, at: i64) -> Vec<Action> {
        self.rows = rows;
        let mut errors = HashMap::new();
        for row in &self.rows {
            let key = (row.id, row.name.clone());
            let before = self.seen_errors.get(&key).copied();
            let added = before.map_or(0, |before| row.errors.saturating_sub(before));
            errors.insert(key.clone(), row.errors);
            if added == 0 {
                continue;
            }
            *self.new_errors.entry(key).or_default() += added;
            let node = self.graph.nodes.get(&row.id);
            let device = node.and_then(|node| node.device.as_ref());
            let label = node.map_or(row.name.as_str(), |node| node.label.as_str());
            self.timeline
                .push(at, Kind::Xrun, label, "missed its deadline", added);
            let ignored = device.is_some_and(|device| !self.chosen.contains(&device.name));
            if self.tuner.running() && !ignored {
                self.faults.push(Fault {
                    at,
                    node: row.name.clone(),
                    label: label.to_string(),
                    hardware: device.is_some(),
                    lost: false,
                    count: added,
                    shortfall: 0,
                });
            }
        }
        self.new_errors.retain(|key, _| errors.contains_key(key));
        self.seen_errors = errors;

        if let Some((name, quantum, rate)) =
            clock_row(&self.rows).map(|row| (row.name.clone(), row.quantum, row.rate))
        {
            if self.clock.as_ref().is_some_and(|clock| *clock != name) {
                let label = self.label_of(&name);
                self.timeline.push(
                    at,
                    Kind::ClockChange,
                    &label,
                    "now sets the timing for the graph",
                    1,
                );
            }
            if self.quantum != 0 && self.quantum != quantum {
                let detail = format!("{} to {quantum} samples", self.quantum);
                self.timeline
                    .push(at, Kind::QuantumChange, "Graph", &detail, 1);
            }
            self.clock = Some(name);
            self.quantum = quantum;
            self.rate = rate;
        } else {
            self.clock = None;
            self.quantum = 0;
        }
        let devices = self.active_devices();
        self.queued = devices
            .iter()
            .filter_map(|device| Some((device.name.clone(), queued_samples(device)?)))
            .collect();
        self.with_tuner(at, |tuner, context| tuner.tick(context))
    }

    fn with_tuner(
        &mut self,
        at: i64,
        run: impl FnOnce(&mut Tuner, &Context) -> Vec<Action>,
    ) -> Vec<Action> {
        let mut devices = self.active_devices();
        devices.retain(|device| self.chosen.contains(&device.name));
        let connected: Vec<_> = self
            .graph
            .hardware()
            .filter(|(_, device)| self.chosen.contains(&device.name))
            .map(|(_, device)| device.clone())
            .collect();
        let context = Context {
            now: at,
            devices: &devices,
            connected: &connected,
            clock: self.clock.as_deref(),
            quantum: self.quantum,
            settings: self.graph.settings,
            faults: &self.faults,
        };
        run(&mut self.tuner, &context)
    }

    fn take_fact(&mut self, fact: Fact, at: i64, live: bool) {
        let device = live
            .then(|| self.graph.device_by_alsa(&fact.source).cloned())
            .flatten();
        let label = device
            .as_ref()
            .map_or(fact.source.as_str(), |device| device.label.as_str());
        self.timeline
            .push(at, fact.kind, label, &fact.detail, u64::from(fact.count));
        let counts = matches!(fact.kind, Kind::Xrun | Kind::Resync | Kind::DeviceLost);
        let chosen = device.as_ref().map_or_else(
            || self.chosen_paths.contains(&fact.source),
            |device| self.chosen.contains(&device.name),
        );
        if live && counts && chosen && self.tuner.running() {
            self.faults.push(Fault {
                at,
                node: device
                    .as_ref()
                    .map_or_else(|| fact.source.clone(), |device| device.name.clone()),
                label: label.to_string(),
                hardware: true,
                lost: fact.kind == Kind::DeviceLost,
                count: u64::from(fact.count),
                shortfall: fact.shortfall,
            });
        }
    }

    fn forget_graph(&mut self) {
        self.graph = Graph::default();
        self.rows.clear();
        self.clock = None;
        self.quantum = 0;
    }

    fn snapshot(&self) -> Snapshot {
        let lines = self
            .rows
            .iter()
            .map(|row| {
                let node = self.graph.nodes.get(&row.id);
                Line {
                    label: node.map_or_else(|| row.name.clone(), |node| node.label.clone()),
                    running: row.running,
                    clock: self.clock.as_ref() == Some(&row.name) && !row.follower,
                    load: row.load,
                    new_errors: self
                        .new_errors
                        .get(&(row.id, row.name.clone()))
                        .copied()
                        .unwrap_or(0),
                    device: node.and_then(|node| node.device.clone()),
                    queued: self.queued.get(&row.name).copied().filter(|_| row.running),
                }
            })
            .collect();
        Snapshot {
            now: now(),
            quantum: self.quantum,
            rate: self.rate,
            clock: self.clock.as_ref().map(|name| self.label_of(name)),
            settings: self.graph.settings,
            lines,
            timeline: self.timeline.clone(),
            tuner: self.tuner.clone(),
            saved: self.saved.clone(),
            untuned: self
                .graph
                .hardware()
                .filter(|(_, device)| !self.saved.devices.contains(&device.name))
                .map(|(_, device)| device.label.clone())
                .collect(),
            files: self.files.clone(),
            busy: self.jobs > 0,
            problems: self.problems.values().cloned().collect(),
        }
    }
}

impl Handle {
    pub fn snapshot(&self) -> Snapshot {
        lock(&self.state).snapshot()
    }

    fn submit(&self, state: &mut State, job: Job) {
        if self.jobs.send(job).is_ok() {
            state.jobs += 1;
        }
    }

    fn submit_actions(&self, state: &mut State, actions: Vec<Action>) {
        for action in actions {
            self.submit(state, Job::Tune(action));
        }
    }

    pub fn tune(&self, goal: u32, chosen: BTreeSet<String>) {
        let mut state = lock(&self.state);
        if state.tuner.running() || state.jobs > 0 {
            return;
        }
        state.faults.clear();
        state.chosen_paths = state
            .graph
            .hardware()
            .filter(|(_, device)| chosen.contains(&device.name))
            .map(|(_, device)| device.alsa_key())
            .collect();
        state.chosen = chosen;
        state.problems.remove("control");
        let fixes = state.saved.fixes.clone();
        let actions = state.with_tuner(now(), |tuner, context| tuner.start(goal, fixes, context));
        self.submit_actions(&mut state, actions);
    }

    pub fn cancel(&self) {
        let mut state = lock(&self.state);
        let actions = state.tuner.cancel("Stopped.");
        self.submit_actions(&mut state, actions);
    }

    fn to_wake(&self) -> Vec<(u32, Device)> {
        let state = lock(&self.state);
        if !state.tuner.running() {
            return Vec::new();
        }
        state
            .graph
            .hardware()
            .filter(|(_, device)| state.chosen.contains(&device.name))
            .map(|(id, device)| (id, device.clone()))
            .collect()
    }

    pub fn undo(&self) {
        let mut state = lock(&self.state);
        if state.tuner.running() || state.jobs > 0 {
            return;
        }
        state.tuner = Tuner::default();
        self.submit(&mut state, Job::Undo);
    }

    fn problem(&self, source: &'static str, text: Option<String>) {
        let mut state = lock(&self.state);
        match text {
            Some(text) => state.problems.insert(source, text),
            None => state.problems.remove(source),
        };
    }
}

fn work(handle: &Handle, control: &Control, jobs: &Receiver<Job>, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(job) = jobs.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let reverting = matches!(job, Job::Tune(Action::Revert) | Job::Undo);
        let result = match job {
            Job::Tune(action) => control.perform(action),
            Job::Undo => control.undo(),
        };
        let mut state = lock(&handle.state);
        state.jobs = state.jobs.saturating_sub(1);
        state.saved = control.load();
        state.files = control.written_files();
        if let Err(error) = result {
            state.problems.insert("control", error);
            if !reverting {
                state.tuner.outcome = None;
                let actions = state.tuner.cancel("A setting could not be changed.");
                handle.submit_actions(&mut state, actions);
            }
        }
    }
}

fn follow(
    program: &'static str,
    arguments: &'static [&'static str],
    stop: &AtomicBool,
    children: &Mutex<Vec<Child>>,
    handle: &Handle,
    mut read: impl FnMut(Box<dyn Read>),
) {
    while !stop.load(Ordering::Relaxed) {
        let spawned = Command::new("stdbuf")
            .args(["-oL", program])
            .args(arguments)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                let pid = child.id();
                if let Some(output) = child.stdout.take() {
                    lock(children).push(child);
                    handle.problem(program, None);
                    read(Box::new(output));
                }
                let mut children = lock(children);
                if let Some(place) = children.iter().position(|child| child.id() == pid) {
                    let mut child = children.swap_remove(place);
                    let _ = child.kill();
                    let _ = child.wait();
                }
                drop(children);
                if !stop.load(Ordering::Relaxed) {
                    handle.problem(program, Some(format!("{program} stopped, trying again")));
                }
            }
            Err(error) => {
                handle.problem(program, Some(format!("Could not run {program}: {error}")));
            }
        }
        thread::sleep(RETRY);
    }
}

fn read_frames(handle: &Handle, output: Box<dyn Read>) {
    let mut rows = Vec::new();
    let mut headers = 0;
    for line in BufReader::new(output).lines() {
        let Ok(line) = line else { break };
        if !pwtop::is_header(&line) {
            rows.extend(pwtop::parse_row(&line).filter(|row| row.name != probe::NAME));
            continue;
        }
        headers += 1;
        let frame = std::mem::take(&mut rows);
        if headers > 2 {
            let mut state = lock(&handle.state);
            let actions = state.take_frame(frame, now());
            handle.submit_actions(&mut state, actions);
        }
    }
    lock(&handle.state).forget_graph();
}

fn read_graph(handle: &Handle, output: Box<dyn Read>) {
    let stream = serde_json::Deserializer::from_reader(BufReader::new(output));
    for batch in stream.into_iter::<serde_json::Value>() {
        let Ok(batch) = batch else { break };
        lock(&handle.state).graph.apply(&batch);
    }
}

fn read_journal(
    handle: &Handle,
    output: Box<dyn Read>,
    since: &mut i64,
    mut classify: impl FnMut(&journal::Entry) -> Option<Fact>,
) {
    let started = now();
    for line in BufReader::new(output).lines() {
        let Ok(line) = line else { break };
        let Some(entry) = journal::parse_entry(&line) else {
            continue;
        };
        let fact = classify(&entry);
        if entry.at <= *since {
            continue;
        }
        *since = entry.at;
        if let Some(fact) = fact {
            let live = entry.at >= started - RESYNC_WINDOW;
            lock(&handle.state).take_fact(fact, entry.at, live);
        }
    }
}

impl Collector {
    pub fn start() -> Self {
        let control = Control::from_env();
        let (jobs, inbox) = channel();
        let recovered = control.recover();
        let mut state = State {
            saved: control.load(),
            files: control.written_files(),
            ..State::default()
        };
        if let Err(error) = recovered {
            state.problems.insert("control", error);
        }
        let handle = Handle {
            state: Arc::new(Mutex::new(state)),
            jobs,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let children = Arc::new(Mutex::new(Vec::new()));

        let worker = {
            let (handle, control, stop) = (handle.clone(), control.clone(), stop.clone());
            thread::spawn(move || work(&handle, &control, &inbox, &stop))
        };
        let waker = {
            let (handle, stop) = (handle.clone(), stop.clone());
            thread::spawn(move || {
                let mut probes = probe::Probes::default();
                while !stop.load(Ordering::Relaxed) {
                    probes.keep(&handle.to_wake());
                    thread::sleep(Duration::from_millis(400));
                }
            })
        };
        let spawn = |body: fn(Handle, Arc<AtomicBool>, Children)| {
            let (handle, stop, children) = (handle.clone(), stop.clone(), children.clone());
            thread::spawn(move || body(handle, stop, children));
        };
        spawn(|handle, stop, children| {
            follow("pw-top", &["-b"], &stop, &children, &handle, |output| {
                read_frames(&handle, output);
            });
        });
        spawn(|handle, stop, children| {
            follow("pw-dump", &["-m"], &stop, &children, &handle, |output| {
                read_graph(&handle, output);
            });
        });
        spawn(|handle, stop, children| {
            let mut since = 0;
            follow(
                "journalctl",
                &[
                    "--user",
                    "-b",
                    "-f",
                    "--no-tail",
                    "-o",
                    "json",
                    "--output-fields=MESSAGE",
                    "-u",
                    "pipewire",
                ],
                &stop,
                &children,
                &handle,
                |output| {
                    read_journal(&handle, output, &mut since, |entry| {
                        journal::audio_fact(&entry.message)
                    });
                },
            );
        });
        spawn(|handle, stop, children| {
            let mut since = 0;
            let mut names = UsbNames::default();
            follow(
                "journalctl",
                &[
                    "-k",
                    "-b",
                    "-f",
                    "--no-tail",
                    "-o",
                    "json",
                    "--output-fields=MESSAGE",
                ],
                &stop,
                &children,
                &handle,
                |output| {
                    read_journal(&handle, output, &mut since, |entry| names.fact(entry));
                },
            );
        });
        Self {
            handle,
            stop,
            children,
            workers: vec![worker, waker],
            control,
        }
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for child in lock(&self.children).iter_mut() {
            let _ = child.kill();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        if let Err(error) = self.control.recover() {
            eprintln!("{error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u32, name: &str, follower: bool, errors: u64) -> Row {
        Row {
            id,
            running: true,
            quantum: if follower { 0 } else { 128 },
            rate: 48000,
            load: 0.1,
            errors,
            name: name.into(),
            follower,
        }
    }

    #[test]
    fn only_new_errors_reach_the_timeline() {
        let mut state = State::default();
        state.take_frame(vec![row(1, "mic", false, 200), row(2, "out", true, 5)], 1);
        assert_eq!(state.timeline.iter().count(), 0);
        state.take_frame(vec![row(1, "mic", false, 203), row(2, "out", true, 5)], 2);
        let events: Vec<_> = state.timeline.iter().collect();
        assert_eq!((events.len(), events[0].count), (1, 3));
        assert_eq!(state.snapshot().lines[0].new_errors, 3);
    }

    #[test]
    fn the_clock_is_the_driver_with_the_most_followers() {
        let mut state = State::default();
        state.take_frame(
            vec![
                row(1, "idle", false, 0),
                row(2, "mic", false, 0),
                row(3, "a", true, 0),
            ],
            1,
        );
        assert_eq!(state.clock.as_deref(), Some("mic"));
        state.take_frame(
            vec![row(4, "other", false, 0), row(3, "a", true, 0)],
            9_000_000,
        );
        assert_eq!(
            state.timeline.iter().next().unwrap().kind,
            Kind::ClockChange
        );
    }

    #[test]
    fn only_chosen_devices_are_judged() {
        let mut state = State::default();
        let node = |id: u32, name: &str| {
            serde_json::json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"props": {
                "node.name": name, "media.class": "Audio/Sink",
                "api.alsa.path": format!("hw:{id},0")}}})
        };
        state
            .graph
            .apply(&serde_json::json!([node(1, "wanted"), node(2, "other")]));
        state.chosen = BTreeSet::from(["wanted".to_string()]);
        state.with_tuner(0, |tuner, context| {
            assert_eq!(context.connected.len(), 1);
            tuner.start(1024, Default::default(), context)
        });
        let frame = |errors| {
            vec![
                row(1, "wanted", false, errors),
                row(2, "other", true, errors),
            ]
        };
        state.take_frame(frame(0), 1);
        state.take_frame(frame(3), 2);
        let resync =
            "spa.alsa: hw:2,0p: follower avail:1 delay:1 target:9 thr:1, resync (0 suppressed)";
        state.take_fact(journal::audio_fact(resync).unwrap(), 3, true);
        assert_eq!(state.faults.len(), 1);
        assert_eq!(state.faults[0].node, "wanted");
        assert_eq!(state.timeline.iter().count(), 3);
    }

    #[test]
    #[ignore = "reads the running PipeWire server"]
    fn live_snapshot() {
        let collector = Collector::start();
        thread::sleep(Duration::from_secs(8));
        let snapshot = collector.handle.snapshot();
        println!(
            "quantum {} rate {} clock {:?} settings {:?} problems {:?}",
            snapshot.quantum, snapshot.rate, snapshot.clock, snapshot.settings, snapshot.problems
        );
        for line in snapshot.lines.iter().filter(|line| line.device.is_some()) {
            println!("{line:?}");
        }
        for event in snapshot.timeline.iter().rev().take(25) {
            println!("{event:?}");
        }
        assert!(!snapshot.lines.is_empty());
    }

    #[test]
    #[ignore = "tunes a private PipeWire server, only where no sound card is visible"]
    fn tunes_a_private_server() {
        assert!(!std::path::Path::new("/dev/snd").exists());
        let collector = Collector::start();
        thread::sleep(Duration::from_secs(4));
        let names = |snapshot: &Snapshot| -> BTreeSet<String> {
            snapshot
                .lines
                .iter()
                .filter_map(|line| Some(line.device.as_ref()?.name.clone()))
                .collect()
        };
        let mut chosen = names(&collector.handle.snapshot());
        assert_eq!(chosen.len(), 3);
        chosen.remove("left-out");
        collector.handle.tune(512, chosen.clone());
        let mut active = BTreeSet::new();
        for _ in 0..75 {
            thread::sleep(Duration::from_secs(1));
            let snapshot = collector.handle.snapshot();
            active.extend(
                snapshot
                    .lines
                    .iter()
                    .filter(|line| line.running)
                    .filter_map(|line| Some(line.device.as_ref()?.name.clone())),
            );
            if !snapshot.tuner.running() && !snapshot.busy {
                break;
            }
        }
        let snapshot = collector.handle.snapshot();
        println!("{:?} {:?}", snapshot.tuner.outcome, snapshot.problems);
        println!("{:?} {:?}", snapshot.tuner.steps, snapshot.saved);
        assert_eq!(active, chosen);
        assert_eq!(snapshot.saved.quantum, Some(512));
        assert_eq!(snapshot.saved.devices, chosen);
        assert_eq!(snapshot.untuned, ["left-out (output)"]);
    }
}

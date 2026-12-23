use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{Device, Settings};
use crate::plan::{self, Fixes};

const SECOND: i64 = 1_000_000;
const WAKE_SETTLE: i64 = 7 * SECOND;
const SETTLE: i64 = 3 * SECOND;
const RESTART_SETTLE: i64 = 12 * SECOND;
const MEASURE: i64 = 8 * SECOND;
const CONFIRM: i64 = 20 * SECOND;
const ROUNDS: u32 = 4;
const TOP_QUANTUM: u32 = 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub at: i64,
    pub node: String,
    pub label: String,
    pub hardware: bool,
    pub lost: bool,
    pub count: u64,
    pub shortfall: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Failure {
    pub label: String,
    pub hardware: bool,
    pub count: u64,
    pub shortfall: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Begin {
        force_quantum: u32,
        fixes: Fixes,
    },
    ForceQuantum(u32),
    ApplyFixes(Fixes),
    Commit {
        quantum: u32,
        fixes: Fixes,
        devices: BTreeSet<String>,
    },
    Revert,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Sweep,
    Adjust(u32),
    Climb,
    Trim,
    Confirm,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub quantum: u32,
    pub failures: BTreeMap<String, Failure>,
    pub adjusted: bool,
}

impl Step {
    pub fn clean(&self) -> bool {
        self.failures.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Tuned {
        quantum: u32,
        changes: Vec<String>,
        untested: Vec<String>,
    },
    Failed(String),
}

#[derive(Debug, Clone)]
struct Run {
    phase: Phase,
    index: usize,
    starts: i64,
    ends: i64,
    retried: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Tuner {
    run: Option<Run>,
    ladder: Vec<u32>,
    fixes: Fixes,
    before: Fixes,
    clock_moved: bool,
    locked: BTreeSet<String>,
    before_trim: Fixes,
    good: Option<Fixes>,
    pub steps: Vec<Step>,
    pub outcome: Option<Outcome>,
}

pub struct Context<'a> {
    pub now: i64,
    pub devices: &'a [Device],
    pub connected: &'a [Device],
    pub clock: Option<&'a str>,
    pub quantum: u32,
    pub settings: Settings,
    pub faults: &'a [Fault],
}

fn ladder(goal: u32) -> Vec<u32> {
    let top = TOP_QUANTUM.max(goal);
    std::iter::successors(Some(goal), |quantum| quantum.checked_mul(2))
        .take_while(|quantum| *quantum <= top)
        .collect()
}

impl Tuner {
    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    pub fn progress(&self, now: i64) -> Option<(String, f32)> {
        let run = self.run.as_ref()?;
        let quantum = self.ladder[run.index];
        let text = match run.phase {
            Phase::Sweep => format!("Testing {quantum} samples"),
            Phase::Adjust(round) => format!("Testing {quantum} with new settings, try {round}"),
            Phase::Climb => format!("Trying {quantum} samples with the new settings"),
            Phase::Trim => format!("Trying shorter device periods at {quantum} samples"),
            Phase::Confirm => format!("Making sure {quantum} samples holds"),
        };
        let start = run.starts - SETTLE;
        let part = (now - start) as f32 / (run.ends - start).max(1) as f32;
        Some((text, part.clamp(0.0, 1.0)))
    }

    pub fn start(&mut self, goal: u32, fixes: Fixes, context: &Context) -> Vec<Action> {
        self.steps.clear();
        self.outcome = None;
        if context.connected.is_empty() {
            self.outcome = Some(Outcome::Failed("No sound device is connected.".into()));
            return Vec::new();
        }
        self.ladder = ladder(goal);
        self.before = fixes.clone();
        self.fixes = fixes.clone();
        self.clock_moved = false;
        self.locked.clear();
        self.good = None;
        let begin = Action::Begin {
            force_quantum: context.settings.force_quantum,
            fixes,
        };
        let top = self.ladder.len() - 1;
        vec![
            begin,
            self.measure(Phase::Sweep, top, context.now, WAKE_SETTLE),
        ]
    }

    pub fn cancel(&mut self, reason: &str) -> Vec<Action> {
        if self.run.take().is_none() {
            return Vec::new();
        }
        self.outcome = Some(Outcome::Failed(format!(
            "{reason} Your previous settings are back."
        )));
        vec![Action::Revert]
    }

    fn measure(&mut self, phase: Phase, index: usize, now: i64, settle: i64) -> Action {
        let length = if phase == Phase::Confirm {
            CONFIRM
        } else {
            MEASURE
        };
        self.run = Some(Run {
            phase,
            index,
            starts: now + settle,
            ends: now + settle + length,
            retried: false,
        });
        Action::ForceQuantum(self.ladder[index])
    }

    pub fn tick(&mut self, context: &Context) -> Vec<Action> {
        let Some(run) = self.run.clone() else {
            return Vec::new();
        };
        let window = || {
            context
                .faults
                .iter()
                .filter(|fault| fault.at >= run.starts && fault.at <= run.ends)
        };
        if let Some(lost) = window().find(|fault| fault.lost) {
            if self.good.is_some() {
                return self.settle_for_good(self.ladder[run.index], context);
            }
            let reason = format!("{} disconnected during the test.", lost.label);
            return self.cancel(&reason);
        }
        if context.now < run.ends {
            return Vec::new();
        }
        let quantum = self.ladder[run.index];
        if context.devices.is_empty() {
            return self.cancel("The sound devices stopped playing during the test.");
        }
        if context.quantum != quantum {
            return self.cancel(&format!(
                "PipeWire stayed at {} samples instead of {quantum}.",
                context.quantum
            ));
        }
        let mut failures: BTreeMap<String, Failure> = BTreeMap::new();
        for fault in window() {
            let failure = failures.entry(fault.node.clone()).or_default();
            failure.label.clone_from(&fault.label);
            failure.hardware = fault.hardware;
            failure.count += fault.count;
            failure.shortfall = failure.shortfall.max(fault.shortfall);
        }
        if !failures.is_empty() && !run.retried {
            self.run = Some(Run {
                starts: context.now + SECOND,
                ends: context.now + SECOND + (run.ends - run.starts),
                retried: true,
                ..run
            });
            return Vec::new();
        }
        let clean = failures.is_empty();
        self.steps.push(Step {
            quantum,
            failures: failures.clone(),
            adjusted: run.phase != Phase::Sweep,
        });
        match run.phase {
            Phase::Sweep if run.index > 0 => {
                vec![self.measure(Phase::Sweep, run.index - 1, context.now, SETTLE)]
            }
            Phase::Confirm if clean && self.good.is_some() => self.finish(quantum, context),
            Phase::Confirm if clean => {
                self.good = Some(self.fixes.clone());
                let next = plan::shorten(&self.fixes, context.devices, &self.locked);
                if next == self.fixes {
                    return self.finish(quantum, context);
                }
                self.trim(next, run.index, context.now)
            }
            Phase::Confirm if self.good.is_some() => self.settle_for_good(quantum, context),
            Phase::Trim => self.judge_trim(run.index, &failures, context),
            _ if clean => vec![self.measure(Phase::Confirm, run.index, context.now, SETTLE)],
            Phase::Sweep => self.adjust(1, run.index, &failures, context),
            Phase::Adjust(round) if round < ROUNDS => {
                self.adjust(round + 1, run.index, &failures, context)
            }
            Phase::Adjust(_) | Phase::Climb | Phase::Confirm => self.climb(run.index, context.now),
        }
    }

    fn adjust(
        &mut self,
        round: u32,
        index: usize,
        failures: &BTreeMap<String, Failure>,
        context: &Context,
    ) -> Vec<Action> {
        let next = plan::improve(
            &self.fixes,
            failures,
            context.devices,
            context.clock,
            !self.clock_moved,
        );
        if next == self.fixes {
            return self.climb(index, context.now);
        }
        self.clock_moved |= next.iter().any(|(name, fix)| {
            fix.priority.is_some()
                && self
                    .fixes
                    .get(name)
                    .is_none_or(|old| old.priority.is_none())
        });
        self.fixes = next.clone();
        let quantum = self.measure(Phase::Adjust(round), index, context.now, RESTART_SETTLE);
        vec![Action::ApplyFixes(next), quantum]
    }

    fn trim(&mut self, next: Fixes, index: usize, now: i64) -> Vec<Action> {
        self.before_trim = std::mem::replace(&mut self.fixes, next.clone());
        let quantum = self.measure(Phase::Trim, index, now, RESTART_SETTLE);
        vec![Action::ApplyFixes(next), quantum]
    }

    fn judge_trim(
        &mut self,
        index: usize,
        failures: &BTreeMap<String, Failure>,
        context: &Context,
    ) -> Vec<Action> {
        let shortened: BTreeSet<String> = self
            .fixes
            .iter()
            .filter(|(name, fix)| self.before_trim.get(*name) != Some(*fix))
            .map(|(name, _)| name.clone())
            .collect();
        let explained = failures.keys().all(|name| shortened.contains(name));
        let tested = self.fixes.clone();
        for name in shortened {
            if failures.contains_key(&name) || !explained {
                match self.before_trim.get(&name) {
                    Some(fix) => self.fixes.insert(name.clone(), fix.clone()),
                    None => self.fixes.remove(&name),
                };
                self.locked.insert(name);
            }
        }
        let next = plan::shorten(&self.fixes, context.devices, &self.locked);
        if next != self.fixes {
            return self.trim(next, index, context.now);
        }
        if Some(&self.fixes) == self.good.as_ref() {
            return self.settle_for_good(self.ladder[index], context);
        }
        if self.fixes == tested {
            return vec![self.measure(Phase::Confirm, index, context.now, SETTLE)];
        }
        let quantum = self.measure(Phase::Confirm, index, context.now, RESTART_SETTLE);
        vec![Action::ApplyFixes(self.fixes.clone()), quantum]
    }

    fn settle_for_good(&mut self, quantum: u32, context: &Context) -> Vec<Action> {
        if let Some(good) = self.good.clone() {
            self.fixes = good;
        }
        let mut actions = vec![Action::ApplyFixes(self.fixes.clone())];
        actions.extend(self.finish(quantum, context));
        actions
    }

    fn climb(&mut self, index: usize, now: i64) -> Vec<Action> {
        if index + 1 >= self.ladder.len() {
            return self.cancel("No tested setting ran without errors.");
        }
        vec![self.measure(Phase::Climb, index + 1, now, SETTLE)]
    }

    fn finish(&mut self, quantum: u32, context: &Context) -> Vec<Action> {
        self.run = None;
        self.outcome = Some(Outcome::Tuned {
            quantum,
            changes: plan::describe(&self.fixes, &self.before, context.connected),
            untested: context
                .connected
                .iter()
                .filter(|device| !context.devices.contains(device))
                .map(|device| device.label.clone())
                .collect(),
        });
        vec![Action::Commit {
            quantum,
            fixes: self.fixes.clone(),
            devices: context
                .devices
                .iter()
                .map(|device| device.name.clone())
                .collect(),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct World {
        devices: Vec<Device>,
        clock: String,
        quantum: u32,
        committed: Option<(u32, Fixes)>,
        reverted: bool,
        applied: Fixes,
    }

    impl World {
        fn new() -> Self {
            let device = |name: &str, card: &str| Device {
                name: name.into(),
                label: name.into(),
                card: card.into(),
                ..Device::default()
            };
            Self {
                devices: vec![device("razer_in", "4"), device("maxwell_out", "0")],
                clock: "razer_in".into(),
                quantum: 1024,
                committed: None,
                reverted: false,
                applied: Fixes::new(),
            }
        }

        fn act(&mut self, actions: Vec<Action>) {
            for action in actions {
                match action {
                    Action::Begin { .. } => {}
                    Action::ForceQuantum(quantum) => self.quantum = quantum,
                    Action::ApplyFixes(fixes) => {
                        for device in &mut self.devices {
                            if let Some(headroom) =
                                fixes.get(&device.name).and_then(|fix| fix.headroom)
                            {
                                device.headroom_set = headroom;
                            }
                            if let Some(period) = fixes.get(&device.name).and_then(|fix| fix.period)
                            {
                                device.period = period / 2;
                                device.headroom = device.headroom_set + device.period;
                            }
                        }
                        if fixes
                            .get("razer_in")
                            .is_some_and(|fix| fix.priority.is_some())
                        {
                            self.clock = "maxwell_out".into();
                        }
                        self.applied = fixes;
                    }
                    Action::Commit { quantum, fixes, .. } => {
                        self.committed = Some((quantum, fixes))
                    }
                    Action::Revert => self.reverted = true,
                }
            }
        }

        fn run(&mut self, goal: u32, broken: impl Fn(&World) -> Vec<Fault>) -> Tuner {
            let mut tuner = Tuner::default();
            let mut faults = Vec::new();
            for second in 0..1200 {
                let now = second * SECOND;
                for mut fault in broken(self) {
                    fault.at = now;
                    faults.push(fault);
                }
                let devices = self.devices.clone();
                let clock = self.clock.clone();
                let context = Context {
                    now,
                    devices: &devices,
                    connected: &devices,
                    clock: Some(&clock),
                    quantum: self.quantum,
                    settings: Settings::default(),
                    faults: &faults,
                };
                let actions = if second == 0 {
                    tuner.start(goal, Fixes::new(), &context)
                } else {
                    tuner.tick(&context)
                };
                self.act(actions);
                if !tuner.running() {
                    break;
                }
            }
            assert!(!tuner.running());
            tuner
        }
    }

    fn fault(node: &str, hardware: bool) -> Fault {
        Fault {
            at: 0,
            node: node.into(),
            label: node.into(),
            hardware,
            lost: false,
            count: 1,
            shortfall: 300,
        }
    }

    #[test]
    fn a_clean_system_reaches_the_goal_without_changes() {
        let mut world = World::new();
        world.run(32, |_| Vec::new());
        assert_eq!(world.committed, Some((32, Fixes::new())));
        assert!(!world.reverted);
    }

    #[test]
    fn a_bad_clock_is_replaced_and_the_goal_is_reached() {
        let mut world = World::new();
        world.run(32, |world| {
            if world.clock == "razer_in" && world.quantum < 512 {
                vec![fault("razer_in", true), fault("maxwell_out", true)]
            } else {
                Vec::new()
            }
        });
        let (quantum, fixes) = world.committed.unwrap();
        assert_eq!(quantum, 32);
        assert!(fixes["razer_in"].priority.is_some());
    }

    #[test]
    fn periods_shrink_to_the_shortest_clean_one_per_device() {
        let mut world = World::new();
        for device in &mut world.devices {
            device.period = 512;
            device.headroom = 512;
        }
        world.run(256, |world| {
            if world.devices[1].period < 256 {
                vec![fault("maxwell_out", true)]
            } else {
                Vec::new()
            }
        });
        let (quantum, fixes) = world.committed.unwrap();
        assert_eq!(quantum, 256);
        assert_eq!(fixes["razer_in"].period, Some(128));
        assert_eq!(fixes["maxwell_out"].period, Some(512));
    }

    #[test]
    fn slow_software_raises_the_quantum() {
        let mut world = World::new();
        world.run(32, |world| {
            if world.quantum < 128 {
                vec![fault("synth", false)]
            } else {
                Vec::new()
            }
        });
        assert_eq!(world.committed, Some((128, Fixes::new())));
        assert!(world.applied.is_empty());
    }

    #[test]
    fn hopeless_or_unplugged_hardware_is_reverted() {
        let mut world = World::new();
        let tuner = world.run(64, |_| vec![fault("maxwell_out", true)]);
        assert!(world.reverted && world.committed.is_none());
        assert!(matches!(tuner.outcome, Some(Outcome::Failed(_))));

        let mut world = World::new();
        world.run(64, |_| {
            vec![Fault {
                lost: true,
                ..fault("maxwell_out", true)
            }]
        });
        assert!(world.reverted);
    }
}

mod collector;
mod control;
mod graph;
mod journal;
mod plan;
mod probe;
mod pwtop;
mod timeline;
mod tuner;
mod ui;

use collector::Collector;

fn main() -> iced::Result {
    let collector = Collector::start();
    let result = ui::run(collector.handle.clone());
    drop(collector);
    result
}

//! Click cadence of the two agent loops, measured end to end on the fake
//! platform with a scripted model. The same task (eight actions whose targets
//! are all on the first screenshot) runs through the turn loop, one model call
//! per action, and through the stream loop, one call for the whole plan.
//!
//! cargo run -p wingsuit-core --example cadence --release
//! cargo run -p wingsuit-core --example cadence --release -- --latency 0,2500 --reps 3
//!
//! What this measures: the agent's own overhead per action (frames, grounding,
//! pacing, settling) and what one model call per step costs against one call
//! per plan, with the model's latency simulated. It says nothing about a real
//! desktop, where every injected input also costs the compositor round trip.

use std::time::Duration;

use wingsuit_core::agent::{Agent, AgentSettings, LoopMode, TaskReport};
use wingsuit_core::audit::Audit;
use wingsuit_core::platform::FakePlatform;
use wingsuit_core::policy::{Policy, Speed};
use wingsuit_core::provenance::Request;
use wingsuit_core::provider::ScriptedProvider;

const ACTIONS: [&str; 8] = [
    r#"{"do":"click","x":100,"y":100}"#,
    r#"{"do":"click","x":200,"y":100}"#,
    r#"{"do":"type","text":"quarterly report"}"#,
    r#"{"do":"click","x":300,"y":200}"#,
    r#"{"do":"key","combo":"enter"}"#,
    r#"{"do":"scroll","x":300,"y":200,"dy":-3}"#,
    r#"{"do":"double_click","x":150,"y":300}"#,
    r#"{"do":"click","x":500,"y":350}"#,
];

fn step(actions: &[&str]) -> String {
    format!(
        r#"{{"thought":"working","actions":[{}]}}"#,
        actions.join(",")
    )
}

async fn once(mode: LoopMode, latency: Duration, speed: Speed) -> (TaskReport, u32) {
    let platform = FakePlatform::new(640, 400);
    let replies: Vec<String> = match mode {
        LoopMode::Turn => ACTIONS
            .iter()
            .map(|a| step(std::slice::from_ref(a)))
            .chain([r#"{"actions":[{"do":"done","summary":"sent"}]}"#.to_string()])
            .collect(),
        LoopMode::Stream => vec![
            step(&ACTIONS),
            r#"{"actions":[{"do":"done","summary":"sent"}]}"#.into(),
        ],
    };
    let provider = ScriptedProvider::new(replies).with_latency(latency);
    let mut policy = Policy::default();
    policy.speed = speed;
    let report = Agent::new(
        std::sync::Arc::new(platform.clone()),
        std::sync::Arc::new(provider),
        policy,
        Audit::disabled(),
        tokio::sync::mpsc::channel(32).1,
    )
    .with_settings(AgentSettings {
        r#loop: mode,
        ..AgentSettings::default()
    })
    .run(Request::operator("fill in the report and send it"))
    .await;
    (report, platform.actions().len() as u32)
}

#[derive(Debug)]
struct Row {
    mode: LoopMode,
    latency: Duration,
    speed: Speed,
    calls: u32,
    actions: u32,
    /// Median wall time of the task over the repetitions.
    total: Duration,
    wingsuit: Duration,
}

async fn measure(mode: LoopMode, latency: Duration, speed: Speed, reps: usize) -> Row {
    let mut totals = Vec::new();
    let mut wingsuit = Vec::new();
    let (mut calls, mut actions) = (0, 0);
    for _ in 0..reps {
        let (report, injected) = once(mode, latency, speed).await;
        assert!(
            report.stop.as_ref().is_some_and(|s| s.is_success()),
            "{}",
            report.summary()
        );
        assert_eq!(report.actions_executed, 8, "{}", report.summary());
        assert_eq!(injected, 8);
        calls = report.model_calls;
        actions = injected;
        totals.push(report.duration);
        wingsuit.push(report.duration.saturating_sub(report.model_time));
    }
    totals.sort();
    wingsuit.sort();
    Row {
        mode,
        latency,
        speed,
        calls,
        actions,
        total: totals[totals.len() / 2],
        wingsuit: wingsuit[wingsuit.len() / 2],
    }
}

fn ms(d: Duration, per: u32) -> String {
    format!("{:.0}", d.as_secs_f64() * 1000.0 / per as f64)
}

#[tokio::main]
async fn main() {
    let mut latencies = vec![0u64, 2500];
    let mut reps = 3;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--latency" => {
                latencies = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .map(|l| l.trim().parse().expect("latency in ms"))
                    .collect();
            }
            "--reps" => reps = args.next().unwrap_or_default().parse().expect("reps"),
            other => eprintln!("ignored argument {other:?}"),
        }
    }
    println!("Click cadence on the fake platform (scripted model, {reps} runs per row, medians).");
    println!("Eight actions whose targets are all on the first screenshot, then 'done'.");
    println!();
    println!(
        "| Loop | Model latency per call | Speed | Model calls | ms per action | of which wingsuit | Model calls per action |"
    );
    println!("|---|---|---|---|---|---|---|");
    for speed in [Speed::Fast, Speed::Balanced] {
        for latency in &latencies {
            let latency = Duration::from_millis(*latency);
            // One call per step makes the slow rows long; one run says enough there.
            let runs = if latency > Duration::from_millis(100) {
                1
            } else {
                reps
            };
            for mode in [LoopMode::Stream, LoopMode::Turn] {
                let row = measure(mode, latency, speed, runs).await;
                let name = match row.mode {
                    LoopMode::Stream => "stream (a plan per call)",
                    LoopMode::Turn => "turn (a step per call)",
                };
                println!(
                    "| {name} | {} ms | {:?} | {} | {} | {} | {:.2} |",
                    row.latency.as_millis(),
                    row.speed,
                    row.calls,
                    ms(row.total, row.actions),
                    ms(row.wingsuit, row.actions),
                    row.calls as f64 / row.actions as f64
                );
            }
        }
    }
    println!();
    println!("'ms per action' is the task's wall time divided by its eight actions, model");
    println!("waits included. 'of which wingsuit' leaves the model's latency out of it. On a");
    println!(
        "real desktop every injected input also costs the compositor; that is not measured here."
    );
}

// The runner materializes the pinned source as policy.rs beside this file.
mod policy;

use serde_json::{json, Value};
use std::{hint::black_box, io, time::Instant};

fn main() {
    let inputs: Vec<Value> = serde_json::from_reader(io::stdin().lock()).unwrap();
    assert!(!inputs.is_empty());
    let decisions: Vec<_> = inputs.iter().map(policy::route).collect();
    for input in inputs.iter().cycle().take(50 * inputs.len()) {
        black_box(policy::route(black_box(input)));
    }

    // Interleave cases so the same scenario is not timed in one long burst.
    let rounds = 2_000;
    let mut samples = Vec::with_capacity(rounds * inputs.len());
    for _ in 0..rounds {
        for (input, expected) in inputs.iter().zip(&decisions) {
            let input = black_box(input);
            let start = Instant::now();
            let decision = black_box(policy::route(input));
            samples.push(start.elapsed().as_nanos() as u64);
            assert_eq!(&decision, expected, "non-deterministic routing");
        }
    }
    samples.sort_unstable();
    let n = samples.len();
    let percentile = |p: usize| samples[(p * n).div_ceil(100) - 1];
    println!(
        "{}",
        json!({
            "decisions": decisions,
            "measured_policy_only_ns": {
                "calls":n, "rounds":rounds,
                "mean":samples.iter().sum::<u64>() as f64 / n as f64,
                "p50":percentile(50), "p95":percentile(95), "p99":percentile(99)
            }
        })
    );
}

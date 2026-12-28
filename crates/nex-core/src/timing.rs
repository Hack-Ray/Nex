//! What the steps of a query cost, for `scripts/nex/measure_mcp.py`.

use std::env;
use std::time::Instant;

/// With the environment variable `NEX_TIMING`, one line of JSON on stderr tells the time.
pub fn step<T>(name: &str, work: impl FnOnce() -> T) -> T {
    let begin = Instant::now();
    let result = work();
    if env::var_os("NEX_TIMING").is_some_and(|v| !v.is_empty()) {
        let ms = begin.elapsed().as_secs_f64() * 1000.0;
        eprintln!("{}", serde_json::json!({ "step": name, "ms": ms }));
    }
    result
}

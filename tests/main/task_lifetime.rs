//! Milestone 4 slice 3 (`sdlc/milestone-4.md` P5 (d), P6, P7; decisions 259, 262, 263, 265, 267):
//! cloud sandbox lifetimes. The TTLs, the `--ttl` text, the removal retry and the `sandboxes`
//! list in `task.json`.

use std::time::Duration;

use sbxm::backend::ttl_arg;

const MIN: u64 = 60;

#[test]
fn the_ttl_text_takes_the_forms_sbx_names() {
    assert_eq!(ttl_arg(Duration::from_secs(45 * MIN)), "45m");
    assert_eq!(ttl_arg(Duration::from_secs(59 * MIN)), "59m");
    // Exactly an hour is `1h`, not `60m`.
    assert_eq!(ttl_arg(Duration::from_secs(60 * MIN)), "1h");
    assert_eq!(ttl_arg(Duration::from_secs(61 * MIN)), "1h1m");
    assert_eq!(ttl_arg(Duration::from_secs(2 * 60 * MIN)), "2h");
    assert_eq!(ttl_arg(Duration::from_secs(195 * MIN)), "3h15m");
    // Part of a minute counts as a whole one.
    assert_eq!(ttl_arg(Duration::from_secs(59 * MIN + 1)), "1h");
    assert_eq!(ttl_arg(Duration::from_millis(1)), "1m");
}

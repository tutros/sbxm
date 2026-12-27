//! Issue 667, answer 1: a child `sbxm` the loop starts no longer inherits the loop's output. Its
//! screen is a log of its own under `<base>/.sbxm/loop-logs/children/`, so nothing of the loop's
//! (or of the trigger that started the loop) is held open by a child, and a child of a killed
//! loop writes on and ends with its true outcome. The log is masked as `run.log` is (review M-1):
//! the child's stdout and stderr are null, and the child writes what it prints there itself.

#[cfg(unix)]
use sbxm::screen::{MaskedLog, Stream};
const KEY: &str = "sk-ant-FAKE-NOT-A-REAL-KEY";

#[test]
fn task_loop_child_output_a_masked_log_masks_each_stream_and_a_value_split_across_writes() {
    let mut log = MaskedLog::new(Vec::new());

    log.push(Stream::Out, b"token ghp_FAKEnot");
    log.push(Stream::Err, format!("key {KEY}\n").as_bytes());
    log.push(Stream::Out, b"AREALtoken0 done\npartial sk-ant-FAKE-");
    log.push(Stream::Out, b"NOT-A-REAL-KEY");
    let text = String::from_utf8(log.into_inner()).unwrap();

    assert!(!text.contains("FAKE"), "{text}");
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            "key [redacted]",
            "token [redacted] done",
            "partial [redacted]"
        ],
        "{text}"
    );
}

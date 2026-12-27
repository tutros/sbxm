//! Recovery hints that say where and with what to run them (issue 574): the rewrite of a hint's
//! `sbxm` into the running executable, the context block, and the shell quoting they use.

use sbxm::hint;
#[cfg(unix)]
#[test]
fn a_posted_pr_comment_keeps_the_bare_sbxm() {
    // The comment `task finish` posts names a command in backticks, as a hint would; the rewrite
    // is only applied by the local writers, never to what is posted.
    let posted = lathe::task::review::in_task_pr_comment(7, "abc1234", "", "no findings");
    assert!(
        posted.contains("(this PR's head when `sbxm task finish` opened it)"),
        "{posted}"
    );
    assert!(hint::local(&posted).contains(" task finish` opened it"));
    assert!(!hint::local(&posted).contains("`sbxm task finish`"));
}

//! The process wrapper `sbxm` and `lathe` share (issue 802): the thread the CLI runs on, the log
//! a `task loop` child prints to, how an error and the hint block are printed, and the exit code.

use std::io::Write as _;

use crate::hint;
use crate::screen;

/// Ends the process with `code`, the screen's log (a child of `task loop`'s) written out first:
/// `std::process::exit` skips every `Drop`.
pub fn exit(code: i32) -> ! {
    screen::finish();
    std::process::exit(code)
}

/// A child of `task loop` prints to the log the loop named, masked (issue 667); with none that
/// opens, its screen stays the null one the loop gave it. The setting is this process's alone
/// (review M-2): it is taken out of the environment, so a command this one runs (a host gate,
/// `sbx`, a nested `sbxm`) keeps its own stdout and stderr.
///
/// # Safety
///
/// As [`main`]: no other thread may be running.
unsafe fn take_screen_log() {
    let Some(log) = std::env::var_os(screen::LOG_ENV) else {
        return;
    };
    // SAFETY: the caller has no other thread running, so nothing else reads or writes the
    // environment at the same time.
    unsafe { std::env::remove_var(screen::LOG_ENV) };
    if !log.is_empty() {
        let _ = screen::log_to(std::path::Path::new(&log));
    }
}

/// The stack the CLI runs on. clap's derive builds every argument of `sbxm task` in one stack
/// frame, which in a debug build outgrew the 1 MiB main-thread stack Windows gives (PR 515), so
/// the CLI runs on a thread of its own with a stack that doesn't depend on the platform.
const CLI_STACK_SIZE: usize = 8 * 1024 * 1024;

/// A binary's whole `main`: `run` on a thread of its own, then its error, if any, and the exit
/// code.
///
/// # Safety
///
/// It removes an environment variable, so the process must have no other thread running: call it
/// from the binary's `main`, before anything that starts one.
///
/// ```no_run
/// // SAFETY: the first thing this `main` does; no thread has started.
/// unsafe { sbxm::entry::main(|| Ok(())) }.unwrap();
/// ```
///
/// Safe code can't call it:
///
/// ```compile_fail,E0133
/// sbxm::entry::main(|| Ok(())).unwrap();
/// ```
pub unsafe fn main(run: fn() -> anyhow::Result<()>) -> anyhow::Result<()> {
    // SAFETY: the caller's promise; this function has started no thread yet.
    unsafe { take_screen_log() };
    let cli = std::thread::Builder::new()
        .name("main".into())
        .stack_size(CLI_STACK_SIZE)
        .spawn(move || {
            hint::enable();
            crate::backend::set_trailer_sink(|note| {
                screen::eprint(&hint::local(&format!("warning: {note}\n")))
            });
            run()
        })?;
    // A panic has already printed its message on the thread; exit as a panicking main would.
    let result = cli.join().unwrap_or_else(|_| exit(101));
    // The error as `main`'s own return would print it, with its commands named by the running
    // executable, then the block saying where to run them (issue 574).
    let _ = screen::stdout().flush();
    if let Err(err) = &result {
        screen::eprint(&hint::local(&format!("Error: {err:?}\n")));
    }
    if let Some(block) = hint::take_block() {
        screen::eprint(&block);
    }
    if result.is_err() {
        exit(1);
    }
    screen::finish();
    Ok(())
}

/// `text` on stdout, its commands named by the running executable (issue 574), then the block
/// that says where to run them, the first time one is named.
pub fn say(text: &str) {
    screen::print(&hint::local(text));
    if let Some(block) = hint::take_block() {
        screen::print(&block);
    }
}

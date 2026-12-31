//! Issue #632: a documentation-only change runs a smaller check. The `sdlc-implementation` skill
//! says: every changed file is a `.md` file, so the worker runs `cargo fmt --check` and the
//! `tests/main/docs_*.rs` tests; any other change runs the full gate list.

use std::fs;
use std::path::Path;

const DOCS_TESTS: &str = "cargo test --test main docs_";

fn skill() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".claude")
        .join("skills")
        .join("sdlc-implementation")
        .join("SKILL.md");
    fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// Joins the text's lines so a wrapped sentence can be matched as one.
fn unwrapped(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_states_the_docs_only_rule(name: &str, text: &str) {
    let text = unwrapped(text);
    for needle in [
        // Only `.md` files make a change documentation-only, with no exception.
        "documentation-only",
        "every changed file is a `.md` file",
        // The smaller check, with a command that selects the docs test targets.
        "`cargo fmt --check`",
        DOCS_TESTS,
        // Any non-`.md` file keeps the full gate list.
        "Any other change",
    ] {
        assert!(text.contains(needle), "{name} lacks {needle:?}:\n{text}");
    }
    // No prompts are compiled into this binary (issue #823), so no folder is an exception.
    for stale in ["`prompts/`", "and none is under"] {
        assert!(!text.contains(stale), "{name} still says {stale:?}");
    }
}

#[test]
fn the_sdlc_implementation_skill_states_the_same_documentation_only_check() {
    assert_states_the_docs_only_rule("SKILL.md", &skill());
}

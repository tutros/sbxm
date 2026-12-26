//! Issue 802: `lathe` puts its own path only in hints for the commands it has. The list of
//! commands to rewrite is set for a whole process, so this is a test binary of its own with one
//! test.

use sbxm::hint::{self, Shell};

#[test]
fn only_the_factorys_commands_are_rewritten() {
    hint::set_commands(sbxm::factory::COMMANDS);
    let exe = std::env::current_exe().unwrap();
    let program = Shell::HOST.program(&exe.to_string_lossy());

    // Only commands `lathe` lacks: unchanged, and no block is owed.
    let lacking = "run `sbxm config init`, then `sbxm template ls`\nnext: sbxm new demo\n";
    assert_eq!(hint::rewrite(lacking, "lathe"), None);
    assert_eq!(hint::local(lacking), lacking);
    assert_eq!(hint::take_block(), None);

    // A line with both kinds: only the first kind is rewritten.
    assert_eq!(
        hint::local("run `sbxm task status` or `sbxm config init`"),
        format!("run `{program} task status` or `sbxm config init`")
    );
    for command in [
        "sbxm task resume --issue 4",
        "sbxm run show x",
        "sbxm status",
    ] {
        let rewritten = format!("{program}{}", command.strip_prefix("sbxm").unwrap());
        assert_eq!(hint::local(command), rewritten);
    }
    assert!(hint::take_block().is_some());
}

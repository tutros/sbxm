//! Issue 770 items 2 and 3: sbxm's own sandbox families (`sbxm-run-`, `sbxm-task-`, `sbxm-ready-`,
//! `sbxm-template-`) are no projects: `list` leaves them out, and `new` and `open` refuse a project
//! name that would clash with them. `rm`, `stop` and `config show` still find an old project.

use lathe::task::record::spec_id_for_canonical;

#[test]
fn spec_ids_of_files_with_a_reserved_prefix_still_work() {
    for (file, start) in [
        ("run-eval.md", "spec-run-eval-"),
        ("task-notes.md", "spec-task-notes-"),
    ] {
        let path = std::env::temp_dir().join(file);
        let (id, _) = spec_id_for_canonical(&path).unwrap();
        assert!(id.starts_with(start), "{id}");
    }
}

//! Issue 817: a slot's file names the program that holds it by the running executable's own name,
//! so `status` and the waiting messages don't show every holder as `sbxm`.

use crate::common;

use common::Env;
use sbxm::slot::{self, Gate, Holder};

#[test]
fn a_slot_records_its_process_s_own_executable_name_and_arguments() {
    let env = Env::new();
    let gate = Gate {
        dir: Some(env.tmp.path().join("local-data").join("slots")),
        ..Gate::default()
    };
    let slot = slot::take_cloud(Some(1), &gate, None, &mut Vec::new()).unwrap();
    let holder: Holder =
        serde_json::from_str(&std::fs::read_to_string(slot.path().unwrap()).unwrap()).unwrap();

    let exe = std::env::current_exe().unwrap();
    // The test binary is `main-<hash>`, with `.exe` on Windows.
    let name = exe.file_name().unwrap().to_str().unwrap();
    let mut expected = vec![name.strip_suffix(".exe").unwrap_or(name).to_owned()];
    expected.extend(std::env::args().skip(1));
    assert_eq!(holder.command, expected.join(" "));
}

//! Issue 556: every sandbox name sbxm makes is at most 63 characters. A longer one keeps its stem
//! and role suffix and shortens the id to its leading part and a hash of the whole id; one within
//! the limit is unchanged.

use sbxm::sandbox_name::{MAX_LEN, after_id, capped, hash};

#[test]
fn a_cut_that_ends_on_a_hyphen_leaves_no_double_hyphen() {
    // `room` lands right after a `-` of the id.
    let name = capped("s-", "ab-cdefghijklmnop", &"r".repeat(MAX_LEN - 2 - 3 - 13));
    assert!(name.starts_with("s-ab-"), "{name}");
    assert!(!name.contains("--"), "{name}");
    assert!(name.len() <= MAX_LEN, "{name}");
}

#[test]
fn the_longest_project_sandbox_name_fits_without_a_cap() {
    let name = sbxm::project::sandbox_name(&"p".repeat(40), "antigravity");
    assert!(name.len() <= MAX_LEN, "{name}");
}

#[test]
fn an_id_without_its_own_hash_gets_a_longer_one() {
    // A template's profile name ends in no hash: the capped name carries 12 hex digits.
    let profile = "p".repeat(60);
    let name = capped("sbxm-template-", &profile, "-claude");
    assert!(name.len() <= MAX_LEN, "{name}");
    let marker = name
        .strip_suffix("-claude")
        .and_then(|n| n.rsplit_once('-'))
        .map(|(_, m)| m.to_owned())
        .unwrap();
    assert_eq!(marker.len(), 12, "{name}");
    assert!(marker.starts_with(&hash(&profile)), "{name}");
    assert_eq!(after_id(&name, "sbxm-template-", &profile), Some("-claude"));
}

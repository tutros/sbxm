//! The running cloud sandboxes of `sbxm status` and `sbxm doctor` (milestone 4 slice 8, decision
//! 259): every sandbox `sbx --cloud ls --json` lists whose name starts with `sbxm-`, with its
//! shape and time left. A cloud that can't be read is one line, never a failure (P17 (a)).
//! The reading half is in `shared::cloud`, which `doctor` uses; the table is here.

use crate::shared::cloud::DASH;
pub(crate) use crate::shared::cloud::instant;
pub use crate::shared::cloud::{Cloud, Left, NEVER, UNREADABLE, read, shape, time_left};
use crate::status::tasks::{display_width, format_duration, pad, truncate};

/// The LEFT cell: `1h05m`, `expiring` or `-`.
fn left_cell(left: Left) -> String {
    match left {
        Left::Secs(secs) => format_duration(secs),
        Left::Expiring => "expiring".to_owned(),
        Left::Unknown => DASH.to_owned(),
        Left::Never => NEVER.to_owned(),
    }
}

const HEADER: [&str; 4] = ["CLOUD SANDBOX", "STATUS", "SHAPE", "LEFT"];

/// The section, after a blank line: a table of sbxm's cloud sandboxes, the one unreadable line,
/// or nothing at all for an empty list. Each line is cut to `width` on a terminal (`None`: shown
/// in full), like the Tasks table.
pub fn render(cloud: &Cloud, now: u64, width: Option<usize>) -> String {
    let lines: Vec<String> = match cloud {
        Cloud::Sandboxes(sandboxes) if sandboxes.is_empty() => return String::new(),
        Cloud::Unreadable(error) => vec![format!("Cloud sandboxes {UNREADABLE}: {error}")],
        Cloud::Sandboxes(sandboxes) => {
            let data: Vec<[String; 4]> = sandboxes
                .iter()
                .map(|s| {
                    [
                        s.name.clone(),
                        s.status.clone(),
                        shape(s),
                        left_cell(time_left(s, now)),
                    ]
                })
                .collect();
            let mut widths = HEADER.map(display_width);
            for row in &data {
                for (width, cell) in widths.iter_mut().zip(row) {
                    *width = (*width).max(display_width(cell));
                }
            }
            std::iter::once(HEADER.map(str::to_owned))
                .chain(data)
                .map(|cells| {
                    let mut line = String::new();
                    for (cell, width) in cells[..3].iter().zip(&widths) {
                        line.push_str(&pad(cell, *width));
                        line.push_str("  ");
                    }
                    line + &cells[3]
                })
                .collect()
        }
    };
    let mut out = String::from("\n");
    for line in lines {
        match width {
            Some(width) => out.push_str(&truncate(&line, width)),
            None => out.push_str(&line),
        }
        out.push('\n');
    }
    out
}

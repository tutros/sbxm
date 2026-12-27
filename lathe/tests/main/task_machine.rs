//! The state machine migration (decisions 173-175, spec section 5, spike
//! `sdlc/spikes/state-table.md`): the transition table in `task::machine` against what the
//! commands that now decide through it (`check_can_gate`, `check_can_review`,
//! `check_can_review_pr`, `check_can_finish`, `check_can_retry_summaries`, `check_can_resume`
//! with and without `--rounds`, `plan_removal`, `Record::advance`) say, for every (state, event)
//! pair. A state carries the recorded PR, whether the recorded process is alive and a `ready`
//! task's stop and budget (issue 513), so the walk covers the recorded-PR rule, the process check,
//! `--rounds` and `--should-fix` too. Any difference would mean the table and a command have drifted apart; the
//! list below is pinned empty, so a new difference fails the test instead of going unnoticed.

use std::collections::BTreeSet;

use lathe::task::finish::{check_can_finish, check_can_retry_summaries, plan_removal};
use lathe::task::machine::{
    Event, STAGES, ShouldFixRound, State, Stop, dead_ends, matching, states, verdict,
};
use lathe::task::pipeline::{check_can_gate, check_can_review, check_can_review_pr};
use lathe::task::record::{
    self, Kind, NewTask, Process, ProcessProbe, Record, ReviewResult, Stopped,
};
use lathe::task::resume::{check_can_resume, check_can_resume_with, check_should_fix};

const T0: u64 = 1_790_000_000;

/// A review with one should-fix finding sized S and no must-fix.
const S_ONE: &str = "Must-fix findings: 0\n\n## Should fix\n\n\
    ### S-1 - a.txt:2 a small slip.\n\n**Where:** a.txt:2\n**Size:** S (one line)\n";

struct Probe(Option<u64>);

impl ProcessProbe for Probe {
    fn start_time(&self, _pid: u32) -> Option<u64> {
        self.0
    }
}

fn record_in(state: &State) -> Record {
    // A spec id isn't `<prefix>-<number>` (record::spec_id's format), so the default naming
    // would build an id `plan_removal` refuses as invalid before it even reads the state.
    let id = match state.kind {
        Kind::Spec => Some("spec-t-abc123"),
        Kind::Fix => Some("fix-7-1234567890ab"),
        Kind::Issue | Kind::Pr => None,
    };
    let mut record = Record::new(
        &NewTask {
            kind: state.kind,
            number: 7,
            repo: "o/r",
            title: "t",
            base: "main",
            branch: "b",
            config_hash: "h",
            id,
        },
        T0,
        Process::new(1234, T0),
    );
    record.stage = state.stage;
    record.status = state.status;
    record.pr = state
        .has_pr
        .then(|| "https://github.com/o/r/pull/9".to_owned());
    // The stop and the budget as the state names them (review M-1): never chosen per event.
    record.fix_rounds = 2;
    (record.stopped, record.round) = match state.stop {
        Stop::Clean => (None, 0),
        Stop::RoundsLeft => (Some(Stopped::RepeatFinding), 1),
        Stop::RoundsUsed => (Some(Stopped::RoundsExhausted), 2),
    };
    match state.should_fix {
        ShouldFixRound::Open => {}
        ShouldFixRound::MustFixLeft => {
            record.review = Some(ReviewResult {
                must_fix: 1,
                ..ReviewResult::default()
            });
        }
        ShouldFixRound::Used => record.should_fix_round = true,
    }
    record
}

/// What the commands say: `true` when the operation is allowed. Each of these now decides through
/// `machine::verdict` itself, so this doubles as a regression check that they stay in step with
/// the table as both change.
fn guard(state: &State, event: Event) -> bool {
    let record = record_in(state);
    // The recorded process started at `T0`: alive when the probe still sees that start time.
    let probe = Probe(state.alive.then_some(T0));
    assert_eq!(State::of(&record, &probe), *state, "{}", key(state, event));
    match event {
        Event::Gates => check_can_gate(&record, &probe).is_ok(),
        Event::Review => match state.kind {
            Kind::Issue | Kind::Spec | Kind::Fix => check_can_review(&record, &probe).is_ok(),
            Kind::Pr => check_can_review_pr(&record, &probe).is_ok(),
        },
        Event::Finish => check_can_finish(&record, &probe).is_ok(),
        Event::FinishSummaries => check_can_retry_summaries(&record, &probe).is_ok(),
        Event::Rm => {
            let base = tempfile::tempdir().unwrap();
            record::write(&record::task_dir(base.path(), &record.id), &record).unwrap();
            plan_removal(base.path(), &record.id, &probe).is_ok()
        }
        Event::Resume => check_can_resume(&record, &probe, None).is_ok(),
        Event::ResumeRounds => check_can_resume(&record, &probe, Some(1)).is_ok(),
        // The command's own checks, `check_should_fix` too, with a review that has one
        // should-fix finding sized S: what the review file holds is not part of a state.
        Event::ResumeShouldFix => {
            let meta = tempfile::tempdir().unwrap();
            std::fs::write(meta.path().join("review.md"), S_ONE).unwrap();
            check_can_resume_with(&record, &probe, Some(1), true).is_ok()
                && check_should_fix(&record, meta.path(), Some(1)).is_ok()
        }
        Event::Advance(to) => {
            let mut record = record;
            record.advance(to, T0 + 1, Process::new(1234, T0)).is_ok()
        }
    }
}

fn events() -> Vec<Event> {
    let mut all = vec![
        Event::Gates,
        Event::Review,
        Event::Finish,
        Event::FinishSummaries,
        Event::Rm,
        Event::Resume,
        Event::ResumeRounds,
        Event::ResumeShouldFix,
    ];
    all.extend(STAGES.iter().map(|&stage| Event::Advance(stage)));
    all
}

fn key(state: &State, event: Event) -> String {
    format!(
        "{:?} {:?}/{:?}{}{}{} {:?} {:?} {:?}",
        state.kind,
        state.stage,
        state.status,
        if state.interrupted {
            "+interrupted"
        } else {
            ""
        },
        if state.alive && state.status != record::Status::Running {
            "+alive"
        } else {
            ""
        },
        if state.has_pr { "+pr" } else { "" },
        state.stop,
        state.should_fix,
        event
    )
}

/// `task gates` takes only `--issue`, so a PR task is never asked.
fn is_asked(state: &State, event: Event) -> bool {
    !(state.kind == Kind::Pr && event == Event::Gates)
}

/// The differences between the table and the guards, as `<key>: table says X, guard says Y`.
fn differences() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for kind in [Kind::Issue, Kind::Pr, Kind::Spec, Kind::Fix] {
        for state in states(kind) {
            for event in events() {
                if !is_asked(&state, event) {
                    continue;
                }
                let (table, code) = (verdict(&state, event), guard(&state, event));
                if table != code {
                    found.insert(format!(
                        "{}: table {}, guard {}",
                        key(&state, event),
                        if table { "allows" } else { "refuses" },
                        if code { "allows" } else { "refuses" },
                    ));
                }
            }
        }
    }
    found
}

#[test]
fn the_table_and_the_guards_agree_except_for_the_listed_differences() {
    let found = differences();
    let expected: BTreeSet<String> = EXPECTED.iter().map(|s| (*s).to_owned()).collect();
    let new: Vec<_> = found.difference(&expected).collect();
    let gone: Vec<_> = expected.difference(&found).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "new differences:\n{}\n\nlisted but no longer different:\n{}",
        new.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        gone.iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// The table and `Record::advance` (and, below, every other guard) now agree everywhere: `advance`
/// respects the task kind, so findings F1 and F2 of `sdlc/spikes/state-table.md` are closed. An
/// empty list here means exactly that; a future difference fails the build instead of silently
/// reappearing.
const EXPECTED: &[&str] = &[];

/// The rows are checked top to bottom and the first match wins (spec section 5.2); that is only
/// meaningful if at most one row ever matches a given (state, event) pair to begin with, so there
/// is no hidden ambiguity for a row's destination and action to resolve.
#[test]
fn every_state_event_pair_matches_at_most_one_row() {
    for kind in [Kind::Issue, Kind::Pr, Kind::Spec, Kind::Fix] {
        for state in states(kind) {
            for event in events() {
                let rows = matching(&state, event);
                assert!(
                    rows.len() <= 1,
                    "{} matches {} rows",
                    key(&state, event),
                    rows.len()
                );
            }
        }
    }
}

fn names(kind: Kind) -> Vec<String> {
    dead_ends(kind)
        .iter()
        .map(|s| {
            format!(
                "{:?}/{:?}{}",
                s.stage,
                s.status,
                if s.interrupted { "+interrupted" } else { "" }
            )
        })
        .collect()
}

/// The gaps T3-T6 and T9 of the spec fall out of the table: the states a task can be left in (not
/// finished, not in flight) from which no command moves it on, only `rm`. `Prepared/Failed` is one
/// the spec did not list (finding F4). `task resume` (issue 118) closed them row by row for a task
/// with a worker, so an issue or spec task has none left. A PR task has no worker and `resume` is
/// refused for it (spec section 5.2); since issue 379 (decision 282) `review --pr` itself moves it
/// on from the four states it used to be stuck in (`prepared/failed`, interrupted gates or review,
/// a completed review never recorded as `ready`), so it has none left either. Its `ready` is not
/// one: since issue 195, `review --pr` reviews a `ready` PR task again in place (decision 190).
#[test]
fn the_dead_ends_are_the_gaps_the_spec_lists() {
    assert!(names(Kind::Issue).is_empty(), "{:?}", names(Kind::Issue));
    assert!(names(Kind::Pr).is_empty(), "{:?}", names(Kind::Pr));
    // A spec task runs the same stages as an issue task (issue 142), and since issue 143 its
    // `ready` moves on through `finish` and the `[finish] sink`, so it has the same dead ends.
    assert!(names(Kind::Spec).is_empty(), "{:?}", names(Kind::Spec));
    // A fix task of a PR (issue 313) runs the stages of an issue task too.
    assert!(names(Kind::Fix).is_empty(), "{:?}", names(Kind::Fix));
}

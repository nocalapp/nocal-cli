//! Runs every case in `cases/` against `NOCAL_BIN`.
//!
//! - `NOCAL_BIN="node dist/index.js" cargo test -p nocal-contract`
//! - `CASE=<text>` runs only the cases whose id contains the text.
//! - `RECORD=1` writes the binary's output into each case's `expect`.

use nocal_contract::case::{Case, load_all};
use nocal_contract::run::{compare, run_case};
use nocal_contract::{cases_dir, nocal_bin, recording};
use serde_json::Value;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn contract_cases() {
    let Some(bin) = nocal_bin() else {
        eprintln!("NOCAL_BIN is not set: skipping the contract cases.");
        return;
    };
    let filter = std::env::var("CASE").unwrap_or_default();
    let record = recording();
    let mut files = load_all(&cases_dir());

    // (file index, case index, case id)
    let mut jobs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (fi, file) in files.iter().enumerate() {
        for (ci, case) in file.cases().iter().enumerate() {
            let id = format!("{}/{}", file.stem(), Case(case).name());
            assert!(seen.insert(id.clone()), "duplicate case id: {id}");
            if id.contains(&filter) {
                jobs.push((fi, ci, id));
            }
        }
    }
    assert!(!jobs.is_empty(), "no cases match CASE={filter}");

    let results: Mutex<Vec<(usize, usize, String, Value)>> = Mutex::new(Vec::new());
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some((fi, ci, id)) = jobs.get(i) else {
                        break;
                    };
                    let case = &files[*fi].cases()[*ci];
                    let actual = run_case(&bin, &Case(case));
                    results
                        .lock()
                        .expect("results")
                        .push((*fi, *ci, id.clone(), actual));
                }
            });
        }
    });
    let mut results = results.into_inner().expect("results");
    results.sort_by(|a, b| a.2.cmp(&b.2));

    if record {
        for (fi, ci, _, actual) in &results {
            // Keep an expect that still passes, so hand-written
            // `{{ANY}}` wildcards survive a new recording.
            let keep = Case(&files[*fi].cases()[*ci])
                .expect()
                .is_some_and(|e| compare(e, actual).is_empty());
            if !keep {
                files[*fi].set_expect(*ci, actual.clone());
            }
        }
        let touched: std::collections::BTreeSet<usize> = results.iter().map(|r| r.0).collect();
        for fi in touched {
            files[fi].save();
        }
        eprintln!("Recorded {} cases.", results.len());
        return;
    }

    let mut failures = Vec::new();
    for (fi, ci, id, actual) in &results {
        let case = &files[*fi].cases()[*ci];
        match Case(case).expect() {
            None => failures.push(format!("{id}: no expect (run with RECORD=1)")),
            Some(expect) => {
                let problems = compare(expect, actual);
                if !problems.is_empty() {
                    failures.push(format!("{id}:\n{}", problems.join("\n")));
                }
            }
        }
    }
    eprintln!("{} cases run, {} failed.", results.len(), failures.len());
    assert!(failures.is_empty(), "\n{}\n", failures.join("\n\n"));
}

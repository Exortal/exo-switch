//! Optional offline benchmark. Both inputs must be local. A holdout label is
//! a reference for comparing scorers, never an assertion about a live endpoint.
use super::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};

#[derive(Deserialize)]
struct Row {
    test_set_id: String,
    model: String,
    group_id: String,
    challenge_id: String,
    attempt: u32,
    #[serde(flatten)]
    output: Output,
}

#[test]
#[ignore = "requires EXO_DUBIAS_DATA and EXO_DUBIAS_HOLDOUT local files"]
fn replay_dubias_holdout() {
    let dir = std::fs::canonicalize(std::env::var_os("EXO_DUBIAS_DATA").unwrap()).unwrap();
    assert!(dir.is_dir());
    let bank: Value =
        serde_json::from_slice(&std::fs::read(dir.join("unified_bank.json")).unwrap()).unwrap();
    let ids: Vec<_> = bank["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    let shared = |id: &str| {
        !ids.iter().any(|m| plain(m) == "gpt-6-1-sol")
            && matches!(plain(id).as_str(), "gpt-6-1-sol" | "gpt-6-astra")
    };
    let separate: Vec<_> = ids.iter().copied().filter(|m| !shared(m)).collect();
    let detector = Detector::load(&LoadOptions {
        sources: vec![dir.to_str().unwrap().to_owned()],
        ..Default::default()
    })
    .unwrap();
    let file = std::fs::File::open(std::env::var_os("EXO_DUBIAS_HOLDOUT").unwrap()).unwrap();
    let mut groups = BTreeMap::new();
    for line in BufReader::new(file).lines() {
        let value: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if value["purpose"] != "holdout" || value["status"] != "accepted" {
            continue;
        }
        let row: Row = serde_json::from_value(value).unwrap();
        let group = groups
            .entry((row.test_set_id, row.model, row.group_id))
            .or_insert_with(BTreeMap::new);
        // An accepted retry is not another vote. Choose by attempt number,
        // independent of the order in which requests finished.
        group
            .entry(row.challenge_id)
            .and_modify(|(attempt, output): &mut (u32, Output)| {
                if row.attempt < *attempt {
                    *attempt = row.attempt;
                    *output = row.output.clone();
                }
            })
            .or_insert((row.attempt, row.output));
    }
    let mut votes = BTreeMap::new();
    let mut skipped = 0;
    let mut top_one = 0;
    let mut listed = 0;
    let mut swapped = BTreeMap::new();
    let mut outside_bank = BTreeMap::new();
    for ((_, model, _), group) in groups {
        if group.len() != PROMPTS {
            skipped += 1;
            continue;
        }
        let outputs: Vec<_> = group.into_values().map(|(_, item)| item).collect();
        let analysis = detector.analyze(&outputs, true).unwrap();
        let mut record = Record {
            model,
            kind: "paste".into(),
            planned_rounds: 1,
            ..Default::default()
        };
        for output in &outputs {
            let mut sample = SampleInfo {
                expected: output.expected_count,
                ..Default::default()
            };
            sample.read_numbers(&output.text);
            record.samples.push(sample);
        }
        let round = Round::ranked(&record.model, &mut record.samples, &analysis, SURE);
        record.rounds.push(round);
        summarize(&mut record, &[]);
        if !shared(&record.model) {
            let truth = find_id(ids.iter().copied(), &record.model);
            if let Some(id) = truth {
                listed += 1;
                top_one += usize::from(analysis.prediction == id);
                if record.verdict == "fake" {
                    println!("Label {id} differs from prediction {}", analysis.prediction);
                }
            }
            // Reuse the ranking, never resample or treat alternative labels
            // as independent requests. Keep out-of-bank controls separate.
            let counts = if truth.is_some() {
                &mut swapped
            } else {
                &mut outside_bank
            };
            for &claim in &separate {
                if Some(claim) == truth {
                    continue;
                }
                let vote = if record.samples.iter().any(|s| s.repeated) {
                    "unsure".to_owned()
                } else {
                    Round::ranked(claim, &mut record.samples, &analysis, SURE).verdict
                };
                *counts.entry(vote).or_insert(0usize) += 1;
            }
        }
        *votes.entry(record.verdict).or_insert(0usize) += 1;
    }
    println!("Bank {}. First-ranked matches {top_one}/{listed} among separately ranked labels. Votes {votes:?}. Skipped {skipped} incomplete groups.", detector.built_at());
    assert!(listed > 0, "no complete groups with a known reference");
    println!(
        "Alternative claims on known labels {swapped:?}. On unlisted labels {outside_bank:?}."
    );
}

//! A round is one independent ranking, regardless of transport retries. Keep
//! endpoint claims separate from the reference probabilities for that round.
use super::*;
use crate::probe::answer::matches_id;
use crate::updater::sha256_hex;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct Round {
    pub(super) verdict: String,
    pub(super) note: String,
    percent: Option<f64>,
    reference: Option<String>,
    top: Vec<Candidate>,
}

impl SampleInfo {
    pub(super) fn read_numbers(&mut self, text: &str) {
        let mut numbers = lmfpd::parse_numbers(text);
        self.count = numbers.len();
        // Compare before cutting to the requested length. Each prompt in a
        // round asks for a different length, even when a relay repeats a reply.
        if numbers.len() >= 80 {
            let bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
            self.sequence_hash = sha256_hex(&bytes);
        }
        numbers.truncate(self.expected as usize);
        self.numbers = numbers;
    }
}

impl Round {
    pub(super) fn failed(note: String) -> Self {
        Self {
            verdict: "failed".into(),
            note,
            ..Default::default()
        }
    }

    pub(super) fn ranked(
        model: &str,
        samples: &mut [SampleInfo],
        analysis: &Analysis,
        cutoff: f64,
    ) -> Self {
        for (sample, diagnostic) in samples.iter_mut().zip(&analysis.diagnostics) {
            sample.accepted = Some(diagnostic.accepted);
            sample.minimum = diagnostic.minimum_numbers;
            sample.out_of_range = diagnostic.raw_out_of_range_count;
        }
        let mut all: Vec<Candidate> = analysis
            .results
            .iter()
            .map(|c| Candidate {
                id: c.model.clone(),
                name: c.display_name.clone(),
                family: c.family_name.clone(),
                p: c.probability,
            })
            .collect();
        let j = judge(
            model,
            analysis.decision,
            &all,
            analysis.used_outputs,
            samples.len(),
            cutoff,
        );
        let reference = find_id(all.iter().map(|c| c.id.as_str()), model).map(String::from);
        // Keep the best five, plus the claim when it ranks further down.
        if let Some(claim) = all
            .iter()
            .skip(5)
            .find(|c| Some(&c.id) == reference.as_ref())
            .cloned()
        {
            all.truncate(5);
            all.push(claim);
        } else {
            all.truncate(5);
        }
        Self {
            verdict: j.verdict.into(),
            note: j.note,
            percent: j.percent,
            reference,
            top: all,
        }
    }
}

/// Recheck all current rounds together so a duplicate in the last round
/// also disqualifies the first one. Never rewrite a saved historical report.
fn mark_repeats(r: &mut Record, history: &[Record]) {
    let mut seen = HashMap::new();
    let mut repeated = HashSet::new();
    let earlier = history
        .iter()
        .filter(|old| {
            r.kind == "verify"
                && old.kind == "verify"
                && old.pid == r.pid
                && old.model == r.model
                && r.endpoint_hash == old.endpoint_hash
        })
        .flat_map(|old| &old.samples);
    for sample in earlier
        .chain(&r.samples)
        .filter(|s| !s.sequence_hash.is_empty())
    {
        if let Some(previous) = seen.insert(&sample.sequence_hash, &sample.prompt_hash) {
            if sample.prompt_hash.is_empty() || previous != &sample.prompt_hash {
                repeated.insert(sample.sequence_hash.clone());
            }
        }
    }
    for (samples, round) in r.samples.chunks_mut(PROMPTS).zip(&mut r.rounds) {
        for s in samples.iter_mut() {
            s.repeated = repeated.contains(&s.sequence_hash);
        }
        if samples.iter().any(|s| s.repeated) {
            *round = Round {
                verdict: "unsure".into(),
                note: "Repeated number sequence. This round cannot count as independent evidence."
                    .into(),
                ..Default::default()
            };
        }
    }
}

pub(super) fn summarize(r: &mut Record, history: &[Record]) {
    mark_repeats(r, history);
    let mut ids = Reply::default();
    for sample in r.samples.iter().filter(|s| s.state != "failed") {
        ids.observe_id(&sample.reported);
    }
    let conflict = ids.problem.is_some();
    if !conflict {
        r.reported = ids.reported;
    }
    if r.planned_rounds == 1 {
        let round = &r.rounds[0];
        r.verdict.clone_from(&round.verdict);
        r.note.clone_from(&round.note);
        r.percent = round.percent;
        r.top.clone_from(&round.top);
        r.reference.clone_from(&round.reference);
    } else {
        let count = |v: &str| r.rounds.iter().filter(|round| round.verdict == v).count();
        let matches = count("real");
        let differs = count("fake");
        let unresolved = r.planned_rounds - matches - differs;
        let alternatives: HashSet<_> = r
            .rounds
            .iter()
            .filter(|round| round.verdict == "fake")
            .filter_map(|round| round.top.first().map(|c| &c.id))
            .collect();
        let agreed = |n: usize| {
            n * 100 >= r.planned_rounds * usize::from(r.audit.unwrap_or_default().agreement)
        };
        r.verdict = if (matches > 0 && differs > 0) || alternatives.len() > 1 {
            "mixed"
        } else if agreed(matches) {
            "real"
        } else if agreed(differs) {
            "fake"
        } else if agreed(count("shared")) {
            "shared"
        } else if agreed(count("unlisted")) {
            "unlisted"
        } else if count("failed") == r.rounds.len() {
            "failed"
        } else {
            "unsure"
        }
        .into();
        r.note = format!("{} rounds planned. {matches} consistent, {differs} different, {unresolved} unresolved.", r.planned_rounds);
        if r.rounds.len() < r.planned_rounds {
            r.note.push_str(" Stopped after a failed round.");
        }
        if r.samples.iter().any(|s| s.repeated) {
            r.note.push_str(" Repeated answers were excluded.");
        }
    }
    if conflict {
        r.reported.clear();
        r.verdict = "mixed".into();
        r.percent = None;
        r.note
            .push_str(" The endpoint reported different model IDs across answers.");
    } else if !r.reported.is_empty() && !matches_id(&r.model, &r.reported) && r.verdict == "real" {
        r.verdict = "mixed".into();
        r.percent = None;
        r.note
            .push_str(" The endpoint reported a different model ID.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(votes: &[&str]) -> Record {
        Record {
            kind: "verify".into(),
            pid: "fixture".into(),
            model: "m".into(),
            planned_rounds: votes.len(),
            samples: (0..votes.len() * PROMPTS)
                .map(|i| SampleInfo {
                    reported: "m".into(),
                    expected: 300 + i as u64,
                    prompt_hash: i.to_string(),
                    ..Default::default()
                })
                .collect(),
            rounds: votes
                .iter()
                .map(|&vote| Round {
                    verdict: vote.into(),
                    percent: Some(0.99),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn opt_in_cutoff_and_agreement_do_not_override_conflicts() {
        let all = [Candidate {
            id: "m".into(),
            p: Some(0.84),
            ..Default::default()
        }];
        assert_eq!(
            judge("m", Decision::Scored, &all, 3, 3, 0.85).verdict,
            "unsure"
        );
        assert_eq!(
            judge("m", Decision::Scored, &all, 3, 3, 0.84).verdict,
            "real"
        );
        let mut r = run(&["real", "real", "unsure"]);
        r.audit = Some(AuditPlan {
            agreement: 67,
            ..Default::default()
        });
        summarize(&mut r, &[]);
        assert_eq!(r.verdict, "unsure");
        r.audit.as_mut().unwrap().agreement = 66;
        summarize(&mut r, &[]);
        assert_eq!(r.verdict, "real");
        r.rounds[2].verdict = "fake".into();
        summarize(&mut r, &[]);
        assert_eq!(r.verdict, "mixed");
        let mut plan = AuditPlan {
            extend_to: 5,
            trigger: 34,
            ..Default::default()
        };
        assert!(!plan.extend(&r.rounds));
        plan.trigger = 33;
        assert!(plan.extend(&r.rounds));
        assert!(!plan.extend(&run(&["fake", "failed"]).rounds));
        assert!(!plan.extend(&run(&["unsure", "shared"]).rounds));
        assert!(plan.extend(&run(&["unsure", "fake", "real"]).rounds));
        assert!(!plan.extend(&run(&["fake"; 5]).rounds));
    }

    #[test]
    fn count_independent_rounds_without_averaging_probabilities() {
        for (votes, expected) in [
            (["real", "real", "fake"], "mixed"),
            (["real", "real", "failed"], "real"),
            (["fake", "unsure", "failed"], "unsure"),
            (["shared", "unsure", "shared"], "shared"),
            (["fake", "fake", "unsure"], "fake"),
            (["unlisted", "unlisted", "unlisted"], "unlisted"),
        ] {
            let mut r = run(&votes);
            summarize(&mut r, &[]);
            assert_eq!(r.verdict, expected);
            assert_eq!(r.percent, None);
        }
        let mut stopped = run(&["real", "failed"]);
        stopped.planned_rounds = 5;
        summarize(&mut stopped, &[]);
        assert_eq!(stopped.verdict, "unsure");
        assert!(stopped.note.contains("Stopped"));
    }

    #[test]
    fn conflicting_metadata_is_visible_without_creating_a_mismatch_vote() {
        let mut r = run(&["real"]);
        r.samples[1].reported = "m-mini".into();
        summarize(&mut r, &[]);
        assert_eq!(r.verdict, "mixed");
        assert!(r.reported.is_empty());
        assert_eq!(r.rounds[0].verdict, "real");
        assert!(r.percent.is_none());
        let mut other = run(&["real"]);
        for s in &mut other.samples {
            s.reported = "other".into();
        }
        summarize(&mut other, &[]);
        assert_eq!(other.verdict, "mixed");
        assert_eq!(other.reported, "other");
    }

    #[test]
    fn repeated_sequences_are_detected_before_capping_and_across_runs() {
        let seq = (1..=340)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let mut r = run(&["real", "real", "real"]);
        r.samples[0].read_numbers(&seq);
        r.samples[8].read_numbers(&seq.replace(", ", "\n"));
        assert_ne!(r.samples[0].numbers.len(), r.samples[8].numbers.len());
        summarize(&mut r, &[]);
        assert_eq!(r.verdict, "unsure");
        assert!(r.samples[0].repeated && r.samples[8].repeated);
        let mut prior = run(&["real"]);
        prior.samples[1].read_numbers(&seq);
        let mut again = run(&["real"]);
        again.samples[0].read_numbers(&seq);
        let mut other = again.clone();
        other.pid = "different".into();
        let history = [prior];
        summarize(&mut again, &history);
        summarize(&mut other, &history);
        assert_eq!(again.verdict, "unsure");
        assert_eq!(other.verdict, "real");
        assert!(!history[0].samples[1].repeated);
        let mut paste = run(&["real"]);
        paste.kind = "paste".into();
        for s in &mut paste.samples {
            s.prompt_hash.clear();
            s.read_numbers(&seq);
        }
        summarize(&mut paste, &[]);
        assert_eq!(paste.verdict, "unsure");
        assert!(paste.percent.is_none());
    }

    #[test]
    fn separate_shared_missing_and_low_confidence_references() {
        let candidate = |id: &str, p| Candidate {
            id: id.into(),
            p,
            ..Default::default()
        };
        let c = candidate("gpt-6-astra", Some(0.99));
        let verdict =
            |claim, all: &[Candidate]| judge(claim, Decision::Scored, all, 3, 3, SURE).verdict;
        for claim in ["openai/gpt-6-astra", "gpt-6.1-sol", "gpt-6-1-sol-high"] {
            assert_eq!(verdict(claim, std::slice::from_ref(&c)), "shared");
        }
        assert_eq!(
            verdict("gpt-6-astra", &[c, candidate("gpt-6.1-sol", Some(0.01))]),
            "real"
        );
        let newer = candidate("gpt-6.2-sol", Some(0.99));
        assert_eq!(verdict("gpt-6.2-sol", std::slice::from_ref(&newer)), "real");
        assert_eq!(verdict("gpt-6.2-sol-mini", &[newer]), "unlisted");
        for p in [None, Some(0.89)] {
            assert_eq!(verdict("m", &[candidate("m", p)]), "unsure");
        }
        assert_eq!(
            verdict(
                "m-0731",
                &[candidate("m", Some(0.99)), candidate("m-0731", Some(0.01))]
            ),
            "unsure"
        );
        assert_eq!(find_id(["m-1231", "m-0731"].into_iter(), "m"), None);
    }
}

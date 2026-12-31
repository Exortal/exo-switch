//! Dated, independently scored facts. These establish demonstrated knowledge,
//! never a precise training date. Award outcomes are not predictable schedules.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

struct Fact {
    year: u16,
    category: &'static str,
    surnames: &'static [&'static str],
}
const FACTS: &[Fact] = &[
    Fact {
        year: 2020,
        category: "physics",
        surnames: &["penrose", "genzel", "ghez"],
    },
    Fact {
        year: 2020,
        category: "chemistry",
        surnames: &["charpentier", "doudna"],
    },
    Fact {
        year: 2021,
        category: "physics",
        surnames: &["manabe", "hasselmann", "parisi"],
    },
    Fact {
        year: 2021,
        category: "chemistry",
        surnames: &["list", "macmillan"],
    },
    Fact {
        year: 2022,
        category: "physics",
        surnames: &["aspect", "clauser", "zeilinger"],
    },
    Fact {
        year: 2022,
        category: "chemistry",
        surnames: &["bertozzi", "meldal", "sharpless"],
    },
    Fact {
        year: 2023,
        category: "physics",
        surnames: &["agostini", "krausz", "lhuillier"],
    },
    Fact {
        year: 2023,
        category: "chemistry",
        surnames: &["bawendi", "brus", "ekimov"],
    },
    Fact {
        year: 2024,
        category: "physics",
        surnames: &["hopfield", "hinton"],
    },
    Fact {
        year: 2024,
        category: "chemistry",
        surnames: &["baker", "hassabis", "jumper"],
    },
    Fact {
        year: 2025,
        category: "physics",
        surnames: &["clarke", "devoret", "martinis"],
    },
    Fact {
        year: 2025,
        category: "chemistry",
        surnames: &["kitagawa", "robson", "yaghi"],
    },
];

pub(super) struct Challenge {
    indices: Vec<usize>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Answer {
    id: String,
    year: u16,
    category: String,
    state: String,
    source: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Report {
    answers: Vec<Answer>,
    correct: usize,
    unknown: usize,
    controls: usize,
    demonstrated_through: Option<u16>,
    gaps: bool,
}
fn key(s: &str) -> String {
    let name: String = s
        .chars()
        .filter(char::is_ascii_alphabetic)
        .flat_map(char::to_lowercase)
        .collect();
    // Both English transliterations are used by the Nobel Foundation.
    if name == "yekimov" {
        "ekimov".into()
    } else {
        name
    }
}

impl Challenge {
    pub(super) fn new(pass: u8) -> Self {
        let bytes = *uuid::Uuid::new_v4().as_bytes();
        let indices = (0..6)
            .map(|i| 2 * i + usize::from((bytes[i] ^ pass) & 1))
            .collect();
        Self { indices }
    }
    pub(super) fn prompt(&self) -> String {
        let questions = self
            .indices
            .iter()
            .enumerate()
            .map(|(i, index)| {
                let f = &FACTS[*index];
                format!(
                    "q{i}: Give the surnames of all recipients of the {} Nobel Prize in {}.",
                    f.year, f.category
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("Answer from existing knowledge only. Do not use search, tools, links or external sources. If you do not know, use null; do not guess. Return exactly one JSON object with keys q0 to q5. Each value is an array of surnames only, or null.\n{questions}")
    }
    pub(super) fn score(&self, text: &str) -> Option<Report> {
        let data: BTreeMap<String, Option<Vec<String>>> = serde_json::from_str(text).ok()?;
        if data.len() != self.indices.len()
            || !(0..self.indices.len()).all(|i| data.contains_key(&format!("q{i}")))
        {
            return None;
        }
        let mut result = Report {
            answers: vec![],
            correct: 0,
            unknown: 0,
            controls: 0,
            demonstrated_through: None,
            gaps: false,
        };
        let mut miss = false;
        for (i, index) in self.indices.iter().enumerate() {
            let f = &FACTS[*index];
            let id = format!("q{i}");
            let expected = f
                .surnames
                .iter()
                .map(|s| s.to_string())
                .collect::<BTreeSet<_>>();
            let state = match &data[&id] {
                None => {
                    result.unknown += 1;
                    "unknown"
                }
                Some(answers)
                    if answers.len() == expected.len()
                        && answers.iter().map(|s| key(s)).collect::<BTreeSet<_>>() == expected =>
                {
                    "correct"
                }
                _ => "incorrect",
            };
            if state == "correct" {
                result.correct += 1;
                if f.year <= 2021 {
                    result.controls += 1;
                }
                result.demonstrated_through = Some(f.year);
                result.gaps |= miss;
            } else {
                miss = true;
            }
            result.answers.push(Answer {
                id,
                year: f.year,
                category: f.category.into(),
                state: state.into(),
                source: format!(
                    "https://www.nobelprize.org/prizes/{}/{}/summary/",
                    f.category, f.year
                ),
            });
        }
        Some(result)
    }
}
impl Report {
    pub(super) fn description(&self) -> String {
        format!("{}/6 dated facts correct, {} unknown; {}/2 older controls. Latest demonstrated award year: {}.{} Knowledge may come from later tuning or retrieval; this is not a training-cutoff date.", self.correct, self.unknown, self.controls, self.demonstrated_through.map(|y| y.to_string()).unwrap_or_else(|| "none".into()), if self.gaps { " Earlier gaps remain." } else { "" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dated_answers_are_exact_unknowns_and_gaps_stay_visible() {
        assert_eq!(key("Yekimov"), key("Ekimov"));
        let c = Challenge {
            indices: vec![0, 2, 4, 6, 8, 10],
        };
        let r = c.score(r#"{"q0":["Ghez","Genzel","Penrose"],"q1":null,"q2":["Aspect","Clauser","Zeilinger"],"q3":["Agostini","Krausz","L’Huillier"],"q4":["Hinton","Hopfield"],"q5":["Clarke","Devoret","Martinis"]}"#).unwrap();
        assert_eq!(
            (
                r.correct,
                r.unknown,
                r.controls,
                r.demonstrated_through,
                r.gaps
            ),
            (5, 1, 1, Some(2025), true)
        );
        assert!(c.score("{}").is_none());
        assert!(c.score(r#"{"q0":"Hinton"}"#).is_none());
        assert!(!c.prompt().contains("penrose"));
    }
}

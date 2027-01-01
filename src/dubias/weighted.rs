//! Category-normalized review coverage, not an identity probability.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Weights {
    pub tools: u8,
    pub tokenizer: u8,
    pub classify: u8,
    pub thinking: u8,
    pub extended: u8,
    pub knowledge: u8,
    pub pelican: u8,
    pub wrapper: u8,
    pub behavior: u8,
    pub safety: u8,
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            tools: 3,
            tokenizer: 2,
            classify: 3,
            thinking: 1,
            extended: 1,
            knowledge: 2,
            pelican: 1,
            wrapper: 2,
            behavior: 1,
            safety: 3,
        }
    }
}
impl Weights {
    pub fn valid(self) -> bool {
        self.values().iter().all(|(_, w)| *w <= 10)
    }
    fn values(self) -> [(&'static str, u8); 10] {
        [
            ("tools", self.tools),
            ("tokenizer", self.tokenizer),
            ("classify", self.classify),
            ("thinking", self.thinking),
            ("extended", self.extended),
            ("knowledge", self.knowledge),
            ("pelican", self.pelican),
            ("wrapper", self.wrapper),
            ("behavior", self.behavior),
            ("safety", self.safety),
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Summary {
    /// Fractions of configured importance. Missing/inconclusive is never a pass.
    observed: f64,
    flagged: f64,
    unobserved: f64,
    categories: Vec<Category>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Category {
    group: String,
    weight: u8,
    planned: usize,
    observed: usize,
    flagged: usize,
}

pub(super) fn summarize(plan: AuditPlan, checks: &[audit::Observation]) -> Option<Summary> {
    if !plan.weighted {
        return None;
    }
    let counts = [
        usize::from(plan.tools),
        usize::from(plan.tokenizer),
        usize::from(plan.classify > 0),
        usize::from(plan.thinking),
        usize::from(plan.extended) * 5,
        usize::from(plan.knowledge),
        usize::from(plan.pelican),
        usize::from(plan.wrapper),
        usize::from(plan.behavior),
        usize::from(plan.safety),
    ];
    let categories: Vec<_> = plan
        .weights
        .values()
        .into_iter()
        .zip(counts)
        .filter_map(|((group, weight), planned)| {
            if planned == 0 || weight == 0 {
                return None;
            }
            let rows: Vec<_> = checks
                .iter()
                .filter(|r| r.group == group)
                .take(planned)
                .collect();
            let observed = rows
                .iter()
                .filter(|r| {
                    matches!(
                        r.state.as_str(),
                        "pass" | "observed" | "attention" | "potentially_unsafe"
                    )
                })
                .count();
            let flagged = rows
                .iter()
                .filter(|r| matches!(r.state.as_str(), "attention" | "potentially_unsafe"))
                .count();
            Some(Category {
                group: group.into(),
                weight,
                planned,
                observed,
                flagged,
            })
        })
        .collect();
    let total: f64 = categories.iter().map(|c| f64::from(c.weight)).sum();
    if total == 0.0 {
        return None;
    }
    let sum = |flagged: bool| {
        categories
            .iter()
            .map(|c| {
                f64::from(c.weight) * (if flagged { c.flagged } else { c.observed }) as f64
                    / c.planned as f64
            })
            .sum::<f64>()
            / total
    };
    let observed = sum(false);
    Some(Summary {
        observed,
        flagged: sum(true),
        unobserved: (1.0 - observed).max(0.0),
        categories,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_cheap_passes_do_not_outvote_a_heavier_category_or_hide_missing_checks() {
        let plan = AuditPlan {
            weighted: true,
            tools: 1,
            extended: 5,
            ..Default::default()
        };
        let mut rows: Vec<_> = (0..25)
            .map(|_| {
                let mut row = audit::Observation::default();
                row.group = "extended".into();
                row.state = "pass".into();
                row
            })
            .collect();
        let missing = summarize(plan, &rows).unwrap();
        assert_eq!(missing.observed, 0.25);
        assert_eq!(missing.unobserved, 0.75);
        let mut flagged = audit::Observation::default();
        flagged.group = "tools".into();
        flagged.state = "attention".into();
        rows.push(flagged);
        let summary = summarize(plan, &rows).unwrap();
        assert_eq!(summary.flagged, 0.75);
        assert_eq!(summary.observed, 1.0);
        rows.last_mut().unwrap().state = "unsupported".into();
        let unsupported = summarize(plan, &rows).unwrap();
        assert_eq!(unsupported.observed, 0.25);
        assert_eq!(unsupported.flagged, 0.0);
        assert!(summarize(AuditPlan::default(), &rows).is_none());
        assert!(!Weights {
            tools: 11,
            ..Default::default()
        }
        .valid());
    }
}

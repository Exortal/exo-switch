//! Switches many things in many apps with one click. What an app can't take is left
//! alone and named in the answer.

use super::{app_name, is_installed, servers, skills, texts, Shown, Store, APPS};
use crate::app_settings::{self, Draft};
use serde::Deserialize;
use std::collections::BTreeMap;

const MOST: usize = 20_000;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum What {
    Servers,
    Texts,
    Skills,
}

fn summary(done: usize, on: bool, problems: &[String]) -> Result<String, String> {
    let word = if on { "on" } else { "off" };
    match (done, problems) {
        (0, [first, ..]) => Err(first.clone()),
        (_, []) => Ok(format!("Switched {done} {word}")),
        (_, [first, ..]) => Ok(format!(
            "Switched {done} {word}. {} left alone: {first}",
            problems.len()
        )),
    }
}

/// One change, so one undo step takes all of it back.
fn in_files(what: What, pairs: &[(String, String)], on: bool) -> Result<String, String> {
    app_settings::change(app_settings::SHARED, |draft: &mut Draft| {
        let mut problems = Vec::new();
        for (id, app) in pairs {
            if let What::Texts = what {
                texts::toggle(draft, id, app, on)?;
            } else if let Err(problem) = servers::fits(draft, id, app, on)? {
                problems.push(problem);
            } else {
                servers::toggle(draft, id, app, on)?;
            }
        }
        summary(pairs.len() - problems.len(), on, &problems)
    })
}

fn in_folders(pairs: &[(String, String)], on: bool) -> Result<String, String> {
    let mut apps: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (name, app) in pairs {
        apps.entry(app).or_default().push(name.clone());
    }
    let mut problems = Vec::new();
    for (app, names) in apps {
        problems.extend(
            skills::set_each(&names, app, on)?
                .into_iter()
                .filter_map(Result::err),
        );
    }
    summary(pairs.len() - problems.len(), on, &problems)
}

/// What is switched on in Exo but isn't like that in the app: (what, id, app). Files
/// that can't be read are added to `problems`.
fn astray(
    draft: &mut Draft,
    problems: &mut Vec<String>,
) -> Result<Vec<(What, String, String)>, String> {
    let store = Store::load(draft)?;
    let mut out = Vec::new();
    for (app, name) in APPS.iter().filter(|(app, _)| is_installed(app)) {
        let on = |apps: &[String]| apps.iter().any(|a| a == app);
        let mut wrong = |state: Shown| {
            let problem = format!("Exo can't read {name}'s file.");
            if state == Shown::Unknown && !problems.contains(&problem) {
                problems.push(problem);
            }
            matches!(state, Shown::Missing | Shown::Changed)
        };
        for server in store.servers.iter().filter(|s| on(&s.apps)) {
            if wrong(super::native::shown(
                draft,
                app,
                &server.name,
                &server.spec,
                true,
            )) {
                out.push((What::Servers, server.name.clone(), app.to_string()));
            }
        }
        if let Some(text) = store.instructions.iter().find(|i| on(&i.apps)) {
            if wrong(texts::state(draft, app, Some(&text.text))) {
                out.push((What::Texts, text.id.clone(), app.to_string()));
            }
        }
    }
    Ok(out)
}

/// Makes the apps match what is switched on in Exo. A text that someone changed in an
/// app is kept in Exo's list first.
pub fn sync() -> Result<String, String> {
    let (mut done, mut problems) = (0, Vec::new());
    app_settings::change(app_settings::SHARED, |draft: &mut Draft| {
        for (what, id, app) in astray(draft, &mut problems)? {
            let result = match what {
                What::Texts => texts::toggle(draft, &id, &app, true),
                _ => servers::toggle(draft, &id, &app, true),
            };
            match result {
                Ok(_) => done += 1,
                Err(problem) => problems.push(problem),
            }
        }
        Ok(format!("Synced {done} with the apps"))
    })?;
    for (app, _) in APPS.iter().filter(|(app, _)| is_installed(app)) {
        let results = skills::missing(app).and_then(|names| skills::set_each(&names, app, true));
        for result in results.unwrap_or_else(|problem| vec![Err(problem)]) {
            match result {
                Ok(()) => done += 1,
                Err(problem) => problems.push(problem),
            }
        }
    }
    match (done, problems.as_slice()) {
        (0, []) => Ok("Everything is already in sync".to_string()),
        (_, []) => Ok(format!("Put {done} back in place")),
        (_, [first, ..]) => Err(format!(
            "Put {done} back in place. {} didn't work: {first}",
            problems.len()
        )),
    }
}

pub fn switch(what: What, pairs: &[(String, String)], on: bool) -> Result<String, String> {
    if pairs.is_empty() {
        return Err("Nothing was chosen.".to_string());
    }
    if pairs.len() > MOST {
        return Err("That is too much at once.".to_string());
    }
    pairs
        .iter()
        .try_for_each(|(_, app)| app_name(app).map(|_| ()))?;
    match what {
        What::Skills => in_folders(pairs, on),
        _ => in_files(what, pairs, on),
    }
}

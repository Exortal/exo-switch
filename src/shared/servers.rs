//! The shared list of MCP servers.

use super::spec::{check_name, Spec};
use super::{app_name, native, toggled, Shown, Store, APPS};
use crate::app_settings::Draft;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    pub spec: Spec,
    /// The apps it is switched on for.
    #[serde(default)]
    pub apps: Vec<String>,
}

/// Pi treats `-` and `_` as the same, so two names must differ in more than that.
fn key(name: &str) -> String {
    name.replace('-', "_").to_ascii_lowercase()
}

/// Whether there is a server with this name, or one that is the same to some app.
pub fn knows(store: &Store, name: &str) -> bool {
    store.servers.iter().any(|s| key(&s.name) == key(name))
}

fn position(store: &Store, name: &str) -> Result<usize, String> {
    let found = store.servers.iter().position(|s| s.name == name);
    found.ok_or_else(|| format!("There is no shared server called {name}."))
}

/// Adds a server, or changes the one called `old` in every app that has it.
pub fn save(draft: &mut Draft, old: Option<&str>, new: &Server) -> Result<String, String> {
    check_name(&new.name)?;
    new.spec.check()?;
    let mut store = Store::load(draft)?;
    let at = old.map(|name| position(&store, name)).transpose()?;
    let taken = |(i, s): (usize, &Server)| Some(i) != at && key(&s.name) == key(&new.name);
    if store.servers.iter().enumerate().any(taken) {
        return Err(format!(
            "There already is a shared server called {}.",
            new.name
        ));
    }
    let before = at.map(|i| store.servers[i].clone());
    for (app, _) in APPS {
        let had = before.as_ref().filter(|s| s.apps.iter().any(|a| a == app));
        let has = new.apps.iter().any(|a| a == app);
        if has {
            native::check(app, &new.name, &new.spec)?;
        }
        let same = had.is_some_and(|s| has && s.name == new.name && s.spec == new.spec);
        if same || (had.is_none() && !has) {
            continue;
        }
        let entry = has.then_some((new.name.as_str(), &new.spec));
        native::write(draft, app, had.map(|s| s.name.as_str()), entry)?;
    }
    for app in &new.apps {
        app_name(app)?;
    }
    let new = Server {
        apps: toggled(&new.apps, "", false),
        ..new.clone()
    };
    let what = format!(
        "{} the server {}",
        if at.is_some() { "Changed" } else { "Added" },
        new.name
    );
    match at {
        Some(i) => store.servers[i] = new,
        None => store.servers.push(new),
    }
    store.save(draft)?;
    Ok(what)
}

/// `Ok(Err(reason))` if this app can't use the server, or has its own with that name.
pub fn fits(
    draft: &mut Draft,
    name: &str,
    app: &str,
    on: bool,
) -> Result<Result<(), String>, String> {
    let store = Store::load(draft)?;
    let server = &store.servers[position(&store, name)?];
    let had = server.apps.iter().any(|a| a == app);
    match native::shown(draft, app, name, &server.spec, had) {
        Shown::Own => Ok(Err(format!(
            "{} has its own server called {name}.",
            app_name(app)?
        ))),
        Shown::Unknown => Ok(Err(format!("Exo can't read {}'s file.", app_name(app)?))),
        _ if on => Ok(native::check(app, name, &server.spec)),
        _ => Ok(Ok(())),
    }
}

pub fn toggle(draft: &mut Draft, name: &str, app: &str, on: bool) -> Result<String, String> {
    let app_name = app_name(app)?;
    let mut store = Store::load(draft)?;
    let at = position(&store, name)?;
    let server = store.servers[at].clone();
    let had = server.apps.iter().any(|a| a == app);
    if on {
        native::check(app, name, &server.spec)?;
    }
    if on || had {
        // Switching on again repairs an entry that was changed or removed in the app.
        native::write(
            draft,
            app,
            had.then_some(name),
            on.then_some((name, &server.spec)),
        )?;
    }
    store.servers[at].apps = toggled(&server.apps, app, on);
    store.save(draft)?;
    Ok(format!(
        "Switched the server {name} {} for {app_name}",
        if on { "on" } else { "off" }
    ))
}

pub fn delete(draft: &mut Draft, name: &str) -> Result<String, String> {
    let mut store = Store::load(draft)?;
    let server = store.servers.remove(position(&store, name)?);
    for app in &server.apps {
        native::write(draft, app, Some(name), None)?;
    }
    store.save(draft)?;
    Ok(format!("Removed the server {name}"))
}

/// Servers the apps already have. The apps' files aren't changed by this.
pub fn import(draft: &mut Draft) -> Result<String, String> {
    let mut store = Store::load(draft)?;
    let (mut added, mut left) = (0, Vec::new());
    for (app, app_name) in APPS {
        let found = match native::found(draft, app) {
            Ok(found) => found,
            Err(_) => {
                left.push(format!("{app_name}'s file couldn't be read"));
                continue;
            }
        };
        for (name, spec) in found {
            let known = store
                .servers
                .iter_mut()
                .find(|s| key(&s.name) == key(&name));
            match known {
                Some(server)
                    if server.name == name && native::as_seen(app, &server.spec) == spec =>
                {
                    server.apps = toggled(&server.apps, app, true);
                }
                Some(_) => left.push(format!("{app_name} has a different {name}")),
                None if check_name(&name).and_then(|()| spec.check()).is_err() => {
                    left.push(format!("{app_name}'s {name} can't be shared"));
                }
                None => {
                    store.servers.push(Server {
                        name,
                        spec,
                        apps: vec![app.to_string()],
                    });
                    added += 1;
                }
            }
        }
    }
    store.save(draft)?;
    let many = if added == 1 { "server" } else { "servers" };
    let note = if left.is_empty() {
        String::new()
    } else {
        format!(" (left alone: {})", left.join("; "))
    };
    Ok(format!("Added {added} {many} from your apps{note}"))
}

/// How many servers `import` would add.
fn waiting(draft: &mut Draft, store: &Store) -> usize {
    let known = |name: &str| store.servers.iter().any(|s| key(&s.name) == key(name));
    let mut names: Vec<String> = Vec::new();
    for (app, _) in APPS {
        for (name, spec) in native::found(draft, app).unwrap_or_default() {
            let usable = check_name(&name).is_ok() && spec.check().is_ok();
            if usable && !known(&name) && !names.contains(&key(&name)) {
                names.push(key(&name));
            }
        }
    }
    names.len()
}

pub fn list(draft: &mut Draft, store: &Store) -> Value {
    let mut out = Vec::new();
    for server in &store.servers {
        let states: Vec<(&str, Shown)> = APPS
            .iter()
            .map(|(app, _)| {
                let on = server.apps.iter().any(|a| a == app);
                (
                    *app,
                    native::shown(draft, app, &server.name, &server.spec, on),
                )
            })
            .collect();
        let states: std::collections::BTreeMap<_, _> = states.into_iter().collect();
        out.push(json!({ "name": server.name, "spec": server.spec, "apps": server.apps, "states": states }));
    }
    json!({ "servers": out, "waiting": waiting(draft, store) })
}

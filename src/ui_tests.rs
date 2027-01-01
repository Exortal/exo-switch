//! Checks that the dashboard's parts still fit together after something moves.

use regex::Regex;
use std::collections::BTreeSet;

const PAGE: &str = include_str!("../ui/index.html");
const SERVER: &str = include_str!("main.rs");
const SCRIPTS: [&str; 21] = [
    include_str!("../ui/session.js"),
    include_str!("../ui/exa.js"),
    include_str!("../ui/fx.js"),
    include_str!("../ui/dubias.js"),
    include_str!("../ui/dubias-ask.js"),
    include_str!("../ui/dubias-plan.js"),
    include_str!("../ui/edge-light.js"),
    include_str!("../ui/tool-scan.js"),
    include_str!("../ui/usage.js"),
    include_str!("../ui/settings.js"),
    include_str!("../ui/chats.js"),
    include_str!("../ui/tools.js"),
    include_str!("../ui/skill-finder.js"),
    include_str!("../ui/thinking.js"),
    include_str!("../ui/balance.js"),
    include_str!("../ui/app-rail.js"),
    include_str!("../ui/wire-map.js"),
    include_str!("../ui/wire-board.js"),
    include_str!("../ui/wire-rules.js"),
    include_str!("../ui/skill-use.js"),
    include_str!("../ui/app-plugins.js"),
];

fn found(pattern: &str, text: &str) -> BTreeSet<String> {
    Regex::new(pattern)
        .unwrap()
        .captures_iter(text)
        .map(|c| c[1].to_string())
        .collect()
}

fn ids() -> Vec<String> {
    Regex::new(r#"\bid="([\w-]+)""#)
        .unwrap()
        .captures_iter(PAGE)
        .map(|c| c[1].to_string())
        .collect()
}

#[test]
fn every_linked_file_is_served() {
    let files = found(r#"(?:src|href)="(/_ui/[\w.]+)""#, PAGE);
    assert!(files.len() >= 12, "{files:?}");
    for file in files {
        assert!(
            SERVER.contains(&format!(".route(\"{file}\"")),
            "{file} is linked but not served"
        );
    }
}

#[test]
fn every_menu_button_and_shortcut_opens_a_page() {
    let pages = found(r#"<section id="view-(\w+)""#, PAGE);
    let menu = found(r#"data-view="(\w+)""#, PAGE);
    let everything = [&[PAGE][..], &SCRIPTS[..]].concat().join("\n");
    let opened = found(r"switchView\('(\w+)'\)", &everything);
    let keys = PAGE
        .split("const tabMap = {")
        .nth(1)
        .unwrap()
        .split('}')
        .next()
        .unwrap();
    let keys = found(r"'\d': '(\w+)'", keys);

    assert_eq!(menu, keys, "each menu button has a number key");
    assert!(
        menu.is_subset(&pages) && opened.is_subset(&pages),
        "{pages:?} {menu:?} {opened:?}"
    );
    // The release notes are opened from the footer.
    assert_eq!(pages.difference(&menu).collect::<Vec<_>>(), ["changelog"]);
}

#[test]
fn no_id_is_used_twice() {
    let mut seen = BTreeSet::new();
    let twice: Vec<_> = ids()
        .into_iter()
        .filter(|id| !seen.insert(id.clone()))
        .collect();
    assert!(twice.is_empty(), "{twice:?}");
}

#[test]
fn buttons_and_fields_call_functions_that_exist() {
    let code = [&[PAGE][..], &SCRIPTS[..]].concat().join("\n");
    let called = found(
        r#"on(?:click|change|submit|keydown)="(?:event\.preventDefault\(\);)?([A-Za-z_]\w*)[.(]"#,
        PAGE,
    );
    assert!(called.len() > 30);
    for name in called
        .iter()
        .filter(|n| !["document", "event", "window", "if", "fetch"].contains(&n.as_str()))
    {
        let defined = Regex::new(&format!(r"(?:function|const|let) {name}\b")).unwrap();
        assert!(defined.is_match(&code), "{name} is called but not defined");
    }
}

#[test]
fn usage_and_settings_only_use_elements_on_the_page() {
    let ids: BTreeSet<_> = ids().into_iter().collect();
    for script in [
        include_str!("../ui/usage.js"),
        include_str!("../ui/settings.js"),
    ] {
        for id in found(
            r#"(?:byId|getElementById|\bel|show|select)\('([\w-]+)'[,)]"#,
            script,
        ) {
            assert!(ids.contains(&id), "#{id} isn't on the page");
        }
    }
}

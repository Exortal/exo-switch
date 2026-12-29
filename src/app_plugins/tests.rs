use super::read::{Lists, Plugin};
use super::*;
use crate::app_settings::tests::{fresh_profile, isolated_at};
use crate::app_settings::undo_last;
use std::fs;
use std::path::Path;

macro_rules! sample {
    ($name:literal) => {
        include_str!(concat!("samples/", $name))
    };
}

fn value(text: &str) -> Value {
    cli::json_in(text).expect("the sample is JSON")
}

fn ids(plugins: &[Plugin]) -> Vec<&str> {
    plugins.iter().map(|p| p.id.as_str()).collect()
}

fn run(name: &str, body: fn()) {
    isolated_at(&format!("app_plugins::tests::{name}"), body);
}

fn wait<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(work)
}

/// A program that notes what it was asked and prints the prepared answer.
struct Fake(PathBuf);

impl Fake {
    fn new(app: &App) -> Self {
        let home = fresh_profile();
        let bin = home.join("bin with space");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(app.dir()).unwrap();
        #[cfg(windows)]
        fs::write(bin.join(format!("{}.cmd", app.command)), concat!(
            "@echo off\r\necho %*>>\"%~dp0log.txt\"\r\nset k=%~2\r\n",
            "if \"%~3\"==\"--available\" set k=available\r\nif \"%~2\"==\"marketplace\" set k=marketplace-%~3\r\n",
            "if \"%~1\"==\"list\" set k=list\r\nif \"%~1\"==\"update\" set k=update\r\n",
            "if exist \"%~dp0%k%.txt\" type \"%~dp0%k%.txt\"\r\nif exist \"%~dp0%k%.fail\" exit /b 1\r\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = bin.join(app.command);
            fs::write(&file, concat!(
                "#!/bin/sh\ncd \"$(dirname \"$0\")\"\necho \"$*\" >> log.txt\nk=$2\n",
                "[ \"$3\" = --available ] && k=available\n[ \"$2\" = marketplace ] && k=marketplace-$3\n",
                "case $1 in list|update) k=$1;; esac\n",
                "[ -f \"$k.txt\" ] && while IFS= read -r l || [ -n \"$l\" ]; do printf '%s\\n' \"$l\"; done < \"$k.txt\"\n",
                "[ ! -f \"$k.fail\" ]\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        std::env::set_var("PATH", &bin);
        #[cfg(unix)]
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        Self(bin)
    }

    fn says(&self, what: &str, text: &str) -> &Self {
        fs::write(self.0.join(format!("{what}.txt")), text).unwrap();
        self
    }

    fn fails(&self, what: &str) -> &Self {
        fs::write(self.0.join(format!("{what}.fail")), "").unwrap();
        self
    }

    /// Everything it was asked since the last time.
    fn asked(&self) -> Vec<String> {
        let text = fs::read_to_string(self.0.join("log.txt")).unwrap_or_default();
        let _ = fs::remove_file(self.0.join("log.txt"));
        text.lines().map(|l| l.trim().replace('"', "")).collect()
    }
}

fn order(app: &str, action: Value) -> Result<String, String> {
    let action = serde_json::from_value(action).unwrap();
    wait(perform(App::get(app)?, action))
}

#[test]
fn every_apps_list_is_understood() {
    let Lists {
        installed,
        available,
    } = read::claude(&value(sample!("claude-available.json")));
    assert_eq!(ids(&installed), ["hello@ccs-test"]);
    assert!(!installed[0].on && installed[0].removable && !installed[0].project);
    assert_eq!(
        (installed[0].market.as_str(), installed[0].version.as_str()),
        ("ccs-test", "0.1.0")
    );
    assert_eq!(available.len(), 4);
    assert!(available[1].about.contains("TDD") && available[1].installable);
    assert_eq!(
        ids(&read::claude(&value(sample!("claude-list.json"))).installed),
        ["hello@ccs-test"]
    );
    let project =
        read::claude(&json!([{ "id": "a@b", "scope": "project", "enabled": true }])).installed;
    assert!(project[0].project && !project[0].removable && project[0].on);

    let own = json!([{ "id": "x@builtin", "scope": "user", "enabled": true, "displayName": "X", "summary": "Comes with it" }]);
    let own = read::claude(&own).installed.remove(0);
    assert_eq!(
        (own.about.as_str(), own.on, own.removable, own.project),
        ("Comes with it", true, false, false)
    );

    let Lists {
        installed,
        available,
    } = read::codex(&value(sample!("codex-available.json")));
    assert_eq!(
        (ids(&installed), ids(&available)),
        (vec!["hello@ccs-test"], vec!["locked@ccs-test"])
    );
    assert!(installed[0].installable && !available[0].installable);

    let settings = sample!("grok-config.toml");
    let grok = read::grok(&value(sample!("grok-available.json")), settings);
    assert_eq!(ids(&grok.installed), ["hello"]);
    assert!(!grok.installed[0].on, "switched off in the settings");
    assert!(read::grok(&value(sample!("grok-available.json")), "broken [").installed[0].on);

    let mcode = read::mcode(&value(sample!("mcode-available.json")));
    assert_eq!(
        ids(&mcode.available),
        ["computer-use@official", "browser-use@official"]
    );
    assert_ne!(mcode.available[0].name, "computer-use", "shows the title");

    let claw = read::openclaw(&value(sample!("openclaw-list.json")));
    assert!(claw.iter().any(|p| !p.removable), "built in: {claw:?}");
    let hub = read::openclaw_catalog(&value(sample!("openclaw-entries.json")));
    assert_eq!(
        (
            hub[0].id.as_str(),
            hub[0].also.as_str(),
            hub[0].name.as_str()
        ),
        ("@agentmail/agentmail", "agentmail", "AgentMail")
    );

    for odd in [
        json!(null),
        json!({}),
        json!([1, "x", {}]),
        json!({ "installed": 5, "available": [{}] }),
    ] {
        assert_eq!(read::claude(&odd), Lists::default(), "{odd}");
        assert_eq!(read::codex(&odd), Lists::default(), "{odd}");
        assert_eq!(read::grok(&odd, ""), Lists::default(), "{odd}");
    }
}

#[test]
fn marketplaces_say_where_they_come_from() {
    let claude = read::markets("claude", &value(sample!("claude-markets.json")), "");
    assert_eq!(
        (
            claude[0].name.as_str(),
            claude[0].source.as_str(),
            claude[0].removable
        ),
        ("ccs-test", r"C:\fixture\mkt", true)
    );
    let codex = value(sample!("codex-markets.json"));
    let own = read::markets("codex", &codex, sample!("codex-config.toml"));
    assert_eq!(
        (own[0].source.as_str(), own[0].removable),
        (r"C:\fixture\cmkt", true)
    );
    assert!(!read::markets("codex", &codex, "")[0].removable, "built in");
    assert_eq!(
        read::markets("grok", &value(sample!("grok-markets.json")), "")[0].source,
        r"C:\fixture\gmkt"
    );
}

#[test]
fn updates_say_whether_anything_changed() {
    assert!(read::updated("grok", sample!("grok-changed.txt")));
    assert!(!read::updated("grok", sample!("grok-latest.txt")));
    assert!(read::updated("pi", "Updating npm:x...\nUpdated npm:x"));
    assert!(!read::updated("pi", "Updated npm:x"));
    assert!(!read::updated("openclaw", "Skipping \"x\" (source: path)"));
}

#[test]
fn answers_with_other_lines_around_them_are_read() {
    assert_eq!(cli::json_in("Note: hi\n{\"a\":1}"), Some(json!({ "a": 1 })));
    assert_eq!(
        cli::json_in("Note\n{\n \"a\": 1\n}\nbye"),
        Some(json!({ "a": 1 }))
    );
    assert_eq!(cli::json_in("nothing"), None);
    let failed = |out: &str, err: &str| {
        cli::detail(&cli::Output {
            ok: false,
            out: out.into(),
            err: err.into(),
        })
    };
    assert_eq!(
        failed("", sample!("codex-missing.txt")),
        "plugin `nope` was not found in marketplace `ccs-test`"
    );
    assert_eq!(failed("✘ Error: no", ""), "no");
    assert!(failed("", &"é".repeat(5000)).chars().count() < 900);
}

#[test]
fn names_cant_become_options_or_commands() {
    for app in &APPS {
        for bad in [
            "", "-x", "--trust", "a b&c", "x;y", "a|b", "$(x)", "%PATH%", "a\nb", "\"", "x@-y&z",
        ] {
            assert!(check_id(app, bad).is_err(), "{} {bad:?}", app.id);
        }
    }
    let good = [
        ("claude", "a-b@market.x"),
        ("codex", "a@b"),
        ("grok", "hello"),
        ("openclaw", "@a/b"),
        ("pi", "npm:@a/b@^1"),
    ];
    for (app, id) in &good[..4] {
        check_id(App::get(app).unwrap(), id).unwrap();
    }
    check_id(App::get("pi").unwrap(), "npm:@a/b@1.2").unwrap();
    for (app, id) in [
        ("claude", "no-market"),
        ("claude", "a@b@c"),
        ("grok", "a/b"),
        ("pi", "self"),
        good[4],
    ] {
        assert!(check_id(App::get(app).unwrap(), id).is_err(), "{app} {id}");
    }
    for source in [
        "acme/name",
        "https://github.com/acme/name.git",
        "git@github.com:acme/name",
        "git:https://github.com/acme/name",
        "./my plugins",
        r"C:\My Plugins\local",
        "npm:@a/b@1.2",
    ] {
        assert!(is_source(source), "{source}");
    }
    for source in [
        "https://user:token@host.example/name",
        "http://host.example/name",
        "file:///local",
        "repo --flag",
        "a%VAR%",
        "a!b",
        "a^b",
        "x:y",
        r"\\server\share",
        "a\nb",
    ] {
        assert!(!is_source(source), "{source}");
    }
    assert!(App::get("gemini").is_err());
}

#[test]
fn claude_does_every_step_through_its_own_command() {
    run("claude_does_every_step_through_its_own_command", || {
        let fake = Fake::new(App::get("claude").unwrap());
        fake.says("list", sample!("claude-list.json"))
            .says("available", sample!("claude-available.json"));
        fake.says("marketplace-list", sample!("claude-markets.json"));
        let all = wait(answer_list(Ask {
            app: "claude".into(),
            catalog: false,
        }))
        .unwrap();
        assert_eq!(all["plugins"][0]["id"], "hello@ccs-test");
        assert_eq!(all["markets"][0]["name"], "ccs-test");
        let catalog = wait(answer_list(Ask {
            app: "claude".into(),
            catalog: true,
        }))
        .unwrap();
        assert_eq!(
            catalog["plugins"].as_array().unwrap().len(),
            5,
            "also the installed one"
        );
        fake.asked();

        for what in [
            "install",
            "uninstall",
            "enable",
            "disable",
            "marketplace-add",
            "marketplace-remove",
            "marketplace-update",
        ] {
            fake.says(what, sample!("claude-ok.json"));
        }
        fake.says("update", sample!("claude-latest.json"));
        let id = "hello@ccs-test";
        order("claude", json!({ "do": "install", "id": id })).unwrap();
        order("claude", json!({ "do": "switch", "id": id, "on": false })).unwrap();
        assert!(order("claude", json!({ "do": "update", "id": id }))
            .unwrap()
            .contains("up to date"));
        order("claude", json!({ "do": "remove", "id": id })).unwrap();
        order(
            "claude",
            json!({ "do": "add_market", "source": " acme/tools " }),
        )
        .unwrap();
        order(
            "claude",
            json!({ "do": "remove_market", "name": "ccs-test" }),
        )
        .unwrap();
        order("claude", json!({ "do": "refresh" })).unwrap();
        assert_eq!(
            fake.asked(),
            [
                "plugin install hello@ccs-test --scope user --json",
                "plugin disable hello@ccs-test --scope user --json",
                "plugin update hello@ccs-test --scope user --json",
                "plugin uninstall hello@ccs-test --scope user --keep-data --json",
                "plugin marketplace add acme/tools --json",
                "plugin marketplace remove ccs-test --json",
                "plugin marketplace list --json",
                "plugin marketplace update ccs-test --json",
            ]
        );

        // Exo never agrees to a plugin's own command for the user.
        fake.says("install", sample!("claude-confirm.txt"))
            .fails("install");
        let why = order(
            "claude",
            json!({ "do": "install", "id": "cmdplug@ccs-test" }),
        )
        .unwrap_err();
        assert!(
            why.contains("in a terminal: claude plugin install cmdplug@ccs-test"),
            "{why}"
        );
        fake.says("install", sample!("claude-missing.json"));
        assert!(order("claude", json!({ "do": "install", "id": "nope@x" }))
            .unwrap_err()
            .contains("not found"));
        fake.asked();
        assert!(order("claude", json!({ "do": "install", "id": "--help" })).is_err());
        assert!(order("claude", json!({ "do": "add_market", "source": "a & b" })).is_err());
        assert!(fake.asked().is_empty(), "nothing ran");
        fake.says(
            "marketplace-list",
            &sample!("claude-markets.json").replace("ccs-test", "--option"),
        );
        assert!(order("claude", json!({ "do": "refresh" })).is_err());
        assert_eq!(fake.asked(), ["plugin marketplace list --json"]);
    });
}

#[test]
fn codex_plugins_are_switched_in_its_settings_and_can_be_undone() {
    run(
        "codex_plugins_are_switched_in_its_settings_and_can_be_undone",
        || {
            let codex = App::get("codex").unwrap();
            let fake = Fake::new(codex);
            let before = format!(
                "# mine\nmodel = \"x\"\n\n{}",
                sample!("codex-config.toml").replace("\r\n", "\n")
            );
            fs::write(codex.settings(), &before).unwrap();
            let read = || fs::read_to_string(codex.settings()).unwrap();
            order(
                "codex",
                json!({ "do": "switch", "id": "hello@ccs-test", "on": true }),
            )
            .unwrap();
            assert_eq!(read(), before.replace("enabled = false", "enabled = true"));
            undo_last(SHARED).unwrap();
            assert_eq!(read(), before);
            assert!(fake.asked().is_empty(), "no command needed");

            // `add` switches it on, as the real one does; an update keeps it off.
            order("codex", json!({ "do": "update", "id": "hello@ccs-test" })).unwrap();
            assert_eq!(
                fake.asked(),
                ["plugin add hello@ccs-test --json"],
                "a local marketplace has nothing to fetch"
            );
            assert!(read().contains("enabled = false"));
            fs::write(codex.settings(), before.replace("\"local\"", "\"git\"")).unwrap();
            order("codex", json!({ "do": "update", "id": "hello@ccs-test" })).unwrap();
            assert_eq!(
                fake.asked()[0],
                "plugin marketplace upgrade ccs-test --json"
            );

            fs::write(codex.settings(), "broken [").unwrap();
            assert!(order("codex", json!({ "do": "switch", "id": "a@b", "on": true })).is_err());
            assert_eq!(read(), "broken [");
        },
    );
}

#[test]
fn the_other_apps_get_the_commands_they_know() {
    run("the_other_apps_get_the_commands_they_know", || {
        let cases: [(&str, &str, &[&str]); 4] = [
            (
                "grok",
                "hello",
                &[
                    "plugin install hello --trust",
                    "plugin disable hello",
                    "plugin update hello",
                    "plugin uninstall hello --confirm",
                ],
            ),
            (
                "mcode",
                "a@official",
                &[
                    "plugin add a@official --json",
                    "plugin disable a@official --json",
                    "plugin remove a@official --json",
                ],
            ),
            (
                "openclaw",
                "@a/b",
                &[
                    "plugins install clawhub:@a/b --accept-capabilities",
                    "plugins disable @a/b",
                    "plugins update @a/b",
                    "plugins uninstall @a/b --force",
                ],
            ),
            (
                "pi",
                "npm:@a/b",
                &["install npm:@a/b", "update npm:@a/b", "remove npm:@a/b"],
            ),
        ];
        for (id, plugin, wanted) in cases {
            let app = App::get(id).unwrap();
            let fake = Fake::new(app);
            order(id, json!({ "do": "install", "id": plugin })).unwrap();
            if id != "pi" {
                order(id, json!({ "do": "switch", "id": plugin, "on": false })).unwrap();
            }
            assert_eq!(
                order(id, json!({ "do": "update", "id": plugin })).is_ok(),
                app.updates
            );
            order(id, json!({ "do": "remove", "id": plugin })).unwrap();
            assert_eq!(fake.asked(), wanted, "{id}");
            assert_eq!(
                order(id, json!({ "do": "add_market", "source": "a/b" })).is_ok(),
                app.markets
            );
            fake.asked();
            for what in ["uninstall", "remove"] {
                fake.fails(what);
            }
            if id != "pi" {
                assert!(
                    order(id, json!({ "do": "remove", "id": plugin })).is_err(),
                    "{id} failed"
                );
            }
        }
    });
}

#[test]
fn pi_packages_are_switched_without_losing_their_filters() {
    run(
        "pi_packages_are_switched_without_losing_their_filters",
        || {
            let pi = App::get("pi").unwrap();
            let fake = Fake::new(pi);
            let dir = pi.dir().join("tools");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("package.json"),
                r#"{"name":"@a/tools","version":"1.2.0","description":"Useful"}"#,
            )
            .unwrap();
            fake.says("list", &format!("User packages:\n  npm:@a/tools@1.2.0\n    {}\n  ./own (filtered)\nProject packages:\n  npm:other\n", dir.display()));
            let before = json!({ "theme": "dark", "packages": ["npm:@a/tools@1.2.0", { "source": "./own", "skills": ["x"] }] });
            fs::write(pi.settings(), before.to_string()).unwrap();
            let read = || value(&fs::read_to_string(pi.settings()).unwrap());
            let list = || wait(installed(pi)).unwrap();
            let all = list();
            assert_eq!(ids(&all), ["npm:@a/tools@1.2.0", "./own"]);
            assert_eq!(
                (all[0].name.as_str(), all[0].also.as_str(), all[0].on),
                ("@a/tools", "npm:@a/tools", true)
            );
            for id in ["npm:@a/tools@1.2.0", "./own"] {
                order("pi", json!({ "do": "switch", "id": id, "on": false })).unwrap();
                assert!(!list().iter().find(|p| p.id == id).unwrap().on);
                order("pi", json!({ "do": "switch", "id": id, "on": true })).unwrap();
                assert_eq!(read(), before, "{id}");
            }
            assert!(order(
                "pi",
                json!({ "do": "switch", "id": "npm:none", "on": true })
            )
            .is_err());
            fake.says("list", "Legend: production dependency\n0 packages\n");
            assert!(wait(installed(pi)).unwrap_err().contains("isn't the Pi"));
        },
    );
}

#[test]
fn an_app_that_isnt_there_says_so() {
    run("an_app_that_isnt_there_says_so", || {
        let claude = App::get("claude").unwrap();
        let fake = Fake::new(claude);
        let ready = |id: &str| {
            overview()["apps"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == id)
                .unwrap()["ready"]
                .clone()
        };
        assert_eq!(
            (ready("claude"), ready("codex")),
            (json!(true), json!(false))
        );
        assert!(wait(installed(App::get("codex").unwrap()))
            .unwrap_err()
            .contains("isn't installed"));
        fake.says("list", "not json");
        assert!(wait(installed(claude)).unwrap_err().contains("can't read"));
        fs::remove_dir_all(claude.dir()).unwrap();
        assert!(wait(installed(claude))
            .unwrap_err()
            .contains("isn't set up"));
        assert!(!claude.dir().exists(), "Exo doesn't make an app's folder");
    });
}

#[test]
fn npm_results_become_packages() {
    let page = json!({ "objects": [{ "package": { "name": "@a/b", "version": "1.0.0", "description": "x" } }, { "package": {} }, {}] });
    assert_eq!(ids(&pi::found(&page)), ["npm:@a/b"]);
    assert!(pi::found(&json!({})).is_empty());
}

/// Uses the real Claude Code with an empty profile, and Anthropic's own marketplace.
#[test]
#[ignore = "needs Claude Code and the internet"]
fn real_claude() {
    if std::env::var_os("EXO_APP_SETTINGS_CHILD").is_none() {
        let home = std::env::temp_dir().join(format!("exo-real-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(home.join(".claude")).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "app_plugins::tests::real_claude",
            "--nocapture",
            "--ignored",
        ]);
        child
            .env("EXO_APP_SETTINGS_CHILD", &home)
            .env("EXO_TEST_PROFILE", &home)
            .env("CLAUDE_CONFIG_DIR", home.join(".claude"));
        let out = child.output().unwrap();
        let _ = fs::remove_dir_all(&home);
        println!("{}", String::from_utf8_lossy(&out.stdout));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let claude = App::get("claude").unwrap();
    assert!(claude
        .dir()
        .starts_with(Path::new(&std::env::var_os("EXO_TEST_PROFILE").unwrap())));
    println!(
        "{}",
        order(
            "claude",
            json!({ "do": "add_market", "source": "anthropics/claude-plugins-official" })
        )
        .unwrap()
    );
    let all = wait(catalog(claude)).unwrap();
    println!(
        "{} plugins, {} marketplaces",
        all.len(),
        wait(markets(claude)).unwrap().len()
    );
    let pick = all
        .iter()
        .find(|p| p.name == "frontend-design")
        .unwrap_or(&all[0])
        .id
        .clone();
    println!(
        "{}",
        order("claude", json!({ "do": "install", "id": pick })).unwrap()
    );
    let on = |want: bool| {
        assert_eq!(
            wait(installed(claude))
                .unwrap()
                .iter()
                .find(|p| p.id == pick)
                .unwrap()
                .on,
            want
        )
    };
    on(true);
    order("claude", json!({ "do": "switch", "id": pick, "on": false })).unwrap();
    on(false);
    println!(
        "{}",
        order("claude", json!({ "do": "update", "id": pick })).unwrap()
    );
    order("claude", json!({ "do": "remove", "id": pick })).unwrap();
    assert!(
        wait(installed(claude))
            .unwrap()
            .iter()
            .all(|p| !p.removable),
        "only the built-in ones are left"
    );
}

#[test]
fn cli_rejects_unsafe_shim_arguments_and_stops_a_timed_out_command() {
    run(
        "cli_rejects_unsafe_shim_arguments_and_stops_a_timed_out_command",
        || {
            use std::time::Duration;
            let app = App::get("claude").unwrap();
            let fake = Fake::new(app);
            for argument in ["bad\nname", "%HOME%", "bad|name", "bad^name", "a&b"] {
                assert!(wait(cli::run(app, &["plugin", "list", argument], cli::QUICK)).is_err());
            }
            assert!(fake.asked().is_empty());
            #[cfg(windows)]
            fs::write(
                fake.0.join("claude.cmd"),
                "@echo off\r\n\"%EXO_TEST_EXE%\" --exact app_plugins::tests::slow_cli_helper\r\n",
            )
            .unwrap();
            #[cfg(unix)]
            fs::write(
                fake.0.join("claude"),
                "#!/bin/sh\n\"$EXO_TEST_EXE\" --exact app_plugins::tests::slow_cli_helper\n",
            )
            .unwrap();
            let marker = fake.0.join("marker");
            std::env::set_var("EXO_TEST_EXE", std::env::current_exe().unwrap());
            std::env::set_var("EXO_TEST_CLI_MARKER", &marker);
            let result = wait(cli::run(app, &["plugin", "list"], Duration::from_secs(2)));
            assert!(
                matches!(result, Err(ref e) if e.contains("didn't finish")),
                "expected CLI timeout"
            );
            assert_eq!(fs::read_to_string(&marker).unwrap(), "started");
            std::thread::sleep(Duration::from_millis(3100));
            assert_eq!(fs::read_to_string(marker).unwrap(), "started");
        },
    );
}

#[test]
fn slow_cli_helper() {
    if std::env::var_os("EXO_APP_SETTINGS_CHILD").is_none() {
        return;
    }
    let Some(marker) = std::env::var_os("EXO_TEST_CLI_MARKER") else {
        return;
    };
    fs::write(&marker, "started").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    fs::write(marker, "finished").unwrap();
}

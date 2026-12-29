//! Repositories here are made up and put where a download would be, so no test
//! needs the internet.

use super::archive::{files_of, skills_in, Source};
use super::finder::*;
use super::skills::{self, dir_of, shared_dir};
use super::{app_dir, APPS};
use crate::app_settings::tests::{fresh_profile, isolated_at};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

fn run(name: &str, body: fn()) {
    isolated_at(&format!("shared::finder_tests::{name}"), body);
}

fn wait<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(work)
}

/// The file a download of this repository would be.
fn repo(id: &str, files: &[(&str, &str)]) -> (Source, PathBuf) {
    let source = Source::parse(id).unwrap();
    let path = source.cached();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let zip = flate2::write::GzEncoder::new(
        fs::File::create(&path).unwrap(),
        flate2::Compression::fast(),
    );
    let mut tar = tar::Builder::new(zip);
    for (name, content) in files {
        let mut head = tar::Header::new_gnu();
        // Written by hand: the library refuses the bad names that some tests need.
        let full = format!("repo-main/{name}");
        head.as_old_mut().name[..full.len()].copy_from_slice(full.as_bytes());
        head.set_size(content.len() as u64);
        head.set_mode(if name.ends_with(".sh") { 0o755 } else { 0o644 });
        head.set_entry_type(tar::EntryType::Regular);
        head.set_cksum();
        tar.append(&head, content.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    (source, path)
}

fn skill(name: &str, about: &str) -> String {
    format!("---\nname: {name}\ndescription: {about}\n---\nDo it.")
}

fn all_apps() {
    fresh_profile();
    APPS.iter()
        .for_each(|(app, _)| fs::create_dir_all(app_dir(app)).unwrap());
}

/// Only our own made-up repository, so nothing is downloaded.
fn only(id: &str) {
    for first in [
        "anthropics/skills",
        "ComposioHQ/awesome-claude-skills",
        "cexll/myclaude",
        "JimLiu/baoyu-skills",
    ] {
        remove_source(first).unwrap();
    }
    add_source(id).unwrap();
}

fn get(id: &str, path: Option<&str>, name: &str, apps: &[&str]) -> Result<String, String> {
    let apps = apps.iter().map(|a| a.to_string()).collect();
    wait(install(
        id,
        path.map(str::to_string),
        name.to_string(),
        apps,
    ))
}

fn text(app: &str, name: &str) -> String {
    fs::read_to_string(dir_of(app).join(name).join("SKILL.md")).unwrap_or_default()
}

#[test]
fn repositories_are_written_in_many_ways() {
    for (text, id) in [
        ("a/b", "a/b"),
        (" https://github.com/a/b/ ", "a/b"),
        ("https://github.com/a/b.git", "a/b"),
        ("github.com/a/b/tree/dev/x", "a/b@dev/x"),
        ("a/b@v1.0", "a/b@v1.0"),
    ] {
        assert_eq!(Source::parse(text).unwrap().id(), id, "{text}");
    }
    for bad in [
        "",
        "a",
        "a/b/c",
        "../b",
        "a/..",
        "a/b@../x",
        "a/b@dev//x",
        "a/b@dev/./x",
        "a/b?x",
        "https://evil.test/a/b",
        "-a/b",
        "a/b@-x",
        "a b/c",
        "a/b#c",
    ] {
        assert!(Source::parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn skills_are_found_anywhere_in_a_repository() {
    run("skills_are_found_anywhere_in_a_repository", || {
        fresh_profile();
        let (source, file) = repo(
            "me/pack",
            &[
                ("README.md", "hi"),
                ("skills/pdf/SKILL.md", &skill("PDF tools", "Reads PDFs")),
                ("skills/pdf/inner/SKILL.md", &skill("inner", "part of pdf")),
                (
                    ".claude/skills/copies/pdf/SKILL.md",
                    &skill("PDF", "a second copy"),
                ),
                ("deep/er/words/SKILL.md", "no header"),
                ("skills/pdf/../../../evil/SKILL.md", &skill("evil", "")),
                ("x:y/SKILL.md", &skill("stream", "")),
                ("NUL.txt/SKILL.md", &skill("device", "")),
                ("COM1/SKILL.md", &skill("port", "")),
            ],
        );
        let found = skills_in(&file, &source).unwrap();
        let paths: Vec<_> = found.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["skills/pdf", "deep/er/words"]);
        assert_eq!(
            (found[0].title.as_str(), found[0].about.as_str()),
            ("PDF tools", "Reads PDFs")
        );

        let (source, file) = repo(
            "me/one",
            &[("SKILL.md", &skill("one", "All of it")), ("a/b.txt", "x")],
        );
        let found = skills_in(&file, &source).unwrap();
        assert_eq!(
            (found[0].path.as_str(), found[0].name(&source)),
            ("", "one".to_string())
        );
        assert_eq!(files_of(&file, &[String::new()]).unwrap()[0].len(), 2);
        fs::write(&file, "not an archive").unwrap();
        assert!(skills_in(&file, &source).is_err());
    });
}

#[test]
fn a_found_skill_is_installed_for_the_chosen_apps() {
    run("a_found_skill_is_installed_for_the_chosen_apps", || {
        all_apps();
        let md = skill("pdf", "Reads PDFs");
        repo(
            "me/pack",
            &[
                ("skills/pdf/SKILL.md", &md),
                ("skills/pdf/bin/go.sh", "echo"),
                ("skills/pdf-more/SKILL.md", &md),
            ],
        );
        only("me/pack");
        let all = wait(browse(false, None)).unwrap();
        assert_eq!(all["sources"], json!([{ "id": "me/pack", "count": 2 }]));
        assert_eq!(
            (&all["skills"][0]["name"], &all["skills"][0]["have"]),
            (&json!("pdf"), &Value::Null)
        );
        assert_eq!(
            all["skills"][0]["page"],
            "https://github.com/me/pack/tree/HEAD/skills/pdf"
        );

        get("me/pack", Some("skills/pdf"), "pdf", &["codex", "claude"]).unwrap();
        assert_eq!(
            (
                text("codex", "pdf"),
                text("claude", "pdf"),
                text("grok", "pdf")
            ),
            (md.clone(), md.clone(), String::new())
        );
        assert!(shared_dir().join("pdf").join("bin").join("go.sh").is_file());
        assert!(!shared_dir().join("pdf-more").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(shared_dir().join("pdf/bin/go.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        let all = wait(browse(false, None)).unwrap();
        assert_eq!(all["skills"][0]["have"], "yes");
        let list = skills::list().unwrap();
        assert_eq!(
            (&list["skills"][0]["from"], &list["skills"][0]["shared"]),
            (&json!("me/pack"), &json!(true))
        );

        // Again, for one more app. And by name only, as skills.sh gives it.
        get("me/pack", None, "pdf", &["grok"]).unwrap();
        assert_eq!(text("grok", "pdf"), md);
        assert!(get("me/pack", None, "nope", &[])
            .unwrap_err()
            .contains("doesn't have"));
        assert!(get("me/pack", None, "pdf", &["nope"]).is_err());
        repo(
            "me/titles",
            &[("skills/best/SKILL.md", &skill("me-best", "x"))],
        );
        get("me/titles", None, "me-best", &[]).unwrap();
        let row = json!({ "skills": [{ "skillId": "me-best", "source": "me/titles" }] });
        assert_eq!(
            directory_rows(&row).unwrap()[0]["have"],
            "yes",
            "known by its name at skills.sh"
        );
        skills::delete("me-best").unwrap();
        skills::delete("pdf").unwrap();
        assert!(origins().unwrap().is_empty());
        assert_eq!(
            wait(browse(false, None)).unwrap()["skills"][0]["have"],
            Value::Null
        );
    });
}

#[test]
fn an_installed_skill_never_replaces_another_one() {
    run("an_installed_skill_never_replaces_another_one", || {
        all_apps();
        let own = dir_of("claude").join("pdf");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("SKILL.md"), "mine").unwrap();
        repo("me/pack", &[("pdf/SKILL.md", &skill("pdf", "one"))]);
        repo("you/pack", &[("pdf/SKILL.md", &skill("pdf", "two"))]);
        let message = get("me/pack", Some("pdf"), "pdf", &["claude", "codex"]).unwrap();
        assert!(message.contains("own copy"), "{message}");
        assert_eq!(
            (
                text("claude", "pdf").as_str(),
                text("codex", "pdf").contains("one")
            ),
            ("mine", true)
        );
        assert!(get("you/pack", Some("pdf"), "pdf", &["grok"])
            .unwrap_err()
            .contains("another shared skill"));
        assert_eq!(text("grok", "pdf"), "");
    });
}

#[test]
fn updates_are_found_and_the_old_copy_is_kept() {
    run("updates_are_found_and_the_old_copy_is_kept", || {
        all_apps();
        repo(
            "me/pack",
            &[
                ("a/SKILL.md", "v1"),
                ("a/old.txt", "x"),
                ("b/SKILL.md", "v1"),
                ("c/SKILL.md", "v1"),
            ],
        );
        for name in ["a", "b", "c"] {
            get("me/pack", Some(name), name, &["codex"]).unwrap();
        }
        assert_eq!(wait(updates(false)).unwrap()["newer"], json!([]));
        repo("me/pack", &[("a/SKILL.md", "v2"), ("b/SKILL.md", "v1")]);
        assert_eq!(
            wait(updates(false)).unwrap()["newer"],
            json!([{ "name": "a", "edited": false }]),
            "c is gone, which is fine"
        );
        fs::write(shared_dir().join("a").join("SKILL.md"), "my edit").unwrap();
        assert_eq!(
            wait(updates(false)).unwrap()["newer"],
            json!([{ "name": "a", "edited": true }])
        );

        wait(update("a".into())).unwrap();
        assert_eq!(text("codex", "a"), "v2", "the app's link shows the new one");
        assert!(!shared_dir().join("a").join("old.txt").exists());
        let removed: Vec<_> = fs::read_dir(crate::config::data_dir().join("removed_skills"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(
            fs::read_to_string(removed[0].path().join("SKILL.md")).unwrap(),
            "my edit"
        );
        assert_eq!(wait(updates(false)).unwrap()["newer"], json!([]));
        assert!(wait(update("c".into()))
            .unwrap_err()
            .contains("doesn't have"));
        assert_eq!(text("codex", "c"), "v1");
        assert!(wait(update("../a".into())).is_err());
        assert!(wait(update("none".into())).is_err());
    });
}

#[test]
fn the_list_of_repositories_can_be_changed() {
    run("the_list_of_repositories_can_be_changed", || {
        fresh_profile();
        assert!(add_source("Anthropics/Skills")
            .unwrap_err()
            .contains("already"));
        only("me/pack");
        assert!(remove_source("none/here").is_err());
        repo("me/pack", &[("a/SKILL.md", "x")]);
        fs::write(repo("me/broken", &[]).1, "nonsense").unwrap();
        add_source("me/broken").unwrap();
        let all = wait(browse(false, None)).unwrap();
        assert_eq!(
            all["skills"].as_array().unwrap().len(),
            1,
            "one bad repository doesn't hide the other"
        );
        assert!(all["sources"][1]["problem"].is_string());
        let one = |id: &str| wait(browse(false, Some(id.to_string()))).unwrap();
        assert_eq!(one("me/pack")["skills"].as_array().unwrap().len(), 1);
        assert_eq!(
            one("not/listed")["sources"],
            json!([]),
            "only repositories in the list are read"
        );
        assert_eq!(
            sources().unwrap()["sources"],
            json!(["me/pack", "me/broken"])
        );
        fs::write(
            crate::config::data_dir().join("skill_finder.json"),
            "{ broken",
        )
        .unwrap();
        assert!(
            add_source("x/y").is_err(),
            "an unreadable file is never replaced"
        );
    });
}

#[test]
fn skills_sh_results_are_checked() {
    run("skills_sh_results_are_checked", || {
        fresh_profile();
        let answer = json!({ "skills": [
            { "skillId": "pdf", "source": "anthropics/skills", "name": "pdf", "installs": 5 },
            { "skillId": "x", "source": "skills.volces.com", "name": "x", "installs": 1 },
            { "skillId": "../x", "source": "a/b", "name": "x", "installs": 1 },
            { "skillId": 5 },
            { "skillId": "bad", "source": "https://github.com@example.test/me/skills" },
            { "skillId": "NUL.txt", "source": "me/skills" },
            { "skillId": "name?arg=1", "source": "me/skills" },
        ] });
        let rows = directory_rows(&answer).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["page"], "https://skills.sh/anthropics/skills/pdf");
        assert!(directory_rows(&json!({ "error": "no" })).is_err());
        assert!(wait(search(" a ")).is_err());
    });
}

#[test]
#[ignore = "needs the internet"]
fn real_download() {
    run_ignored("real_download", || {
        all_apps();
        let all = wait(browse(false, None)).unwrap();
        println!("{}", all["sources"]);
        let found = wait(search("pdf")).unwrap();
        println!("skills.sh: {}", found["skills"].as_array().unwrap().len());
        println!(
            "{}",
            get("anthropics/skills", None, "pdf", &["claude", "codex"]).unwrap()
        );
        assert!(text("claude", "pdf").contains("description"));
        assert_eq!(wait(updates(true)).unwrap()["newer"], json!([]));
    });
}

fn run_ignored(name: &str, body: fn()) {
    if std::env::var_os("EXO_APP_SETTINGS_CHILD").is_some() {
        return body();
    }
    let home = std::env::temp_dir().join(format!("exo-real-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&home).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("shared::finder_tests::{name}"),
            "--nocapture",
            "--ignored",
        ])
        .env("EXO_APP_SETTINGS_CHILD", &home)
        .env("EXO_TEST_PROFILE", &home)
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(&home);
    println!("{}", String::from_utf8_lossy(&out.stdout));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn review_links_are_https_and_names_cannot_change_the_destination() {
    let source = Source::parse("owner/repo@dev/x").unwrap();
    assert_eq!(
        source.page("my skill/#anchor").as_deref(),
        Some("https://github.com/owner/repo/tree/dev/x/my%20skill/%23anchor")
    );
    assert_eq!(
        source.page("").as_deref(),
        Some("https://github.com/owner/repo/tree/dev/x")
    );
    assert_eq!(
        source.directory_page("a#b").as_deref(),
        Some("https://skills.sh/owner/repo/a%23b")
    );
    for name in [
        "/other",
        "invalid/../skill",
        r"bad\name",
        "foo/NUL.txt",
        "X:ads",
    ] {
        assert_eq!(source.page(name), None);
    }
    assert_ne!(
        Source::parse("a/b--c").unwrap().cached(),
        Source::parse("a--b/c").unwrap().cached()
    );
    assert_ne!(
        source.cached(),
        Source::parse("owner/repo@dev/X").unwrap().cached()
    );
}

#[test]
fn installing_does_not_replace_an_unrelated_directory_or_ambiguous_archive() {
    run(
        "installing_does_not_replace_an_unrelated_directory_or_ambiguous_archive",
        || {
            fresh_profile();
            let dir = shared_dir().join("one");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("mine"), "untouched").unwrap();
            repo("me/one", &[("SKILL.md", "skill")]);
            assert!(get("me/one", Some(""), "one", &[]).is_err());
            assert_eq!(fs::read_to_string(dir.join("mine")).unwrap(), "untouched");
            repo("me/two", &[("SKILL.md", "skill"), ("a", "1"), ("a", "2")]);
            assert!(get("me/two", Some(""), "two", &[]).is_err());
            assert!(!shared_dir().join("two").exists());
        },
    )
}

#[cfg(unix)]
#[test]
fn archive_storage_cannot_be_redirected_by_a_symlink() {
    run("archive_storage_cannot_be_redirected_by_a_symlink", || {
        let home = fresh_profile();
        let target = home.join("other");
        fs::create_dir_all(&target).unwrap();
        repo("me/one", &[("SKILL.md", "skill")]);
        std::os::unix::fs::symlink(&target, shared_dir()).unwrap();
        assert!(get("me/one", Some(""), "one", &[]).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    });
}

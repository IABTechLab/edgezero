use super::*;
use sha2::{Digest, Sha256};

#[test]
fn git_grep_status_zero_reports_its_matches() {
    assert_eq!(
        grep_result(Some(0), "fixture.rs:1:match\n", "")
            .unwrap()
            .as_deref(),
        Some("fixture.rs:1:match")
    );
    assert_eq!(grep_result(Some(0), "", "").unwrap().as_deref(), Some(""));
}

#[test]
fn git_grep_status_one_is_clean() {
    assert_eq!(grep_result(Some(1), "", "").unwrap(), None);
}

#[test]
fn git_grep_status_two_fails_closed() {
    assert!(
        grep_result(Some(2), "", "bad pattern")
            .unwrap_err()
            .to_string()
            .contains("bad pattern")
    );
}

#[test]
fn git_grep_status_128_fails_closed() {
    assert!(
        grep_result(Some(128), "", "fatal")
            .unwrap_err()
            .to_string()
            .contains("fatal")
    );
    assert!(grep_result(None, "", "").is_err());
}

#[test]
fn scan_fails_closed_when_git_grep_fails_but_file_listing_succeeds() {
    let root = tempfile::tempdir().unwrap();
    let git = || {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            r#"case "$1" in
            grep) echo 'fixture git grep failure' >&2; exit 128 ;;
            ls-files) exit 0 ;;
            *) exit 99 ;;
        esac"#,
            "fake-git",
        ]);
        command
    };
    let error = run_with_git(root.path(), git).unwrap_err().to_string();
    assert!(error.contains("fixture git grep failure"), "{error}");
}

#[test]
fn scan_uses_the_retired_git_patterns_and_pathspecs() {
    let root = tempfile::tempdir().unwrap();
    let git = || {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            r#"
            (IFS=$(printf '\037'); printf '%s\n' "$*") >> calls
            case "$1" in grep) exit 1 ;; ls-files) exit 0 ;; *) exit 99 ;; esac
        "#,
            "fake-git",
        ]);
        command
    };
    run_with_git(root.path(), git).unwrap();
    let log = fs::read_to_string(root.path().join("calls")).unwrap();
    let mut calls = log.lines().collect::<Vec<_>>();
    assert_eq!(calls.len(), 14);
    calls.sort_unstable();
    assert_eq!(
        crate::lower_hex(&Sha256::digest(calls.join("\n"))),
        "4b9c20b2c3046d78cef320bb49427ab044502313d2666caf98cad34e64d18baa"
    );
}

#[test]
fn every_retired_git_rule_rejects_its_fixture() {
    let fixtures = [
        concat!("Proxy", "Client"),
        concat!("Response", "Returned"),
        concat!("#[fastly::", "main]"),
        concat!("client.send_", "all(requests)"),
        concat!("OutboundBatch::from", "_stream"),
        "stream_to_client",
        concat!("fn config", "ure(app: &mut App) {"),
        concat!("fn build_app()", " -> App"),
        concat!(
            "response.extensions_mut()",
            ".insert(ResponseEgressCompletion::empty())"
        ),
        concat!("DetachedResponseEgressCompletion", "Factory"),
        concat!("ResponseEgressDeadline::ne", "w(deadline)"),
        concat!("deploy-sta", "ged"),
    ];
    let root = tempfile::tempdir().unwrap();
    assert_eq!(GREP_RULES.len(), fixtures.len());
    assert!(ACTIVE_SURFACES.contains(&"docs/index.md"));
    for (&(pattern, _), fixture) in GREP_RULES.iter().zip(fixtures) {
        fs::write(root.path().join("fixture.txt"), format!("{fixture}\n")).unwrap();
        let output = Command::new("git")
            .current_dir(root.path())
            .args(["grep", "--no-index", "-nE", pattern, "--", "fixture.txt"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{fixture}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains(fixture));
    }
}

#[test]
fn detached_send_tuples_match_only_the_retired_form_across_trivia() {
    let fixtures = [
        "::Send(completion)",
        "::Send\n(completion)",
        "::Send // legacy\n(completion)",
        "::Send /* legacy */ (completion)",
        ":: /* legacy */ Send(completion)",
        "\n::Send(completion)",
        " /* before */ :: /* after */ Send(completion)",
        " /* outer /* nested */ outer */ :: /* outer /* nested */ outer */ Send /* outer /* nested */ outer */ (completion)",
    ];
    let decision = "DetachedResponseEgressDecision";
    for suffix in fixtures {
        let source = format!("prologue 🌱\r\n{decision}{suffix}");
        let start = source.find(decision).unwrap();
        let end = source.find('(').unwrap() + 1;
        assert_eq!(detached_send_tuples(&source), vec![start..end], "{source}");
    }
    for source in [
        format!("{decision}::Send {{ completion, deadline }}"),
        format!("\"{decision}::\",\n\"Send(\""),
        format!("Ignore{decision}::Send(completion)"),
        format!("{decision}::Send /* unclosed (completion)"),
    ] {
        assert!(detached_send_tuples(&source).is_empty(), "{source}");
    }
}

#[test]
fn git_ls_files_keeps_tracked_tuple_and_unignored_forms_scopes_distinct() {
    let root = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    fs::create_dir(root.path().join("crates")).unwrap();
    fs::create_dir(root.path().join("docs")).unwrap();
    fs::write(root.path().join(".gitignore"), "crates/ignored.rs\n").unwrap();
    let tuple = concat!(
        "DetachedResponseEgressDecision",
        "::Send /* legacy */ (completion)"
    );
    let form = "type X = MemoryCeilingSource;";
    fs::write(
        root.path().join("docs/index.md"),
        format!("heading 🌱\r\n{tuple}\n"),
    )
    .unwrap();
    fs::write(root.path().join("crates/untracked_tuple.rs"), tuple).unwrap();
    fs::write(root.path().join("crates/untracked_form.rs"), form).unwrap();
    fs::write(root.path().join("crates/ignored.rs"), form).unwrap();
    fs::write(root.path().join("docs/out_of_scope.md"), form).unwrap();
    fs::write(root.path().join("CHANGELOG.md"), form).unwrap();
    git(&["add", "--", "docs/index.md", "CHANGELOG.md"]);
    let error = run(root.path()).unwrap_err().to_string();
    assert!(error.contains("docs/index.md:2:"), "{error}");
    assert!(error.contains("crates/untracked_form.rs:1:"), "{error}");
    for exempt in ["untracked_tuple", "ignored.rs", "out_of_scope", "CHANGELOG"] {
        assert!(!error.contains(exempt), "{error}");
    }
    fs::remove_file(root.path().join("docs/index.md")).unwrap();
    let error = run(root.path()).unwrap_err().to_string();
    assert!(error.contains("cannot read docs/index.md"), "{error}");
}

use crate::{Result, evidence::require};
use std::{collections::HashSet, fs, path::Path};
use toml::{Table, Value};

const GUIDE: &str = "CLAUDE.md";
const COMMAND: &str = ".claude/commands/check-ci.md";
const MISE: &str = "mise.toml";

fn read(root: &Path, path: &str) -> Result<String> {
    fs::read_to_string(root.join(path)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("missing {path}").into()
        } else {
            format!("cannot read {path}: {error}").into()
        }
    })
}

fn numbered_command(line: &str) -> Option<&str> {
    let (number, command) = line.split_once(". `")?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    command.strip_suffix('`')
}

// Resolve only the task shapes used by our reachable mise graph. In particular,
// documentation, comments, and commands in unrelated tasks do not count as gates.
fn reachable_commands(tasks: &Table) -> Result<HashSet<&str>> {
    fn visit<'a>(
        tasks: &'a Table,
        name: &'a str,
        active: &mut HashSet<&'a str>,
        seen: &mut HashSet<&'a str>,
        commands: &mut HashSet<&'a str>,
    ) -> Result<()> {
        if seen.contains(name) {
            return Ok(());
        }
        require(
            active.insert(name),
            format!("mise.toml has a task cycle at {name}"),
        )?;
        let task = tasks
            .get(name)
            .and_then(Value::as_table)
            .ok_or_else(|| format!("mise.toml missing [tasks.{name}]"))?;
        for key in ["depends", "depends_post"] {
            if let Some(deps) = task.get(key) {
                let invalid =
                    || format!("mise.toml tasks.{name}.{key} must be an array of task names");
                for dep in deps.as_array().ok_or_else(invalid)? {
                    visit(
                        tasks,
                        dep.as_str().ok_or_else(invalid)?,
                        active,
                        seen,
                        commands,
                    )?;
                }
            }
        }
        if let Some(run) = task.get("run") {
            if let Some(command) = run.as_str() {
                commands.insert(command.trim());
            } else {
                let invalid = || {
                    format!(
                        "mise.toml tasks.{name}.run must contain command strings or task references"
                    )
                };
                for item in run.as_array().ok_or_else(invalid)? {
                    if let Some(command) = item.as_str() {
                        commands.insert(command.trim());
                    } else {
                        let entry = item.as_table().ok_or_else(invalid)?;
                        require(entry.len() == 1, invalid())?;
                        let target = entry
                            .get("task")
                            .and_then(Value::as_str)
                            .ok_or_else(invalid)?;
                        visit(tasks, target, active, seen, commands)?;
                    }
                }
            }
        }
        active.remove(name);
        seen.insert(name);
        Ok(())
    }

    let mut commands = HashSet::new();
    visit(
        tasks,
        "ci",
        &mut HashSet::new(),
        &mut HashSet::new(),
        &mut commands,
    )?;
    Ok(commands)
}

pub(super) fn run(root: &Path) -> Result<()> {
    let guide = read(root, GUIDE)?;
    let command = read(root, COMMAND)?;
    let expected: Vec<_> = guide
        .split_terminator('\n')
        .skip_while(|line| *line != "## CI Gates")
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter_map(numbered_command)
        .collect();
    require(
        !expected.is_empty() && expected.iter().any(|command| !command.is_empty()),
        "no commands found in CLAUDE.md CI Gates section",
    )?;
    let actual: Vec<_> = command
        .split_terminator('\n')
        .filter_map(numbered_command)
        .collect();
    require(
        actual == expected,
        "ordered gate commands differ between CLAUDE.md and .claude/commands/check-ci.md",
    )?;
    let count = expected.len();
    let description = format!("Run all {count} CI gate checks locally");
    require(
        guide
            .lines()
            .any(|line| line.starts_with("| `/check-ci`") && line.contains(&description)),
        format!("CLAUDE.md /check-ci row must say: {description}"),
    )?;

    let mise: Table = toml::from_str(&read(root, MISE)?)
        .map_err(|error| format!("invalid mise.toml: {error}"))?;
    let tasks = mise
        .get("tasks")
        .and_then(Value::as_table)
        .ok_or("mise.toml missing [tasks.ci]")?;
    let commands = reachable_commands(tasks)?;
    for gate in expected {
        require(
            commands.contains(gate),
            format!("mise.toml has no task reachable from ci running: {gate}"),
        )?;
    }
    println!("CI gate docs: {count} gate commands agree");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUIDE_TEXT: &str = "# Conventions\n1. `outside-before`\n## CI Gates\n1. `cargo fmt --all -- --check`\n2. `cargo test --workspace --all-targets`\n## Commands\n1. `outside-after`\n| `/check-ci` | Run all 2 CI gate checks locally |\n";
    const COMMAND_TEXT: &str = "Run the commands below sequentially.\n1. `cargo fmt --all -- --check`\n2. `cargo test --workspace --all-targets`\n";
    const MISE_TEXT: &str = r#"
[tasks.ci]
run = [{ task = "fmt" }]
[tasks.fmt]
run = "cargo fmt --all -- --check"
depends_post = ["test"]
[tasks.test]
depends = ["workspace"]
[tasks.workspace]
run = ["cargo test --workspace --all-targets"]
"#;
    const ORDER: &str = "ordered gate commands differ";
    const NO_GATES: &str = "no commands found";
    const MISSING_TEST: &str =
        "no task reachable from ci running: cargo test --workspace --all-targets";

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(".claude/commands")).unwrap();
        for (path, text) in [
            (GUIDE, GUIDE_TEXT),
            (COMMAND, COMMAND_TEXT),
            (MISE, MISE_TEXT),
        ] {
            fs::write(root.path().join(path), text).unwrap();
        }
        root
    }

    fn assert_error(root: &Path, expected: &str) {
        let error = run(root).unwrap_err().to_string();
        assert!(
            error.contains(expected),
            "expected {expected:?}, got {error:?}"
        );
    }

    #[test]
    fn matching_commands_ignore_unrelated_numbered_examples_and_end_at_next_heading() {
        let root = fixture();
        run(root.path()).unwrap();
        fs::write(
            root.path().join(GUIDE),
            GUIDE_TEXT.replace("## Commands", "## CI Gates follow-up"),
        )
        .unwrap();
        run(root.path()).unwrap();
    }

    #[test]
    fn rejects_missing_inputs() {
        for path in [GUIDE, COMMAND, MISE] {
            let root = fixture();
            fs::remove_file(root.path().join(path)).unwrap();
            assert_error(root.path(), &format!("missing {path}"));
        }
    }

    #[test]
    fn rejects_drift_order_missing_commands_and_missing_table_row() {
        let reversed =
            "1. `cargo test --workspace --all-targets`\n2. `cargo fmt --all -- --check`\n";
        for (path, text, diagnostic) in [
            (
                GUIDE,
                GUIDE_TEXT.replace("fmt --all -- --check", "fmt --all"),
                ORDER,
            ),
            (
                COMMAND,
                COMMAND_TEXT.replace("fmt --all -- --check", "fmt --all"),
                ORDER,
            ),
            (COMMAND, reversed.into(), ORDER),
            (
                GUIDE,
                GUIDE_TEXT.replace("## CI Gates", "## Other checks"),
                NO_GATES,
            ),
            (
                GUIDE,
                GUIDE_TEXT.replace(
                    "1. `cargo fmt --all -- --check`\n2. `cargo test --workspace --all-targets`\n",
                    "",
                ),
                NO_GATES,
            ),
            (COMMAND, "Run checks.\n".into(), ORDER),
            (
                GUIDE,
                GUIDE_TEXT.replace("| `/check-ci` |", "| `/other` |"),
                "/check-ci row must say",
            ),
        ] {
            let root = fixture();
            fs::write(root.path().join(path), text).unwrap();
            assert_error(root.path(), diagnostic);
        }
    }

    #[test]
    fn matching_added_gate_updates_the_display_count_and_mise() {
        let root = fixture();
        let guide = root.path().join(GUIDE);
        let extra = "3. `cargo check --workspace`\n";
        fs::write(root.path().join(COMMAND), format!("{COMMAND_TEXT}{extra}")).unwrap();
        assert_error(root.path(), ORDER);
        let text = GUIDE_TEXT.replace("## Commands", &format!("{extra}## Commands"));
        fs::write(&guide, &text).unwrap();
        assert_error(root.path(), "Run all 3 CI gate checks locally");
        fs::write(&guide, text.replace("Run all 2", "Run all 3")).unwrap();
        assert_error(
            root.path(),
            "no task reachable from ci running: cargo check --workspace",
        );
        fs::write(
            root.path().join(MISE),
            MISE_TEXT.replace(
                "[\"cargo test --workspace --all-targets\"]",
                "[\"cargo test --workspace --all-targets\", \"cargo check --workspace\"]",
            ),
        )
        .unwrap();
        run(root.path()).unwrap();
    }

    #[test]
    fn gate_must_be_a_reachable_command_not_just_a_substring() {
        for text in [
            "[tasks.ci]\nrun = 'cargo fmt --all -- --check'\n# cargo test --workspace --all-targets\n",
            "[tasks.ci]\nrun = 'cargo fmt --all -- --check'\n[tasks.other]\nrun = 'cargo test --workspace --all-targets'\n",
            "[tasks.ci]\nrun = ['cargo fmt --all -- --check', 'echo cargo test --workspace --all-targets']\n",
        ] {
            let root = fixture();
            fs::write(root.path().join(MISE), text).unwrap();
            assert_error(root.path(), MISSING_TEST);
        }
    }

    #[test]
    fn rejects_invalid_or_broken_reachable_task_graphs() {
        for (text, diagnostic) in [
            ("run = [", "invalid mise.toml"),
            ("[tasks.other]\nrun = 'echo'", "missing [tasks.ci]"),
            (
                "[tasks.ci]\nrun = [{ task = 'missing' }]",
                "missing [tasks.missing]",
            ),
            ("[tasks.ci]\ndepends = ['ci']", "task cycle at ci"),
            (
                "[tasks.ci]\ndepends_post = [42]",
                "depends_post must be an array of task names",
            ),
            (
                "[tasks.ci]\nrun = [{ cmd = 'echo' }]",
                "run must contain command strings or task references",
            ),
        ] {
            let root = fixture();
            fs::write(root.path().join(MISE), text).unwrap();
            assert_error(root.path(), diagnostic);
        }
    }
}

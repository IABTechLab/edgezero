//! `edgezero tools check --ci`: GitHub workflow jobs that run a tool before a
//! step pins its version, and so use whatever the runner image provides.
//!
//! Steps are read in order, and local composite actions are followed. A step's
//! `if:` is not evaluated, and reusable workflows are checked as files of
//! their own.

use crate::tooling::{parse_tool_versions, rust_toolchain_channel};
use serde_yaml_ng::Value as Yaml;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item};

/// The mise config files an app commits, the one that wins first.
const MISE_CONFIGS: [&str; 6] = [
    "mise.toml",
    ".mise.toml",
    "mise/config.toml",
    ".mise/config.toml",
    ".config/mise.toml",
    ".config/mise/config.toml",
];

/// A tool a setup step can pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Fastly,
    Node,
    Rust,
    Spin,
}

impl Tool {
    const ALL: [Self; 4] = [Self::Fastly, Self::Node, Self::Rust, Self::Spin];

    /// The tool a mise config, `.tool-versions` or `mise install` names.
    fn from_mise(name: &str) -> Option<Self> {
        let short = ["core:", "github:", "aqua:", "ubi:"]
            .iter()
            .find_map(|backend| name.strip_prefix(backend))
            .unwrap_or(name);
        match short {
            "fastly" | "fastly/cli" => Some(Self::Fastly),
            "node" | "nodejs" => Some(Self::Node),
            "rust" => Some(Self::Rust),
            "spin" | "spinframework/spin" | "fermyon/spin" => Some(Self::Spin),
            _ => None,
        }
    }

    /// The tool's name in mise.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Fastly => "fastly",
            Self::Node => "node",
            Self::Rust => "rust",
            Self::Spin => "spin",
        }
    }
}

/// A job's first use of a tool that no earlier step pins.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unpinned {
    pub command: &'static str,
    pub job: String,
    pub tool: Tool,
}

/// Where `mise install` finds the version of a tool named without one.
struct MiseConfig {
    configs: Vec<DocumentMut>,
    tool_versions: BTreeMap<String, String>,
}

impl MiseConfig {
    /// Whether the config gives `tool` a version: in `[tools]`, in
    /// `.tool-versions`, or through `EdgeZero`'s own config when it includes that.
    fn pins(&self, tool: Tool) -> bool {
        let spec = self.configs.iter().find_map(|config| {
            let tools = config.get("tools")?.as_table_like()?;
            tools
                .iter()
                .find(|(name, _)| Tool::from_mise(name) == Some(tool))
                .map(|(_, spec)| names_version(spec))
        });
        let listed = || {
            self.tool_versions
                .iter()
                .find(|(name, _)| Tool::from_mise(name) == Some(tool))
                .map(|(_, version)| is_version(version))
        };
        spec.or_else(listed)
            .unwrap_or_else(|| self.configs.iter().any(includes_edgezero))
    }

    /// The app's config in `dir`. `jdx/mise-action` can write `mise.toml` and
    /// `.tool-versions` itself, from the inputs in `with`.
    fn read(dir: &Path, with: Option<&Yaml>) -> Self {
        let input = |name: &str| {
            with.and_then(|inputs| inputs.get(name))
                .and_then(scalar)
                .filter(|text| !text.trim().is_empty())
        };
        let file = |name: &str| fs::read_to_string(dir.join(name)).ok();
        let written = input("mise_toml");
        let committed = MISE_CONFIGS
            .iter()
            .skip(usize::from(written.is_some()))
            .filter_map(|name| file(name));
        let configs = written
            .into_iter()
            .chain(committed)
            .filter_map(|text| text.parse().ok())
            .collect();
        let tool_versions = input("tool_versions")
            .or_else(|| file(".tool-versions"))
            .unwrap_or_default();
        Self {
            configs,
            tool_versions: parse_tool_versions(&tool_versions),
        }
    }
}

struct Scan<'dir> {
    /// The local actions being read, so one that uses itself ends the scan.
    actions: Vec<PathBuf>,
    dir: &'dir Path,
    pinned: Vec<Tool>,
    unpinned: Vec<(Tool, &'static str)>,
}

impl Scan<'_> {
    /// Read a composite action in the app. Any other local path, such as one
    /// inside a second checkout, can't be read here and pins nothing.
    fn local_action(&mut self, uses: &str) -> Result<(), String> {
        let action = self.dir.join(uses);
        if self.actions.contains(&action) {
            return Ok(());
        }
        let Some((path, text)) = ["action.yml", "action.yaml"].iter().find_map(|name| {
            let path = action.join(name);
            fs::read_to_string(&path).ok().map(|text| (path, text))
        }) else {
            return Ok(());
        };
        let doc: Yaml =
            serde_yaml_ng::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
        self.actions.push(action);
        self.steps(doc.get("runs").and_then(|runs| runs.get("steps")))?;
        self.actions.pop();
        Ok(())
    }

    fn script(&mut self, script: &str) {
        for command in script.lines().flat_map(|line| line.split("&&")) {
            let words: Vec<&str> = command.split_whitespace().collect();
            let Some((first, args)) = words.split_first() else {
                continue;
            };
            if let ("mise", Some((&"install", names))) = (*first, args.split_first()) {
                let config = MiseConfig::read(self.dir, None);
                self.pinned
                    .extend(pinned_by_mise(names.iter().copied(), &config));
            }
            if *first == "rustup" && rustup_pins(args, self.dir) {
                self.pinned.push(Tool::Rust);
            }
            let Some((name, tool)) = tool_command(first, args.first().copied()) else {
                continue;
            };
            let known = self.pinned.contains(&tool)
                || self.unpinned.iter().any(|(reported, _)| *reported == tool);
            if !known {
                self.unpinned.push((tool, name));
            }
        }
    }

    fn steps(&mut self, steps: Option<&Yaml>) -> Result<(), String> {
        for step in steps.and_then(Yaml::as_sequence).into_iter().flatten() {
            if let Some(uses) = step.get("uses").and_then(Yaml::as_str) {
                if uses.starts_with("./") {
                    self.local_action(uses)?;
                } else {
                    self.pinned
                        .extend(pinned_by_action(uses, step.get("with"), self.dir));
                }
            }
            if let Some(script) = step.get("run").and_then(Yaml::as_str) {
                self.script(script);
            }
        }
        Ok(())
    }
}

/// The unpinned tools in one workflow of the app in `dir`.
pub(crate) fn unpinned_tools(dir: &Path, workflow: &str) -> Result<Vec<Unpinned>, String> {
    let doc: Yaml = serde_yaml_ng::from_str(workflow).map_err(|err| err.to_string())?;
    let mut found = Vec::new();
    for (job, body) in doc
        .get("jobs")
        .and_then(Yaml::as_mapping)
        .into_iter()
        .flatten()
    {
        let mut scan = Scan {
            actions: Vec::new(),
            dir,
            pinned: Vec::new(),
            unpinned: Vec::new(),
        };
        scan.steps(body.get("steps"))?;
        found.extend(scan.unpinned.into_iter().map(|(tool, command)| Unpinned {
            command,
            job: scalar(job).unwrap_or_default(),
            tool,
        }));
    }
    Ok(found)
}

/// The tool a command needs. Wrangler is an npm package, so it runs on Node.
/// `rustup` counts where it changes or runs a toolchain that must exist
/// already, not where it chooses one (`rustup default`, `rustup toolchain`).
fn tool_command(command: &str, argument: Option<&str>) -> Option<(&'static str, Tool)> {
    match command {
        "cargo" => Some(("cargo", Tool::Rust)),
        "rustup" if matches!(argument, Some("component" | "run" | "target")) => {
            Some(("rustup", Tool::Rust))
        }
        "npm" => Some(("npm", Tool::Node)),
        "npx" => Some(("npx", Tool::Node)),
        "wrangler" => Some(("wrangler", Tool::Node)),
        "fastly" => Some(("fastly", Tool::Fastly)),
        "spin" => Some(("spin", Tool::Spin)),
        _ => None,
    }
}

/// Whether a `rustup` command chooses the toolchain by version: written out,
/// in a variable, or in the app's toolchain file.
fn rustup_pins(args: &[&str], dir: &Path) -> bool {
    let names = match args {
        ["toolchain", "install"] => return has_toolchain_file(dir),
        ["toolchain", "install", names @ ..]
        | ["default" | "install", names @ ..]
        | ["override", "set", names @ ..] => names,
        _ => return false,
    };
    names
        .iter()
        .find(|name| !name.starts_with('-'))
        .is_some_and(|name| name.contains('$') || is_version(name))
}

/// Whether the app's `rust-toolchain.toml` or `rust-toolchain` names a version.
fn has_toolchain_file(dir: &Path) -> bool {
    dir.join("rust-toolchain").is_file()
        || rust_toolchain_channel(dir).is_some_and(|channel| is_version(&channel))
}

/// The tools a published setup action pins. An action that names no version
/// installs the newest one, or keeps the runner's, and pins nothing.
fn pinned_by_action(uses: &str, with: Option<&Yaml>, dir: &Path) -> Vec<Tool> {
    let (action, git_ref) = uses.split_once('@').unwrap_or((uses, ""));
    let input = |name: &str| {
        with.and_then(|inputs| inputs.get(name))
            .and_then(scalar)
            .filter(|text| !text.trim().is_empty())
    };
    let versioned = |name: &str| input(name).is_some_and(|text| is_version(&text));
    let (tool, pinned) = match action.to_ascii_lowercase().as_str() {
        "jdx/mise-action" => {
            if input("install").as_deref() == Some("false") {
                return Vec::new();
            }
            let install_args = input("install_args").unwrap_or_default();
            let config = MiseConfig::read(dir, with);
            return pinned_by_mise(install_args.split_whitespace(), &config);
        }
        "actions/setup-node" => (
            Tool::Node,
            input("node-version").map_or_else(
                || input("node-version-file").is_some(),
                |text| is_version(&text),
            ),
        ),
        // The ref names the toolchain, except for a commit.
        "dtolnay/rust-toolchain" => (
            Tool::Rust,
            input("toolchain").map_or_else(
                || is_version(git_ref) && !is_commit(git_ref),
                |text| is_version(&text),
            ),
        ),
        "actions-rust-lang/setup-rust-toolchain" => (
            Tool::Rust,
            input("toolchain").map_or_else(|| has_toolchain_file(dir), |text| is_version(&text)),
        ),
        "fastly/compute-actions/setup" => (Tool::Fastly, versioned("cli_version")),
        "fermyon/actions/spin/setup" | "spinframework/actions/spin/setup" => {
            (Tool::Spin, versioned("version"))
        }
        _ => return Vec::new(),
    };
    if pinned { vec![tool] } else { Vec::new() }
}

/// The tools `mise install` pins. One named with a version needs a real one.
/// One named without, or every tool when it names none, takes its version from
/// the config.
fn pinned_by_mise<'arg>(args: impl Iterator<Item = &'arg str>, config: &MiseConfig) -> Vec<Tool> {
    let named: Vec<(Option<Tool>, Option<&str>)> = args
        .filter(|arg| !arg.starts_with('-'))
        .map(|arg| {
            let spec = arg.trim_matches(['"', '\'']);
            match spec.split_once('@') {
                Some((name, version)) => (Tool::from_mise(name), Some(version)),
                None => (Tool::from_mise(spec), None),
            }
        })
        .collect();
    Tool::ALL
        .into_iter()
        .filter(|tool| {
            if named.is_empty() {
                return config.pins(*tool);
            }
            named.iter().any(|(name, version)| {
                *name == Some(*tool)
                    && version.map_or_else(
                        || config.pins(*tool),
                        |text| text.contains('$') || is_version(text),
                    )
            })
        })
        .collect()
}

/// Whether a `[tools]` value gives a version: `"1.2"`, `{ version = "1.2" }`, or
/// a list of those.
fn names_version(spec: &Item) -> bool {
    if let Some(list) = spec.as_array() {
        return list
            .iter()
            .all(|entry| names_version(&Item::Value(entry.clone())));
    }
    spec.as_str()
        .or_else(|| spec.get("version").and_then(Item::as_str))
        .is_some_and(is_version)
}

/// Whether a mise config includes `EdgeZero`'s, which pins every [`Tool`].
fn includes_edgezero(config: &DocumentMut) -> bool {
    let is_edgezero = |path: &str| path.contains("mise/edgezero.toml");
    config.get("include").is_some_and(|include| {
        include.as_str().is_some_and(is_edgezero)
            || include.as_array().is_some_and(|paths| {
                paths
                    .iter()
                    .any(|path| path.as_str().is_some_and(is_edgezero))
            })
    })
}

/// Whether `text` names a version, not a moving channel such as `stable` or
/// `lts/*`. An expression counts, in a workflow or a mise config: it reads the
/// pin from somewhere else.
fn is_version(text: &str) -> bool {
    text.contains("{{") || text.contains(|ch: char| ch.is_ascii_digit())
}

fn is_commit(git_ref: &str) -> bool {
    git_ref.len() == 40 && git_ref.chars().all(|ch| ch.is_ascii_hexdigit())
}

/// A YAML scalar as text: `node-version: 26` is a number.
fn scalar(value: &Yaml) -> Option<String> {
    match value {
        Yaml::String(text) => Some(text.clone()),
        Yaml::Number(number) => Some(number.to_string()),
        Yaml::Bool(flag) => Some(flag.to_string()),
        Yaml::Null | Yaml::Sequence(_) | Yaml::Mapping(_) | Yaml::Tagged(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tooling::INCLUDE_TEMPLATE;

    /// The unpinned tools of a one-job workflow with these steps.
    fn unpinned_in(dir: &Path, steps: &str) -> Vec<(Tool, &'static str)> {
        let workflow = format!("jobs:\n  job:\n    steps:\n{steps}");
        unpinned_tools(dir, &workflow)
            .unwrap()
            .into_iter()
            .map(|found| (found.tool, found.command))
            .collect()
    }

    fn unpinned(steps: &str) -> Vec<(Tool, &'static str)> {
        let dir = tempfile::tempdir().unwrap();
        unpinned_in(dir.path(), steps)
    }

    #[test]
    fn each_tool_needs_its_own_setup() {
        let node_only = "
      - uses: actions/setup-node@v6
        with: { node-version: 26.15.0 }
      - run: cargo build
";
        assert_eq!(unpinned(node_only), [(Tool::Rust, "cargo")]);
        let rust_only = "
      - uses: dtolnay/rust-toolchain@1.100.1
      - run: npm ci
      - run: cargo build
";
        assert_eq!(unpinned(rust_only), [(Tool::Node, "npm")]);
        let neither = "
      - run: |
          npm ci && cargo build
          npx wrangler deploy
          fastly compute build
          spin build
";
        assert_eq!(
            unpinned(neither),
            [
                (Tool::Node, "npm"),
                (Tool::Rust, "cargo"),
                (Tool::Fastly, "fastly"),
                (Tool::Spin, "spin"),
            ]
        );
    }

    #[test]
    fn a_tool_must_be_pinned_before_its_first_use() {
        let late = "
      - run: cargo build
      - uses: dtolnay/rust-toolchain@1.100.1
      - run: cargo test
";
        assert_eq!(unpinned(late), [(Tool::Rust, "cargo")]);
    }

    #[test]
    fn a_setup_action_counts_only_with_a_version() {
        for (setup, pinned) in [
            ("actions/setup-node@v6", false),
            (
                "actions/setup-node@v6\n        with: { node-version: lts/* }",
                false,
            ),
            (
                "actions/setup-node@v6\n        with: { node-version: '' }",
                false,
            ),
            (
                "actions/setup-node@v6\n        with: { node-version: 26 }",
                true,
            ),
            (
                "actions/setup-node@v6\n        with: { node-version-file: .nvmrc }",
                true,
            ),
            (
                "actions/setup-node@v6\n        with: { node-version: \"${{ steps.pin.outputs.node }}\" }",
                true,
            ),
        ] {
            let steps = format!("\n      - uses: {setup}\n      - run: npm ci\n");
            assert_eq!(unpinned(&steps).is_empty(), pinned, "{setup}");
        }
        for (setup, pinned) in [
            ("dtolnay/rust-toolchain@stable", false),
            ("dtolnay/rust-toolchain@nightly-2026-12-01", true),
            (
                "dtolnay/rust-toolchain@29eef336d9b2848a0b548edc03f92a220660cdb8",
                false,
            ),
            (
                "dtolnay/rust-toolchain@29eef336d9b2848a0b548edc03f92a220660cdb8\n        with: { toolchain: 1.100.1 }",
                true,
            ),
            ("actions-rust-lang/setup-rust-toolchain@v1", false),
            (
                "actions-rust-lang/setup-rust-toolchain@v1\n        with: { toolchain: stable }",
                false,
            ),
            (
                "actions-rust-lang/setup-rust-toolchain@v1\n        with: { toolchain: 1.100.1 }",
                true,
            ),
        ] {
            let steps = format!("\n      - uses: {setup}\n      - run: cargo build\n");
            assert_eq!(unpinned(&steps).is_empty(), pinned, "{setup}");
        }
        let platforms = "
      - uses: fastly/compute-actions/setup@v11
        with: { cli_version: v17.3.0 }
      - uses: fermyon/actions/spin/setup@v1
      - run: fastly version
      - run: spin --version
";
        assert_eq!(unpinned(platforms), [(Tool::Spin, "spin")]);
    }

    #[test]
    fn setup_rust_toolchain_reads_the_apps_toolchain_file() {
        let dir = tempfile::tempdir().unwrap();
        let steps = "
      - uses: actions-rust-lang/setup-rust-toolchain@v1
      - run: cargo build
";
        let file = dir.path().join("rust-toolchain.toml");
        fs::write(&file, "[toolchain]\nchannel = \"stable\"\n").unwrap();
        assert_eq!(unpinned_in(dir.path(), steps), [(Tool::Rust, "cargo")]);
        fs::write(&file, "[toolchain]\nchannel = \"1.98.1\"\n").unwrap();
        assert_eq!(unpinned_in(dir.path(), steps), []);
    }

    /// Whether `setup`, a step of the app with these files, pins Node.
    fn pins_node(files: &[(&str, &str)], setup: &str) -> bool {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let steps = format!("\n      - {setup}\n      - run: npm ci\n");
        unpinned_in(dir.path(), &steps).is_empty()
    }

    #[test]
    fn a_mise_install_needs_a_version_for_what_it_names() {
        for (names, pinned) in [
            ("node@26.15.0", true),
            ("nodejs@26 shfmt", true),
            ("core:node@26", true),
            ("node@$NODE_VERSION", true),
            ("node@latest", false),
            ("node@lts", false),
            ("node", false),
            ("rust@1.100.1", false),
            ("--locked", false),
        ] {
            let shell = format!("run: mise install {names}");
            assert_eq!(pins_node(&[], &shell), pinned, "{shell}");
            let action =
                format!("uses: jdx/mise-action@v5\n        with: {{ install_args: {names} }}");
            assert_eq!(pins_node(&[], &action), pinned, "{action}");
        }
        assert!(pins_node(
            &[],
            "run: mise install \"node@26\" 'rust@1.100.1'"
        ));
        assert!(!pins_node(&[], "run: mise install"));
        assert!(!pins_node(&[], "uses: jdx/mise-action@v5"));
    }

    #[test]
    fn a_mise_install_without_versions_goes_by_the_apps_config() {
        let include = format!("include = [\"{INCLUDE_TEMPLATE}\"]\n");
        let include_but_latest = format!("{include}[tools]\nnode = \"latest\"\n");
        let pinned: [&[(&str, &str)]; 7] = [
            &[("mise.toml", "[tools]\nnode = \"26\"\n")],
            &[("mise.toml", "tools.node = { version = \"26\" }\n")],
            &[("mise.toml", "[tools]\nnode = [\"26\", \"24\"]\n")],
            &[("mise.toml", "[tools]\nnode = \"{{ env.NODE }}\"\n")],
            &[(".config/mise.toml", "[tools]\n\"core:node\" = \"26\"\n")],
            &[(".tool-versions", "nodejs 26.15.0\n")],
            &[("mise.toml", &include)],
        ];
        let floating: [&[(&str, &str)]; 5] = [
            &[("mise.toml", "[tools]\nnode = \"latest\"\n")],
            &[("mise.toml", "[tools]\nrust = \"1.100.1\"\n")],
            &[(".tool-versions", "nodejs latest\n")],
            &[("mise.toml", &include_but_latest)],
            // mise.toml wins over .tool-versions.
            &[
                ("mise.toml", "[tools]\nnode = \"lts\"\n"),
                (".tool-versions", "nodejs 26.15.0\n"),
            ],
        ];
        let cases = pinned.iter().map(|files| (files, true));
        for (files, expected) in cases.chain(floating.iter().map(|files| (files, false))) {
            for setup in [
                "run: mise install",
                "run: mise install node",
                "uses: jdx/mise-action@v5",
                "uses: jdx/mise-action@v5\n        with: { install_args: node }",
            ] {
                assert_eq!(pins_node(files, setup), expected, "{files:?} {setup}");
            }
            let off = "uses: jdx/mise-action@v5\n        with: { install: false }";
            assert!(!pins_node(files, off), "{files:?} {off}");
        }
    }

    #[test]
    fn mise_action_uses_the_config_it_is_given() {
        let latest: &[(&str, &str)] = &[("mise.toml", "[tools]\nnode = \"latest\"\n")];
        for (files, input, pinned) in [
            (latest, "mise_toml: \"tools.node = '26'\"", true),
            (&[], "mise_toml: \"tools.node = 'lts'\"", false),
            (&[], "tool_versions: nodejs 26.15.0", true),
            (latest, "mise_toml: ''", false),
            (
                &[(".tool-versions", "nodejs 26\n")],
                "tool_versions: ''",
                true,
            ),
        ] {
            let action = format!("uses: jdx/mise-action@v5\n        with: {{ {input} }}");
            assert_eq!(pins_node(files, &action), pinned, "{input}");
        }
    }

    #[test]
    fn edgezeros_own_mise_config_pins_every_tool() {
        let config = MiseConfig {
            configs: vec![include_str!("../../../mise/edgezero.toml").parse().unwrap()],
            tool_versions: BTreeMap::new(),
        };
        for tool in Tool::ALL {
            assert!(config.pins(tool), "{}", tool.name());
        }
    }

    #[test]
    fn rustup_pins_a_versioned_toolchain() {
        for (rustup, expected) in [
            (
                "rustup toolchain install \"$RUST_VERSION\" --profile minimal",
                None,
            ),
            ("rustup toolchain install 1.100.1", None),
            ("true && rustup default 1.100.1", None),
            ("rustup toolchain install stable", Some("cargo")),
            ("rustup toolchain install", Some("cargo")),
            ("rustup default none", Some("cargo")),
            ("rustup target add wasm32-wasip1", Some("rustup")),
        ] {
            let steps = format!("\n      - run: {rustup}\n      - run: cargo build\n");
            let expected_tools: Vec<_> = expected
                .map(|name| (Tool::Rust, name))
                .into_iter()
                .collect();
            assert_eq!(unpinned(&steps), expected_tools, "{rustup}");
        }
    }

    #[test]
    fn local_composite_actions_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let action = |name: &str, steps: &str| {
            let path = dir.path().join(".github/actions").join(name);
            fs::create_dir_all(&path).unwrap();
            let text = format!("runs:\n  using: composite\n  steps:\n{steps}");
            fs::write(path.join("action.yml"), text).unwrap();
        };
        action(
            "setup-rust",
            "    - uses: actions-rust-lang/setup-rust-toolchain@v1
      with: { toolchain: \"${{ steps.pin.outputs.rust }}\" }\n",
        );
        // Uses itself too, which must not loop.
        action(
            "build",
            "    - uses: ./.github/actions/setup-rust
    - uses: ./.github/actions/build
    - run: cargo build
      shell: bash
    - run: npm ci
      shell: bash\n",
        );
        let steps = "
      - uses: ./.github/actions/build
      - uses: ./not-checked-out/action
      - run: cargo test
";
        assert_eq!(unpinned_in(dir.path(), steps), [(Tool::Node, "npm")]);
        action("broken", "    - run: [\n");
        let broken = "jobs: { job: { steps: [{ uses: ./.github/actions/broken }] } }";
        let err = unpinned_tools(dir.path(), broken).unwrap_err();
        assert!(err.contains("broken/action.yml"), "{err}");
    }

    #[test]
    fn jobs_are_read_as_yaml_not_by_indentation() {
        let workflow = "
on: [push]
jobs:
    # uses: jdx/mise-action@v5
    good: # pinned
        steps:
            - uses: jdx/mise-action@v5
              with: { install_args: rust@1.100.1 }
            - run: cargo test
    bad: # not pinned
        steps:
        # uses: jdx/mise-action@v5
        - name: build
          run: >-
            cargo
            build
        - uses: actions/setup-node@v6
    reused:
        uses: ./.github/workflows/other.yml
";
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            unpinned_tools(dir.path(), workflow).unwrap(),
            [Unpinned {
                command: "cargo",
                job: "bad".to_owned(),
                tool: Tool::Rust,
            }]
        );
        unpinned_tools(dir.path(), "jobs: [").unwrap_err();
    }
}

//! `EdgeZero` CLI binary — a thin wrapper over the `edgezero_cli` library.

#[cfg(feature = "cli")]
fn main() {
    use clap::Parser as _;
    use edgezero_cli::args::{self, Args, Command, ConfigCmd};
    use edgezero_cli::stream::info_line;
    use edgezero_cli::tooling::{self, ToolingCli};
    use std::env;
    use std::process;

    // `env` and `tools` have their own parser so `Command` stays unchanged.
    if tooling::is_tooling_command(env::args()) {
        edgezero_cli::init_cli_logger();
        if let Err(err) = tooling::run(ToolingCli::parse()) {
            #[expect(
                clippy::print_stderr,
                reason = "terminal command errors must remain visible when runtime logging is Off"
            )]
            {
                eprintln!("[edgezero] {err}");
            };
            process::exit(1);
        }
        return;
    }
    let cmd = Args::parse().cmd;
    #[cfg(feature = "demo-example")]
    if !matches!(&cmd, Command::Demo) {
        edgezero_cli::init_cli_logger();
    }
    #[cfg(not(feature = "demo-example"))]
    edgezero_cli::init_cli_logger();
    let result = match cmd {
        Command::Auth(cmd_args) => edgezero_cli::run_auth(&cmd_args),
        Command::Build(cmd_args) => edgezero_cli::run_build(&cmd_args),
        // `config push` and `config diff` require a typed app-config struct
        // (`C`) that only downstream CLIs own.  The bundled binary catches the
        // invocation, prints the pointer text, and exits 2 so callers can
        // distinguish "wrong binary" from a runtime error (exit 1).
        Command::Config(ConfigCmd::Push(_) | ConfigCmd::Diff(_)) => {
            #[expect(
                clippy::print_stderr,
                reason = "intentional: pointer text must reach the user even when \
                          stdout is piped"
            )]
            {
                eprintln!("{}", args::STUB_POINTER_AFTER_HELP);
            };
            process::exit(2);
        }
        // `config gc` needs no typed app-config -- it reclaims unreferenced
        // chunk entries by inspecting the store -- so it runs in-band here.
        Command::Config(ConfigCmd::Gc(cmd_args)) => edgezero_cli::run_config_gc(&cmd_args),
        Command::Config(ConfigCmd::Validate(cmd_args)) => {
            edgezero_cli::run_config_validate(&cmd_args)
        }
        Command::Deploy(cmd_args) => edgezero_cli::run_deploy(&cmd_args),
        #[cfg(feature = "demo-example")]
        Command::Demo => edgezero_cli::run_demo(),
        Command::Healthcheck(cmd_args) => edgezero_cli::run_healthcheck(&cmd_args),
        Command::ActiveVersion(cmd_args) => edgezero_cli::run_active_version(&cmd_args),
        Command::New(cmd_args) => edgezero_cli::run_new(&cmd_args),
        Command::Rollback(cmd_args) => edgezero_cli::run_rollback(&cmd_args),
        Command::Provision(cmd_args) => {
            let result = edgezero_cli::run_provision(&cmd_args);
            // The bundled binary can't write typed `#[secret]`
            // placeholders (no `C`); point the operator at the generated
            // CLI for that follow-up. Skip on dry-run so the preview
            // isn't cluttered, and only for local provisioning.
            if result.is_ok() && cmd_args.local && !cmd_args.dry_run {
                info_line(args::PROVISION_TYPED_FOLLOWUP);
            }
            result
        }
        Command::Serve(cmd_args) => edgezero_cli::run_serve(&cmd_args),
    };
    if let Err(err) = result {
        #[expect(
            clippy::print_stderr,
            reason = "terminal command errors must remain visible when runtime logging is Off"
        )]
        {
            eprintln!("[edgezero] {err}");
        };
        process::exit(1);
    }
}

#[cfg(not(feature = "cli"))]
fn main() {
    use log::LevelFilter;
    use simple_logger::SimpleLogger;
    let _logger_init = SimpleLogger::new()
        .with_level(LevelFilter::Error)
        .without_timestamps()
        .init();
    log::error!("edgezero-cli built without `cli` feature. Rebuild with `--features cli`.");
}

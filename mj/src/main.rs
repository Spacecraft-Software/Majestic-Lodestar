// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `mj` — Majestic, Concept C1 (*Lodestar*).

#![expect(
    clippy::result_large_err,
    reason = "CliError carries the whole error object; failures are cold paths, and boxing it would complicate every construction site for no measured gain"
)]

mod cli;
mod doctor;
mod ed;
mod headless;
mod ident;
mod ops;
mod session;
mod surface;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode as ProcessExit;

use clap::Parser;
use majestic_cli::diag::{Diagnostic, Severity};
use majestic_cli::envelope::{self, CliError, Metadata, Response};
use majestic_cli::exit::{ExitCode, FailureClass};
use majestic_cli::mode::{ColorWhen, FlagInputs, OutputMode, Requested, Ttys};
use serde_json::Value;

use crate::cli::{Cli, Sub};

fn main() -> ProcessExit {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let command = argv
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    let cli = match parse(&argv, &command) {
        Ok(cli) => cli,
        Err(exit) => return exit,
    };
    let mode = match resolve(&cli, &command) {
        Ok(mode) => mode,
        Err(exit) => return exit,
    };
    dispatch(&cli, &mode, &command)
}

/// Parses the command line, refusing a control character in any argument
/// (PRD #1 §6.10 input hardening) and answering a usage error at exit 2.
fn parse(argv: &[OsString], command: &str) -> Result<Cli, ProcessExit> {
    let machine_hint = machine_before_parse(argv);
    if let Some(bad) = argv
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy())
        .find(|a| envelope::has_forbidden_control(a))
    {
        let error = CliError::usage(
            format!(
                "an argument carries a control character: {}",
                envelope::echo(&bad)
            ),
            "mj --help",
        );
        return Err(fail(&error, machine_hint, command));
    }
    Cli::try_parse_from(argv).map_err(|e| {
        use clap::error::ErrorKind;
        if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
            let _ = io::stdout().write_all(e.render().to_string().as_bytes());
            return ProcessExit::SUCCESS;
        }
        let message = e.render().to_string();
        let first = message.lines().next().unwrap_or("invalid arguments");
        let error = CliError::usage(first.trim_start_matches("error: "), "mj --help");
        fail(&error, machine_hint, command)
    })
}

/// Which standard streams are terminals.
fn ttys() -> Ttys {
    Ttys {
        stdin: io::stdin().is_terminal(),
        stdout: io::stdout().is_terminal(),
        stderr: io::stderr().is_terminal(),
    }
}

/// Whether the cascade will choose machine mode, decided before the command
/// line parses, so a usage error is reported in the same mode as any other
/// failure: the environment and the terminals need no parse, and `--json`
/// and `--format` are read straight from the arguments.
fn machine_before_parse(argv: &[OsString]) -> bool {
    let mut json = false;
    let mut format = None;
    let mut rest = argv
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned());
    while let Some(arg) = rest.next() {
        if arg == "--json" {
            json = true;
        } else if arg == "--format" {
            format = rest.next();
        } else if let Some(value) = arg.strip_prefix("--format=") {
            format = Some(value.to_owned());
        }
    }
    let flags = FlagInputs {
        format: format.as_deref().and_then(|f| Requested::parse(f).ok()),
        json,
        ..FlagInputs::default()
    };
    OutputMode::detect(&flags, |k: &str| std::env::var_os(k), ttys()).is_machine()
}

/// Resolves the output mode once, and refuses the formats this build does
/// not provide.
fn resolve(cli: &Cli, command: &str) -> Result<OutputMode, ProcessExit> {
    let flags = FlagInputs {
        format: cli.format.as_deref().and_then(|f| Requested::parse(f).ok()),
        json: cli.json,
        color: if cli.no_color {
            ColorWhen::Never
        } else {
            cli.color
                .as_deref()
                .and_then(|c| ColorWhen::parse(c).ok())
                .unwrap_or_default()
        },
        verbose: cli.verbose,
        quiet: cli.quiet,
    };
    let ttys = ttys();
    let mode = OutputMode::detect(&flags, |k: &str| std::env::var_os(k), ttys);
    if let Some(reason) = mode.explore_fallback {
        // The fallback switches stdout to json, but the warning belongs to
        // whoever asked: a person at a terminal reads the tagged `[WARN]`
        // line; an agent, CI, or a redirected stderr reads the machine line.
        let machine = mode.profile.is_switching() || !ttys.stderr;
        let diagnostic = Diagnostic::new(
            Severity::Warn,
            "TUI_FALLBACK",
            format!("--format explore is unavailable ({reason}); falling back to json"),
        )
        .hint("mj describe --json");
        if diagnostic.passes(mode.floor) {
            let text = diagnostic.render(machine, command, &envelope::now());
            let _ = io::stderr().write_all(text.as_bytes());
        }
    }
    if let Some(requested) = mode.unavailable {
        let error = CliError {
            class: FailureClass::F2,
            code: "mj.format.unavailable".to_owned(),
            message: format!(
                "--format {} is not available in this build",
                requested.as_str()
            ),
            hint: Some("mj --format json describe".to_owned()),
            recoverable: true,
            exit: ExitCode::Usage,
            capability: None,
            resource: None,
        };
        return Err(fail(&error, mode.is_machine(), command));
    }
    if provider(cli).is_some() && !matches!(cli.sub, Some(Sub::Schema { .. })) {
        let error = CliError::usage(
            "the provider formats (anthropic, openai, gemini, mcp) apply to `mj schema` only",
            "mj schema --format openai",
        );
        return Err(fail(&error, mode.is_machine(), command));
    }
    Ok(mode)
}

/// The provider shape `--format` names, if it names one.
fn provider(cli: &Cli) -> Option<&str> {
    cli.format
        .as_deref()
        .filter(|f| surface::PROVIDERS.contains(f) && *f != "json")
}

fn dispatch(cli: &Cli, mode: &OutputMode, command: &str) -> ProcessExit {
    if cli.version {
        let metadata =
            Metadata::new(&ident::IDENTITY, command, mode).with_attribution(&ident::IDENTITY);
        return emit(mode, cli, metadata, ident::version_data(), || {
            format!("{}\n{}\n", ident::banner(), ident::attribution())
        });
    }
    if cli.headless {
        return serve_headless(command, cli.dry_run);
    }
    match &cli.sub {
        Some(Sub::Schema { name }) => match surface::schema(provider(cli), name.as_deref()) {
            Ok(doc) => {
                let metadata = Metadata::new(&ident::IDENTITY, command, mode);
                // The schema is a JSON document in every mode.
                let forced = OutputMode {
                    format: majestic_cli::mode::Format::Json,
                    ..*mode
                };
                emit(&forced, cli, metadata, doc, String::new)
            }
            Err(error) => fail(&error, mode.is_machine(), command),
        },
        Some(Sub::Describe) => {
            let metadata = Metadata::new(&ident::IDENTITY, command, mode).with_safe_mode(cli.safe);
            let data = surface::describe(mode, cli.safe);
            emit(mode, cli, metadata, data.clone(), || human_describe(&data))
        }
        Some(Sub::Ed { file }) => {
            let stdin = io::stdin();
            let session = session::Session::from_env().dry_run(cli.dry_run);
            match ed::run(
                session,
                file,
                mode.is_machine(),
                command,
                stdin.lock(),
                io::stdout().lock(),
                io::stderr().lock(),
            ) {
                Ok(true) => ProcessExit::SUCCESS,
                Ok(false) => ProcessExit::from(ExitCode::Failure.code()),
                Err(error) => fail(&error, mode.is_machine(), command),
            }
        }
        Some(Sub::Doctor) => {
            let Some(state) = majestic_core::StateDir::from_env(|k| std::env::var(k).ok()) else {
                let error = CliError {
                    class: FailureClass::F2,
                    code: "mj.state.unresolved".to_owned(),
                    message: "no state directory: set MAJESTIC_STATE_DIR, XDG_STATE_HOME or HOME"
                        .to_owned(),
                    hint: Some(
                        "env MAJESTIC_STATE_DIR=\"$HOME/.local/state/majestic\" mj doctor"
                            .to_owned(),
                    ),
                    recoverable: true,
                    exit: ExitCode::Usage,
                    capability: None,
                    resource: None,
                };
                return fail(&error, mode.is_machine(), command);
            };
            let report = doctor::report(&state);
            let healthy = report["verdict"] == "ok";
            let metadata = Metadata::new(&ident::IDENTITY, command, mode);
            let exit = emit(mode, cli, metadata, report.clone(), || {
                doctor::human(&report)
            });
            if healthy || exit != ProcessExit::SUCCESS {
                exit
            } else {
                ProcessExit::from(ExitCode::Failure.code())
            }
        }
        None => {
            let error = CliError {
                class: FailureClass::F2,
                code: "mj.tui.unavailable".to_owned(),
                message: "the interactive editor is not in this build yet".to_owned(),
                hint: Some("printf '{\"command\":\"hello\"}\\n' | mj --headless".to_owned()),
                recoverable: false,
                exit: ExitCode::Failure,
                capability: None,
                resource: None,
            };
            fail(&error, mode.is_machine(), command)
        }
    }
}

fn serve_headless(command: &str, dry_run: bool) -> ProcessExit {
    let stdin = io::stdin();
    match headless::serve(stdin.lock(), io::stdout().lock(), dry_run) {
        Ok(()) => ProcessExit::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ProcessExit::SUCCESS,
        Err(e) => {
            let error = CliError {
                class: FailureClass::F3,
                code: "mj.io".to_owned(),
                message: format!("the headless session ended on an I/O error: {e}"),
                hint: Some("mj --headless".to_owned()),
                recoverable: true,
                exit: ExitCode::Failure,
                capability: None,
                resource: None,
            };
            fail(&error, true, command)
        }
    }
}

/// Writes a success result in the resolved format and exits 0.
fn emit(
    mode: &OutputMode,
    cli: &Cli,
    metadata: Metadata,
    data: Value,
    human: impl FnOnce() -> String,
) -> ProcessExit {
    let metadata_command = metadata.command.clone();
    let data = envelope::project_fields(data, &cli.fields);
    let text = match mode.format {
        majestic_cli::mode::Format::Human => human(),
        majestic_cli::mode::Format::Jsonl => envelope::render_jsonl(&data),
        majestic_cli::mode::Format::Json => Response {
            metadata: metadata.with_dry_run(cli.dry_run),
            data,
        }
        .render(mode.pretty),
    };
    match io::stdout()
        .write_all(text.as_bytes())
        .and_then(|()| io::stdout().flush())
    {
        Ok(()) => ProcessExit::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ProcessExit::SUCCESS,
        Err(e) => {
            let error = CliError {
                class: FailureClass::F3,
                code: "mj.io".to_owned(),
                message: format!("the result could not be written to stdout: {e}"),
                hint: Some("mj --version --json".to_owned()),
                recoverable: true,
                exit: ExitCode::Failure,
                capability: None,
                resource: None,
            };
            fail(&error, mode.is_machine(), &metadata_command)
        }
    }
}

/// Writes a failure to stderr — the error object in machine mode, the
/// tagged line otherwise — and returns its exit status.
fn fail(error: &CliError, machine: bool, command: &str) -> ProcessExit {
    let text = if machine {
        let mut line =
            serde_json::to_string(&error.to_json(command, &envelope::now(), ident::DOCS_BASE))
                .unwrap_or_default();
        line.push('\n');
        line
    } else {
        error.to_human()
    };
    let _ = io::stderr().write_all(text.as_bytes());
    ProcessExit::from(error.exit.code())
}

fn human_describe(data: &Value) -> String {
    format!(
        "{} {} ({} {}, milestone {})\nprofile: {}\noutput: {}\nheadless: {}\n",
        data["tool"].as_str().unwrap_or_default(),
        data["version"].as_str().unwrap_or_default(),
        data["concept"].as_str().unwrap_or_default(),
        data["codename"].as_str().unwrap_or_default(),
        data["milestone"].as_str().unwrap_or_default(),
        data["profile"].as_str().unwrap_or_default(),
        data["output"]["format"].as_str().unwrap_or_default(),
        data["capabilities"]["headless"]
            .as_array()
            .map(|v| v
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "))
            .unwrap_or_default(),
    )
}

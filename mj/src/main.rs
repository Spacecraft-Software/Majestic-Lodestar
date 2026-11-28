// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! `mj` — Majestic, Concept C1 (*Lodestar*).

mod cli;
mod headless;
mod ident;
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
    let machine_hint = argv.iter().any(|a| a == "--json");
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
    let ttys = Ttys {
        stdin: io::stdin().is_terminal(),
        stdout: io::stdout().is_terminal(),
        stderr: io::stderr().is_terminal(),
    };
    let mode = OutputMode::detect(&flags, |k: &str| std::env::var_os(k), ttys);
    if let Some(reason) = mode.explore_fallback {
        diagnose(
            &mode,
            command,
            &Diagnostic::new(
                Severity::Warn,
                "TUI_FALLBACK",
                format!("--format explore is unavailable ({reason}); falling back to json"),
            )
            .hint("mj describe --json"),
        );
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
        return serve_headless(command);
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

fn serve_headless(command: &str) -> ProcessExit {
    let stdin = io::stdin();
    match headless::serve(stdin.lock(), io::stdout().lock()) {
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
    match io::stdout().write_all(text.as_bytes()) {
        Ok(()) => ProcessExit::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ProcessExit::SUCCESS,
        Err(_) => ProcessExit::from(ExitCode::Failure.code()),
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

fn diagnose(mode: &OutputMode, command: &str, diagnostic: &Diagnostic) {
    if diagnostic.passes(mode.floor) {
        let text = diagnostic.render(mode.is_machine(), command, &envelope::now());
        let _ = io::stderr().write_all(text.as_bytes());
    }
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

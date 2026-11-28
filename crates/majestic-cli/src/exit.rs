// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Exit codes (CLI Standard §4; PRD #1 §6.10) and the failure taxonomy
//! (`failure_class.v1`, PRD #1 §5.9).

/// The canonical exit map. `mj` uses no tool-specific code (6–125) at M0;
/// 126, 127 and 128+N stay reserved to POSIX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExitCode {
    /// 0.
    Success,
    /// 1 — a general failure.
    Failure,
    /// 2 — a usage error.
    Usage,
    /// 3 — not found.
    NotFound,
    /// 4 — permission denied.
    PermissionDenied,
    /// 5 — a conflict (a stale hashline set is one: the buffer moved on).
    Conflict,
}

impl ExitCode {
    /// Every code, in numeric order — the list `mj schema` publishes.
    pub const ALL: [ExitCode; 6] = [
        ExitCode::Success,
        ExitCode::Failure,
        ExitCode::Usage,
        ExitCode::NotFound,
        ExitCode::PermissionDenied,
        ExitCode::Conflict,
    ];

    /// The numeric status.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            ExitCode::Success => 0,
            ExitCode::Failure => 1,
            ExitCode::Usage => 2,
            ExitCode::NotFound => 3,
            ExitCode::PermissionDenied => 4,
            ExitCode::Conflict => 5,
        }
    }

    /// The schema's name for the code.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ExitCode::Success => "success",
            ExitCode::Failure => "failure",
            ExitCode::Usage => "usage",
            ExitCode::NotFound => "not_found",
            ExitCode::PermissionDenied => "permission_denied",
            ExitCode::Conflict => "conflict",
        }
    }
}

/// The F0–F7 failure taxonomy (`failure_class.v1`). Every fault is
/// classified into exactly one (MJ-RES-0001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureClass {
    /// Recoverable extension error: the extension is disabled, the editor
    /// continues.
    F0,
    /// Agent, tool or provider failure: the Architect degrades, editing is
    /// unaffected.
    F1,
    /// Config error (and, by extension, a bad invocation): safe mode, never
    /// a failure to launch.
    F2,
    /// Component crash (LSP, terminal, file watcher): restart or degrade.
    F3,
    /// Renderer crash: fall back to the lower tier.
    F4,
    /// Core or buffer corruption: journal recovery.
    F5,
    /// Seraph failure: fail closed.
    F6,
    /// Whole-process death: journal replay on restart.
    F7,
}

impl FailureClass {
    /// Every class, in order.
    pub const ALL: [FailureClass; 8] = [
        FailureClass::F0,
        FailureClass::F1,
        FailureClass::F2,
        FailureClass::F3,
        FailureClass::F4,
        FailureClass::F5,
        FailureClass::F6,
        FailureClass::F7,
    ];

    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            FailureClass::F0 => "F0",
            FailureClass::F1 => "F1",
            FailureClass::F2 => "F2",
            FailureClass::F3 => "F3",
            FailureClass::F4 => "F4",
            FailureClass::F5 => "F5",
            FailureClass::F6 => "F6",
            FailureClass::F7 => "F7",
        }
    }
}

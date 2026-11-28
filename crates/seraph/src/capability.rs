// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! The `cap:*` capability vocabulary (`capability.v1`, PRD #1 §9, ADR-006).

use std::fmt;
use std::str::FromStr;

/// One member of the fourteen-capability base set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Capability {
    /// `cap:buffer.edit.propose` — propose an edit to an open buffer.
    BufferEditPropose,
    /// `cap:file.read`.
    FileRead,
    /// `cap:file.write.in-session` — write a file the session opened.
    FileWriteInSession,
    /// `cap:file.write.outside-session`.
    FileWriteOutsideSession,
    /// `cap:file.delete`.
    FileDelete,
    /// `cap:process.spawn`.
    ProcessSpawn,
    /// `cap:network.http`.
    NetworkHttp,
    /// `cap:network.listen`.
    NetworkListen,
    /// `cap:env.read`.
    EnvRead,
    /// `cap:clipboard.read`.
    ClipboardRead,
    /// `cap:clipboard.write`.
    ClipboardWrite,
    /// `cap:extension.eval`.
    ExtensionEval,
    /// `cap:agent.invoke`.
    AgentInvoke,
    /// `cap:config.write`.
    ConfigWrite,
}

impl Capability {
    /// Every capability, in `capability.v1` enum order.
    pub const ALL: [Capability; 14] = [
        Capability::BufferEditPropose,
        Capability::FileRead,
        Capability::FileWriteInSession,
        Capability::FileWriteOutsideSession,
        Capability::FileDelete,
        Capability::ProcessSpawn,
        Capability::NetworkHttp,
        Capability::NetworkListen,
        Capability::EnvRead,
        Capability::ClipboardRead,
        Capability::ClipboardWrite,
        Capability::ExtensionEval,
        Capability::AgentInvoke,
        Capability::ConfigWrite,
    ];

    /// The wire identifier, e.g. `cap:file.read`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::BufferEditPropose => "cap:buffer.edit.propose",
            Capability::FileRead => "cap:file.read",
            Capability::FileWriteInSession => "cap:file.write.in-session",
            Capability::FileWriteOutsideSession => "cap:file.write.outside-session",
            Capability::FileDelete => "cap:file.delete",
            Capability::ProcessSpawn => "cap:process.spawn",
            Capability::NetworkHttp => "cap:network.http",
            Capability::NetworkListen => "cap:network.listen",
            Capability::EnvRead => "cap:env.read",
            Capability::ClipboardRead => "cap:clipboard.read",
            Capability::ClipboardWrite => "cap:clipboard.write",
            Capability::ExtensionEval => "cap:extension.eval",
            Capability::AgentInvoke => "cap:agent.invoke",
            Capability::ConfigWrite => "cap:config.write",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A string that names no capability in the base set.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown capability {0:?}")]
pub struct UnknownCapability(pub String);

impl FromStr for Capability {
    type Err = UnknownCapability;

    fn from_str(s: &str) -> Result<Self, UnknownCapability> {
        Capability::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| UnknownCapability(s.to_owned()))
    }
}

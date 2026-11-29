// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
// Rust guideline compliant 2026-05-18

//! Majestic's editor core: buffers bound to files, their journals and
//! recovery, the state directory, and the incident ledger.

pub mod buffer;
pub mod ledger;
pub mod state;

pub use buffer::{Ack, Buffer, BufferError, Fault, OpenReport, SaveReport};
pub use ledger::{IncidentKind, Ledger};
pub use state::StateDir;

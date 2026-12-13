//! `SynthCommand` producer ring — the app-typed half of `control`.
//!
//! Core 0 adapters may enqueue under a producer mutex; the audio task claims
//! the receiver once and consumes without locking.

use super::SynthCommand;
use rinsynth_fw::control::queue::{Consumer, Queue};

const CMD_RING_CAP: usize = 256; // power of two
static COMMANDS: Queue<SynthCommand, CMD_RING_CAP> = Queue::new(SynthCommand::Nop);

pub type CommandReceiver = Consumer<'static, SynthCommand, CMD_RING_CAP>;

pub fn command_receiver() -> Option<CommandReceiver> {
    COMMANDS.take_consumer()
}

/// Enqueue from a non-real-time producer. A full queue rejects the new command.
pub fn push_cmd(cmd: SynthCommand) {
    COMMANDS.push(cmd);
}

pub fn dropped_commands() -> usize {
    COMMANDS.dropped()
}

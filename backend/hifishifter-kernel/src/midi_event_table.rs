//! Codec and read-only projections of REAPER's native MIDI event table.
//!
//! Design notes: docs/backend/hifishifter-kernel/midi_event_table.md

use crate::midi_import::MidiNoteEvent;
use crate::midi_take::{MidiExpressionEvent, MidiExpressionKind};
use serde::{Deserialize, Serialize};

/// Physical limit of one MIDI message. 16 MiB covers any legal SysEx; a longer length can only
/// come from a corrupt delta/len field.
pub const MIDI_EVENT_MAX_MESSAGE_LEN: usize = 16 * 1024 * 1024;

/// Physical limit of one event table, matching the MIDI read budget (500k notes + controllers).
pub const MIDI_EVENT_MAX_EVENTS: usize = 1_000_000;

/// One host MIDI event. `tick` is the absolute tick (not a delta); `flags` is kept verbatim and
/// bit 2 is muted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiEvent {
    pub tick: i64,
    pub flags: u8,
    pub message: Vec<u8>,
}

impl MidiEvent {
    pub fn new(tick: i64, flags: u8, message: Vec<u8>) -> Self {
        Self {
            tick,
            flags,
            message,
        }
    }

    /// Stable order within one tick: note-off → note-on → controller → SysEx/Meta/unknown.
    ///
    /// Not cosmetic: closing before opening on one tick keeps consecutive notes of the same pitch
    /// from pairing into one overlong note; controllers after notes let the host create the note
    /// before applying expression.
    fn order_key(&self) -> u8 {
        let status = self.message.first().copied().unwrap_or(0);
        match status & 0xF0 {
            0x80 => 0,
            0x90 => 1,
            0xA0 | 0xB0 | 0xC0 | 0xD0 | 0xE0 => 2,
            _ => 3,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiEventTable {
    pub events: Vec<MidiEvent>,
}

impl MidiEventTable {
    pub fn new(events: Vec<MidiEvent>) -> Self {
        Self { events }
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Decodes a host event table. An empty buffer decodes to an empty table, a legal value.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut events = Vec::new();
        let mut offset = 0usize;
        let mut tick = 0i64;
        while offset < bytes.len() {
            if events.len() >= MIDI_EVENT_MAX_EVENTS {
                return Err("MIDI event table exceeds the event budget".into());
            }
            if bytes.len() - offset < 9 {
                return Err(format!(
                    "truncated MIDI event header at byte {offset}: {} bytes left",
                    bytes.len() - offset
                ));
            }
            let delta = i32::from_le_bytes(
                bytes[offset..offset + 4]
                    .try_into()
                    .map_err(|_| "invalid MIDI event delta".to_string())?,
            );
            if delta < 0 {
                return Err(format!("negative MIDI event delta at byte {offset}"));
            }
            let flags = bytes[offset + 4];
            let len = i32::from_le_bytes(
                bytes[offset + 5..offset + 9]
                    .try_into()
                    .map_err(|_| "invalid MIDI event length".to_string())?,
            );
            if len < 0 {
                return Err(format!("negative MIDI event length at byte {offset}"));
            }
            let len = len as usize;
            if len > MIDI_EVENT_MAX_MESSAGE_LEN {
                return Err(format!(
                    "MIDI event message length {len} exceeds the {} byte limit",
                    MIDI_EVENT_MAX_MESSAGE_LEN
                ));
            }
            let end = offset
                .checked_add(9)
                .and_then(|value| value.checked_add(len))
                .ok_or_else(|| "MIDI event table offset overflow".to_string())?;
            if end > bytes.len() {
                return Err(format!(
                    "truncated MIDI event message at byte {offset}: needs {len} bytes"
                ));
            }
            tick = tick
                .checked_add(i64::from(delta))
                .ok_or_else(|| "MIDI event tick overflow".to_string())?;
            events.push(MidiEvent {
                tick,
                flags,
                message: bytes[offset + 9..end].to_vec(),
            });
            offset = end;
        }
        Ok(Self { events })
    }

    /// Encodes to a host event table: events are sorted in stable order, then deltas are written.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if self.events.len() > MIDI_EVENT_MAX_EVENTS {
            return Err("MIDI event table exceeds the event budget".into());
        }
        let mut events = self.events.clone();
        events.sort_by(|a, b| {
            a.tick
                .cmp(&b.tick)
                .then_with(|| a.order_key().cmp(&b.order_key()))
        });
        let mut out = Vec::new();
        let mut previous = 0i64;
        for event in events {
            if event.tick < 0 {
                return Err(format!("negative MIDI event tick {}", event.tick));
            }
            if event.message.is_empty() {
                return Err("empty MIDI event message".into());
            }
            if event.message.len() > MIDI_EVENT_MAX_MESSAGE_LEN {
                return Err(format!(
                    "MIDI event message length {} exceeds the {} byte limit",
                    event.message.len(),
                    MIDI_EVENT_MAX_MESSAGE_LEN
                ));
            }
            let delta = event
                .tick
                .checked_sub(previous)
                .ok_or_else(|| "MIDI event delta overflow".to_string())?;
            if delta < 0 {
                return Err("MIDI events are not sorted".into());
            }
            let delta = i32::try_from(delta)
                .map_err(|_| "MIDI event delta exceeds the 32-bit host format".to_string())?;
            out.extend_from_slice(&delta.to_le_bytes());
            out.push(event.flags);
            out.extend_from_slice(&(event.message.len() as i32).to_le_bytes());
            out.extend_from_slice(&event.message);
            previous = event.tick;
        }
        Ok(out)
    }

    /// Whether there is state that cannot be given semantics but can be written back verbatim.
    pub fn has_unknown(&self) -> bool {
        self.events.iter().any(|event| {
            let status = event.message.first().copied().unwrap_or(0);
            !matches!(
                status & 0xF0,
                0x80 | 0x90 | 0xA0 | 0xB0 | 0xC0 | 0xD0 | 0xE0
            ) && status != 0xF0
                && status != 0xF7
                && status != 0xFF
        })
    }

    /// Projects the table into notes. `tick_to_sec` returning `None` means the tick cannot be
    /// converted. Pairing is first-on-first-off (FIFO): for the same channel and pitch the
    /// earliest note-on matches the earliest note-off, as in the kernel's SMF import.
    pub fn notes<F>(&self, mut tick_to_sec: F) -> Vec<MidiNoteEvent>
    where
        F: FnMut(i64) -> Option<f64>,
    {
        let mut active: Vec<Vec<(i64, u8, bool)>> = vec![Vec::new(); 16 * 128];
        let mut out = Vec::new();
        for event in &self.events {
            let message = event.message.as_slice();
            if message.len() < 3 {
                continue;
            }
            let status = message[0] & 0xF0;
            let channel = message[0] & 0x0F;
            let key = message[1] & 0x7F;
            if status == 0x90 && message[2] != 0 {
                active[(channel as usize) * 128 + key as usize].push((
                    event.tick,
                    message[2] & 0x7F,
                    event.flags & 2 != 0,
                ));
            } else if status == 0x80 || (status == 0x90 && message[2] == 0) {
                let slot = (channel as usize) * 128 + key as usize;
                if active[slot].is_empty() {
                    continue;
                }
                let (start_tick, velocity, muted) = active[slot].remove(0);
                let Some(start_sec) = tick_to_sec(start_tick) else {
                    continue;
                };
                let Some(end_sec) = tick_to_sec(event.tick) else {
                    continue;
                };
                if !start_sec.is_finite()
                    || !end_sec.is_finite()
                    || start_sec < 0.0
                    || end_sec <= start_sec
                {
                    continue;
                }
                out.push(MidiNoteEvent {
                    start_sec,
                    end_sec,
                    note: key as f32,
                    velocity,
                    channel,
                    muted,
                    release_velocity: message[2] & 0x7F,
                });
            }
        }
        out.sort_by(|a, b| {
            a.start_sec
                .total_cmp(&b.start_sec)
                .then_with(|| a.note.total_cmp(&b.note))
                .then_with(|| a.channel.cmp(&b.channel))
        });
        out
    }

    /// Projects non-note events into expression events. Unrecognized state goes into `Raw` with
    /// its full bytes: the line between "controller view is read-only" (a UI choice) and "no data
    /// is lost" (a content fact).
    pub fn expression<F>(&self, mut tick_to_sec: F) -> Vec<MidiExpressionEvent>
    where
        F: FnMut(i64) -> Option<f64>,
    {
        let mut out = Vec::new();
        for event in &self.events {
            let message = event.message.as_slice();
            let Some(status_byte) = message.first().copied() else {
                continue;
            };
            let status = status_byte & 0xF0;
            let channel = status_byte & 0x0F;
            let Some(time_sec) = tick_to_sec(event.tick) else {
                continue;
            };
            if !time_sec.is_finite() || time_sec < 0.0 {
                continue;
            }
            let kind = match (status, message.len()) {
                (0x80 | 0x90, _) => continue,
                (0xB0, 3) => Some(MidiExpressionKind::ControlChange {
                    channel,
                    controller: message[1] & 0x7F,
                    value: message[2] & 0x7F,
                }),
                (0xE0, 3) => Some(MidiExpressionKind::PitchBend {
                    channel,
                    value: ((((message[2] & 0x7F) as i16) << 7) | (message[1] & 0x7F) as i16)
                        - 8192,
                }),
                (0xA0, 3) => Some(MidiExpressionKind::PolyAftertouch {
                    channel,
                    key: message[1] & 0x7F,
                    value: message[2] & 0x7F,
                }),
                (0xD0, 2) => Some(MidiExpressionKind::ChannelAftertouch {
                    channel,
                    value: message[1] & 0x7F,
                }),
                (0xC0, 2) => Some(MidiExpressionKind::ProgramChange {
                    channel,
                    program: message[1] & 0x7F,
                }),
                _ => Some(MidiExpressionKind::Raw {
                    data: message.to_vec(),
                }),
            };
            if let Some(kind) = kind {
                out.push(MidiExpressionEvent { time_sec, kind });
            }
        }
        out.sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));
        out
    }
}

#[cfg(test)]
#[path = "midi_event_table_tests.rs"]
mod tests;

/// Encodes an expression event into a host message. `Raw` returns as is; `SysEx` / `Meta` come
/// from SMF import and get their boundary bytes back per SMF semantics. Time and tick are the
/// caller's business.
pub fn expression_message(kind: &MidiExpressionKind) -> Option<Vec<u8>> {
    match kind {
        MidiExpressionKind::ControlChange {
            channel,
            controller,
            value,
        } => Some(vec![
            0xB0 | channel.min(&15),
            *controller & 0x7F,
            *value & 0x7F,
        ]),
        MidiExpressionKind::PitchBend { channel, value } => {
            let raw = (*value as i32 + 8192).clamp(0, 16383) as u16;
            Some(vec![
                0xE0 | channel.min(&15),
                (raw & 0x7F) as u8,
                ((raw >> 7) & 0x7F) as u8,
            ])
        }
        MidiExpressionKind::ProgramChange { channel, program } => {
            Some(vec![0xC0 | channel.min(&15), *program & 0x7F])
        }
        MidiExpressionKind::ChannelAftertouch { channel, value } => {
            Some(vec![0xD0 | channel.min(&15), *value & 0x7F])
        }
        MidiExpressionKind::PolyAftertouch {
            channel,
            key,
            value,
        } => Some(vec![0xA0 | channel.min(&15), *key & 0x7F, *value & 0x7F]),
        MidiExpressionKind::SysEx { data } => {
            if matches!(data.first(), Some(0xF0) | Some(0xF7)) {
                Some(data.clone())
            } else {
                let mut message = Vec::with_capacity(data.len() + 2);
                message.push(0xF0);
                message.extend_from_slice(data);
                message.push(0xF7);
                Some(message)
            }
        }
        MidiExpressionKind::Meta { kind, data } => {
            let mut message = Vec::with_capacity(data.len() + 4);
            message.push(0xFF);
            message.push(*kind);
            let mut len = data.len();
            let mut stack = [0u8; 4];
            let mut count = 0;
            loop {
                stack[count] = (len & 0x7F) as u8;
                count += 1;
                len >>= 7;
                if len == 0 {
                    break;
                }
            }
            for index in (0..count).rev() {
                let mut byte = stack[index];
                if index != 0 {
                    byte |= 0x80;
                }
                message.push(byte);
            }
            message.extend_from_slice(data);
            Some(message)
        }
        MidiExpressionKind::Raw { data } => Some(data.clone()),
    }
}

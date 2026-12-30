//! One controller state machine per private descriptor. No capability is
//! derived from a frame, process ID, workspace name or a guest assertion.
use super::rfb::{Input, MAX_INPUT, Size};
use serde::{Deserialize, Serialize};
use std::io;

#[cfg(test)]
mod tests;

const OPEN_MS: u64 = 12_000;
pub(super) const VIEW_MS: u64 = 240_000;
pub(super) const INPUT_MS: u64 = 60_000;
pub(super) type Token = [u64; 2];

fn fresh() -> io::Result<Token> {
    let number = || getrandom::u64().map_err(|_| io::Error::other("randomness unavailable"));
    Ok([number()?, number()?])
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scope {
    pub owner: u32,
    pub target: u64,
    pub revision: u64,
    pub sandbox: u64,
    pub instance: u64,
    pub session: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Hello {
    pub scope: Scope,
    pub ticket: Token,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Op {
    Open { ticket: Token },
    Poll {},
    Acquire { challenge: Token },
    Input { token: Token, events: Vec<Input> },
    Release {},
    Resize { token: Token, size: Size },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub scope: Scope,
    pub after: u64,
    pub op: Op,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    pub scope: Scope,
    pub frame: u64,
    pub size: Size,
    pub challenge: Option<Token>,
    pub input: Option<Token>,
    pub remaining: u64,
    pub input_remaining: u64,
}

pub(super) struct Access {
    scope: Scope,
    ticket: Option<Token>,
    challenge: Option<Token>,
    frame: u64,
    size: Size,
    active: Option<(Token, u64)>,
}

impl Access {
    pub fn new(scope: Scope) -> io::Result<(Self, Hello)> {
        let ticket = fresh()?;
        Ok((
            Self {
                scope,
                ticket: Some(ticket),
                frame: 0,
                size: Size::default(),
                challenge: None,
                active: None,
            },
            Hello { scope, ticket },
        ))
    }

    pub fn deadline(&self) -> u64 {
        if self.ticket.is_some() {
            OPEN_MS
        } else {
            self.active.map_or(VIEW_MS, |(_, until)| until)
        }
    }

    // A failed validation always terminates the session at the caller.
    pub fn accept(&mut self, req: &Request, now: u64) -> io::Result<Stamp> {
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        if req.scope != self.scope || req.after != self.frame || now >= VIEW_MS {
            return Err(denied());
        }
        if self.active.is_some_and(|(_, until)| now >= until) {
            self.active = None;
        }
        let current = self.active.map(|(key, _)| key);
        match &req.op {
            Op::Open { ticket } if now < OPEN_MS && self.ticket == Some(*ticket) => {
                self.ticket = None;
            }
            _ if self.ticket.is_some() => return Err(denied()),
            Op::Poll {} => {}
            Op::Acquire { challenge }
                if current.is_none() && self.challenge == Some(*challenge) =>
            {
                self.challenge = None;
                self.active = Some((fresh()?, VIEW_MS.min(now + INPUT_MS)));
            }
            Op::Input { token, events }
                if current == Some(*token) && (1..=MAX_INPUT).contains(&events.len()) => {}
            Op::Release {} => {
                self.active = None;
                self.challenge = None;
            }
            Op::Resize { token, size } if current == Some(*token) => {
                self.size = *size;
                self.active = None;
            }
            _ => return Err(denied()),
        }
        self.frame = self.frame.checked_add(1).ok_or_else(denied)?;
        self.stamp(now)
    }
    pub fn stamp(&mut self, now: u64) -> io::Result<Stamp> {
        if now >= VIEW_MS || self.ticket.is_some() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.active.is_some_and(|(_, until)| now >= until) {
            self.active = None;
        }
        if self.active.is_none() && self.challenge.is_none() {
            self.challenge = Some(fresh()?);
        }
        Ok(Stamp {
            scope: self.scope,
            frame: self.frame,
            size: self.size,
            challenge: self.challenge,
            input: self.active.map(|(token, _)| token),
            remaining: VIEW_MS - now,
            input_remaining: self.active.map_or(0, |(_, until)| until - now),
        })
    }
}

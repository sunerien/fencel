use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const VERSION: u32 = 1;
pub const CREATE_ID: u64 = 1; // One durable sample per installation.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Code {
    InvalidConfig,
    InvalidState,
    Incompatible,
    Unavailable,
    Denied,
    InvalidInput,
    Conflict,
    SnapshotRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionTarget {
    LocalMock,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Workspace {
    #[default]
    Studio,
    Scratch,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkProfile {
    #[default]
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    #[serde(default)]
    pub workspace: Workspace,
    #[serde(default)]
    pub network: NetworkProfile,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            workspace: Workspace::Studio,
            network: NetworkProfile::Offline,
        }
    }
}

// Serde structs also accept positional arrays. The wire and file formats require named fields.
pub fn is_object(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"{")
}

impl Settings {
    pub fn parse(bytes: &[u8]) -> Result<Self, Code> {
        if !is_object(bytes) {
            return Err(Code::InvalidConfig);
        }
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        let header: Header = serde_json::from_slice(bytes).map_err(|_| Code::InvalidConfig)?;
        if header.version != VERSION {
            return Err(Code::Incompatible);
        }
        serde_json::from_slice(bytes).map_err(|_| Code::InvalidConfig)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Queued,
    Preparing,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    CreateAccepted,
    WorkspacePrepared,
    ModelReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Event {
    pub operation_id: u64,
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub payload_type: Payload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Operation {
    pub operation_id: u64,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sandbox {
    pub owner: u32,
    pub settings: Settings,
    pub events: Vec<Event>,
}

const STAGES: [(Status, Payload); 3] = [
    (Status::Queued, Payload::CreateAccepted),
    (Status::Preparing, Payload::WorkspacePrepared),
    (Status::Ready, Payload::ModelReady),
];

impl Sandbox {
    pub fn new(owner: u32, settings: Settings) -> Self {
        let mut sandbox = Self {
            owner,
            settings,
            events: vec![],
        };
        sandbox.advance();
        sandbox
    }

    pub fn validate(&self, owner: u32) -> Result<(), Code> {
        if self.owner != owner {
            return Err(Code::Denied);
        }
        if self.settings.version != VERSION {
            return Err(Code::Incompatible);
        }
        if self.events.is_empty()
            || self.events.len() > STAGES.len()
            || self.events.iter().enumerate().any(|(i, e)| {
                e.sequence != i as u64 + 1
                    || e.operation_id != CREATE_ID
                    || e.timestamp_ms == 0
                    || e.payload_type != STAGES[i].1
            })
        {
            return Err(Code::InvalidState);
        }
        Ok(())
    }

    pub fn operation(&self) -> Operation {
        Operation {
            operation_id: CREATE_ID,
            status: STAGES[self.events.len() - 1].0,
        }
    }

    pub fn advance(&mut self) {
        if let Some(&(_, payload_type)) = STAGES.get(self.events.len()) {
            self.events.push(Event {
                operation_id: CREATE_ID,
                sequence: self.events.len() as u64 + 1,
                timestamp_ms: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64,
                payload_type,
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_offline_schema() {
        assert_eq!(Settings::default().workspace, Workspace::Studio);
        let valid = br#"{"version":1,"workspace":"scratch"}"#;
        assert_eq!(
            Settings::parse(valid).unwrap().workspace,
            Workspace::Scratch
        );
        assert_eq!(
            Settings::parse(br#"{"version":2,"future":1}"#),
            Err(Code::Incompatible)
        );
        for bad in [
            r#"{"version":"1"}"#,
            r#"{"version":1,"network":"host"}"#,
            r#"{"version":1,"token":"private"}"#,
            r#"{"version":1,"workspace":"../etc"}"#,
            r#"{"version":1,"workspace":"/tmp"}"#,
            "{",
        ] {
            assert_eq!(Settings::parse(bad.as_bytes()), Err(Code::InvalidConfig));
        }
    }

    #[test]
    fn progress_is_ordered_and_terminal() {
        let mut sandbox = Sandbox::new(7, Settings::default());
        assert_eq!(sandbox.operation().status, Status::Queued);
        sandbox.advance();
        sandbox.advance();
        sandbox.advance();
        assert_eq!(sandbox.operation().status, Status::Ready);
        assert_eq!(
            sandbox
                .events
                .iter()
                .map(|e| e.sequence)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(
            sandbox
                .events
                .iter()
                .all(|e| e.timestamp_ms > 0 && e.operation_id == sandbox.operation().operation_id)
        );
        assert_eq!(sandbox.validate(8), Err(Code::Denied));
        sandbox.events[0].sequence = 99;
        assert_eq!(sandbox.validate(7), Err(Code::InvalidState));
    }
}

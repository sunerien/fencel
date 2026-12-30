use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const VERSION: u32 = 1;
pub const CREATE_ID: u64 = 1; // One durable sample per installation.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Code {
    StorageFull,
    InvalidConfig,
    InvalidState,
    Incompatible,
    Unavailable,
    #[cfg(feature = "local-runtime")]
    GatewayUnavailable,
    #[cfg(feature = "local-runtime")]
    IsolationUnavailable,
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
    Downloading,
    Verifying,
    Extracting,
    Starting,
    Cancelled,
    Failed,
    Preparing,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    CreateAccepted,
    Download,
    Verification,
    Extraction,
    Startup,
    PullCancelled,
    VerificationFailed,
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
    // Missing in the first mock-only schema. Old histories keep their original stages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<Pull>,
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
            pull: None,
        };
        sandbox.advance();
        sandbox
    }

    pub fn select(&mut self, template: Template) {
        self.pull = Some(Pull {
            template,
            digest: template.digest().into(),
            attempt: CREATE_ID,
            offset: 0,
        });
    }

    fn stages(&self) -> &'static [(Status, Payload)] {
        if self.pull.is_some() {
            &IMAGE_STAGES
        } else {
            &STAGES
        }
    }

    fn id(&self) -> u64 {
        self.pull.as_ref().map_or(CREATE_ID, |p| p.attempt)
    }

    fn offset(&self) -> u64 {
        self.pull.as_ref().map_or(0, |p| p.offset)
    }

    pub fn validate(&self, owner: u32) -> Result<(), Code> {
        if self.owner != owner {
            return Err(Code::Denied);
        }
        if self.settings.version != VERSION {
            return Err(Code::Incompatible);
        }
        let stages = self.stages();
        if self.events.is_empty() || self.events.len() > stages.len() {
            return Err(Code::InvalidState);
        }
        if let Some(p) = &self.pull {
            if p.attempt == 0
                || p.offset.checked_add(stages.len() as u64).is_none()
                || (p.attempt == 1) != (p.offset == 0)
                || p.digest.len() != 71
                || !p
                    .digest
                    .strip_prefix("sha256:")
                    .is_some_and(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                return Err(Code::InvalidState);
            }
            if self.events.len() > 3
                && self.events[3].payload_type == Payload::Extraction
                && p.digest != p.template.digest()
            {
                return Err(Code::Incompatible);
            }
        }
        for (i, event) in self.events.iter().enumerate() {
            let terminal = self.pull.is_some()
                && i > 0
                && i + 1 == self.events.len()
                && (event.payload_type == Payload::PullCancelled
                    || (i == 3 && event.payload_type == Payload::VerificationFailed));
            if event.operation_id != self.id()
                || event.sequence != self.offset() + i as u64 + 1
                || event.timestamp_ms == 0
                || (!terminal && event.payload_type != stages[i].1)
            {
                return Err(Code::InvalidState);
            }
        }
        Ok(())
    }

    pub fn operation(&self) -> Operation {
        let status = match self.events.last().map(|e| e.payload_type) {
            Some(Payload::PullCancelled) => Status::Cancelled,
            Some(Payload::VerificationFailed) => Status::Failed,
            _ => self.stages()[self.events.len() - 1].0,
        };
        Operation {
            operation_id: self.id(),
            status,
        }
    }

    pub fn cancel(&mut self, id: u64) -> Result<(), Code> {
        if self.pull.is_none() || self.id() != id {
            return Err(Code::Conflict);
        }
        if self.operation().status == Status::Cancelled {
            return Ok(());
        }
        if !self.operation().status.pending() {
            return Err(Code::Conflict);
        }
        self.record(Payload::PullCancelled);
        Ok(())
    }

    pub fn retry(&mut self, id: u64) -> Result<(), Code> {
        if self.id() != id || !matches!(self.operation().status, Status::Cancelled | Status::Failed)
        {
            return Err(Code::Conflict);
        }
        let offset = self.events.last().ok_or(Code::InvalidState)?.sequence;
        offset
            .checked_add(IMAGE_STAGES.len() as u64)
            .ok_or(Code::Conflict)?;
        let pull = self.pull.as_mut().ok_or(Code::Conflict)?;
        pull.attempt = id.checked_add(1).ok_or(Code::Conflict)?;
        pull.offset = offset;
        pull.digest = pull.template.digest().into();
        self.events.clear();
        self.advance();
        Ok(())
    }

    pub fn advance(&mut self) {
        if !self.events.is_empty() && !self.operation().status.pending() {
            return;
        }
        if self.events.len() == 3
            && self
                .pull
                .as_ref()
                .is_some_and(|p| p.template.digest() != p.digest)
        {
            self.record(Payload::VerificationFailed);
        } else if let Some(&(_, payload)) = self.stages().get(self.events.len()) {
            self.record(payload);
        }
    }

    fn record(&mut self, payload_type: Payload) {
        self.events.push(Event {
            operation_id: self.id(),
            sequence: self.offset() + self.events.len() as u64 + 1,
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            payload_type,
        });
    }
}

impl Status {
    pub fn pending(self) -> bool {
        !matches!(self, Self::Ready | Self::Cancelled | Self::Failed)
    }
}

const IMAGE_STAGES: [(Status, Payload); 7] = [
    (Status::Queued, Payload::CreateAccepted),
    (Status::Downloading, Payload::Download),
    (Status::Verifying, Payload::Verification),
    (Status::Extracting, Payload::Extraction),
    (Status::Starting, Payload::Startup),
    (Status::Preparing, Payload::WorkspacePrepared),
    (Status::Ready, Payload::ModelReady),
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Template {
    #[default]
    Dev,
    Assistant,
    #[cfg(feature = "local-runtime")]
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pull {
    pub template: Template,
    pub digest: String,
    pub attempt: u64,
    pub offset: u64,
}

#[derive(Deserialize)]
pub struct Catalog {
    pub version: String,
    pub platform: String,
    pub tools: String,
    pub claude: Tool,
    #[serde(rename = "referenceDigests")]
    digests: Digests,
    #[cfg(any(test, feature = "local-runtime"))]
    #[serde(rename = "localConfigDigests")]
    local: Digests,
}
#[derive(Deserialize)]
pub struct Tool {
    pub version: String,
}
#[derive(Deserialize)]
struct Digests {
    dev: String,
    assistant: String,
    #[cfg(feature = "local-runtime")]
    desktop: String,
}

pub static CATALOG: std::sync::LazyLock<Catalog> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../runtime/templates.json"))
        .expect("invalid embedded catalog")
});

impl Template {
    #[cfg(any(test, feature = "local-runtime"))]
    pub fn config(self) -> &'static str {
        match self {
            Self::Dev => &CATALOG.local.dev,
            Self::Assistant => &CATALOG.local.assistant,
            #[cfg(feature = "local-runtime")]
            Self::Desktop => &CATALOG.local.desktop,
        }
    }
    pub fn supported(self, arch: &str) -> bool {
        arch == "aarch64" && CATALOG.platform == "linux/arm64"
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Assistant => "assistant",
            #[cfg(feature = "local-runtime")]
            Self::Desktop => "desktop",
        }
    }
    pub fn digest(self) -> &'static str {
        match self {
            Self::Dev => &CATALOG.digests.dev,
            Self::Assistant => &CATALOG.digests.assistant,
            #[cfg(feature = "local-runtime")]
            Self::Desktop => &CATALOG.digests.desktop,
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

#[cfg(test)]
mod template_tests {
    use super::*;

    #[test]
    fn only_native_targets_can_choose_an_image() {
        assert!(Template::Dev.supported("aarch64"));
        assert!(!Template::Dev.supported("x86_64"));
        assert!(!Template::Assistant.supported("arm"));
        for template in [Template::Dev, Template::Assistant] {
            assert!(template.digest().starts_with("sha256:"));
            assert_eq!(template.digest().len(), 71);
        }
    }

    #[test]
    fn cancel_releases_only_the_current_pull_and_retry_gets_a_new_id() {
        let mut s = Sandbox::new(7, Settings::default());
        s.select(Template::Assistant);
        s.advance();
        assert_eq!(s.operation().status, Status::Downloading);
        assert_eq!(s.cancel(2), Err(Code::Conflict));
        s.cancel(1).unwrap();
        assert!(!s.operation().status.pending());
        assert_eq!(s.operation().status, Status::Cancelled);
        s.retry(1).unwrap();
        assert_eq!(s.operation().operation_id, 2);
        assert_eq!(s.cancel(1), Err(Code::Conflict));
        s.validate(7).unwrap();
        for _ in 0..8 {
            s.advance()
        }
        assert_eq!(s.operation().status, Status::Ready);
        assert_eq!(s.cancel(2), Err(Code::Conflict));
        s.validate(7).unwrap();
    }

    #[test]
    fn mismatched_digest_stops_before_extraction() {
        let mut s = Sandbox::new(7, Settings::default());
        s.select(Template::Dev);
        s.advance();
        s.advance();
        assert_eq!(s.operation().status, Status::Verifying);
        s.pull.as_mut().unwrap().digest = Template::Assistant.digest().to_owned();
        s.advance();
        s.advance();
        assert_eq!(s.operation().status, Status::Failed);
        assert!(
            !s.events
                .iter()
                .any(|e| e.payload_type == Payload::Extraction)
        );
        s.validate(7).unwrap();
        s.retry(1).unwrap();
        assert_eq!(s.pull.unwrap().digest, Template::Dev.digest());
    }
}

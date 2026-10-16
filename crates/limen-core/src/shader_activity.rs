//! Host renderer observations; these never change guest Vulkan results.
use serde::{Deserialize, Serialize};

pub const PIPELINE_EVENT_PREFIX: &str = "LIMEN_PIPELINE_EVENT:";
pub const RENDERER_ACTIVITY_PREFIX: &str = "LIMEN_RENDERER_ACTIVITY:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineEvent {
    pub context: u32,
    pub worker: u32,
    pub operation: u64,
    pub count: u32,
    pub begin: bool,
    pub host_ns: u64,
    pub result: i32,
}

impl PipelineEvent {
    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        let (_, payload) = line.split_once(PIPELINE_EVENT_PREFIX)?;
        let event: Self = serde_json::from_str(payload).ok()?;
        (event.context > 0 && event.worker > 0 && event.operation > 0).then_some(event)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RendererActivityKind {
    Created,
    Destroyed,
    Waiting,
    Resumed,
    Frame,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RendererActivity {
    pub context: u32,
    pub kind: RendererActivityKind,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ring: u8,
    #[serde(default)]
    pub fence: u64,
    #[serde(default)]
    pub command: u32,
}

impl RendererActivity {
    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        let (_, payload) = line.split_once(RENDERER_ACTIVITY_PREFIX)?;
        let event: Self = serde_json::from_str(payload).ok()?;
        (event.name.len() <= 512 && !event.name.chars().any(char::is_control)).then_some(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_worker_record_survives_an_interleaved_parent_diagnostic() {
        let event = PipelineEvent {
            context: 2,
            worker: 42,
            operation: 10,
            count: 1,
            begin: true,
            host_ns: 0,
            result: 0,
        };
        let line = format!(
            "LIMEN_FENCE_TRACE context=2 ring={PIPELINE_EVENT_PREFIX}{}",
            serde_json::to_string(&event).unwrap()
        );
        assert_eq!(PipelineEvent::from_log_line(&line), Some(event));
    }

    #[test]
    fn host_events_reject_malformed_or_ambiguous_records() {
        assert!(PipelineEvent::from_log_line("LIMEN_PIPELINE_EVENT:{}").is_none());
        assert!(
            RendererActivity::from_log_line(
                "LIMEN_RENDERER_ACTIVITY:{\"context\":21,\"kind\":\"hung\"}"
            )
            .is_none()
        );
        assert!(
            RendererActivity::from_log_line(
                "LIMEN_RENDERER_ACTIVITY:{\"context\":21,\"kind\":\"waiting\"}"
            )
            .is_some()
        );
    }
}

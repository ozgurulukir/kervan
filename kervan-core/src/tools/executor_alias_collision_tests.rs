//! Regression tests for #1168: registering an alias that resolves to the same
//! tool must not log a WARN, while a genuine cross-tool alias collision still
//! warns once per `ToolMap` build.
//!
//! Captures real `tracing` WARN events with a scoped subscriber.

use crate::tools::executor::ToolMap;
use crate::tools::trait_def::{
    JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};
use serde_json::Value;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::EnvFilter;

struct AliasTool {
    name: &'static str,
    aliases: Vec<&'static str>,
}

impl AliasTool {
    fn new(name: &'static str, aliases: &[&'static str]) -> Self {
        Self {
            name,
            aliases: aliases.to_vec(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for AliasTool {
    fn name(&self) -> &str {
        self.name
    }

    fn aliases(&self) -> Vec<&str> {
        self.aliases.clone()
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: None,
            required: None,
            description: None,
        }
    }

    fn prompt(&self) -> String {
        String::new()
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        unreachable!("registration tests never execute tools")
    }
}

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedBuf {
    type Writer = BufWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufWriter(Arc::clone(&self.0))
    }
}

impl SharedBuf {
    fn contents(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }
}

fn capture_warnings(run: impl FnOnce()) -> String {
    let buf = SharedBuf::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(buf.clone()),
        );
    tracing::subscriber::with_default(subscriber, run);
    buf.contents()
}

#[test]
fn self_alias_registration_stays_silent() {
    let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(AliasTool::new("Skill", &["skill"]))];

    let logs = capture_warnings(|| {
        let map = ToolMap::new(&tools);
        assert_eq!(
            map.get("skill").expect("case-insensitive lookup").name(),
            "Skill"
        );
    });

    assert!(
        logs.is_empty(),
        "self-alias must not emit WARN; got:\n{logs}"
    );
}

#[test]
fn duplicate_alias_on_same_tool_stays_silent() {
    let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(AliasTool::new("Reader", &["Read", "read"]))];

    let logs = capture_warnings(|| {
        let map = ToolMap::new(&tools);
        assert_eq!(map.get("READ").expect("alias lookup").name(), "Reader");
    });

    assert!(
        logs.is_empty(),
        "duplicate own alias must not emit WARN; got:\n{logs}"
    );
}

#[test]
fn cross_tool_alias_collision_warns_once_per_build() {
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(AliasTool::new("Skill", &["skill"])),
        Arc::new(AliasTool::new("Loader", &["skill"])),
        Arc::new(AliasTool::new("OtherLoader", &["skill"])),
    ];

    let logs = capture_warnings(|| {
        let map = ToolMap::new(&tools);
        assert_eq!(map.get("skill").expect("first owner wins").name(), "Skill");
    });

    assert_eq!(
        logs.matches("Tool alias collision").count(),
        1,
        "cross-tool collision must warn once per build; got:\n{logs}"
    );
    assert!(
        logs.contains(
            "WARNING: Tool alias collision: 'skill' for 'Loader' already registered by 'Skill'"
        ),
        "unexpected log:\n{logs}"
    );
}

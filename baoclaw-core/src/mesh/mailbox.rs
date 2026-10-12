// AgentMailbox: Cross-Box Inter-Agent Messaging Engine (Plan 23D)
//
// Invariants:
// 1. Peer-to-peer asynchronous and correlated query/answer dialogue between autonomous sub-agents across nodes.
// 2. Operates over Stream 0x04 (AGENT_MAILBOX_STREAM_ID) on authenticated Noise XX connections.
// 3. Delivers correlated responses with low latency; falls back to bounded agent inboxes.

use super::framing::{MeshFrame, MeshFrameType, AGENT_MAILBOX_STREAM_ID};
use super::identity::NodeIdentity;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, RwLock};

/// Maximum capacity of an agent inbox before oldest messages are pruned.
pub const DEFAULT_INBOX_CAPACITY: usize = 256;

#[derive(Error, Debug, PartialEq, Eq)]
pub enum MailboxError {
    #[error("Message timed out waiting for answer (correlation_id: {0})")]
    Timeout(String),
    #[error("Failed to route message: target node '{0}' is disconnected or unreachable")]
    UnreachableNode(String),
    #[error("Agent inbox full or closed")]
    InboxUnavailable,
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Internal mailbox channel closed")]
    ChannelClosed,
}

/// Typed payloads transferred between collaborating agents.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum AgentMessageContent {
    Query(String),
    Answer(String),
    ContextHandoff {
        artifacts: Vec<String>,
        summary: String,
    },
    StatusUpdate {
        step: String,
        progress_pct: u8,
    },
    Abort {
        reason: String,
    },
}

/// Discrete envelope for inter-agent messages across node boundaries.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMessage {
    pub message_id: String,
    pub from_agent: String,
    pub from_node: String,
    pub to_agent: String,
    pub to_node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    pub content: AgentMessageContent,
    pub timestamp: u64,
}

impl AgentMessage {
    /// Constructs a fresh message envelope with timestamp and UUID.
    pub fn new(
        from_agent: impl Into<String>,
        from_node: impl Into<String>,
        to_agent: impl Into<String>,
        to_node: impl Into<String>,
        content: AgentMessageContent,
    ) -> Self {
        Self {
            message_id: format!("msg-{}", uuid::Uuid::new_v4()),
            from_agent: from_agent.into(),
            from_node: from_node.into(),
            to_agent: to_agent.into(),
            to_node: to_node.into(),
            correlation_id: None,
            content,
            timestamp: now_secs(),
        }
    }

    /// Sets the correlation identifier for request-response pairing.
    pub fn with_correlation_id(mut self, correlation_id: impl Into<String>) -> Self {
        self.correlation_id = Some(correlation_id.into());
        self
    }
}

/// Abstract wire dispatcher sending agent messages to remote peers.
#[async_trait]
pub trait AgentMessageWireDispatcher: Send + Sync {
    async fn dispatch_wire_message(
        &self,
        target_node: &str,
        frame: MeshFrame,
    ) -> Result<(), MailboxError>;
}

/// Central routing hub for inter-agent communication on a node.
#[derive(Clone)]
pub struct AgentMailbox {
    identity: NodeIdentity,
    inboxes: Arc<RwLock<HashMap<String, VecDeque<AgentMessage>>>>,
    pending_queries: Arc<RwLock<HashMap<String, oneshot::Sender<AgentMessage>>>>,
    agent_channels: Arc<RwLock<HashMap<String, mpsc::Sender<AgentMessage>>>>,
    wire_dispatcher: Arc<RwLock<Option<Arc<dyn AgentMessageWireDispatcher>>>>,
}

impl AgentMailbox {
    /// Creates a new AgentMailbox for the local node identity.
    pub fn new(identity: NodeIdentity) -> Self {
        Self {
            identity,
            inboxes: Arc::new(RwLock::new(HashMap::new())),
            pending_queries: Arc::new(RwLock::new(HashMap::new())),
            agent_channels: Arc::new(RwLock::new(HashMap::new())),
            wire_dispatcher: Arc::new(RwLock::new(None)),
        }
    }

    /// Returns a reference to the local node identity.
    pub fn identity(&self) -> &NodeIdentity {
        &self.identity
    }

    /// Attaches an external wire dispatcher to send frames across the network.
    pub async fn set_wire_dispatcher(&self, dispatcher: Arc<dyn AgentMessageWireDispatcher>) {
        *self.wire_dispatcher.write().await = Some(dispatcher);
    }

    /// Subscribes an active agent to receive real-time messages via an MPSC receiver.
    pub async fn subscribe_agent(&self, agent_name: &str) -> mpsc::Receiver<AgentMessage> {
        let (tx, rx) = mpsc::channel(64);
        self.agent_channels
            .write()
            .await
            .insert(agent_name.to_string(), tx);
        rx
    }

    /// Ingests an inbound message (from local or wire transport).
    pub async fn deliver_inbound(&self, msg: AgentMessage) -> Result<(), MailboxError> {
        // 1. Check if this resolves a pending correlated query (only for response messages)
        if !matches!(msg.content, AgentMessageContent::Query(_)) {
            if let Some(ref corr_id) = msg.correlation_id {
                if let Some(tx) = self.pending_queries.write().await.remove(corr_id) {
                    let _ = tx.send(msg);
                    return Ok(());
                }
            }
        }

        // 2. Check if the recipient agent has an active real-time subscriber
        let delivered_realtime = {
            let channels = self.agent_channels.read().await;
            if let Some(tx) = channels.get(&msg.to_agent) {
                tx.send(msg.clone()).await.is_ok()
            } else {
                false
            }
        };

        // 3. If no active channel or channel was dropped, queue in agent's inbox
        if !delivered_realtime {
            let mut inboxes = self.inboxes.write().await;
            let inbox = inboxes
                .entry(msg.to_agent.clone())
                .or_insert_with(|| VecDeque::with_capacity(DEFAULT_INBOX_CAPACITY));
            if inbox.len() >= DEFAULT_INBOX_CAPACITY {
                inbox.pop_front();
            }
            inbox.push_back(msg);
        }

        Ok(())
    }

    /// Sends a message, routing locally if target is self, or via wire if remote.
    pub async fn send_message(&self, msg: AgentMessage) -> Result<(), MailboxError> {
        if msg.to_node == self.identity.node_urn || msg.to_node == self.identity.node_id {
            self.deliver_inbound(msg).await
        } else {
            let dispatcher = self
                .wire_dispatcher
                .read()
                .await
                .clone()
                .ok_or_else(|| MailboxError::UnreachableNode(msg.to_node.clone()))?;

            let json_bytes =
                serde_json::to_vec(&msg).map_err(|e| MailboxError::Serialization(e.to_string()))?;
            let frame = MeshFrame::new(
                AGENT_MAILBOX_STREAM_ID,
                MeshFrameType::AgentMessage,
                json_bytes,
            );
            dispatcher.dispatch_wire_message(&msg.to_node, frame).await
        }
    }

    /// Executes a synchronous question-and-answer exchange with another agent.
    pub async fn query(
        &self,
        from_agent: &str,
        to_agent: &str,
        to_node: &str,
        query_text: &str,
        timeout: Duration,
    ) -> Result<String, MailboxError> {
        let correlation_id = format!("query-{}", uuid::Uuid::new_v4());
        let (tx, rx) = oneshot::channel();

        self.pending_queries
            .write()
            .await
            .insert(correlation_id.clone(), tx);

        let msg = AgentMessage::new(
            from_agent,
            &self.identity.node_urn,
            to_agent,
            to_node,
            AgentMessageContent::Query(query_text.to_string()),
        )
        .with_correlation_id(correlation_id.clone());

        if let Err(e) = self.send_message(msg).await {
            self.pending_queries.write().await.remove(&correlation_id);
            return Err(e);
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(response)) => match response.content {
                AgentMessageContent::Answer(ans) => Ok(ans),
                AgentMessageContent::Abort { reason } => Err(MailboxError::Timeout(format!(
                    "Query aborted by remote agent: {reason}"
                ))),
                other => Ok(format!("{:?}", other)),
            },
            Ok(Err(_)) => {
                self.pending_queries.write().await.remove(&correlation_id);
                Err(MailboxError::ChannelClosed)
            }
            Err(_) => {
                self.pending_queries.write().await.remove(&correlation_id);
                Err(MailboxError::Timeout(correlation_id))
            }
        }
    }

    /// Responds to a received query with an answer.
    pub async fn reply(
        &self,
        original_msg: &AgentMessage,
        from_agent: &str,
        answer_text: &str,
    ) -> Result<(), MailboxError> {
        let corr_id = original_msg
            .correlation_id
            .clone()
            .unwrap_or_else(|| original_msg.message_id.clone());

        let reply = AgentMessage::new(
            from_agent,
            &self.identity.node_urn,
            &original_msg.from_agent,
            &original_msg.from_node,
            AgentMessageContent::Answer(answer_text.to_string()),
        )
        .with_correlation_id(corr_id);

        self.send_message(reply).await
    }

    /// Drains all queued messages from an agent's inbox.
    pub async fn drain_inbox(&self, agent_name: &str) -> Vec<AgentMessage> {
        let mut inboxes = self.inboxes.write().await;
        if let Some(inbox) = inboxes.get_mut(agent_name) {
            inbox.drain(..).collect()
        } else {
            Vec::new()
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_agent_mailbox_local_query_and_reply() {
        let id = NodeIdentity::generate(Some("local-node".to_string()));
        let mailbox = AgentMailbox::new(id.clone());

        // Agent B subscribes
        let mut rx_b = mailbox.subscribe_agent("agent-b").await;

        let mb_clone = mailbox.clone();
        // Agent B background worker: listens, replies
        tokio::spawn(async move {
            if let Some(query_msg) = rx_b.recv().await {
                if let AgentMessageContent::Query(ref q) = query_msg.content {
                    let ans = format!("Answer to: {q}");
                    mb_clone.reply(&query_msg, "agent-b", &ans).await.unwrap();
                }
            }
        });

        // Agent A queries Agent B
        let answer = mailbox
            .query(
                "agent-a",
                "agent-b",
                &id.node_urn,
                "What is tensor dimension?",
                Duration::from_secs(3),
            )
            .await
            .expect("Query succeeds");

        assert_eq!(answer, "Answer to: What is tensor dimension?");
    }

    #[tokio::test]
    async fn test_agent_mailbox_inbox_buffering() {
        let id = NodeIdentity::generate(Some("buffering-node".to_string()));
        let mailbox = AgentMailbox::new(id.clone());

        // Send to offline agent
        let msg = AgentMessage::new(
            "sender-agent",
            &id.node_urn,
            "offline-agent",
            &id.node_urn,
            AgentMessageContent::ContextHandoff {
                artifacts: vec!["model.onnx".to_string()],
                summary: "Weights trained".to_string(),
            },
        );

        mailbox.send_message(msg).await.unwrap();

        // Drain inbox
        let received = mailbox.drain_inbox("offline-agent").await;
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].from_agent, "sender-agent");
        match &received[0].content {
            AgentMessageContent::ContextHandoff { artifacts, summary } => {
                assert_eq!(artifacts, &["model.onnx"]);
                assert_eq!(summary, "Weights trained");
            }
            _ => panic!("Expected ContextHandoff"),
        }
    }
}

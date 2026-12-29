use super::*;

#[tokio::test]
async fn test_consent_gate_allow_once_and_deny() {
    let gate = DistributedConsentGate::new(Duration::from_secs(5));

    // 1. Low risk passes immediately
    let low_res = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "architect",
            "read_file",
            ExecutionLocality::Local,
            "read_file('src/lib.rs')",
            RiskTier::Low,
        )
        .await;
    assert!(low_res.is_ok());

    // 2. High risk prompts and allows
    let gate_clone = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let pending = gate_clone.list_pending().await;
        assert_eq!(pending.len(), 1);
        let req_id = &pending[0].request_id;
        assert!(gate_clone.respond(req_id, ConsentDecision::AllowOnce).await);
    });

    let high_res = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Remote {
                node_urn: "urn:kervan:node:b".to_string(),
                node_alias: "node-b".to_string(),
                owner_pubkey_hex: "01020304".to_string(),
            },
            "bash('cargo build --release')",
            RiskTier::High,
        )
        .await;
    assert!(high_res.is_ok());

    // 3. High risk prompts and gets denied
    let gate_clone2 = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let pending = gate_clone2.list_pending().await;
        let req_id = &pending[0].request_id;
        gate_clone2
            .respond(
                req_id,
                ConsentDecision::Deny {
                    reason: "Untrusted command".to_string(),
                },
            )
            .await;
    });

    let deny_res = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "bash('rm -rf /')",
            RiskTier::Critical,
        )
        .await;
    assert!(matches!(deny_res, Err(DistributedConsentError::Denied(_))));
}

#[tokio::test]
async fn test_consent_gate_allow_session_caches_approval() {
    let gate = DistributedConsentGate::new(Duration::from_secs(5));

    let gate_clone = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let pending = gate_clone.list_pending().await;
        let req_id = &pending[0].request_id;
        gate_clone
            .respond(req_id, ConsentDecision::AllowSession)
            .await;
    });

    let first = gate
        .check_or_request_consent(
            "node-a",
            "gpu-server",
            "optimizer",
            "cuda_benchmark",
            ExecutionLocality::Local,
            "benchmark()",
            RiskTier::Medium,
        )
        .await;
    assert!(first.is_ok());

    // Second call with same node and tool passes immediately without prompt
    let second = gate
        .check_or_request_consent(
            "node-a",
            "gpu-server",
            "optimizer",
            "cuda_benchmark",
            ExecutionLocality::Local,
            "benchmark()",
            RiskTier::Medium,
        )
        .await;
    assert!(second.is_ok());
    assert_eq!(gate.pending_count().await, 0);
}

#[tokio::test]
async fn test_allow_session_does_not_escalate_across_risk_tiers() {
    let gate = DistributedConsentGate::new(Duration::from_millis(150));

    // Approve Medium with AllowSession
    let gate_clone = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let pending = gate_clone.list_pending().await;
        gate_clone
            .respond(&pending[0].request_id, ConsentDecision::AllowSession)
            .await;
    });

    let med = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "medium op",
            RiskTier::Medium,
        )
        .await;
    assert!(med.is_ok());
    assert!(
        gate.is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
            .await
    );
    assert!(
        !gate
            .is_session_allowed("node-a", "node-b", "bash", RiskTier::High)
            .await
    );
    assert!(
        !gate
            .is_session_allowed("node-a", "node-b", "bash", RiskTier::Critical)
            .await
    );

    // High risk must NOT be auto-approved (times out without operator response)
    let high = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "high op",
            RiskTier::High,
        )
        .await;
    assert!(matches!(high, Err(DistributedConsentError::Timeout(_))));

    // Critical risk with AllowSession must never be cached in session_allowlist
    let gate_clone2 = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let pending = gate_clone2.list_pending().await;
        gate_clone2
            .respond(&pending[0].request_id, ConsentDecision::AllowSession)
            .await;
    });
    let crit = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "critical op",
            RiskTier::Critical,
        )
        .await;
    assert!(crit.is_ok());
    assert!(
        !gate
            .is_session_allowed("node-a", "node-b", "bash", RiskTier::Critical)
            .await
    );
}

#[tokio::test]
async fn test_allow_session_scoped_by_originating_node_id() {
    let gate = DistributedConsentGate::new(Duration::from_millis(150));

    // Approve Medium with AllowSession for originating_node_id = "node-a"
    let gate_clone = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let pending = gate_clone.list_pending().await;
        gate_clone
            .respond(&pending[0].request_id, ConsentDecision::AllowSession)
            .await;
    });

    let from_a = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "medium op",
            RiskTier::Medium,
        )
        .await;
    assert!(from_a.is_ok());

    // Same originating node is allowed without re-prompting
    assert!(
        gate.is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
            .await
    );
    // Different originating node is NOT allowed by node-a's session grant
    assert!(
        !gate
            .is_session_allowed("node-c", "node-b", "bash", RiskTier::Medium)
            .await
    );
    let from_c = gate
        .check_or_request_consent(
            "node-c",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "medium op",
            RiskTier::Medium,
        )
        .await;
    assert!(matches!(from_c, Err(DistributedConsentError::Timeout(_))));
}

#[tokio::test]
async fn test_cancelled_consent_request_cleans_up_pending() {
    let gate = DistributedConsentGate::new(Duration::from_secs(30));
    let gate_clone = gate.clone();

    let handle = tokio::spawn(async move {
        let _ = gate_clone
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "long wait",
                RiskTier::High,
            )
            .await;
    });

    // Wait until the request is registered
    for _ in 0..50 {
        if gate.pending_count().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(gate.pending_count().await, 1);

    // Cancel the task and verify the drop guard removes the pending entry
    handle.abort();
    let _ = handle.await;
    assert_eq!(gate.pending_count().await, 0);
}

// --- #1396: session allowlist expiry and peer-disconnect revocation -----------

#[tokio::test]
async fn session_allowlist_expires_after_ttl() {
    let gate = DistributedConsentGate::with_session_allowlist_ttl(
        Duration::from_secs(5),
        Duration::from_millis(80),
    );

    let gate_clone = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let pending = gate_clone.list_pending().await;
        gate_clone
            .respond(&pending[0].request_id, ConsentDecision::AllowSession)
            .await;
    });
    let first = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "first",
            RiskTier::Medium,
        )
        .await;
    assert!(first.is_ok());
    assert!(
        gate.is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
            .await
    );

    tokio::time::sleep(Duration::from_millis(110)).await;
    assert!(
        !gate
            .is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
            .await,
        "an expired session grant must no longer auto-approve"
    );
    assert_eq!(
        gate.session_allowlist.read().await.len(),
        0,
        "expired entry must be pruned from the allowlist"
    );

    // Once expired, the same tool must prompt again (and fail closed with no responder).
    let second = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "second",
            RiskTier::Medium,
        )
        .await;
    assert!(matches!(second, Err(DistributedConsentError::Timeout(_))));
}

#[tokio::test]
async fn higher_tier_check_does_not_revoke_valid_lower_tier_grant() {
    let gate = DistributedConsentGate::new(Duration::from_secs(5));

    let gate_clone = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let pending = gate_clone.list_pending().await;
        gate_clone
            .respond(&pending[0].request_id, ConsentDecision::AllowSession)
            .await;
    });
    let first = gate
        .check_or_request_consent(
            "node-a",
            "node-b",
            "builder",
            "bash",
            ExecutionLocality::Local,
            "medium op",
            RiskTier::Medium,
        )
        .await;
    assert!(first.is_ok());

    // A higher-tier check must fail closed without deleting the unexpired Medium grant.
    assert!(
        !gate
            .is_session_allowed("node-a", "node-b", "bash", RiskTier::High)
            .await
    );
    assert_eq!(gate.session_allowlist.read().await.len(), 1);
    assert!(
        gate.is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
            .await,
        "an unexpired lower-tier grant must survive a higher-tier check"
    );
}

#[tokio::test]
async fn clearing_session_allowlist_for_origin_revokes_only_that_peer() {
    let gate = DistributedConsentGate::new(Duration::from_secs(5));

    for origin in ["node-a", "node-b"] {
        let gate_clone = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let pending = gate_clone.list_pending().await;
            gate_clone
                .respond(&pending[0].request_id, ConsentDecision::AllowSession)
                .await;
        });
        let res = gate
            .check_or_request_consent(
                origin,
                "node-self",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "op",
                RiskTier::Medium,
            )
            .await;
        assert!(res.is_ok());
    }

    gate.clear_session_allowlist_for_origin("node-a").await;
    assert!(
        !gate
            .is_session_allowed("node-a", "node-self", "bash", RiskTier::Medium)
            .await
    );
    assert!(
        gate.is_session_allowed("node-b", "node-self", "bash", RiskTier::Medium)
            .await,
        "another peer's grant must survive"
    );
}

#[tokio::test]
async fn clearing_session_allowlist_for_origin_revokes_urn_keyed_grants() {
    let gate = DistributedConsentGate::new(Duration::from_secs(5));

    // `RemoteToolProxy` keys grants by canonical caller URN, while the router's
    // disconnect path passes the bare hex node id (#1396).
    for (origin, tool) in [
        ("node-a", "bash"),
        ("urn:kervan:node:node-a", "remote_bash"),
        ("urn:kervan:node:node-b", "remote_bash"),
    ] {
        let gate_clone = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let pending = gate_clone.list_pending().await;
            gate_clone
                .respond(&pending[0].request_id, ConsentDecision::AllowSession)
                .await;
        });
        let res = gate
            .check_or_request_consent(
                origin,
                "node-self",
                "builder",
                tool,
                ExecutionLocality::Local,
                "op",
                RiskTier::Medium,
            )
            .await;
        assert!(res.is_ok());
    }

    gate.clear_session_allowlist_for_origin("node-a").await;
    assert!(
        !gate
            .is_session_allowed("node-a", "node-self", "bash", RiskTier::Medium)
            .await
    );
    assert!(
        !gate
            .is_session_allowed(
                "urn:kervan:node:node-a",
                "node-self",
                "remote_bash",
                RiskTier::Medium
            )
            .await,
        "URN-keyed grants from the disconnecting peer must be revoked"
    );
    assert!(
        gate.is_session_allowed(
            "urn:kervan:node:node-b",
            "node-self",
            "remote_bash",
            RiskTier::Medium
        )
        .await,
        "another peer's URN-keyed grant must survive"
    );
}

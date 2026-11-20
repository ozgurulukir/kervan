use super::*;
mod refusal_policy_tests {
    use super::*;

    #[test]
    fn same_user_and_unknown_are_served() {
        assert_eq!(
            refusal_reason(&ipc::PeerIdentity::SameUser(Some(1000))),
            None
        );
        assert_eq!(refusal_reason(&ipc::PeerIdentity::SameUser(None)), None);
        assert_eq!(refusal_reason(&ipc::PeerIdentity::Unknown), None);
    }

    #[test]
    fn a_different_uid_is_refused_and_both_uids_are_named() {
        let reason = refusal_reason(&ipc::PeerIdentity::DifferentUser {
            daemon_euid: 1000,
            peer_euid: 0,
        })
        .expect("a different uid must be refused");
        assert!(reason.contains("uid 0"), "{reason}");
        assert!(reason.contains("daemon runs as uid 1000"), "{reason}");
    }

    #[test]
    fn unverifiable_credentials_are_refused() {
        let reason = refusal_reason(&ipc::PeerIdentity::Unverifiable)
            .expect("unverifiable credentials must be refused");
        assert!(reason.contains("unverifiable"), "{reason}");
    }

    #[test]
    fn log_gate_reports_the_head_then_one_in_a_thousand() {
        for seen in 1..=5 {
            assert!(should_log_refusal(seen), "refusal {seen} should be logged");
        }
        for seen in [6, 7, 999, 1001, 1500, 1999] {
            assert!(
                !should_log_refusal(seen),
                "refusal {seen} must stay off the log"
            );
        }
        for seen in [1000, 2000, 10_000] {
            assert!(should_log_refusal(seen), "refusal {seen} is the heartbeat");
        }
    }
}

#[cfg(all(test, unix))]
mod selfcheck_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Regression: the self-test used to accept on the *production* listener.
    /// An accept queue is FIFO, so a genuine client that connected first was the
    /// one consumed — closed under it — while the probe stayed queued and was
    /// later served as a client. Found in adversarial review of the commit that
    /// introduced it.
    #[tokio::test]
    async fn self_test_leaves_a_queued_client_and_no_phantom_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kervan.sock");
        let server = IpcServer::bind(&path).await.unwrap();

        // A real client is waiting before the self-test runs.
        let mut client = ipc::connect(&path).await.unwrap();

        server
            .verify_peer_identity()
            .await
            .expect("self-test must pass on this platform");

        // The throwaway probe socket is gone.
        let probe = selfcheck_path(&path);
        assert!(
            !probe.exists(),
            "the probe listener must clean up after itself"
        );

        // The first connection accepted is still the real client, and it is
        // usable: the nonce written now arrives on the accepting side.
        let mut accepted = server.accept().await.unwrap();
        client.write_all(b"nonce\n").await.unwrap();
        client.flush().await.unwrap();

        let mut buf = [0u8; 6];
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            accepted.reader.read_exact(&mut buf),
        )
        .await
        .expect("the queued client must survive the self-test")
        .expect("the queued client must still be connected");
        assert_eq!(&buf, b"nonce\n");
    }

    /// The probe must never adopt or delete an entry it does not own, and a probe
    /// that cannot run must not be read as "peer credentials are broken".
    #[tokio::test]
    async fn a_squatted_probe_name_is_not_deleted_and_does_not_abort_startup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kervan.sock");
        let server = IpcServer::bind(&path).await.unwrap();

        // A plain file where the probe socket would go: `bind` cannot use it, so
        // the probe is inconclusive — it must not delete the file, and it must
        // not refuse to serve.
        let squatted = selfcheck_path(&path);
        std::fs::write(&squatted, b"not mine").unwrap();

        server
            .verify_peer_identity()
            .await
            .expect("an unrunnable probe must not abort startup");
        assert_eq!(
            std::fs::read(&squatted).unwrap(),
            b"not mine",
            "the probe must never delete an entry it did not create"
        );
    }

    #[test]
    fn probe_path_does_not_collide_with_a_sibling_file_extension() {
        // `with_extension` would map both of these onto `kervan.selfcheck`.
        assert_ne!(
            selfcheck_path(Path::new("/run/user/1000/kervan.sock")),
            selfcheck_path(Path::new("/run/user/1000/kervan.pid"))
        );
    }
}

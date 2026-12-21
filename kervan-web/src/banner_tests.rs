use super::startup_log_lines;
use std::path::Path;

#[test]
fn redacts_the_token_in_every_line() {
    let lines = startup_log_lines("127.0.0.1", 8080, "super-secret", Path::new("/work"));
    assert_eq!(
        lines[0].trim(),
        "Kervan Web running at http://127.0.0.1:8080/"
    );
    assert!(lines.iter().all(|line| !line.contains("super-secret")));
    assert!(lines.last().unwrap().ends_with("CWD: /work"));
}

#[test]
fn wildcard_bind_is_advertised_as_localhost_and_warns() {
    let lines = startup_log_lines("0.0.0.0", 8080, "", Path::new("/work"));
    assert!(lines[0].contains("http://localhost:8080/"));
    assert!(lines[1].contains("Address: localhost:8080"));
    assert!(lines[2].contains("token-gated entry") && lines[2].contains("credential"));
    assert!(lines.iter().any(|line| {
        line.contains("WARNING: plaintext HTTP on a non-loopback bind")
            && line.contains("any future credentials travel unencrypted")
            && line.contains("terminate TLS in front of this gateway")
    }));
}

#[test]
fn non_loopback_lan_address_warns_once() {
    let lines = startup_log_lines("192.168.1.5", 9090, "", Path::new("/work"));
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.contains("WARNING:"))
            .count(),
        1
    );
    assert!(lines[0].contains("http://192.168.1.5:9090/"));
}

#[test]
fn loopback_hosts_are_quiet_and_ipv6_is_bracketed() {
    for host in ["127.0.0.1", "localhost"] {
        let lines = startup_log_lines(host, 8080, "", Path::new("/work"));
        assert!(!lines.iter().any(|line| line.contains("WARNING:")));
    }
    let lines = startup_log_lines("::1", 8080, "", Path::new("/work"));
    assert!(!lines.iter().any(|line| line.contains("WARNING:")));
    assert!(lines[0].contains("http://[::1]:8080/"));
    assert!(lines[1].contains("Address: [::1]:8080"));
}

use super::{parse, Action, Options, ParseError, DEFAULT_HOST, DEFAULT_PORT};

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn defaults_to_loopback_8080() {
    assert_eq!(
        parse(&args(&[])).unwrap(),
        Action::Run(Options {
            host: DEFAULT_HOST.to_owned(),
            port: DEFAULT_PORT,
            allowed_roots: None,
        })
    );
}

#[test]
fn accepts_host_and_port_in_both_forms() {
    let expected = Action::Run(Options {
        host: "0.0.0.0".to_owned(),
        port: 9090,
        allowed_roots: None,
    });
    assert_eq!(
        parse(&args(&["--host", "0.0.0.0", "--port", "9090"])).unwrap(),
        expected
    );
    assert_eq!(
        parse(&args(&["--host=0.0.0.0", "--port=9090"])).unwrap(),
        expected
    );
}

#[test]
fn accepts_ipv6_loopback_and_ephemeral_port() {
    assert_eq!(
        parse(&args(&["--host", "::1", "--port", "0"])).unwrap(),
        Action::Run(Options {
            host: "::1".to_owned(),
            port: 0,
            allowed_roots: None,
        })
    );
}

#[test]
fn accepts_allowed_roots_in_both_forms() {
    let expected = Action::Run(Options {
        host: DEFAULT_HOST.to_owned(),
        port: DEFAULT_PORT,
        allowed_roots: Some("/srv/a,/srv/b".to_owned()),
    });
    assert_eq!(
        parse(&args(&["--allowed-roots", "/srv/a,/srv/b"])).unwrap(),
        expected
    );
    assert_eq!(
        parse(&args(&["--allowed-roots=/srv/a,/srv/b"])).unwrap(),
        expected
    );
    assert_eq!(
        parse(&args(&["--allowed-roots"])).unwrap_err(),
        ParseError::MissingValue("--allowed-roots")
    );
}

#[test]
fn help_short_circuits() {
    assert_eq!(parse(&args(&["--help"])).unwrap(), Action::Help);
    assert_eq!(parse(&args(&["-h"])).unwrap(), Action::Help);
}

#[test]
fn rejects_missing_values_unknown_flags_and_bad_ports() {
    assert_eq!(
        parse(&args(&["--host"])).unwrap_err(),
        ParseError::MissingValue("--host")
    );
    assert_eq!(
        parse(&args(&["--port"])).unwrap_err(),
        ParseError::MissingValue("--port")
    );
    assert_eq!(
        parse(&args(&["--port", "abc"])).unwrap_err(),
        ParseError::InvalidPort("abc".to_owned())
    );
    assert_eq!(
        parse(&args(&["--port", "65536"])).unwrap_err(),
        ParseError::InvalidPort("65536".to_owned())
    );
    assert_eq!(
        parse(&args(&["--hostname", "x"])).unwrap_err(),
        ParseError::UnknownArgument("--hostname".to_owned())
    );
}

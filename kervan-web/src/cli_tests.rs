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
        })
    );
}

#[test]
fn accepts_host_and_port_in_both_forms() {
    let expected = Action::Run(Options {
        host: "0.0.0.0".to_owned(),
        port: 9090,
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
        })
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
    assert_eq!(
        parse(&args(&["--help=1"])).unwrap_err(),
        ParseError::UnknownArgument("--help=1".to_owned())
    );
}

#[test]
fn rejects_empty_inline_values_and_flag_swallowing() {
    assert_eq!(
        parse(&args(&["--host="])).unwrap_err(),
        ParseError::MissingValue("--host")
    );
    assert_eq!(
        parse(&args(&["--port="])).unwrap_err(),
        ParseError::MissingValue("--port")
    );
    assert_eq!(
        parse(&args(&["--host", "-h"])).unwrap_err(),
        ParseError::MissingValue("--host")
    );
    assert_eq!(
        parse(&args(&["--port", "--help"])).unwrap_err(),
        ParseError::MissingValue("--port")
    );
    assert_eq!(
        parse(&args(&["--host", ""])).unwrap_err(),
        ParseError::MissingValue("--host")
    );
}

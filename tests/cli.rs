use std::process::Command;
fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_WinSwitch"))
        .args(args)
        .output()
        .unwrap()
}
#[test]
fn help_and_version() {
    let output = run(&["--help"]);
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(
        help.contains("Usage: WinSwitch")
            && help.contains("doctor")
            && help.contains("restore")
            && !help.contains("--worker")
    );
    assert_eq!(
        String::from_utf8(run(&["--version"]).stdout)
            .unwrap()
            .trim(),
        format!("WinSwitch {}", env!("CARGO_PKG_VERSION"))
    );
}
#[test]
fn no_unattended_tui() {
    assert!(!run(&[]).status.success());
}
#[test]
fn usage_error() {
    assert_eq!(run(&["garbage"]).status.code(), Some(2));
    assert_eq!(run(&["restore", "all"]).status.code(), Some(2));
    assert!(!run(&["restore", "--json"]).status.success());
}
#[test]
fn lists_json() {
    let output = run(&["list", "--json"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let list: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    for row in list {
        assert!(row["guid"].is_string() && row["index"].is_number());
    }
}
#[test]
fn status_is_json() {
    let out = run(&["--json", "status"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(status["state"].is_string());
}
#[test]
fn doctor_distinguishes_unavailable_inventory() {
    let out = run(&["doctor", "--json"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let known = report["bridge"]["ports"]
        .as_object()
        .is_some_and(|p| !p.is_empty());
    assert_eq!(report["eligibility_known"], known);
    if !known {
        assert!(report["eligible_indices"].as_array().unwrap().is_empty());
        assert!(!report["warnings"].as_array().unwrap().is_empty());
    }
}

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

fn source_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/manual/macos-shell-execute-probe/RodinShellExecuteProbe.txt")
}

fn matching_bracket(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0_u32;
    let mut in_string = false;
    let mut in_comment = false;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_comment {
            if byte == b'\n' {
                in_comment = false;
            }
        } else if byte == b'"' {
            in_string = !in_string;
        } else if !in_string && byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            in_comment = true;
            index += 1;
        } else if !in_string && byte == b'[' {
            depth += 1;
        } else if !in_string && byte == b']' {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn routine_names(source: &str, marker: &str) -> HashSet<String> {
    source
        .match_indices(marker)
        .filter_map(|(index, _)| {
            let remainder = &source[index + marker.len()..];
            let end = remainder.find([',', ']'])?;
            Some(remainder[..end].trim().to_ascii_lowercase())
        })
        .collect()
}

#[test]
fn probe_is_ascii_crlf_and_balanced() {
    let bytes = fs::read(source_path()).expect("read macOS ShellExecute probe");
    assert!(bytes.is_ascii());
    assert!(bytes.ends_with(b"\r\n"));
    assert!(bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| *byte != b'\n' || index > 0 && bytes[index - 1] == b'\r'));

    let source = String::from_utf8(bytes).expect("ASCII is UTF-8");
    let mut cursor = 0;
    while let Some(offset) = source[cursor..].find('[') {
        let start = cursor + offset;
        let end = matching_bracket(&source, start).expect("every opening bracket is balanced");
        cursor = end + 1;
    }
    assert_eq!(source.matches('"').count() % 2, 0, "strings are balanced");
}

#[test]
fn probe_covers_the_mac_shell_execute_command_matrix() {
    let source = fs::read_to_string(source_path()).expect("read macOS ShellExecute probe");

    for expected in [
        "/usr/bin/touch ",
        "open /System/Applications/TextEdit.app",
        "\"open \"",
        "\"/usr/bin/open -n -g \"",
        "open -n -b com.rodin.zbrush.bridge.sidecar",
        "open_bundle_id_session=",
        "\"/usr/bin/env \"",
        "shell-probe",
        "host/status/error.txt",
    ] {
        assert!(source.contains(expected), "missing probe case: {expected}");
    }

    assert_eq!(source.matches("[ShellExecute,").count(), 2);
    assert_eq!(source.matches("[RoutineCall,SELaunch,").count(), 8);
    assert!(source.contains("[If,commandLength<255,"));
    assert!(!source.contains("sh -c"));
    assert!(!source.contains("osascript"));
    assert!(!source.contains("python"));
    assert!(!source.contains("powershell"));
    assert!(!source.contains("RodinBridge.txt"));
}

#[test]
fn probe_routines_are_complete_and_case_insensitively_unique() {
    let source = fs::read_to_string(source_path()).expect("read macOS ShellExecute probe");
    let routines = routine_names(&source, "[RoutineDef,");
    let calls = routine_names(&source, "[RoutineCall,");
    let variables = routine_names(&source, "[VarDef,");

    let missing = calls.difference(&routines).collect::<Vec<_>>();
    assert!(missing.is_empty(), "undefined routines: {missing:?}");
    let collisions = variables.intersection(&routines).collect::<Vec<_>>();
    assert!(
        collisions.is_empty(),
        "case-insensitive variable/routine collisions: {collisions:?}"
    );
    assert_eq!(source.matches("[IButton,\"").count(), 12);
}

#[test]
fn production_zscript_does_not_load_the_manual_probe() {
    let production = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("plugin/zscript/RodinBridge.txt"),
    )
    .expect("read production ZScript");

    assert!(!production.contains("Rodin Shell Probe"));
    assert!(!production.contains("shell-probe"));
    assert!(!production.contains("RodinShellExecuteProbe"));
}

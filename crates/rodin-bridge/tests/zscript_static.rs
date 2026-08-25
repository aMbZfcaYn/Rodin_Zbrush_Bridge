use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

fn source_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("plugin/zscript/RodinBridge.txt")
}

fn source() -> String {
    fs::read_to_string(source_path()).expect("read ZScript source")
}

fn command_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let bytes = source.as_bytes();
    let mut in_string = false;
    let mut in_comment = false;
    let mut index = 0;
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
            let start = index + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                names.push(source[start..end].to_owned());
            }
        }
        index += 1;
    }
    names
}

fn routine_names(source: &str, marker: &str) -> HashSet<String> {
    source
        .match_indices(marker)
        .filter_map(|(index, _)| {
            let remainder = &source[index + marker.len()..];
            let end = remainder.find([',', ']'])?;
            Some(remainder[..end].trim().to_owned())
        })
        .collect()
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

#[test]
fn source_is_strict_ascii_crlf_with_balanced_syntax() {
    let bytes = fs::read(source_path()).expect("read ZScript bytes");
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
fn routines_ui_paths_and_strmerge_calls_are_complete() {
    let source = source();
    let definitions = routine_names(&source, "[RoutineDef,");
    let calls = routine_names(&source, "[RoutineCall,");
    let missing = calls.difference(&definitions).collect::<Vec<_>>();
    assert!(missing.is_empty(), "undefined routines: {missing:?}");

    let buttons = source.matches("[IButton,\"").count();
    assert_eq!(buttons, 4);
    for path in [
        "ZPlugin:Rodin Bridge:Open Rodin",
        "ZPlugin:Rodin Bridge:Status",
        "ZPlugin:Rodin Bridge:Import Result",
        "ZPlugin:Rodin Bridge:Diagnostics",
    ] {
        assert_eq!(source.matches(path).count(), 1, "UI path {path}");
    }

    for (start, _) in source.match_indices("[StrMerge,") {
        let end = matching_bracket(&source, start).expect("balanced StrMerge");
        let expression = &source[start + "[StrMerge,".len()..end];
        let mut depth = 0_u32;
        let mut in_string = false;
        let mut commas = 0_u32;
        for byte in expression.bytes() {
            match byte {
                b'"' => in_string = !in_string,
                b'[' if !in_string => depth += 1,
                b']' if !in_string => depth -= 1,
                b',' if !in_string && depth == 0 => commas += 1,
                _ => {}
            }
        }
        assert!(commas < 12, "StrMerge exceeds 12 arguments: {expression}");
    }
}

#[test]
fn phase_three_uses_only_the_legacy_command_baseline_and_read_only_install_resources() {
    let source = source();
    let allowed = HashSet::from([
        "FileExists",
        "FileNameResolvePath",
        "FileNameSetNext",
        "IClick",
        "IButton",
        "IGet",
        "IGetMax",
        "IGetTitle",
        "IPress",
        "ISet",
        "ISubPalette",
        "IUpdate",
        "If",
        "MemCreateFromFile",
        "MemDelete",
        "MemGetSize",
        "MemReadString",
        "Mesh3DGet",
        "Note",
        "NoteBar",
        "RoutineCall",
        "RoutineDef",
        "ShellExecute",
        "StrExtract",
        "StrFromAsc",
        "StrLength",
        "StrMerge",
        "SubToolGetID",
        "ToolGetActiveIndex",
        "VarDef",
        "VarSet",
        "ZBrushInfo",
    ]);
    let unknown = command_names(&source)
        .into_iter()
        .filter(|name| !allowed.contains(name.as_str()))
        .collect::<HashSet<_>>();
    assert!(
        unknown.is_empty(),
        "commands outside the 2022 baseline: {unknown:?}"
    );

    let lower = source.to_ascii_lowercase();
    for forbidden in [
        ".cmd",
        "powershell",
        "python",
        "memsavetofile",
        "filedelete",
        "rodinbridgedata/runtime",
    ] {
        assert!(
            !lower.contains(forbidden),
            "forbidden host runtime chain: {forbidden}"
        );
    }
    assert_eq!(source.matches("RodinBridgeData/").count(), 1);
    assert!(source.contains("RodinBridgeData/\"]"));
    assert!(source.contains("ZPUBLIC_/ZPluginData/RodinBridge/"));
    assert!(source.contains("[RoutineDef,RBResolveModernOutputPath,"));
    assert!(source.contains("[VarSet,rbOutputRoot,\"ZPLUGINDATA_RodinBridge/\"]"));
    assert!(!source.contains("[FileNameResolvePath,\"ZPLUGINDATA_RodinBridge/\"]"));
    assert!(source
        .contains("[FileNameResolvePath,[StrMerge,rbOutputRoot,\"sessions/\",rbSession,\"/x\"]]"));
    assert!(
        source.contains("[VarSet,rbSessionRoot,[StrExtract,sessionProbe,0,sessionProbeLength-2]]")
    );
    assert!(source.contains(
        "[FileNameResolvePath,[StrMerge,rbInstallData,\"../../../PluginData/RodinBridge/sessions/\",rbSession,\"/x\"]]"
    ));
    assert!(
        source.contains("[VarSet,bridgeProbe,[StrMerge,rbSessionRoot,\"host/status/bridge.txt\"]]")
    );
    assert!(source.contains("[If,rbVersion>=2026.1,"));
    assert_eq!(source.matches("ZPLUGINDATA_RodinBridge/").count(), 1);
    for phase_four_control in [":Generate\"", ":Retry\"", ":Cancel\"", ":Clear\""] {
        assert!(!source.contains(phase_four_control));
    }
}

#[test]
fn sidecar_launch_stays_below_the_zscript_command_limit() {
    let source = source();
    let start = source.find("[RoutineDef,RBRunBridge,").unwrap();
    let end = matching_bracket(&source, start).expect("RBRunBridge is balanced");
    let routine = &source[start..=end];

    assert!(routine.contains("[RoutineCall,RBResolvePaths]"));
    assert!(routine.contains("[If,rbVersion>=2026.1,"));
    assert!(routine.contains(
        "[VarSet,argsA,[StrMerge,rbSidecar,\" --host-version \",quote,rbVersion,quote]]"
    ));
    assert!(routine
        .contains("[VarSet,argsA,[StrMerge,rbSidecar,\" --root \",quote,rbSessionRoot,quote]]"));
    assert!(!routine.contains("[StrMerge,quote,rbSidecar,quote"));
    assert_eq!(routine.matches("\" --session \"").count(), 1);
    assert_eq!(routine.matches("\" --root \"").count(), 1);
    assert!(routine.find("\" --session \"").unwrap() < routine.find("\" --root \"").unwrap());
    assert!(routine.contains("[If,[StrLength,command]<255,"));
    assert!(routine.contains("Move the ZBrush Asset Directory to a shorter path."));
}

#[test]
fn obj_ack_is_guarded_by_a_conservative_mesh_probe() {
    let source = source();
    let import_start = source.find("[RoutineDef,RBImportPreparedOBJ,").unwrap();
    let import_end = source[import_start..]
        .find("\r\n,importRoot]")
        .map(|offset| import_start + offset)
        .unwrap();
    let routine = &source[import_start..import_end];
    assert!(routine.contains("[IPress,\"Tool:Import\"]"));
    assert!(routine.contains("[Mesh3DGet,0]"));
    assert!(routine.contains("afterPoints>0"));
    assert!(routine.contains("afterTool!=beforeTool"));
    assert!(routine.contains("afterSubTool!=beforeSubTool"));
    let ack = source
        .rfind("[RoutineCall,RBRunBridge,\"ack-import\"]")
        .unwrap();
    let success_guard = source[..ack].rfind("[If,rbImportSucceeded,").unwrap();
    assert!(success_guard < ack);
    assert!(source.contains("[RoutineCall,RBRunBridge,\"fail-import\"]"));

    let pending = source.find("[If,rbAckPending,").unwrap();
    let pending_end = source[pending..]
        .find("[If,rbAckPending==0,")
        .map(|offset| pending + offset)
        .unwrap();
    assert!(source[pending..pending_end].contains("[RoutineCall,RBRunBridge,\"ack-import\"]"));
    assert_eq!(
        source
            .matches("[RoutineCall,RBRunBridge,\"ack-import\"]")
            .count(),
        2
    );
}

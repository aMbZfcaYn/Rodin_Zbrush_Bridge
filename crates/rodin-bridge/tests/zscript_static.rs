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
    let variables = routine_names(&source, "[VarDef,")
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect::<HashSet<_>>();
    let routines = definitions
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect::<HashSet<_>>();
    let collisions = variables.intersection(&routines).collect::<Vec<_>>();
    assert!(
        collisions.is_empty(),
        "case-insensitive variable/routine collisions: {collisions:?}"
    );

    let buttons = source.matches("[IButton,\"").count();
    assert_eq!(buttons, 52);
    assert_eq!(source.matches("[ISlider,\"").count(), 5);
    assert_eq!(source.matches("[ISwitch,\"").count(), 2);
    assert_eq!(source.matches("[IText,\"").count(), 0);
    for path in [
        "ZPlugin:Rodin Bridge:Image Input",
        "ZPlugin:Rodin Bridge:Text Input",
        "ZPlugin:Rodin Bridge:Add Image",
        "ZPlugin:Rodin Bridge:Replace",
        "ZPlugin:Rodin Bridge:Remove",
        "ZPlugin:Rodin Bridge:View",
        "ZPlugin:Rodin Bridge:BBox",
        "ZPlugin:Rodin Bridge:Voxel",
        "ZPlugin:Rodin Bridge:Point Cloud",
        "ZPlugin:Rodin Bridge:OneClick",
        "ZPlugin:Rodin Bridge:Manual",
        "ZPlugin:Rodin Bridge:Gen 2.5",
        "ZPlugin:Rodin Bridge:PBR",
        "ZPlugin:Rodin Bridge:Shaded",
        "ZPlugin:Rodin Bridge:Generate",
        "ZPlugin:Rodin Bridge:Retry",
        "ZPlugin:Rodin Bridge:Cancel",
        "ZPlugin:Rodin Bridge:Clear",
        "ZPlugin:Rodin Bridge:Open Rodin",
        "ZPlugin:Rodin Bridge:Status",
        "ZPlugin:Rodin Bridge:Import Result",
        "ZPlugin:Rodin Bridge:Diagnostics",
        "ZPlugin:Rodin Bridge:Launch Diagnostics",
        "ZPlugin:Rodin Bridge:INPUT",
        "ZPlugin:Rodin Bridge:CONDITION",
        "ZPlugin:Rodin Bridge:GENERATION",
        "ZPlugin:Rodin Bridge:OUTPUT",
        "ZPlugin:Rodin Bridge:ACTIONS",
    ] {
        let declaration = format!("[IButton,\"{path}\"");
        assert_eq!(source.matches(&declaration).count(), 1, "UI path {path}");
    }
    assert_eq!(
        source
            .matches("[ISlider,\"ZPlugin:Rodin Bridge:Polygon Count\"")
            .count(),
        1
    );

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
fn phase_four_uses_only_the_legacy_command_baseline_and_writable_session_staging() {
    let source = source();
    let allowed = HashSet::from([
        "FileExists",
        "FileDelete",
        "FileNameAsk",
        "FileNameResolvePath",
        "FileNameSetNext",
        "Exit",
        "GetPolyMesh3DArea",
        "IClick",
        "IButton",
        "IDisable",
        "IEnable",
        "IGet",
        "IGetMax",
        "IGetTitle",
        "IExists",
        "IHide",
        "IPress",
        "ISet",
        "ISetMax",
        "ISetMin",
        "IShow",
        "ISlider",
        "ISubPalette",
        "ISwitch",
        "IUpdate",
        "If",
        "Loop",
        "LoopExit",
        "MemCreate",
        "MemCreateFromFile",
        "MemDelete",
        "MemGetSize",
        "MemReadString",
        "MemResize",
        "MemSaveToFile",
        "MemWriteString",
        "Mesh3DGet",
        "Note",
        "NoteBar",
        "NoteIButton",
        "RoutineCall",
        "RoutineDef",
        "ShellExecute",
        "StrAsk",
        "StrExtract",
        "StrFind",
        "StrFromAsc",
        "StrLength",
        "StrMerge",
        "SubToolGetID",
        "SubToolSelect",
        "ToolGetSubToolsCount",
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
        "rodinbridgedata/runtime",
        "settimer",
        "timer",
        "[itext,",
    ] {
        assert!(
            !lower.contains(forbidden),
            "forbidden host runtime chain: {forbidden}"
        );
    }
    assert_eq!(source.matches("RodinBridgeData/").count(), 2);
    assert!(source.contains("RodinBridgeData/\"]"));
    assert!(source.contains("ZPUBLIC_/ZPluginData/RodinBridge/"));
    assert!(source.contains("[RoutineDef,RBResolveModernOutputPath,"));
    assert!(source.contains("[RoutineDef,RBResolveModernInstallOutputPath,"));
    assert!(source.contains("[VarSet,rbOutputRoot,\"ZPLUGINDATA_RodinBridge/\"]"));
    assert!(!source.contains("[FileNameResolvePath,\"ZPLUGINDATA_RodinBridge/\"]"));
    assert!(source
        .contains("[FileNameResolvePath,[StrMerge,rbOutputRoot,\"sessions/\",rbSession,\"/x\"]]"));
    assert!(
        source.contains("[VarSet,rbSessionRoot,[StrExtract,sessionProbe,0,sessionProbeLength-2]]")
    );
    assert!(source.contains(
        "[VarSet,installSuffixLength,[StrLength,\"ZStartup/ZPlugs64/RodinBridgeData/\"]]"
    ));
    assert!(source.contains(
        "[VarSet,assetRoot,[StrExtract,rbInstallData,0,(installDataLength-installSuffixLength-1)]]"
    ));
    assert!(source.contains(
        "[VarSet,rbSessionRoot,[StrMerge,assetRoot,\"PluginData/RodinBridge/sessions/\",rbSession,\"/\"]]"
    ));
    assert!(!source.contains("../"));
    assert!(!source.contains("..\\"));
    assert!(
        source.contains("[VarSet,bridgeProbe,[StrMerge,rbSessionRoot,\"host/status/bridge.txt\"]]")
    );
    assert!(source.contains("[If,rbVersion>=2026.1,"));
    assert_eq!(source.matches("ZPLUGINDATA_RodinBridge/").count(), 1);
    for request_file in [
        "host/request/panel.ini",
        "host/request/prompt.bin",
        "host/request/images.txt",
        "host/request/preview.txt",
        "host/request/condition.obj",
    ] {
        assert!(
            source.contains(request_file),
            "missing staging file: {request_file}"
        );
    }
    assert_eq!(source.matches("[MemSaveToFile").count(), 4);
    assert!(source.contains("[MemWriteString,RBPromptMem,rbPrompt,0,0]"));
    assert!(!source.contains("[MemWriteString,RBPromptMem,rbPrompt,0,1]"));
    assert!(source.contains("[If,[FileExists,promptPath],[FileDelete,promptPath]]"));
    let clear_prompt_start = source.find("[RoutineDef,RBClearPrompt,").unwrap();
    let clear_prompt_end = matching_bracket(&source, clear_prompt_start).unwrap();
    let clear_prompt = &source[clear_prompt_start..=clear_prompt_end];
    assert!(clear_prompt.contains("host/request/prompt.bin"));
    assert!(clear_prompt.contains("[If,[FileExists,promptPath],[FileDelete,promptPath]]"));
    assert!(!source.contains("[MemWriteString,RBPanelMem,\"\",panelOffset,1]"));
    assert!(!source.contains("[MemWriteString,RBImageListMem,\"\",imageOffset,1]"));
    assert!(source.contains("[MemWriteString,RBPreviewMem,rbPreviewInput,0,0]"));
    assert!(!source.contains("[RoutineCall,RBSelectedImage]"));
    assert!(source.contains("[RoutineDef,RBRefreshSelectedImage,"));
    assert!(source.contains("[RoutineCall,RBRefreshSelectedImage]"));
    assert!(!source.contains("images.list"));
    assert!(!source.contains("preview.path"));
    assert!(!source.contains("[RoutineCall,RBRunBridge,\"sync-config\"]"));
    assert!(!source.contains("[RoutineCall,RBRunBridge,\"preview\"]"));
    assert!(source.contains("[RoutineCall,RBRunBridge,submitCommand]"));
    assert!(source.contains("[VarSet,submitCommand,\"submit\"]"));
    assert!(source.contains("[VarSet,submitCommand,\"submit-replace\"]"));
    assert!(source.contains("[RoutineCall,RBRunBridge,\"retry\"]"));
    assert!(source.contains("[RoutineCall,RBRunBridge,\"cancel\"]"));
    assert!(source.contains("[RoutineCall,RBRunBridge,\"clear\"]"));
    assert!(source.contains("rbImageCount>=8"));
    let image_writer_start = source.find("[RoutineDef,RBWriteImages,").unwrap();
    let image_writer_end = matching_bracket(&source, image_writer_start).unwrap();
    let image_writer = &source[image_writer_start..=image_writer_end];
    assert!(image_writer.contains("[If,[FileExists,listPath],[FileDelete,listPath]]"));
    assert!(image_writer.contains("[If,[FileExists,listPath],[VarSet,imagesWritten,1]]"));
    assert!(image_writer.contains("[MemSaveToFile,RBImageListMem,listPath,1]"));
    assert!(!image_writer.contains("[If,[FileExists,listPath],,\r\n"));
    let panel_writer_start = source.find("[RoutineDef,RBWritePanel,").unwrap();
    let panel_writer_end = matching_bracket(&source, panel_writer_start).unwrap();
    let panel_writer = &source[panel_writer_start..=panel_writer_end];
    let panel_delete = panel_writer
        .find("[If,[FileExists,panelPath],[FileDelete,panelPath]]")
        .unwrap();
    let panel_save = panel_writer
        .find("[MemSaveToFile,RBPanelMem,panelPath,1]")
        .unwrap();
    let panel_readback = panel_writer
        .find("[MemCreateFromFile,RBStatusMem,panelPath]")
        .unwrap();
    assert!(panel_delete < panel_save && panel_save < panel_readback);
    assert!(panel_writer.contains("[StrMerge,\"text_to=\",rbTextMode,rbNewline]"));
    assert!(panel_writer.contains("[StrFind,expectedTextMode,panelText]>=0"));
    assert!(panel_writer.contains("[VarSet,panelWritten,1]"));
    assert!(panel_writer.contains("[MemSaveToFile,RBPanelMem,panelPath,1]"));
    assert!(!panel_writer.contains("[If,[FileExists,panelPath],,\r\n"));
    let preview_start = source.find("[RoutineDef,RBPreparePreview,").unwrap();
    let preview_end = matching_bracket(&source, preview_start).unwrap();
    let preview = &source[preview_start..=preview_end];
    assert!(preview.contains("[If,[FileExists,previewPath],[FileDelete,previewPath]]"));
    assert!(source.contains("model=obj"));
    assert!(!source.contains("model=fbx"));

    let clear_start = source.find("[RoutineDef,RBClearImages,").unwrap();
    let clear_end = matching_bracket(&source, clear_start).unwrap();
    let clear = &source[clear_start..=clear_end];
    assert!(clear.contains("[VarSet,imagesWritten,0]"));
    assert!(clear.contains("[RoutineCall,RBWriteImages,imagesWritten]"));
    assert!(!source.contains("[RoutineCall,RBWriteImages]"));
    assert!(clear.contains("host/request/preview.txt"));
    assert!(clear.contains("host/status/preview.png"));
    assert!(clear.contains("[If,[FileExists,previewPath],[FileDelete,previewPath]]"));
    assert!(clear.contains("[If,[FileExists,previewOutput],[FileDelete,previewOutput]]"));
}

#[test]
fn repeated_imports_bind_an_asset_unique_texture_and_verify_it_is_enabled() {
    let source = source();
    let start = source.find("[RoutineDef,RBApplyTexture,").unwrap();
    let end = matching_bracket(&source, start).unwrap();
    let routine = &source[start..=end];

    let reuse = routine.find("[Loop,textureMax+1,").unwrap();
    let import = routine.find("[IPress,\"Texture:Import\"]").unwrap();
    let bind_subtool = routine
        .find("[IClick,[StrMerge,\"PopUp:\",#expectedTextureName]]")
        .unwrap();

    assert!(reuse < import && import < bind_subtool);
    assert!(!routine.contains("textureBeforeMax"));
    assert!(!routine.contains("textureMax>textureBeforeMax"));
    assert!(routine.contains("[ISet,\"Texture:Item Info\",textureIndex]"));
    assert!(routine.contains("#paletteTextureName]==[StrLength,#expectedTextureName]"));
    assert!(routine.contains("[LoopExit]"));
    assert!(routine.contains("[If,textureReady==0,"));
    assert!(routine.contains("[If,textureMax>0,"));
    assert!(routine.contains("[IPress,\"Texture:Flp V\"]"));
    assert!(routine.contains("#importedTextureName]==[StrLength,#expectedTextureName]"));
    assert!(routine.contains("[VarSet,boundTexture,[IGetTitle,\"Tool:Texture Map:TextureMap\"]]"));
    assert!(routine.contains("[StrLength,#boundTexture]==[StrLength,#expectedTextureName]"));
    assert!(routine.contains("[VarSet,textureApplied,1]"));
    assert!(routine.contains("[IGet,\"Tool:Texture Map:Texture On\"]!=0"));

    let prepared_start = source.find("[RoutineDef,RBApplyPreparedTexture,").unwrap();
    let prepared_end = matching_bracket(&source, prepared_start).unwrap();
    let prepared = &source[prepared_start..=prepared_end];
    assert!(prepared.contains("texture.txt"));
    assert!(
        prepared.contains("([StrLength,#textureFilename]<18)||([StrLength,#textureFilename]>40)")
    );
    assert!(prepared.contains("[StrFind,\"RodinTexture-\",#textureFilename]!=0"));
    assert!(prepared.contains("[StrFind,[StrFromAsc,92],#textureFilename]>=0"));
    assert!(prepared.contains(
        "[RoutineCall,RBApplyTexture,#texturePath,#expectedTextureName,#textureApplied]"
    ));
    assert!(prepared.contains("[VarSet,textureBaseLength,[StrLength,#textureFilename]-4]"));
    assert!(!prepared.contains("[StrMerge,importRoot,\"RodinTexture\"]"));
    assert!(!prepared.contains("textureFound"));
}

#[test]
fn startup_and_staging_wait_for_the_sidecar_session_directory() {
    let source = source();
    let startup = source.rfind("[RoutineCall,RBResolvePaths]").unwrap();
    let startup = &source[startup..];
    assert!(startup.contains("[RoutineCall,RBRunBridge,\"ensure\"]"));
    assert!(!startup.contains("[RoutineCall,RBStageConfig]"));
    assert!(!startup.contains("[RoutineCall,RBWriteImages]"));
    assert!(!startup.contains("[RoutineCall,RBRunBridge,\"sync-config\"]"));

    let ready_start = source.find("[RoutineDef,RBCheckSessionReady,").unwrap();
    let ready_end = matching_bracket(&source, ready_start).unwrap();
    let ready = &source[ready_start..=ready_end];
    assert!(ready.contains("host/status/bridge.txt"));
    assert!(ready.contains("[RoutineCall,RBRunBridge,\"ensure\"]"));
    assert!(source.contains("[VarDef,rbSessionReady,0]"));
    assert!(!source.contains("[If,sessionReady"));
    assert!(!source.contains("RBCheckSessionReady,sessionReady"));

    for routine_name in [
        "RBSyncConfig",
        "RBPreparePreview",
        "RBClearImages",
        "RBSubmit",
    ] {
        let marker = format!("[RoutineDef,{routine_name},");
        let start = source.find(&marker).unwrap();
        let end = matching_bracket(&source, start).unwrap();
        let routine = &source[start..=end];
        assert!(
            routine.contains("[RoutineCall,RBCheckSessionReady]"),
            "{routine_name} must not stage before the sidecar creates host/request"
        );
        assert!(routine.contains("#rbSessionReady"));
    }
}

#[test]
fn polygon_count_range_tracks_generation_and_topology() {
    let source = source();
    assert!(
        source.contains("[ISlider,\"ZPlugin:Rodin Bridge:Polygon Count\",18000,1000,1000,1000000")
    );
    assert!(source.contains(
        "[ISwitch,\"ZPlugin:Rodin Bridge:10M Triangles\",0,\"Generate a fixed 10M-triangle model\""
    ));

    let refresh_start = source.find("[RoutineDef,RBRefreshPolygonRange,").unwrap();
    let refresh_end = matching_bracket(&source, refresh_start).unwrap();
    let refresh = &source[refresh_start..=refresh_end];
    for expected in [
        "[VarSet,polygonMax,1000000]",
        "[If,rbGenerationVersionId==1,[VarSet,polygonMax,200000]]",
        "[If,(rbGenerationVersionId==1)&&(rbPolygonId==1),[VarSet,polygonMax,100000]]",
        "[If,(rbGenerationVersionId==3)&&(rbPolygonId==1),[VarSet,polygonMax,200000]]",
        "[If,(rbGenerationVersionId==3)&&(rbBrilliantModeId==5)&&(rbPolygonId==0),[VarSet,polygonMax,2000000]]",
        "[ISetMin,\"ZPlugin:Rodin Bridge:Polygon Count\",1000]",
        "[ISetMax,\"ZPlugin:Rodin Bridge:Polygon Count\",polygonMax]",
        "[If,polygonValue<1000,[ISet,\"ZPlugin:Rodin Bridge:Polygon Count\",1000]]",
        "[If,polygonValue>polygonMax,[ISet,\"ZPlugin:Rodin Bridge:Polygon Count\",polygonMax]]",
        "[VarSet,rbTenMillionTriangles,0]",
        "[ISet,\"ZPlugin:Rodin Bridge:10M Triangles\",0]",
        "[IDisable,\"ZPlugin:Rodin Bridge:10M Triangles\"]",
        "[IEnable,\"ZPlugin:Rodin Bridge:10M Triangles\"]",
        "[IDisable,\"ZPlugin:Rodin Bridge:Polygon Count\"]",
    ] {
        assert!(
            refresh.contains(expected),
            "missing polygon range rule: {expected}"
        );
    }
    let switch_enable = refresh
        .find("[IEnable,\"ZPlugin:Rodin Bridge:10M Triangles\"]")
        .unwrap();
    let switch_show = refresh
        .find("[IShow,\"ZPlugin:Rodin Bridge:10M Triangles\"]")
        .unwrap();
    assert!(
        switch_enable < switch_show,
        "eligible 10M switch must be enabled before it is shown"
    );

    for setter in [
        "RBSetGenerationType",
        "RBSetGenerationVersion",
        "RBSetEffort",
        "RBSetPolygons",
    ] {
        let marker = format!("[RoutineDef,{setter},");
        let start = source.find(&marker).unwrap();
        let end = matching_bracket(&source, start).unwrap();
        let routine = &source[start..=end];
        let refresh = routine.find("[RoutineCall,RBRefreshPolygonRange]").unwrap();
        let sync = routine.find("[RoutineCall,RBSyncConfig]").unwrap();
        assert!(refresh < sync, "{setter} must clamp before staging");
    }

    let panel_start = source.find("[RoutineDef,RBWritePanel,").unwrap();
    let panel_end = matching_bracket(&source, panel_start).unwrap();
    let panel = &source[panel_start..=panel_end];
    assert!(panel.contains(
        "[If,(rbTenMillionTriangles)&&(rbGenerationTypeId==1)&&(rbGenerationVersionId==3)&&(rbBrilliantModeId==5)&&(rbPolygonId==0),[VarSet,rbQuality,10000000]]"
    ));

    let startup_enable = source
        .rfind("[IEnable,\"ZPlugin:Rodin Bridge:10M Triangles\"]")
        .unwrap();
    let initialization_end = source.rfind("[VarSet,rbInitializing,0]").unwrap();
    assert!(
        startup_enable > initialization_end,
        "10M switch must be explicitly enabled at plugin initialization"
    );
}

#[test]
fn phase_four_ui_routine_inputs_are_explicit_variables() {
    let source = source();
    for input in [
        "generationType",
        "generationVersion",
        "modeId",
        "effort",
        "materialId",
        "resolutionId",
        "polygonId",
        "alignId",
        "voxelId",
        "conditionId",
    ] {
        assert!(
            source.contains(&format!("[If,#{input}==")),
            "UI routine input {input} must be forced to a variable"
        );
        assert!(
            !source.contains(&format!("[If,{input}==")),
            "ambiguous UI routine input: {input}"
        );
    }
    assert!(source.contains(
        "[IButton,\"ZPlugin:Rodin Bridge:Image Input\",\"Generate from one to eight reference images\",[RoutineCall,RBSetImageInput]"
    ));
    assert!(source.contains(
        "[IButton,\"ZPlugin:Rodin Bridge:Text Input\",\"Generate from a text prompt\",[RoutineCall,RBSetTextInput]"
    ));
    assert!(!source.contains("[RoutineCall,RBSetInputMode,"));
}

#[test]
fn phase_four_submit_and_retry_preserve_host_boundaries() {
    let source = source();
    let submit_start = source.find("[RoutineDef,RBSubmit,").unwrap();
    let submit_end = matching_bracket(&source, submit_start).unwrap();
    let submit = &source[submit_start..=submit_end];
    for declared_output in [
        "[VarSet,replaceActive,0]",
        "[VarSet,conditionExported,0]",
        "[VarSet,promptWritten,0]",
        "[VarSet,imagesWritten,0]",
        "[VarSet,panelWritten,0]",
    ] {
        assert!(submit.contains(declared_output));
    }
    let export = submit
        .find("[RoutineCall,RBExportCondition,conditionExported]")
        .unwrap();
    let export_guard = submit.find("conditionExported==0").unwrap();
    let command = submit
        .find("[RoutineCall,RBRunBridge,submitCommand]")
        .unwrap();
    assert!(export < export_guard && export_guard < command);
    let mode_staging = submit.find("[If,rbTextMode,").unwrap();
    let images = submit
        .find("[RoutineCall,RBWriteImages,imagesWritten]")
        .unwrap();
    let panel = submit
        .find("[RoutineCall,RBWritePanel,panelWritten]")
        .unwrap();
    assert!(mode_staging < images && images < panel && panel < command);
    assert!(submit.contains("[RoutineCall,RBWritePrompt,promptWritten]"));
    assert!(submit.contains("[RoutineCall,RBClearPrompt]"));
    assert!(submit.contains("promptWritten==0"));
    assert!(submit.contains("imagesWritten==0"));
    assert!(submit.contains("panelWritten==0"));
    assert!(submit.contains("No task was created."));
    assert!(submit.contains("[RoutineCall,RBConfirmTaskReplacement,replaceActive]"));
    assert!(submit.contains("[RoutineCall,RBRunBridge,submitCommand]"));
    assert!(submit.contains("submit-replace"));
    for invalid_output_call in [
        "RBConfirmTaskReplacement,#replaceActive",
        "RBExportCondition,#conditionExported",
        "RBWritePrompt,#promptWritten",
        "RBWriteImages,#imagesWritten",
        "RBWritePanel,#panelWritten",
    ] {
        assert!(!submit.contains(invalid_output_call));
    }

    let confirmation_start = source
        .find("[RoutineDef,RBConfirmTaskReplacement,")
        .unwrap();
    let confirmation_end = matching_bracket(&source, confirmation_start).unwrap();
    let confirmation = &source[confirmation_start..=confirmation_end];
    assert!(confirmation.contains("host/status/task.txt"));
    assert!(confirmation.contains("status=pending"));
    assert!(confirmation.contains("status=processing"));
    assert!(confirmation.contains("[StrFind,\"status=pending\",taskText]>=0"));
    assert!(confirmation.contains("[StrFind,\"status=processing\",taskText]>=0"));
    assert!(confirmation.contains("[NoteIButton,\"Replace Task\"]"));
    assert!(confirmation.contains("[NoteIButton,\"Keep Current\"]"));
    assert!(confirmation.contains("The previous task will be cancelled."));

    let stage_config_start = source.find("[RoutineDef,RBStageConfig,").unwrap();
    let stage_config_end = matching_bracket(&source, stage_config_start).unwrap();
    let stage_config = &source[stage_config_start..=stage_config_end];
    assert!(stage_config.contains("[VarSet,promptWritten,0]"));
    assert!(stage_config.contains("[VarSet,panelWritten,0]"));

    let sync_config_start = source.find("[RoutineDef,RBSyncConfig,").unwrap();
    let sync_config_end = matching_bracket(&source, sync_config_start).unwrap();
    let sync_config = &source[sync_config_start..=sync_config_end];
    assert!(sync_config.contains("[VarSet,configStaged,0]"));

    let retry_start = source.find("[RoutineDef,RBRetry,").unwrap();
    let retry_end = matching_bracket(&source, retry_start).unwrap();
    let retry = &source[retry_start..=retry_end];
    assert!(retry.contains("[RoutineCall,RBRunBridge,\"retry\"]"));
    assert!(!retry.contains("RBWritePanel"));
    assert!(!retry.contains("RBWriteImages"));
    assert!(!retry.contains("RBWritePrompt"));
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
    assert!(routine.contains("[If,rbOS==0,"));
    assert!(routine.contains(
        "[VarSet,argsA,[StrMerge,\"open -n -b com.rodin.zbrush.bridge.sidecar --args --host-version \",quote,rbVersion,quote]]"
    ));
    assert!(routine.contains(
        "[VarSet,argsA,[StrMerge,\"open -n -b com.rodin.zbrush.bridge.sidecar --args --root \",quote,rbSessionRoot,quote]]"
    ));
    assert_eq!(
        routine
            .matches("open -n -b com.rodin.zbrush.bridge.sidecar")
            .count(),
        2
    );
    assert_eq!(routine.matches(" --args ").count(), 2);
    assert!(!routine.contains("open -g"));
    assert!(!routine.contains("/usr/bin/env"));
    assert!(!routine.contains("/usr/bin/open"));
    assert!(source
        .contains("[VarSet,rbSidecarApp,[StrMerge,rbInstallData,\"bin/RodinBridgeSidecar.app\"]]"));
    assert!(source
        .contains("[VarSet,rbSidecar,[StrMerge,rbSidecarApp,\"/Contents/MacOS/rodin-bridge\"]]"));
    assert_eq!(routine.matches("\" --session \"").count(), 1);
    assert_eq!(routine.matches("\" --root \"").count(), 1);
    assert_eq!(routine.matches("--args --root ").count(), 1);
    assert!(routine.find("\" --session \"").unwrap() < routine.find("\" --root \"").unwrap());
    assert!(routine.contains("[VarSet,rbLaunchCommandLength,[StrLength,command]]"));
    assert!(routine.contains("[If,rbLaunchCommandLength<255,"));
    assert!(routine.contains("[VarSet,rbLaunchStage,\"shell_execute_entered\"]"));
    assert!(routine.contains("[VarSet,rbLaunchStage,\"shell_execute_returned\"]"));
    assert!(routine.contains("[VarSet,rbLaunchStage,\"command_too_long\"]"));
    assert!(routine.contains("[VarSet,rbLaunchStage,\"binary_missing\"]"));
    assert!(routine.contains("Move the ZBrush Asset Directory to a shorter path."));
}

#[test]
fn launch_diagnostics_work_without_the_sidecar_and_remain_redacted() {
    let source = source();
    let start = source.find("[RoutineDef,RBShowLaunchDiagnostics,").unwrap();
    let end = matching_bracket(&source, start).expect("launch diagnostics are balanced");
    let routine = &source[start..=end];

    assert!(routine.contains("[RoutineCall,RBResolvePaths]"));
    assert!(!routine.contains("[RoutineCall,RBRunBridge"));
    assert!(routine.contains("[FileExists,rbSidecarInfo]"));
    assert!(routine.contains("[FileExists,rbSidecar]"));
    assert!(routine.contains("[FileExists,readyMarker]"));
    for field in [
        "stage=",
        "adapter=",
        "host_mode=",
        "bundle_info_visible=",
        "binary_visible=",
        "command_length=",
        "shell_execute=",
        "ready_marker=",
    ] {
        assert!(routine.contains(field), "missing launch field: {field}");
    }
    assert!(!routine.contains("rbInstallData"));
    assert!(!routine.contains("rbSession,"));
    assert!(!routine.contains("command,"));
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
    assert!(routine.contains("[VarSet,beforeEdit,[IGet,\"Transform:Edit\"]]"));
    assert!(routine.contains("[VarSet,beforeArea,[GetPolyMesh3DArea]]"));
    assert!(routine.contains("[If,(beforeEdit>0)&&(beforeArea>0),[VarSet,hasExistingMesh,1]]"));
    assert!(routine.contains("[VarSet,beforeToolItem,[IGet,\"Tool:Item Info\"]]"));
    assert!(routine.contains("[VarSet,polyMeshTool,[ToolGetActiveIndex]]"));
    assert!(routine.contains("[If,polyMeshTool==beforeTool,"));
    assert!(routine.contains("[IPress,\"Tool:SubTool:Duplicate\"]"));
    assert!(routine.contains("[VarSet,appendReady,0]"));
    assert!(routine.contains("[IPress,\"Tool:PolyMesh3D\"]"));
    assert!(routine.contains("[VarSet,polyMeshName,[IGetTitle,\"Tool:Current Tool\"]]"));
    assert!(routine.contains("[ISet,\"Tool:Item Info\",beforeToolItem]"));
    assert!(routine.contains("[IPress,\"Tool:SubTool:Append\"]"));
    assert!(routine.contains("[If,[IExists,[StrMerge,\"PopUp:\",#polyMeshName]],"));
    assert!(routine.contains("[IPress,[StrMerge,\"PopUp:\",#polyMeshName]]"));
    assert!(routine.contains("[If,appendReady,"));
    assert!(routine.contains("[SubToolSelect,subToolCount-1]"));
    assert!(routine.contains("[IPress,\"Tool:Import\"]"));
    assert!(routine.contains("[Mesh3DGet,0,,,afterPoints]"));
    assert!(!routine.contains("[VarSet,beforePoints,[Mesh3DGet,0]]"));
    assert!(!routine.contains("beforePoints"));
    assert!(routine.contains("afterPoints>0"));
    assert!(routine.contains("appendSubTool!=beforeSubTool"));
    assert!(routine.contains("afterTool==beforeTool"));
    assert!(routine.contains("afterSubTool!=beforeSubTool"));
    assert!(routine.contains("[RoutineCall,RBApplyImportAlignment,alignmentApplied]"));
    let alignment_start = source.find("[RoutineDef,RBApplyImportAlignment,").unwrap();
    let alignment_end = matching_bracket(&source, alignment_start).unwrap();
    let alignment = &source[alignment_start..=alignment_end];
    assert!(alignment
        .contains("[Mesh3DGet,2,,,alignMinX,alignMinY,alignMinZ,alignMaxX,alignMaxY,alignMaxZ]"));
    assert!(alignment.contains("Tool:Geometry:Y Position"));
    assert!(alignment.contains("[VarSet,boundsStatus,[Mesh3DGet,2,,,"));
    assert!(!alignment.contains("rbAlign==\""));
    assert!(alignment.contains("[If,rbAlignId==1,"));
    assert!(routine.contains("[If,alignmentApplied==0,[VarSet,rbImportSucceeded,0]]"));
    let select_poly_mesh = routine.find("[IPress,\"Tool:PolyMesh3D\"]").unwrap();
    let capture_poly_mesh = routine
        .find("[VarSet,polyMeshName,[IGetTitle,\"Tool:Current Tool\"]]")
        .unwrap();
    let restore_tool = routine
        .find("[ISet,\"Tool:Item Info\",beforeToolItem]")
        .unwrap();
    let append_command = routine.find("[IPress,\"Tool:SubTool:Append\"]").unwrap();
    let choose_poly_mesh = routine
        .find("[IPress,[StrMerge,\"PopUp:\",#polyMeshName]]")
        .unwrap();
    let select_appended = routine.find("[SubToolSelect,subToolCount-1]").unwrap();
    let import_command = routine.find("[IPress,\"Tool:Import\"]").unwrap();
    let first_mesh_probe = routine.find("[Mesh3DGet,0,,,afterPoints]").unwrap();
    assert!(
        select_poly_mesh < capture_poly_mesh
            && capture_poly_mesh < restore_tool
            && restore_tool < append_command
            && append_command < choose_poly_mesh
            && choose_poly_mesh < select_appended
            && select_appended < import_command
            && import_command < first_mesh_probe
    );
    assert!(routine.contains("[RoutineCall,RBApplyPreparedTexture,importRoot,#textureApplied]"));
    assert!(routine.contains("[If,#textureApplied,[VarSet,rbImportSucceeded,1]]"));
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
    assert!(!source[pending..pending_end].contains("[RoutineCall,RBRunBridge,\"ack-import\"]"));
    assert_eq!(
        source
            .matches("[RoutineCall,RBRunBridge,\"ack-import\"]")
            .count(),
        1
    );
}

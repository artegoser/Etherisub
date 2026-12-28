use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn stdio_discovery_works_without_an_open_editor() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_etherisub"))
        .arg("mcp")
        .env("HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in [
        json!({"id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"method":"notifications/initialized"}),
        json!({"id":2,"method":"tools/list"}),
        json!({"id":"read","method":"tools/call","params":{"name":"project"}}),
        json!({"id":4,"method":"tools/call","params":{"name":"unknown"}}),
        json!({"id":5,"method":"ping"}),
    ] {
        let mut request = request;
        request["jsonrpc"] = json!("2.0");
        writeln!(input, "{request}").unwrap();
    }
    writeln!(input, "bad json").unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    let instructions = replies[0]["result"]["instructions"].as_str().unwrap();
    for guidance in [
        "background by default",
        "video_frame",
        "if you can read video",
        "synchronized audio when supported",
        "optional tiled previews",
        "audio_clip for separate listening",
        "text-only review",
        "get_context, audio_activity",
        "limitations",
        "render_preview",
        "explicitly requests",
        "only when requested",
        "unsaved work",
    ] {
        assert!(instructions.contains(guidance), "{guidance}");
    }
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "project");
    let list = replies[1]["result"]["tools"].as_array().unwrap();
    let schemas = list
        .iter()
        .map(|t| (t["name"].as_str().unwrap(), &t["inputSchema"]))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(list.len(), schemas.len(), "Duplicate MCP names");
    for tool in list {
        let name = tool["name"].as_str().unwrap();
        let expected = match name {
            "seek" | "select" | "focus_subtitle" | "set_ui_state" | "playback" | "play_range"
            | "step_frame" | "timeline_view" | "screenshot" => {
                "Editor control. Use only when the user explicitly requests"
            }
            "new_project" | "open_project" | "close_project" | "save" | "save_as"
            | "load_media" | "switch_track" | "restore_checkpoint" | "undo" | "redo" => {
                "Project action. Use only when the user requests"
            }
            "project"
            | "get_context"
            | "get_ui_state"
            | "list_tracks"
            | "get_subtitles"
            | "get_styles"
            | "edit_subtitles"
            | "edit_keyframes"
            | "edit_styles"
            | "edit_markers"
            | "import_subtitles"
            | "sync_subtitles"
            | "analyze_subtitles"
            | "audio_activity"
            | "detect_scene_changes"
            | "checkpoint"
            | "project_diff"
            | "audio_clip"
            | "video_clip"
            | "video_frame"
            | "video_stream"
            | "render_preview"
            | "export_video"
            | "export_audio"
            | "export_subtitles"
            | "export_status"
            | "cancel_export" => "Background.",
            _ => panic!("Classify the interaction policy for {name}"),
        };
        assert!(
            tool["description"].as_str().unwrap().starts_with(expected),
            "{name}"
        );
    }
    for name in [
        "project",
        "edit_subtitles",
        "get_subtitles",
        "select",
        "seek",
        "undo",
        "redo",
        "save",
        "audio_clip",
        "video_clip",
        "video_stream",
        "video_frame",
        "audio_activity",
        "detect_scene_changes",
        "get_styles",
        "edit_styles",
        "edit_keyframes",
        "get_context",
        "analyze_subtitles",
        "checkpoint",
        "restore_checkpoint",
        "project_diff",
        "sync_subtitles",
        "export_subtitles",
        "new_project",
        "open_project",
        "save_as",
        "close_project",
        "load_media",
        "import_subtitles",
        "list_tracks",
        "switch_track",
        "get_ui_state",
        "set_ui_state",
        "playback",
        "play_range",
        "step_frame",
        "timeline_view",
        "focus_subtitle",
        "edit_markers",
        "screenshot",
        "render_preview",
        "export_video",
        "export_audio",
        "export_status",
        "cancel_export",
    ] {
        let schema = schemas[name];
        assert_eq!(schema["type"], "object", "{name}");
        assert_eq!(schema["additionalProperties"], false, "{name}");
        for key in schema["required"].as_array().into_iter().flatten() {
            assert!(
                schema["properties"].get(key.as_str().unwrap()).is_some(),
                "{name}: {key}"
            );
        }
    }
    let operations = &schemas["edit_subtitles"]["properties"]["operations"];
    assert_eq!(operations["minItems"], 1);
    assert!(operations.get("maxItems").is_none());
    for name in ["video_frame", "video_clip"] {
        let tiled = &schemas[name]["properties"]["tiled"];
        assert_eq!(tiled["type"], "boolean");
        assert_eq!(tiled["default"], false);
        let tool = list.iter().find(|t| t["name"] == name).unwrap();
        let description = tool["description"].as_str().unwrap();
        if name == "video_clip" {
            assert!(description.contains("synchronized audio when supported"));
            assert!(description.contains("video_frame, audio_clip or get_context"));
        } else {
            assert!(description.contains("up to 12"));
            assert!(description.contains("video_clip if supported"));
        }
    }
    for (name, fields) in [
        (
            "video_clip",
            &["width", "height", "fps", "quality", "audio", "subtitles"][..],
        ),
        ("video_frame", &["time", "times", "subtitles"]),
        ("get_subtitles", &["speaker", "regex", "layer"]),
        ("edit_subtitles", &["dry_run", "operations"]),
        ("save_as", &["path", "revision", "overwrite"]),
        ("export_subtitles", &["format", "path", "overwrite"]),
        (
            "export_audio",
            &["path", "overwrite", "audio_track", "start", "duration"],
        ),
        (
            "export_video",
            &[
                "path",
                "overwrite",
                "width",
                "height",
                "fps",
                "quality",
                "codec",
                "hardware",
                "audio",
                "audio_track",
                "subtitles",
            ],
        ),
        (
            "render_preview",
            &[
                "width",
                "height",
                "fps",
                "quality",
                "codec",
                "hardware",
                "audio",
                "audio_track",
                "subtitles",
            ],
        ),
        ("export_status", &["job_id"]),
        ("cancel_export", &["job_id"]),
        ("sync_subtitles", &["method", "apply", "refine", "ids"]),
    ] {
        for field in fields {
            assert!(
                schemas[name]["properties"].get(field).is_some(),
                "{name}: {field}"
            );
        }
    }
    assert_eq!(replies[2]["id"], "read");
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[4]["result"], json!({}));
    assert_eq!(replies[5]["error"]["code"], -32700);
}

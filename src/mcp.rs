pub mod agents;
pub mod authoring;
mod bridge;
mod controls;
pub mod edit;
mod files;
pub mod inspect;
pub mod jobs;
pub mod media;
mod projects;
pub mod screenshot;

use std::io::{self, Write};

use anyhow::Result;
use serde_json::{Value, json};

pub use bridge::{Access, Request};

pub enum Reply {
    Text(Value),
    Job(jobs::Export),
    JobStatus(u64, bool),
    Screenshot(screenshot::Capture),
    Media(media::Source, String, Value),
    Export(Box<crate::model::Project>, authoring::Export),
    Saving(std::sync::mpsc::Receiver<Result<()>>),
}

impl Reply {
    fn content(self, files: &files::Files, client: u32) -> Result<Value> {
        match self {
            Self::Job(export) => {
                Self::Text(files.jobs.start(export, files, client)?).content(files, client)
            }
            Self::JobStatus(id, cancel) => {
                Self::Text(files.jobs.status(id, cancel, client)?).content(files, client)
            }
            Self::Screenshot(capture) => capture.read(files, client),
            Self::Text(value) => Ok(json!({"content":[{"type":"text","text":value.to_string()}]})),
            Self::Media(source, name, args) => source.read(&name, args, files, client),
            Self::Export(project, options) => {
                Self::Text(options.write(&project, files, client)?).content(files, client)
            }
            Self::Saving(done) => {
                done.recv_timeout(std::time::Duration::from_secs(25))??;
                Self::Text(json!({"saved":true})).content(files, client)
            }
        }
    }
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}})
}

const INSTRUCTIONS: &str = concat!(
    "Work in the background by default. Inspect and edit the requested content without moving the user's playhead, changing playback, selection, zoom, scroll, tabs or panels. ",
    "For scene timing and dialogue, if you can read video, open the video_clip MP4 directly with synchronized audio when supported. ",
    "For stills or when video input is unavailable, use video_frame with optional tiled previews if you can read images. ",
    "Use audio_clip for separate listening if supported. For text-only review, use get_context, audio_activity and detect_scene_changes. ",
    "Use render_preview to check layout. State any limitations that affect your conclusions. ",
    "Use editor controls and screenshots only when the user explicitly requests that interaction. Apply only the requested action. ",
    "Manage projects, change media or tracks, save, undo, redo or restore a checkpoint only when requested. Preserve unsaved work and never discard or overwrite it without explicit permission.",
);

pub fn tools() -> Vec<Value> {
    let revision =
        json!({"type":"string","description":"Current revision from project or get_subtitles"});
    let ids = json!({"type":"array","items":{"type":"integer","minimum":1},"uniqueItems":true});
    let action = |name: &str, description: &str| {
        json!({
            "name":name, "description":description,
            "inputSchema":{"type":"object","properties":{"revision":revision},
                "required":["revision"],"additionalProperties":false}
        })
    };
    let mut list = vec![
        json!({
            "name":"project", "description":"Inspect the active Etherisub project. Times are seconds.",
            "inputSchema":{"type":"object","properties":{"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}},"additionalProperties":false}
        }),
        edit::tool(),
        tool(
            "screenshot",
            "Capture the editor window as a temporary PNG and inline image. Wayland asks you to select the editor window in the desktop portal.",
            json!({}),
            &[],
        ),
        tool(
            "sync_subtitles",
            "Estimate timing against the selected audio track using nonempty text cues. Preview by default. apply=true shifts all requested cues (default all) in one undo step. refine=true uses section offsets where reliable. Returns milliseconds.",
            json!({
                "revision":revision,"ids":ids,"method":{"type":"string","enum":["subaligner","classic"],"default":"subaligner"},
                "apply":{"type":"boolean","default":false},"refine":{"type":"boolean","default":false}
            }),
            &["revision"],
        ),
        json!({
            "name":"get_subtitles",
            "description":"Find cues in time order. Combine overlap with [start,end) in seconds, IDs, selected only and case-insensitive text. Offset applies after filtering.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                "start":{"type":"number","minimum":0},"end":{"type":"number","exclusiveMinimum":0},
                "regex":{"type":"string","description":"Rust regular expression on cue text"},"speaker":{"type":"string","description":"Exact actor name"},"layer":{"type":"integer"},
                "ids":ids,"selected":{"type":"boolean"},"text":{"type":"string"},
                "offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}
            }}
        }),
        json!({
            "name":"seek","description":"Move the editor playhead to a time in seconds. Returns actual frame time.",
            "inputSchema":{"type":"object","properties":{"time":{"type":"number","minimum":0}},
                "required":["time"],"additionalProperties":false}
        }),
        json!({
            "name":"select","description":"Replace the editor cue selection without seeking. An empty array clears it.",
            "inputSchema":{"type":"object","properties":{"revision":revision,"ids":ids},
                "required":["revision","ids"],"additionalProperties":false}
        }),
        action(
            "undo",
            "Undo the last editor action, including manual edits.",
        ),
        action("redo", "Redo the most recently undone editor action."),
        action(
            "save",
            "Save all changes to the current .ether project. For untitled projects use save_as.",
        ),
    ];
    list.extend(controls::tools());
    list.extend(projects::tools());
    list.extend(inspect::tools());
    list.extend(authoring::tools());
    list.extend(media::tools());
    list.extend(jobs::tools());
    // Some clients surface individual descriptions without the server instructions.
    for tool in &mut list {
        let guidance = match tool["name"].as_str().unwrap() {
            "screenshot" | "seek" | "select" | "set_ui_state" | "playback" | "play_range"
            | "step_frame" | "timeline_view" | "focus_subtitle" => {
                "Editor control. Use only when the user explicitly requests this interaction."
            }
            "new_project" | "open_project" | "close_project" | "save" | "save_as"
            | "load_media" | "switch_track" | "restore_checkpoint" | "undo" | "redo" => {
                "Project action. Use only when the user requests this action."
            }
            _ => "Background.",
        };
        let description = tool["description"].as_str().unwrap();
        tool["description"] = json!(format!("{guidance} {description}"));
    }
    list
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn response(request: Value) -> Option<Value> {
    let id = &request["id"];
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0" || method.is_none() {
        return Some(error(id, -32600, "Invalid request"));
    }
    request.get("id")?;
    let params = &request["params"];
    let result = match method? {
        "initialize" => {
            let version = match params["protocolVersion"].as_str() {
                Some(v @ ("2025-11-25" | "2025-06-18" | "2025-03-26")) => v,
                _ => "2025-11-25",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"instructions":INSTRUCTIONS,
                "serverInfo":{"name":"etherisub","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(error(id, -32602, "Missing tool name"));
            };
            let Some(tool) = tools().into_iter().find(|tool| tool["name"] == name) else {
                return Some(error(id, -32602, "Unknown tool"));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return Some(error(id, -32602, "Expected an arguments object"));
            }
            let schema = &tool["inputSchema"];
            if let Some(key) = args
                .as_object()?
                .keys()
                .find(|k| schema["properties"].get(*k).is_none())
            {
                failure(format!("Unknown argument: {key}"))
            } else {
                bridge::call(name, args).unwrap_or_else(|e| failure(format!("{e:#}")))
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn failure(message: String) -> Value {
    json!({"isError":true,"content":[{"type":"text","text":message}]})
}

pub fn serve() -> Result<()> {
    let _client = bridge::Client;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(line) = bridge::line(&mut input, 1024 * 1024)? {
        let reply = match serde_json::from_slice(&line) {
            Ok(request) => response(request),
            Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)?;
            writeln!(output)?;
            output.flush()?;
        }
    }
    Ok(())
}

use super::tool;
use serde_json::{Value, json};

pub fn tools() -> Vec<Value> {
    let revision = json!({"type":"string"});
    let path = json!({"type":"string","description":"Absolute local file path"});
    let discard = json!({"type":"boolean","default":false,"description":"Explicitly discard unsaved changes in the current document."});
    vec![
        tool(
            "new_project",
            "Create a blank editor project. Optionally attach media and set canvas and FPS.",
            json!({"revision":revision,"discard":discard,"media":path,"fps":{"type":"number","minimum":0.01,"maximum":480},"width":{"type":"integer"},"height":{"type":"integer"}}),
            &["revision"],
        ),
        tool(
            "open_project",
            "Open a local .ether or JSON project. Check loading before using media.",
            json!({"revision":revision,"discard":discard,"path":path}),
            &["revision", "path"],
        ),
        tool(
            "save_as",
            "Save and bind the project to a new .ether destination. Existing files require overwrite=true.",
            json!({"revision":revision,"path":path,"overwrite":{"type":"boolean","default":false}}),
            &["revision", "path"],
        ),
        tool(
            "close_project",
            "Close the document, leaving an empty editor.",
            json!({"revision":revision,"discard":discard}),
            &["revision"],
        ),
        tool(
            "load_media",
            "Attach or replace media, retaining the current subtitles. Poll project until loading is false.",
            json!({"revision":revision,"path":path}),
            &["revision", "path"],
        ),
        tool(
            "import_subtitles",
            "Append cues and styles from a subtitle file in one undo step. Keeps existing edits and media.",
            json!({"revision":revision,"path":path}),
            &["revision", "path"],
        ),
        tool(
            "list_tracks",
            "List media stream indices and active selections.",
            json!({}),
            &[],
        ),
        tool(
            "switch_track",
            "Select video or audio, or open an embedded subtitle track as in the editor. Use list_tracks for indices.",
            json!({"revision":revision,"kind":{"enum":["video","audio","subtitle"]},"index":{"type":"integer","minimum":0},"discard":discard}),
            &["revision", "kind", "index"],
        ),
    ]
}

use crate::mcp::tool;
use serde_json::{Value, json};

pub(crate) fn tools() -> Vec<Value> {
    let time = json!({"type":"number","minimum":0});
    let revision = json!({"type":"string"});
    vec![
        tool(
            "get_ui_state",
            "Read active workspace, inspector, preview mode, dialogs, timeline, selection and playback.",
            json!({}),
            &[],
        ),
        tool(
            "set_ui_state",
            "Switch workspace tab, inspector panel or preview tool.",
            json!({
                "tab":{"enum":["timeline","cues"]},"panel":{"enum":["caption","style","layout"]},"preview":{"enum":["select","pan","text","split"]}
            }),
            &[],
        ),
        tool(
            "playback",
            "Play, pause, stop at zero, or change speed. Speed changes pitch.",
            json!({"action":{"enum":["play","pause","stop"]},"speed":{"type":"number","minimum":0.25,"maximum":4}}),
            &[],
        ),
        tool(
            "play_range",
            "Play a bounded interval in seconds, optionally looping until paused.",
            json!({"start":time,"end":time,"loop":{"type":"boolean","default":false}}),
            &["start", "end"],
        ),
        tool(
            "step_frame",
            "Pause and move by a signed number of frames.",
            json!({"frames":{"type":"integer","minimum":-10000,"maximum":10000,"default":1}}),
            &[],
        ),
        tool(
            "timeline_view",
            "Fit a start/end range in seconds, scroll to start, zoom by a factor around anchor, or fit the project.",
            json!({"start":time,"end":time,"zoom":{"type":"number","exclusiveMinimum":0},"anchor":time,"fit":{"type":"boolean"}}),
            &[],
        ),
        tool(
            "focus_subtitle",
            "Pause, select and reveal a cue and move to its start.",
            json!({"id":{"type":"integer"},"revision":revision}),
            &["id", "revision"],
        ),
        tool(
            "edit_markers",
            "Add, move (time to destination) or remove a marker in seconds in one undo step.",
            json!({"revision":revision,"action":{"enum":["add","move","remove"]},"time":time,"destination":time}),
            &["action", "revision", "time"],
        ),
    ]
}

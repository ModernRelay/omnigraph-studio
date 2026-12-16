//! Writes the demo's recordings (`fixtures/demo/`): one conversation in Claude Code's
//! streaming JSON dialect, as `claude -p --input-format stream-json --output-format stream-json
//! --verbose --include-partial-messages --permission-prompt-tool stdio --replay-user-messages`
//! writes it, in the
//! recording format of `agent_provider::Recording`. It parts where the person chooses: the edit
//! allowed (then one recording for each answer to the closing question) or declined. A fifth,
//! `afterwards`, answers anything said after.
//!
//! The recordings are authored, not captured: no signed-in agent was at hand (spec 056,
//! validation log). They are checked in, and the demo plays them as it would a capture; run this
//! again only to change the demo:
//!
//!     cargo run -p agent_provider --example demo_recording -- crates/agent_provider/fixtures/demo

use std::path::PathBuf;

use serde_json::{Value, json};

const MODEL: &str = "claude-opus-5-5";
const NOTE: &str = "authored for the demo, in Claude Code 2.1's stream-json dialect";

/// The prompt the demo starts with (`agent_provider::DEMO_PROMPT`).
const PROMPT: &str = "The cards view flickers when a card's height changes while I scroll. Can \
                      you find out why and fix it?";

/// A recording as it is written: its lines, and the clock they are stamped by.
struct Tape {
    lines: Vec<Value>,
    ms: u64,
    messages: u64,
    tools: u64,
}

impl Tape {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            ms: 0,
            messages: 0,
            tools: 0,
        }
    }

    fn wait(&mut self, ms: u64) -> &mut Self {
        self.ms += ms;
        self
    }

    fn entry(&mut self, dir: &str, line: Value) -> &mut Self {
        self.lines
            .push(json!({"ms": self.ms, "dir": dir, "line": line.to_string()}));
        self
    }

    /// Studio writes `line`.
    fn studio(&mut self, line: Value) -> &mut Self {
        self.entry("in", line)
    }

    /// Whatever Studio writes.
    fn studio_any(&mut self) -> &mut Self {
        self.lines
            .push(json!({"ms": self.ms, "dir": "in", "any": true}));
        self
    }

    /// The program writes `line`.
    fn agent(&mut self, line: Value) -> &mut Self {
        self.entry("out", line)
    }

    fn event(&mut self, event: Value) -> &mut Self {
        self.agent(json!({"type": "stream_event", "event": event}))
    }

    fn init(&mut self) -> &mut Self {
        self.wait(420).agent(json!({
            "type": "system", "subtype": "init", "session_id": "demo-session", "model": MODEL,
            "cwd": "/demo/omnigraph-studio", "permissionMode": "default",
            "tools": ["Bash", "Read", "Edit", "Write", "Grep", "Glob", "AskUserQuestion"],
        }))
    }

    /// A message of the agent's begins: its id.
    fn message(&mut self) -> String {
        self.messages += 1;
        let id = format!("msg_demo_{:02}", self.messages);
        self.event(json!({"type": "message_start", "message": {
            "id": id, "type": "message", "role": "assistant", "model": MODEL, "content": [],
        }}));
        id
    }

    /// A text or thinking block, streamed a few words at a time.
    fn block(&mut self, index: u64, kind: &str, text: &str) -> &mut Self {
        let (delta, field) = if kind == "thinking" {
            ("thinking_delta", "thinking")
        } else {
            ("text_delta", "text")
        };
        self.event(json!({"type": "content_block_start", "index": index,
            "content_block": {"type": kind, field: ""}}));
        let words: Vec<&str> = text.split_inclusive(' ').collect();
        for chunk in words.chunks(3) {
            self.wait(70)
                .event(json!({"type": "content_block_delta", "index": index,
                "delta": {"type": delta, field: chunk.concat()}}));
        }
        self.event(json!({"type": "content_block_stop", "index": index}))
    }

    /// A tool call: its block streamed, then the whole call as the assistant message holds it.
    fn tool(&mut self, message: &str, index: u64, name: &str, input: Value, used: u64) -> String {
        self.tools += 1;
        let id = format!("toolu_demo_{:02}", self.tools);
        self.event(json!({"type": "content_block_start", "index": index,
            "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}));
        self.wait(90)
            .event(json!({"type": "content_block_delta", "index": index,
                "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}))
            .event(json!({"type": "content_block_stop", "index": index}))
            .agent(json!({"type": "assistant", "message": {
                "id": message, "type": "message", "role": "assistant", "model": MODEL,
                "content": [{"type": "tool_use", "id": id, "name": name, "input": input}],
                "usage": {"input_tokens": used - 400, "output_tokens": 400},
            }}))
            .event(json!({"type": "message_stop"}));
        id
    }

    fn result(&mut self, id: &str, text: &str, failed: bool) -> &mut Self {
        self.agent(
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": failed},
            ]}}),
        )
    }

    fn finish(&mut self, turns: u64) -> &mut Self {
        self.wait(200).agent(json!({
            "type": "result", "subtype": "success", "is_error": false, "num_turns": turns,
            "result": "", "session_id": "demo-session",
        }))
    }

    fn say(&mut self, text: &str) -> &mut Self {
        self.studio(json!({"type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}}))
    }

    /// The program echoes the message it read (`--replay-user-messages`), after its init, as
    /// Claude Code 2.1.328 does: `text`, or whatever was said when the recording takes any.
    fn read(&mut self, text: &str) -> &mut Self {
        self.agent(json!({"type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": text}]},
            "session_id": "demo-session", "parent_tool_use_id": null, "isReplay": true}))
    }

    fn write(&self, dir: &std::path::Path, name: &str) {
        let mut text =
            json!({"recording": 1, "program": "claude", "origin": "authored", "note": NOTE})
                .to_string()
                + "\n";
        for (seq, line) in self.lines.iter().enumerate() {
            let mut line = line.clone();
            line["seq"] = json!(seq + 1);
            text.push_str(&line.to_string());
            text.push('\n');
        }
        std::fs::write(dir.join(format!("{name}.ndjson")), text).expect("write a recording");
    }
}

const EDIT_INPUT: (&str, &str, &str) = (
    "crates/type_table/src/cards.rs",
    "        self.measured_heights.clear();",
    "        self.measured_heights[ix] = None;",
);

const QUESTION: &str = "Should I also add a draw-count test, so a change to one card can't \
                        redraw the whole list again?";

const OPTIONS: [(&str, &str, &str); 3] = [
    (
        "Yes, add it",
        "A test that counts the list's draws",
        "Added `a_card_change_draws_once` beside the other cards tests: it counts the list's \
         draws while one card grows, and asserts exactly one.",
    ),
    (
        "Not now",
        "Keep the change as small as it is",
        "Okay, leaving it at the one-line fix.",
    ),
    (
        "Show me the diff first",
        "",
        "```diff\n-        self.measured_heights.clear();\n+        self.measured_heights[ix] = None;\n```",
    ),
];

/// The conversation up to the edit's approval, which every recording shares.
fn until_the_edit() -> (Tape, String, Value) {
    let mut tape = Tape::new();
    tape.say(PROMPT).init().read(PROMPT);
    let message = tape.message();
    tape.wait(300).block(
        0,
        "thinking",
        "A flicker while scrolling usually means one frame is drawn with stale row heights. The \
         cards view caches each card's measured height; if the cache is cleared before the new \
         measurement lands, a frame lays out at the estimate.",
    );
    tape.wait(200).block(
        1,
        "text",
        "I'll start with how the cards view measures each card.",
    );
    let read = tape.tool(
        &message,
        2,
        "Bash",
        json!({"command": "sed -n 200,232p crates/type_table/src/cards.rs",
               "description": "Read the measuring code"}),
        14_200,
    );
    tape.wait(650).result(
        &read,
        "fn on_row_changed(&mut self, ix: usize, cx: &mut Context<Self>) {\n    \
         self.measured_heights.clear();\n    cx.notify();\n}",
        false,
    );
    let message = tape.message();
    let find = tape.tool(
        &message,
        0,
        "Grep",
        json!({"pattern": "measured_heights", "path": "crates/type_table", "output_mode": "content"}),
        19_600,
    );
    tape.wait(480).result(
        &find,
        "crates/type_table/src/cards.rs:88:    measured_heights: Vec<Option<Pixels>>,\n\
         crates/type_table/src/cards.rs:214:        self.measured_heights.clear();\n\
         crates/type_table/src/cards.rs:251:        let height = self.measured_heights[ix]",
        false,
    );
    let message = tape.message();
    let test = tape.tool(
        &message,
        0,
        "Bash",
        json!({"command": "cargo test -p type_table cards::",
               "description": "Run the cards tests"}),
        23_800,
    );
    tape.wait(1_400).result(
        &test,
        "   Compiling type_table v0.4.17\n    Finished `test` profile [unoptimized + debuginfo] \
         in 4.21s\nrunning 12 tests\ntest cards::tests::a_card_keeps_its_height_across_a_page \
         ... ok\ntest result: ok. 12 passed; 0 failed; 0 ignored",
        false,
    );
    let message = tape.message();
    tape.wait(250).block(
        0,
        "text",
        "Found it: one change clears every card's measured height.",
    );
    let (path, old, new) = EDIT_INPUT;
    let input = json!({"file_path": path, "old_string": old, "new_string": new});
    let edit = tape.tool(&message, 1, "Edit", input.clone(), 27_400);
    tape.wait(120).agent(json!({
        "type": "control_request", "request_id": "req_demo_edit",
        "request": {"subtype": "can_use_tool", "tool_name": "Edit", "input": input,
                    "tool_use_id": edit,
                    "decision_reason": "Forget only the changed card's height"},
    }));
    (tape, edit, input)
}

fn allowed(answer: usize) -> Tape {
    let (mut tape, edit, input) = until_the_edit();
    tape.wait(2_000).studio(json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": "req_demo_edit",
                     "response": {"behavior": "allow", "updatedInput": input}},
    }));
    tape.wait(450).result(
        &edit,
        "The file crates/type_table/src/cards.rs has been updated.",
        false,
    );
    let message = tape.message();
    let test = tape.tool(
        &message,
        0,
        "Bash",
        json!({"command": "cargo test -p type_table", "description": "Run the type table tests"}),
        31_500,
    );
    tape.wait(1_500).result(
        &test,
        "   Compiling type_table v0.4.17\nrunning 13 tests\n\
         test cards::tests::changing_one_card_keeps_the_others_measured ... ok\n\
         test result: ok. 13 passed; 0 failed; 0 ignored",
        false,
    );
    let message = tape.message();
    tape.wait(250).block(
        0,
        "text",
        "The flicker came from clearing **every** card's measured height whenever one card \
         changed. The next frame laid every card out at its estimated height, then the real \
         measurements landed and the list jumped back.\n\n**What was wrong**\n\n\
         - `on_row_changed` called `measured_heights.clear()` for the whole list\n\
         - `layout::estimate` ignores wrapped text, so the estimate is often short\n\n\
         **What changed**\n\n\
         - Only the changed card forgets its height: `measured_heights[ix] = None`\n\
         - `changing_one_card_keeps_the_others_measured` fails before the fix and passes now\n\n\
         All 13 type table tests pass.",
    );
    let options: Vec<Value> = OPTIONS
        .iter()
        .map(|(label, detail, _)| json!({"label": label, "description": detail}))
        .collect();
    let ask = json!({"questions": [{"question": QUESTION, "header": "Next step",
                                     "options": options, "multiSelect": false}]});
    let asked = tape.tool(&message, 1, "AskUserQuestion", ask.clone(), 38_900);
    tape.wait(100).agent(json!({
        "type": "control_request", "request_id": "req_demo_question",
        "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": ask,
                    "tool_use_id": asked},
    }));
    let (label, _, reply) = OPTIONS[answer];
    let mut answered = ask.clone();
    answered["answers"] = json!({ QUESTION: label });
    tape.wait(3_000).studio(json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": "req_demo_question",
                     "response": {"behavior": "allow", "updatedInput": answered}},
    }));
    tape.wait(200).result(
        &asked,
        &format!("User has answered your questions: \"{QUESTION}\"=\"{label}\"."),
        false,
    );
    let message = tape.message();
    tape.wait(400).block(0, "text", reply);
    tape.agent(json!({"type": "assistant", "message": {
        "id": message, "type": "message", "role": "assistant", "model": MODEL, "content": [],
        "usage": {"input_tokens": 40_900, "output_tokens": 400},
    }}));
    tape.finish(8);
    tape
}

fn declined() -> Tape {
    let (mut tape, edit, _) = until_the_edit();
    tape.wait(2_000).studio(json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": "req_demo_edit",
                     "response": {"behavior": "deny",
                                  "message": "The person declined this in Studio."}},
    }));
    tape.wait(150)
        .result(&edit, "The person declined this in Studio.", true);
    tape.message();
    tape.wait(300).block(
        0,
        "text",
        "Understood, I won't change the file. The cause is the `measured_heights.clear()` call \
         in `on_row_changed`.",
    );
    tape.finish(5);
    tape
}

fn afterwards() -> Tape {
    let mut tape = Tape::new();
    tape.studio_any().init().read("(what the person said)");
    tape.message();
    tape.wait(300).block(
        0,
        "thinking",
        "This is the demo conversation; there is no agent to pass the message to.",
    );
    tape.block(
        1,
        "text",
        "This is a **demo** conversation, played from a recording. Pick Claude Code or Codex in \
         the header to talk to an agent on this computer.",
    );
    tape.finish(1);
    tape
}

fn main() {
    let dir: PathBuf = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "crates/agent_provider/fixtures/demo".to_owned())
        .into();
    std::fs::create_dir_all(&dir).expect("make the folder");
    for answer in 0..OPTIONS.len() {
        allowed(answer).write(&dir, &format!("allowed-{answer}"));
    }
    declined().write(&dir, "declined");
    afterwards().write(&dir, "afterwards");
    println!("wrote the demo's recordings to {}", dir.display());
}

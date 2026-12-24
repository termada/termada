//! Every agent's saved conversation reads as the same plain messages.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use termada_agents::chat::transcript::{Format, Transcript, page};

const ID: &str = "0a1b2c3d-0000-4000-8000-000000000001";

fn lines(home: &Path, file: &str, records: &[Value]) {
    let path = home.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = records.iter().map(|r| format!("{r}\n")).collect();
    fs::write(path, text).unwrap();
}

fn database(home: &Path, file: &str, sql: &str) {
    let path = home.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(&sql.replace("$ID", ID)).unwrap();
}

/// Pi and the agents built like it.
fn tree(role: &str, content: Value) -> Value {
    json!({"type":"message","id":"a","parentId":null,"message":{"role":role,"content":content}})
}

/// Saves the same conversation as each agent does, with the tool calls,
/// results, reasoning and context that sit around it.
fn save(home: &Path) {
    let text = |t: &str| json!([{"type":"text","text":t}]);
    let thought = json!([
        {"type":"thinking","thinking":"private"},
        {"type":"text","text":"It waits for the mail server."},
        {"type":"tool_use","id":"t","name":"Bash","input":{"command":"private"}}
    ]);
    let result = json!([{"type":"tool_result","tool_use_id":"t","content":"private"}]);
    lines(
        home,
        &format!(".claude/projects/-demo/{ID}.jsonl"),
        &[
            json!({"type":"user","isMeta":true,"message":{"content":"private"}}),
            json!({"type":"user","message":{"content":"<system-reminder>private"}}),
            json!({"type":"user","message":{"content":"Why is login slow?"}}),
            json!({"type":"assistant","message":{"content":thought}}),
            json!({"type":"user","message":{"content":result}}),
            json!({"type":"assistant","isSidechain":true,"message":{"content":text("private")}}),
        ],
    );
    let item = |payload: Value| json!({"type":"response_item","payload":payload});
    lines(
        home,
        &format!(".codex/sessions/2026/12/01/rollout-2026-12-01T10-00-00-{ID}.jsonl"),
        &[
            json!({"type":"session_meta","payload":{"id":ID}}),
            item(json!({"type":"message","role":"developer","content":text("private")})),
            item(json!({"type":"message","role":"user","content":[
                {"type":"input_text","text":"<environment_context>private"}]})),
            item(json!({"type":"message","role":"user","content":[
                {"type":"input_text","text":"Why is login slow?"}]})),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"private"}}),
            item(json!({"type":"function_call","name":"shell","arguments":"private"})),
            item(json!({"type":"message","role":"assistant","content":[
                {"type":"output_text","text":"It waits for the mail server."}]})),
        ],
    );
    for file in [
        format!(".omp/agent/sessions/--demo--/2026-12-01T10-00-00-000Z_{ID}.jsonl"),
        format!(".pi/agent/sessions/--demo--/2026-12-01T10-00-00-000Z_{ID}.jsonl"),
        format!(".factory/sessions/-demo/{ID}.jsonl"),
    ] {
        lines(
            home,
            &file,
            &[
                json!({"type":"session","version":3,"id":ID,"cwd":"/demo"}),
                tree("system", json!("private")),
                tree("user", text("Why is login slow?")),
                tree("assistant", thought.clone()),
                tree("toolResult", text("private")),
                json!({"type":"model_change","role":"user","content":"private"}),
            ],
        );
    }
    lines(
        home,
        &format!(".qwen/projects/-demo/chats/{ID}.jsonl"),
        &[
            json!({"type":"user","subtype":"notification","message":{"parts":[{"text":"private"}]}}),
            json!({"type":"user","subtype":"mid_turn_user_message",
                "message":{"role":"user","parts":[{"text":"Why is login slow?"}]}}),
            json!({"type":"assistant","message":{"role":"model","parts":[
                {"text":"private","thought":true},
                {"text":"It waits for the mail server."},
                {"functionCall":{"name":"shell"}}]}}),
            json!({"type":"tool_result","message":{"parts":[{"text":"private"}]}}),
        ],
    );
    lines(
        home,
        &format!(".qoder/projects/-demo/{ID}.jsonl"),
        &[
            json!({"type":"user","message":{"content":"Why is login slow?"}}),
            json!({"type":"assistant","message":{"content":thought}}),
            json!({"type":"user","message":{"content":result}}),
            json!({"type":"system","data":{"meta_type":"rules"},"message":{"content":"private"}}),
        ],
    );
    let step = |kind: &str, content: &str| json!({"type":kind,"status":"DONE","content":content});
    lines(
        home,
        &format!(".gemini/antigravity-cli/brain/{ID}/.system_generated/logs/transcript_full.jsonl"),
        &[
            step(
                "USER_INPUT",
                "<USER_REQUEST>\nWhy is login slow?\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nprivate\n</ADDITIONAL_METADATA>",
            ),
            step("SYSTEM_MESSAGE", "private"),
            json!({"type":"PLANNER_RESPONSE","thinking":"private","tool_calls":[]}),
            step("GENERIC", "private"),
            step("PLANNER_RESPONSE", "It waits for the mail server."),
        ],
    );
    let event = |kind: &str, content: &str| json!({"type":kind,"data":{"content":content}});
    lines(
        home,
        &format!(".copilot/session-state/{ID}/events.jsonl"),
        &[
            json!({"type":"session.start","data":{"sessionId":ID}}),
            event("system.message", "private"),
            event("user.message", "Why is login slow?"),
            json!({"type":"assistant.message","agentId":"a","data":{"content":"private"}}),
            json!({"type":"assistant.message","data":{"content":"","reasoningText":"private"}}),
            event("assistant.message", "It waits for the mail server."),
            json!({"type":"assistant.message","checkpoint":true,"data":{"content":"private"}}),
        ],
    );
    database(
        home,
        if cfg!(target_os = "macos") {
            "Library/Application Support/mastracode/mastra.db"
        } else {
            ".local/share/mastracode/mastra.db"
        },
        r#"CREATE TABLE mastra_messages (id, thread_id, content, role, type, createdAt, resourceId);
        INSERT INTO mastra_messages VALUES
          ('b','$ID','{"format":2,"parts":[{"type":"reasoning","reasoning":"private"},{"type":"text","text":"It waits for the mail server."}]}','assistant','v2','2026-12-01T10:00:02Z',''),
          ('a','$ID','{"format":2,"parts":[{"type":"text","text":"Why is login slow?"}],"metadata":{"signal":{"type":"user"}}}','signal','v2','2026-12-01T10:00:01Z',''),
          ('c','$ID','{"format":2,"parts":[{"type":"text","text":"private"}],"metadata":{"signal":{"type":"reactive"}}}','signal','v2','2026-12-01T10:00:03Z',''),
          ('x','other','private','user','v2','2026-12-01T10:00:01Z','');"#,
    );
    database(
        home,
        ".local/share/opencode/opencode.db",
        r#"CREATE TABLE session_message (id, session_id, type, seq, data);
        CREATE TABLE session_part (message_id, session_id, ordinal, type, data);
        INSERT INTO session_message VALUES
          ('m3','$ID','assistant',3,'{"content":[]}'),
          ('m1','$ID','user',1,'{"text":"Why is login slow?"}'),
          ('m2','$ID','agent-switched',2,'{"text":"private"}'),
          ('x','other','user',1,'{"text":"private"}');
        INSERT INTO session_part VALUES
          ('m3','$ID',0,'reasoning','{"type":"reasoning","text":"private"}'),
          ('m3','$ID',1,'text','{"type":"text","text":"It waits for the mail server."}');"#,
    );
    database(
        home,
        ".local/share/kilo/kilo.db",
        r#"CREATE TABLE message (id, session_id, time_created, data);
        CREATE TABLE part (id, message_id, session_id, data);
        INSERT INTO message VALUES
          ('m2','$ID',2,'{"role":"assistant"}'), ('m1','$ID',1,'{"role":"user"}'),
          ('x','other',1,'{"role":"user"}');
        INSERT INTO part VALUES
          ('p1','m1','$ID','{"type":"text","text":"Why is login slow?"}'),
          ('p2','m1','$ID','{"type":"text","text":"private","synthetic":true}'),
          ('p3','m2','$ID','{"type":"reasoning","text":"private"}'),
          ('p4','m2','$ID','{"type":"text","text":"It waits for the mail server."}');"#,
    );
    database(
        home,
        ".hermes/state.db",
        "CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id, role, content, active, compacted);
        INSERT INTO messages (session_id, role, content, active, compacted) VALUES
          ('$ID','user','Why is login slow?',0,1),
          ('$ID','user','private',0,0),
          ('$ID','assistant','',1,0),
          ('$ID','tool','private',1,0),
          ('$ID','assistant','It waits for the mail server.',1,0),
          ('other','user','private',1,0);",
    );
}

#[test]
fn every_agents_saved_chat_reads_as_what_the_user_and_the_agent_said() {
    let home = tempfile::tempdir().unwrap();
    save(home.path());
    for agent in Format::agents() {
        let path = Format::of(agent)
            .unwrap()
            .locate(None, ID, |var| {
                (var == "HOME").then(|| home.path().as_os_str().to_owned())
            })
            .unwrap_or_else(|| panic!("{agent}'s chat was not found"));
        let mut transcript = Transcript::open(agent, &path, ID).unwrap();
        let end = transcript.end().unwrap();
        let page = page(&mut transcript, end, None).unwrap();
        let said: Vec<_> = page
            .messages
            .iter()
            .map(|m| (m.role, m.text.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("user", "Why is login slow?"),
                ("assistant", "It waits for the mail server.")
            ],
            "{agent}"
        );
        assert_eq!(page.next, None, "{agent}");
    }
}

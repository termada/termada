//! Framing and message round trips.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Cursor;
use std::path::PathBuf;

use termada_proto::{
    ClientMsg, Command, CommandId, FrameError, Hello, InputEvent, KeyCode, KeyInput, MAX_FRAME,
    PaneId, Size, read_frame, write_frame,
};

fn sample_messages() -> Vec<ClientMsg> {
    let pane = PaneId::new();
    vec![
        ClientMsg::Hello(Hello::tui("test")),
        ClientMsg::Command {
            id: CommandId::new(),
            command: Command::WorkspaceNew {
                label: Some("demo".into()),
                cwd: PathBuf::from("/tmp"),
                argv: vec![],
            },
        },
        ClientMsg::Subscribe { from_seq: Some(42) },
        ClientMsg::Attach {
            pane,
            view: Size { cols: 80, rows: 24 },
        },
        ClientMsg::Input {
            pane,
            view: Size { cols: 80, rows: 24 },
            input: InputEvent::Key(KeyInput::press(KeyCode::Char('漢'))),
        },
    ]
}

#[test]
fn roundtrip_every_client_msg() {
    for msg in sample_messages() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).unwrap();
        let back: ClientMsg = read_frame(&mut Cursor::new(buf)).unwrap();
        assert_eq!(back, msg);
    }
}

#[test]
fn oversize_frame_is_rejected_before_allocation() {
    let len = u32::try_from(MAX_FRAME + 1).unwrap();
    let mut buf = len.to_be_bytes().to_vec();
    buf.extend_from_slice(b"no body follows");
    let err = read_frame::<_, ClientMsg>(&mut Cursor::new(buf)).unwrap_err();
    assert!(
        matches!(err, FrameError::TooLarge { len: l } if l == MAX_FRAME + 1),
        "{err:?}"
    );
}

#[test]
fn truncated_frame_is_an_error_not_a_hang() {
    let mut buf = Vec::new();
    write_frame(&mut buf, &ClientMsg::Subscribe { from_seq: None }).unwrap();
    buf.truncate(buf.len() - 1);
    let err = read_frame::<_, ClientMsg>(&mut Cursor::new(buf)).unwrap_err();
    match err {
        FrameError::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        other => panic!("expected Io(UnexpectedEof), got {other:?}"),
    }
}

#[test]
fn ids_display_with_prefix_and_parse_back() {
    let id = PaneId::new();
    let text = id.to_string();
    assert!(text.starts_with("pane_"), "{text}");
    assert_eq!(text.parse::<PaneId>().unwrap(), id);
    assert!("tab_01J00000000000000000000000".parse::<PaneId>().is_err());
}

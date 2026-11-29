use std::path::PathBuf;

use termada_proto::{
    Comment, CommentId, CommentStatus, DiffScope, DiffSide, LineRange, SessionId, comment_prompt,
    normalised,
};

fn comment(path: &str, lines: Option<LineRange>, excerpt: &[&str], text: &str) -> Comment {
    Comment {
        id: CommentId::new(),
        session: SessionId::new(),
        conversation: Some("s1".into()),
        scope: DiffScope::Uncommitted,
        top: PathBuf::from("/srv/demo"),
        path: path.into(),
        lines,
        excerpt: excerpt.iter().map(|s| (*s).to_owned()).collect(),
        text: text.into(),
        status: CommentStatus::Queued,
        reason: None,
        created_ms: 0,
        changed_ms: 0,
    }
}

fn range(side: DiffSide, start: u32, end: u32) -> Option<LineRange> {
    Some(LineRange { side, start, end })
}

#[test]
fn prompt_cites_files_lines_and_excerpts() {
    let readme = comment("README.md", None, &[], "Mention the flag.");
    let old = comment(
        "src/lib.rs",
        range(DiffSide::Old, 3, 4),
        &["- old one", "- old two"],
        "Why remove these?",
    );
    let store = comment(
        "src/store.rs",
        range(DiffSide::New, 12, 12),
        &["+ let limit = 250;"],
        "Use a smaller limit.",
    );
    // Written out of order; the prompt sorts by path.
    let prompt = comment_prompt(&[&store, &readme, &old]);
    assert_eq!(
        prompt,
        "Comments on your changes in /srv/demo:\n\
         \n\
         README.md:\n\
         Mention the flag.\n\
         \n\
         src/lib.rs lines 3-4 (before the change):\n\
         ```diff\n\
         - old one\n\
         - old two\n\
         ```\n\
         Why remove these?\n\
         \n\
         src/store.rs line 12:\n\
         ```diff\n\
         + let limit = 250;\n\
         ```\n\
         Use a smaller limit."
    );
}

#[test]
fn normalised_ignores_the_paste_wrapper_and_spacing() {
    let typed = "Comments:\n\n> +\tlet x = 1;\nIs <this> ok?";
    let reported =
        "<pasted_content>\nComments:\n> +    let x = 1;\nIs <this> ok?\n</pasted_content>";
    assert_eq!(normalised(typed), normalised(reported));
    assert_eq!(normalised(typed), "Comments: > + let x = 1; Is <this> ok?");
    assert_ne!(normalised("one two"), normalised("one three"));
}

#[test]
fn general_comments_read_as_on_the_pull_request() {
    let check = comment(
        "",
        None,
        &[],
        "The check test failed: https://ci.example.com/1",
    );
    let inline = comment("src/a.rs", None, &[], "Rename this.");
    assert_eq!(
        comment_prompt(&[&inline, &check]),
        "Comments on your changes in /srv/demo:\n\
         \n\
         On the pull request:\n\
         The check test failed: https://ci.example.com/1\n\
         \n\
         src/a.rs:\n\
         Rename this."
    );
}

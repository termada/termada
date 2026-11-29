//! Parsing `git diff` output.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use termada_proto::{DiffLine, FileStatus, LineKind};
use termada_review::diff::{WORD_LIMIT, parse};

const FIXTURE: &str = "\
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,4 +1,4 @@ fn main() {
 fn main() {
-    let x = 1;
+    let x = 2;
     println!(\"{x}\");
 }
diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+first
+second
\\ No newline at end of file
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 4444444..0000000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
diff --git a/img.png b/img.png
index 5555555..6666666 100644
Binary files a/img.png and b/img.png differ
";

fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old,
        new,
        text: text.into(),
        words: vec![],
        no_newline: false,
    }
}

#[test]
fn parses_files_hunks_and_words() {
    let view = parse(FIXTURE.as_bytes());
    let paths: Vec<&PathBuf> = view.files.iter().map(|f| &f.path).collect();
    assert_eq!(paths, ["src/main.rs", "new.txt", "old.txt", "img.png"]);

    let main = &view.files[0];
    assert_eq!(main.status, FileStatus::Modified);
    assert_eq!((main.added, main.removed), (1, 1));
    assert!(!main.binary && !main.also);
    let [hunk] = main.hunks.as_slice() else {
        panic!("{:?}", main.hunks)
    };
    assert_eq!(hunk.header, "fn main() {");
    let removed = DiffLine {
        words: vec![(12, 13)],
        ..line(LineKind::Removed, Some(2), None, "    let x = 1;")
    };
    let added = DiffLine {
        words: vec![(12, 13)],
        ..line(LineKind::Added, None, Some(2), "    let x = 2;")
    };
    assert_eq!(
        hunk.lines,
        vec![
            line(LineKind::Context, Some(1), Some(1), "fn main() {"),
            removed,
            added,
            line(
                LineKind::Context,
                Some(3),
                Some(3),
                "    println!(\"{x}\");"
            ),
            line(LineKind::Context, Some(4), Some(4), "}"),
        ]
    );

    let new = &view.files[1];
    assert_eq!(new.status, FileStatus::Added);
    assert_eq!((new.added, new.removed), (2, 0));
    let lines = &new.hunks[0].lines;
    assert_eq!(lines[0], line(LineKind::Added, None, Some(1), "first"));
    assert!(lines[1].no_newline && lines[1].text == "second");

    let old = &view.files[2];
    assert_eq!(old.status, FileStatus::Deleted);
    assert_eq!(
        old.hunks[0].lines,
        [line(LineKind::Removed, Some(1), None, "gone")]
    );

    let img = &view.files[3];
    assert!(img.binary && img.hunks.is_empty());
    assert_eq!(img.status, FileStatus::Modified);
}

#[test]
fn long_lines_skip_words() {
    let long_old = "a".repeat(WORD_LIMIT + 1);
    let long_new = format!("{}b", "a".repeat(WORD_LIMIT));
    let diff =
        format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-{long_old}\n+{long_new}\n");
    let view = parse(diff.as_bytes());
    let lines = &view.files[0].hunks[0].lines;
    assert!(lines.iter().all(|l| l.words.is_empty()), "{lines:?}");
}

/// Regression: git quotes names with non-ASCII letters or quote marks and
/// ends `---` and `+++` lines with a tab when the name has a space; those
/// names were shown as git wrote them, so the files could not be opened.
#[test]
fn quoted_and_spaced_names_read_as_the_files_they_name() {
    let diff = "\
diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"
index f719efd..2312e0b 100644
--- \"a/caf\\303\\251.txt\"
+++ \"b/caf\\303\\251.txt\"
@@ -1 +1,2 @@
 two
+more
diff --git a/my notes.txt b/my notes.txt
index 5626abf..9a72323 100644
--- a/my notes.txt\t
+++ b/my notes.txt\t
@@ -1 +1,2 @@
 one
+more
diff --git \"a/say \\\"hi\\\".txt\" \"b/say \\\"hi\\\".txt\"
deleted file mode 100644
index 286c5f5..0000000
--- \"a/say \\\"hi\\\".txt\"\t
+++ /dev/null
@@ -1 +0,0 @@
-gone
";
    let paths: Vec<PathBuf> = parse(diff.as_bytes())
        .files
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(
        paths,
        [
            PathBuf::from("café.txt"),
            PathBuf::from("my notes.txt"),
            PathBuf::from("say \"hi\".txt"),
        ]
    );
}

//! The git steps of the chat card and the review panel: commit, push,
//! open a pull request, pull, publish. Each runs in a temporary pane
//! beside the agent's, so git's hooks and credentials and `gh`'s
//! questions work as in any terminal. The pane closes by itself on
//! success and stays open on failure.

use crate::card::GitAction;

/// `sh -c <script> termada-git <args>`: `$0` names the script in errors.
fn script(body: &str, args: &[&str]) -> Vec<String> {
    ["sh", "-c", body, "termada-git"]
        .iter()
        .chain(args)
        .map(|s| (*s).to_owned())
        .collect()
}

/// Runs `command`; on failure says so and waits for Enter before closing.
fn kept_on_failure(command: &str, what: &str) -> String {
    format!(
        "{command} || {{ s=$?; printf '\\n{what} failed (exit %s). Press Enter to close.' \"$s\"; read _; exit \"$s\"; }}"
    )
}

/// Commits with the message `$1`: what is staged, or every change when
/// nothing is.
const COMMIT: &str =
    "{ if git diff --cached --quiet; then git add -A; fi && git commit -m \"$1\"; }";

/// Pushes the branch: to its upstream, or to `origin` as a new upstream.
const PUSH: &str = "{ if git rev-parse --abbrev-ref --symbolic-full-name '@{u}' >/dev/null 2>&1; \
                    then git push; else git push -u origin HEAD; fi; }";

/// Opens a pull request from the branch's commits, asking nothing.
const CREATE_PR: &str = "gh pr create --fill";

/// Takes the upstream's commits when the branch has none of its own.
const PULL: &str = "git pull --ff-only";

/// Makes a private GitHub repository named `$2` and pushes to it.
const PUBLISH: &str = "gh repo create \"$2\" --private --source=. --remote=origin --push";

/// The program that runs `action`; a commit's message is `message`, and
/// a published repository is named `folder`.
pub fn argv(action: GitAction, message: &str, folder: &str) -> Vec<String> {
    let steps: &[&str] = match action {
        GitAction::Commit => &[COMMIT],
        GitAction::CommitPush => &[COMMIT, PUSH],
        GitAction::CommitPushPr => &[COMMIT, PUSH, CREATE_PR],
        GitAction::Push => &[PUSH],
        GitAction::PushPr => &[PUSH, CREATE_PR],
        GitAction::CreatePr => &[CREATE_PR],
        GitAction::Pull => &[PULL],
        GitAction::Publish => &[PUBLISH],
    };
    let what = action.label().to_lowercase();
    script(
        &kept_on_failure(&steps.join(" && "), &what),
        &[message, folder],
    )
}

/// Signs `gh` in, asking its own questions in the pane.
pub fn sign_in_argv() -> Vec<String> {
    script(&kept_on_failure("gh auth login", "sign-in"), &[])
}

//! The new-chat sheet and the archive store form.

use super::*;

/// New chat: a project, or a folder or git URL on a machine, and the agent
/// to start there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChat {
    /// The page shown.
    pub page: NewChatPage,
    /// What was typed: a search of the projects, a folder starting with `/`
    /// or `~`, or a git URL.
    pub query: String,
    /// The highlighted row.
    pub cursor: usize,
    /// The machine a folder or clone goes on, by name: the one New chat
    /// opened on, or the one whose row was highlighted when a folder was
    /// typed; `None` puts it on the shown project's machine.
    pub machine: Option<String>,
    /// The folders last listed for what was typed.
    pub listed: Option<FolderList>,
    /// The folder just left by going up, to highlight once the folder above
    /// is listed.
    pub left: Option<String>,
    /// Machines to offer to add, found on the tailnet and in
    /// `~/.ssh/config` once it opened.
    pub addable: Vec<AddableMachine>,
    /// It opened to add a machine: Esc on the machines page closes it
    /// rather than going back to the list.
    pub add_only: bool,
    /// The machine being added, until it answers.
    pub adding: Option<String>,
    /// Why adding a machine failed, until the next try.
    pub problem: Option<String>,
    /// The machine chooser, or an agent's machines, while its page shows.
    pub run_on: RunOn,
    /// The agent picker, while its page shows.
    pub picker: Picker,
    /// The chat the picked agent takes over, by its pane, when it opened to
    /// hand one off: Esc on the agent page closes it.
    pub hand_off: Option<PaneId>,
}

impl NewChat {
    /// New chat as it opens, with `query` typed.
    pub fn new(query: String) -> Self {
        Self {
            page: NewChatPage::Projects,
            query,
            cursor: 0,
            machine: None,
            listed: None,
            left: None,
            addable: Vec::new(),
            add_only: false,
            adding: None,
            problem: None,
            run_on: RunOn::default(),
            picker: Picker::default(),
            hand_off: None,
        }
    }
}

/// A page of New chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewChatPage {
    /// Every machine's projects and home folder, or one machine's
    /// folders, and the agent and checkout rows.
    Projects,
    /// The ways to add a machine.
    Machines,
    /// The machines a chat from the highlighted row can start on.
    RunOn,
    /// The agents a chat from the highlighted row can run.
    Agent,
    /// Every machine, and where this agent stands on each.
    AgentOn(crate::action::AgentKind),
}

/// The agent picker: which agent a chat from the list's highlighted row
/// runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Picker {
    /// What was typed to find an agent.
    pub find: String,
    /// The highlighted row.
    pub cursor: usize,
}

/// The machine chooser: which machine a chat from the list's highlighted
/// row starts on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOn {
    /// What was typed to find a machine.
    pub find: String,
    /// The highlighted row.
    pub cursor: usize,
    /// The project it was opened on, by its first workspace; `None` for a
    /// folder, whose machine is where typed folders and clones go.
    pub head: Option<WorkspaceId>,
}

/// The folders in one folder on one machine, as it listed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderList {
    /// The machine, by name.
    pub machine: String,
    /// The folder as typed, ending in `/`.
    pub dir: String,
    /// The folders in it, sorted.
    pub names: Vec<String>,
    /// It is not a folder there.
    pub missing: bool,
    /// The folders in it that are git repositories.
    pub repos: Vec<termada_proto::Repo>,
    /// Why it could not be read, when it is a folder that could not.
    pub unreadable: Option<String>,
}

/// A machine New chat offers to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddableMachine {
    /// Its name, as the tailnet or the ssh config calls it.
    pub name: String,
    /// What ssh reaches it as.
    pub host: String,
    /// Found on the tailnet; else named in `~/.ssh/config`.
    pub tailnet: bool,
    /// The tailnet says it runs Windows, where Termada runs only inside
    /// WSL, which joins the tailnet as a machine of its own.
    pub windows: bool,
}

/// A machine this window shows, for New chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownMachine {
    /// Its name.
    pub name: String,
    /// How its connection stands.
    pub state: MachineState,
    /// Its home folder, once it said.
    pub home: Option<PathBuf>,
    /// The folder that holds its projects, once it said.
    pub projects: Option<PathBuf>,
    /// Its Termada lists and makes folders for New chat.
    pub folders: bool,
    /// Where it was paired over Termada Link; none for this machine or one
    /// reached over ssh.
    pub addresses: Vec<std::net::IpAddr>,
}

/// A search of the panes' history, filled in as each machine answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// What was searched for.
    pub query: String,
    /// How many machines the search was for, answered or not.
    pub machines: usize,
    /// Machines asked that have not answered.
    pub waiting: Vec<String>,
    /// Machines left out: not connected, too old, refused, or dropped.
    pub unreached: Vec<String>,
    /// The matching lines, with the machine each came from.
    pub lines: Vec<(String, TextMatch)>,
    /// True when a machine stopped at its limit.
    pub more: bool,
    /// The highlighted line.
    pub cursor: usize,
}

/// The form that adds an archive store: its probe must pass before
/// anything is saved.
#[derive(Clone, PartialEq, Eq)]
pub struct StoreForm {
    /// Which service it is.
    pub kind: StoreKind,
    /// The text of each field but the kind, in [`FormField`] order.
    pub(super) texts: [String; 9],
    /// The field with the cursor.
    pub focus: FormField,
    /// Being filled in, being tested, or refused.
    pub status: FormStatus,
}

impl std::fmt::Debug for StoreForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreForm")
            .field("name", &self.text(FormField::Name))
            .field("kind", &self.kind)
            .field("bucket", &self.text(FormField::Bucket))
            .field("focus", &self.focus)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// One field of the store form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormField {
    /// The name.
    Name,
    /// The kind, chosen with left and right.
    Kind,
    /// The bucket.
    Bucket,
    /// The region.
    Region,
    /// The endpoint.
    Endpoint,
    /// The account ID.
    Account,
    /// The AWS profile.
    Profile,
    /// The access key ID.
    KeyId,
    /// The secret access key.
    Secret,
    /// The paired machine.
    Machine,
}

/// Where the store form stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormStatus {
    /// Being filled in.
    Editing,
    /// Submitted; the probe is running.
    Testing,
    /// Refused, with the reason.
    Failed(String),
}

/// How long the copy box stays up, in milliseconds.
pub const TOAST_MS: i64 = 1500;

/// The kinds the form offers, in the order left and right cycle them.
pub const FORM_KINDS: [StoreKind; 5] = [
    StoreKind::S3,
    StoreKind::B2,
    StoreKind::R2,
    StoreKind::Other,
    StoreKind::Machine,
];

impl StoreForm {
    /// An empty form for an Amazon S3 store.
    pub fn new() -> Self {
        Self {
            kind: StoreKind::S3,
            texts: Default::default(),
            focus: FormField::Name,
            status: FormStatus::Editing,
        }
    }

    /// The fields `kind` asks for, in order.
    pub fn fields(&self) -> &'static [FormField] {
        use FormField as F;
        match self.kind {
            StoreKind::S3 => &[
                F::Name,
                F::Kind,
                F::Bucket,
                F::Region,
                F::Profile,
                F::KeyId,
                F::Secret,
            ],
            StoreKind::B2 => &[F::Name, F::Kind, F::Bucket, F::Region, F::KeyId, F::Secret],
            StoreKind::R2 => &[F::Name, F::Kind, F::Bucket, F::Account, F::KeyId, F::Secret],
            StoreKind::Other => &[
                F::Name,
                F::Kind,
                F::Bucket,
                F::Endpoint,
                F::Region,
                F::KeyId,
                F::Secret,
            ],
            StoreKind::Machine => &[F::Name, F::Kind, F::Machine],
        }
    }

    /// The text of `field`, trimmed; empty for the kind.
    pub fn text(&self, field: FormField) -> &str {
        field.slot().map_or("", |i| self.texts[i].trim())
    }

    /// The text of `field` to change; `None` for the kind.
    pub fn text_mut(&mut self, field: FormField) -> Option<&mut String> {
        field.slot().map(|i| &mut self.texts[i])
    }
}

impl FormField {
    /// Where the field's text is kept; the kind has none.
    pub(super) fn slot(self) -> Option<usize> {
        match self {
            Self::Name => Some(0),
            Self::Kind => None,
            Self::Bucket => Some(1),
            Self::Region => Some(2),
            Self::Endpoint => Some(3),
            Self::Account => Some(4),
            Self::Profile => Some(5),
            Self::KeyId => Some(6),
            Self::Secret => Some(7),
            Self::Machine => Some(8),
        }
    }
}

impl Default for StoreForm {
    fn default() -> Self {
        Self::new()
    }
}

/// A folder an agent on a machine worked in lately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFolder {
    /// The folder, in full.
    pub path: PathBuf,
    /// When an agent was last active in it (Unix milliseconds).
    pub last_ms: i64,
}

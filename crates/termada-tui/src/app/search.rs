//! Searching the panes' history on every machine shown: each machine
//! searches its own panes; the client lists the answers as they come and
//! names the machines it could not ask.

use termada_proto::{ClientMsg, CommandId, Query, WorkspaceId};

use super::App;
use crate::control::{self, QueryFor};
use crate::machines;

impl App {
    /// Asks the workspace's machine, or every machine, to find `query`.
    pub(super) fn search(&mut self, query: String, workspace: Option<WorkspaceId>) {
        let targets: Vec<usize> = match workspace {
            Some(ws) => machines::of_workspace(&self.machines, ws)
                .into_iter()
                .collect(),
            None => (0..self.machines.len()).collect(),
        };
        let mut waiting = Vec::new();
        let mut unreached = Vec::new();
        for at in targets {
            let machine = &self.machines[at];
            let name = machine.name().to_owned();
            match &machine.conn {
                None => unreached.push(name),
                Some(_) => {
                    let id = CommandId::new();
                    self.queries.insert(
                        id,
                        QueryFor::Search {
                            query: query.clone(),
                            machine: name.clone(),
                        },
                    );
                    let ask = Query::SearchText {
                        query: query.clone(),
                        workspace,
                    };
                    self.send_to(at, &ClientMsg::Query { id, query: ask });
                    waiting.push(name);
                }
            }
        }
        control::search_asked(&mut self.view, &query, waiting, unreached);
    }

    /// Machine `at` dropped: the search shown stops waiting for it.
    pub(super) fn search_lost(&mut self, at: usize) {
        let name = self.machines[at].name().to_owned();
        control::search_lost(&mut self.view, &name);
    }
}

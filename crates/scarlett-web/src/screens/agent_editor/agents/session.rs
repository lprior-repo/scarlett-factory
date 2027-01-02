use super::{
    client::{Loaded, Versions},
    model::Draft,
    section::Section,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Viewing {
    pub version: String,
    pub draft: Draft,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Session {
    pub project: String,
    pub agent: Option<String>,
    pub draft: Draft,
    pub saved: Draft,
    pub versions: Versions,
    pub base: Option<String>,
    pub active: Option<String>,
    pub viewing: Option<Viewing>,
    pub conflict: bool,
    pub checked: bool,
    pub wanted_project: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum ProjectChange {
    Same,
    Switched,
    NeedsConfirmation,
}

impl Session {
    pub(crate) fn create(project: &str) -> Self {
        Self {
            project: project.into(),
            agent: None,
            draft: Draft::default(),
            saved: Draft::default(),
            versions: Versions::default(),
            base: None,
            active: None,
            viewing: None,
            conflict: false,
            checked: false,
            wanted_project: None,
        }
    }

    pub(crate) fn edit(project: &str, agent: &str, loaded: Loaded) -> Self {
        let mut session = Self::create(project);
        session.agent = Some(agent.into());
        session.reload(loaded);
        session
    }

    pub(crate) fn reload(&mut self, loaded: Loaded) {
        self.base = loaded.versions.latest_id().map(str::to_owned);
        self.saved = loaded.draft.clone();
        self.draft = loaded.draft;
        self.versions = loaded.versions;
        self.active = loaded.active;
        self.viewing = None;
        self.conflict = false;
        self.checked = false;
    }

    pub(crate) fn shown(&self) -> &Draft {
        self.viewing
            .as_ref()
            .map_or(&self.draft, |viewing| &viewing.draft)
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.draft != self.saved
    }

    pub(crate) fn has_unpublished(&self) -> bool {
        self.base.is_some() && self.base != self.active
    }

    pub(crate) fn adopt_clients(&mut self, sent: &Draft, stored: &Draft) {
        for client in &mut self.draft.mcp_clients {
            if client.id.is_none() {
                client.id = stored
                    .mcp_clients
                    .iter()
                    .find(|saved| saved.key == client.key)
                    .and_then(|saved| saved.id.clone());
            }
        }
        self.draft
            .mcp_to_delete
            .retain(|id| !sent.mcp_to_delete.contains(id) || stored.mcp_to_delete.contains(id));
    }

    pub(crate) fn after_save(&mut self, sent: &Draft, stored: Draft, versions: Versions) {
        if self.draft == *sent {
            self.draft = stored.clone();
        } else {
            self.adopt_clients(sent, &stored);
        }
        self.saved = stored;
        self.base = versions.latest_id().map(str::to_owned);
        self.versions = versions;
        self.conflict = false;
        self.checked = false;
    }

    pub(crate) fn problem(&self, section: Section, field: &str) -> Option<String> {
        if self.viewing.is_some() {
            return None;
        }
        self.draft
            .problems()
            .into_iter()
            .find(|(at, name, _)| *at == section && *name == field)
            .map(|(_, _, message)| message)
            .filter(|_| self.checked || section != Section::Information)
            .filter(|_| self.checked || field != "instructions")
    }

    pub(crate) fn first_problem(&mut self) -> Option<(Section, String)> {
        self.checked = true;
        self.draft
            .problems()
            .into_iter()
            .next()
            .map(|(section, _, message)| (section, message))
    }

    pub(crate) fn request_project(&mut self, project: &str) -> ProjectChange {
        if self.project == project {
            self.wanted_project = None;
            return ProjectChange::Same;
        }
        if self.is_dirty() {
            self.wanted_project = Some(project.into());
            return ProjectChange::NeedsConfirmation;
        }
        self.enter_project(project);
        ProjectChange::Switched
    }

    pub(crate) fn confirm_project(&mut self) -> bool {
        match self.wanted_project.take() {
            Some(project) => {
                self.enter_project(&project);
                true
            }
            None => false,
        }
    }

    fn enter_project(&mut self, project: &str) {
        *self = Self::create(project);
    }
}

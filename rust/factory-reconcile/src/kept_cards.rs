//! Port of `@mastra/factory` `dist/integrations/kept-cards.js`: keeps the project list and each
//! board's shared cards in memory, so a sweep that finds nothing changed reads nothing from storage.
//!
//! A board is read again only after [`KeptCards::changed`] was announced for it; the project list
//! is read again too. Results are cached only once announcements are trusted, and only when no
//! announcement arrived while the read was in flight. In-flight reads are shared by concurrent
//! callers. A changed or deleted read that finishes after an announcement is returned but not kept.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};

/// A factory project scope: the organisation and the project within it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
}

/// A project as the project list reports it. Only the fields the cache keys on are kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub org_id: String,
    pub id: String,
}

/// The storage reads behind [`KeptCards`]. A failure is carried as its message.
#[async_trait]
pub trait KeptStorage: Send + Sync + 'static {
    type Card: Clone + Send + Sync + 'static;

    async fn list_projects(&self) -> Result<Vec<Project>, String>;
    async fn list_shared_cards(&self, scope: &Scope) -> Result<Vec<Self::Card>, String>;
}

type Load<T> = Shared<BoxFuture<'static, Result<Arc<T>, String>>>;

struct State<C> {
    trusted: bool,
    projects: Option<Arc<Vec<Project>>>,
    known: HashSet<Scope>,
    /// Bumped by every change: a change can mean a project was created or deleted.
    project_changes: u64,
    projects_loading: Option<Load<Vec<Project>>>,
    cards: HashMap<Scope, Arc<Vec<C>>>,
    board_changes: HashMap<Scope, u64>,
    cards_loading: HashMap<Scope, Load<Vec<C>>>,
}

impl<C> State<C> {
    fn empty() -> Self {
        Self {
            trusted: false,
            projects: None,
            known: HashSet::new(),
            project_changes: 0,
            projects_loading: None,
            cards: HashMap::new(),
            board_changes: HashMap::new(),
            cards_loading: HashMap::new(),
        }
    }
}

struct Inner<S: KeptStorage> {
    storage: S,
    state: Mutex<State<S::Card>>,
}

/// Kept project list and board cards over a [`KeptStorage`].
pub struct KeptCards<S: KeptStorage> {
    inner: Arc<Inner<S>>,
}

impl<S: KeptStorage> Clone for KeptCards<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S: KeptStorage> KeptCards<S> {
    pub fn new(storage: S) -> Self {
        Self {
            inner: Arc::new(Inner {
                storage,
                state: Mutex::new(State::empty()),
            }),
        }
    }

    /// Call once every replica's board changes reach [`KeptCards::changed`]. Until then nothing
    /// is kept and every read goes to storage.
    pub fn trust_announcements(&self) {
        lock(&self.inner.state).trusted = true;
    }

    /// A committed write changed this board, or deleted its project, on this replica or another.
    pub fn changed(&self, scope: &Scope) {
        let mut st = lock(&self.inner.state);
        st.cards.remove(scope);
        *st.board_changes.entry(scope.clone()).or_insert(0) += 1;
        st.projects = None;
        st.project_changes += 1;
    }

    /// The project list, from memory when it is kept, otherwise one shared storage read.
    pub async fn projects(&self) -> Result<Arc<Vec<Project>>, String> {
        let load = {
            let mut st = lock(&self.inner.state);
            if let Some(projects) = &st.projects {
                return Ok(Arc::clone(projects));
            }
            if let Some(load) = &st.projects_loading {
                load.clone()
            } else {
                let inner = Arc::clone(&self.inner);
                let load: Load<Vec<Project>> = async move {
                    let result = inner.read_projects().await;
                    lock(&inner.state).projects_loading = None;
                    result
                }
                .boxed()
                .shared();
                st.projects_loading = Some(load.clone());
                load
            }
        };
        load.await
    }

    /// The shared cards of one board, from memory when kept, otherwise one shared storage read.
    /// Reads the project list first, as the JS does, so a project-list failure fails this too.
    pub async fn cards(&self, scope: &Scope) -> Result<Arc<Vec<S::Card>>, String> {
        self.projects().await?;
        let load = {
            let mut st = lock(&self.inner.state);
            if let Some(cards) = st.cards.get(scope) {
                return Ok(Arc::clone(cards));
            }
            if let Some(load) = st.cards_loading.get(scope) {
                load.clone()
            } else {
                let inner = Arc::clone(&self.inner);
                let key = scope.clone();
                let load: Load<Vec<S::Card>> = async move {
                    let result = inner.read_cards(&key).await;
                    lock(&inner.state).cards_loading.remove(&key);
                    result
                }
                .boxed()
                .shared();
                st.cards_loading.insert(scope.clone(), load.clone());
                load
            }
        };
        load.await
    }
}

impl<S: KeptStorage> Inner<S> {
    async fn read_projects(&self) -> Result<Arc<Vec<Project>>, String> {
        let changes = lock(&self.state).project_changes;
        let projects = Arc::new(self.storage.list_projects().await?);
        let mut st = lock(&self.state);
        if st.trusted && changes == st.project_changes {
            let known: HashSet<Scope> = projects
                .iter()
                .map(|project| Scope {
                    org_id: project.org_id.clone(),
                    factory_project_id: project.id.clone(),
                })
                .collect();
            st.cards.retain(|key, _| known.contains(key));
            st.board_changes.retain(|key, _| known.contains(key));
            st.known = known;
            st.projects = Some(Arc::clone(&projects));
        }
        Ok(projects)
    }

    async fn read_cards(&self, scope: &Scope) -> Result<Arc<Vec<S::Card>>, String> {
        let changes = lock(&self.state)
            .board_changes
            .get(scope)
            .copied()
            .unwrap_or(0);
        let cards = Arc::new(self.storage.list_shared_cards(scope).await?);
        let mut st = lock(&self.state);
        let now = st.board_changes.get(scope).copied().unwrap_or(0);
        if st.trusted && st.known.contains(scope) && changes == now {
            st.cards.insert(scope.clone(), Arc::clone(&cards));
        }
        Ok(cards)
    }
}

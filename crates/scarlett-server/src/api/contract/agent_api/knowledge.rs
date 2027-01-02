use crate::units::contract::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_KNOWLEDGE_ROUTE",
        method: "GET",
        path: "/api/knowledge",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_TREE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/tree",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_PAGE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_GRAPH_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/graph",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_LINK_COUNTS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/link-counts",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_PAGE_LINKS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/links",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_ITEM_LINKS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/item-links",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SEARCH_KNOWLEDGE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/search",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_ACTIVITY_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/activity",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_KNOWLEDGE_SEQUENCE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/sequence",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_KNOWLEDGE_EVENTS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/events",
        slice: "MA08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
#[test]
fn ma08_matches_production_dispatch() {
    use axum::http::Method;
    use crate::units::contract::{find, sample_path, State};

    assert_eq!(OPERATIONS.len(), 11);
    for expected in OPERATIONS {
        let path = sample_path(expected.path);
        let actual = find(&Method::GET, &path).expect("registered Knowledge route");
        assert_eq!(actual.operation, expected.operation, "{path}");
        assert_eq!(actual.state, State::ExistingSurface, "{path}");
    }
}

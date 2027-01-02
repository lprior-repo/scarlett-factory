#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_KNOWLEDGE_ROUTE",
        method: "GET",
        path: "/api/knowledge",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_TREE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/tree",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_PAGE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_GRAPH_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/graph",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_LINK_COUNTS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/link-counts",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_PAGE_LINKS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/links",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_ITEM_LINKS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/item-links",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SEARCH_KNOWLEDGE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/search",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_ACTIVITY_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/activity",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_KNOWLEDGE_SEQUENCE_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/sequence",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_KNOWLEDGE_EVENTS_ROUTE",
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/events",
        slice: "MA08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    typed501_router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn every_ma08_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 11);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::parity::State::Typed501)
        {
            let request = Request::builder()
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_IMPLEMENTED,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}

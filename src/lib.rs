// tonic::Status is large; allow result_large_err across the crate
#![allow(clippy::result_large_err)]
// The double_must_use lint is raised by tonic/prost-generated code (include_proto!),
// which we cannot edit; allow it at crate level.
#![allow(clippy::double_must_use)]

pub mod pb {
    pub mod common {
        pub mod base {
            tonic::include_proto!("common.base");
        }
    }
    pub mod service {
        pub mod identity {
            tonic::include_proto!("service.identity");
        }
        pub mod media {
            tonic::include_proto!("service.media");
        }
        pub mod budget {
            tonic::include_proto!("service.budget");
        }
        pub mod category {
            tonic::include_proto!("service.category");
        }
        pub mod planner {
            tonic::include_proto!("service.planner");
        }
        pub mod focus {
            tonic::include_proto!("service.focus");
        }
        pub mod notes {
            tonic::include_proto!("service.notes");
        }
        pub mod insight {
            tonic::include_proto!("service.insight");
        }
        pub mod entry {
            tonic::include_proto!("service.entry");
        }
        pub mod sharing {
            tonic::include_proto!("service.sharing");
        }
        pub mod portfolio {
            tonic::include_proto!("service.portfolio");
        }
        pub mod debt {
            tonic::include_proto!("service.debt");
        }
        pub mod notification {
            tonic::include_proto!("service.notification");
        }
    }
    pub mod shared {
        pub mod user {
            tonic::include_proto!("shared.user");
        }
        pub mod organization {
            tonic::include_proto!("shared.organization");
        }
        pub mod media {
            tonic::include_proto!("shared.media");
        }
    }
}

pub mod admin;
pub mod auth;
pub mod budget;
pub mod category;
pub mod debt;
pub mod entry;
pub mod focus;
pub mod identity;
pub mod insight;
pub mod media;
pub mod middleware;
pub mod notes;
pub mod notification;
pub mod planner;
pub mod portfolio;
pub mod proxy;
pub mod sharing;
pub mod swagger;

use reqwest::Client;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityTransport {
    ProxyHttp,
    GrpcTranscode,
}

impl IdentityTransport {
    pub fn from_env(value: &str) -> Self {
        philand_configs::IdentityTransportMode::from_env_value(value).into()
    }
}

impl From<philand_configs::IdentityTransportMode> for IdentityTransport {
    fn from(value: philand_configs::IdentityTransportMode) -> Self {
        match value {
            philand_configs::IdentityTransportMode::ProxyHttp => Self::ProxyHttp,
            philand_configs::IdentityTransportMode::GrpcTranscode => Self::GrpcTranscode,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub client: Client,
    pub monolith_url: String,
    /// Base URL for identity HTTP proxy fallback mode.
    pub identity_url: String,
    /// Base URL for media HTTP proxy fallback mode.
    pub media_url: String,
    /// Identity service gRPC endpoint.
    pub identity_grpc_url: String,
    /// Media service gRPC endpoint.
    pub media_grpc_url: String,
    /// Budget service gRPC endpoint.
    pub budget_grpc_url: String,
    /// Portfolio gRPC endpoint (same as budget today; listed separately for future split).
    pub portfolio_grpc_url: String,
    /// Category service gRPC endpoint.
    pub category_grpc_url: String,
    /// Insight service gRPC endpoint.
    pub insight_grpc_url: String,
    /// Entry service gRPC endpoint.
    pub entry_grpc_url: String,
    /// Sharing service gRPC endpoint.
    pub sharing_grpc_url: String,
    /// Notification service gRPC endpoint.
    pub notification_grpc_url: String,
    /// Planner service gRPC endpoint.
    pub planner_grpc_url: String,
    /// Focus service gRPC endpoint.
    pub focus_grpc_url: String,
    /// Notes service gRPC endpoint.
    pub notes_grpc_url: String,
    pub identity_transport: IdentityTransport,
    /// HS256 secret shared with the identity service. The gateway verifies
    /// every bearer token with it before forwarding the `sub` claim as
    /// `x-user-id` — the downstream services trust that metadata.
    pub jwt_secret: String,
}

/// Routes mounted under `/api`, selected by the identity transport.
///
/// Kept in the library (not `main`) so tests exercise the exact router that
/// production serves. `/public/*` must be reachable here as well as at the
/// outer root: Traefik forwards `/api/public/...` untouched, and axum strips
/// `/api` before this router sees the request.
pub fn api_router(transport: IdentityTransport) -> axum::Router<std::sync::Arc<AppState>> {
    use axum::routing::any;
    use axum::Router;

    match transport {
        IdentityTransport::ProxyHttp => proxy::router_with_identity(),
        IdentityTransport::GrpcTranscode => Router::new()
            // Public static objects (e.g. the login hero video) live in media storage.
            .route("/public/{*path}", any(proxy::media_public_proxy_handler))
            .nest("/identity", identity::router())
            .nest("/media", media::router())
            // Portfolio routes are also served under /budget: the web client addresses
            // /api/budget/budgets/{id}/portfolio/... (kept alongside /portfolios).
            .nest(
                "/budget",
                budget::router()
                    .merge(portfolio::router())
                    .merge(debt::router()),
            )
            .nest("/category", category::router())
            .nest("/insight", insight::router())
            .nest("/entry", entry::router())
            .nest("/sharing", sharing::router())
            .nest("/notification", notification::router())
            .nest("/planner", planner::router())
            .nest("/focus", focus::router())
            .nest("/notes", notes::router())
            .nest(
                "/admin",
                admin::router().nest("/notification", notification::admin_router()),
            )
            .nest("/portfolios", portfolio::router()),
    }
}

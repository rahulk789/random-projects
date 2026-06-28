use async_graphql::{Context, EmptyMutation, EmptySubscription, Object, Schema};
use async_graphql_axum::{GraphQLPlayground, GraphQLRequest, GraphQLResponse};
use axum::{Router, routing::get};
use std::net::SocketAddr;

/* -------------------- GraphQL Types -------------------- */

#[derive(Clone)]
struct User {
    id: i32,
    name: String,
}

struct QueryRoot;

#[Object]
impl QueryRoot {
    async fn hello(&self) -> &str {
        "hello graphql"
    }

    async fn user(&self, _ctx: &Context<'_>, id: i32) -> User {
        User {
            id,
            name: format!("user-{}", id),
        }
    }

    async fn users(&self) -> Vec<User> {
        vec![
            User {
                id: 1,
                name: "alice".into(),
            },
            User {
                id: 2,
                name: "bob".into(),
            },
        ]
    }
}

#[Object]
impl User {
    async fn id(&self) -> i32 {
        self.id
    }

    async fn name(&self) -> &str {
        &self.name
    }
}

/* -------------------- Axum Handlers -------------------- */

async fn graphql_handler(
    schema: axum::extract::Extension<Schema<QueryRoot, EmptyMutation, EmptySubscription>>,
    req: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(req.into_inner()).await.into()
}

async fn playground() -> axum::response::Html<String> {
    GraphQLPlayground::new("/graphql").into()
}

/* -------------------- Main -------------------- */

#[tokio::main]
async fn main() {
    let schema = Schema::build(QueryRoot, EmptyMutation, EmptySubscription).finish();

    let app = Router::new()
        .route("/", get(playground))
        .route("/graphql", get(graphql_handler).post(graphql_handler))
        .layer(axum::extract::Extension(schema));

    let addr = SocketAddr::from(([127, 0, 0, 1], 4000));
    println!("GraphQL playground: http://{}", addr);

    axum::Server::bind(&addr)
        .serve(app.into_make_service())
        .await
        .unwrap();
}

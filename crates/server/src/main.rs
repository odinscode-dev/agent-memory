use std::net::SocketAddr;
use std::path::PathBuf;

use agent_memory_server::embed::Embedder;
use agent_memory_server::store::{DEFAULT_VECTOR_MAX_DISTANCE, Store};
use agent_memory_server::window::IndexWindow;
use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(version, about = "agent-memory server")]
struct Args {
    /// PostgreSQL connection string.
    #[arg(long, env = "AGENT_MEMORY_DATABASE_URL", hide_env_values = true)]
    database_url: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the HTTP and MCP server.
    Serve {
        /// Address to listen on.
        #[arg(long, env = "AGENT_MEMORY_BIND", default_value = "127.0.0.1:7600")]
        bind: SocketAddr,
        /// Base URL of the Text Embeddings Inference service running BGE-M3.
        #[arg(
            long,
            env = "AGENT_MEMORY_EMBEDDINGS_URL",
            required_unless_present = "hashing_embeddings"
        )]
        embeddings_url: Option<String>,
        /// Use deterministic word-hash vectors instead of a model (development only).
        #[arg(long)]
        hashing_embeddings: bool,
        /// Host names accepted on the MCP endpoint, besides loopback.
        #[arg(long, env = "AGENT_MEMORY_ALLOWED_HOSTS", value_delimiter = ',')]
        allowed_hosts: Vec<String>,
        /// Daily window for embedding code graphs, `HH:MM-HH:MM` local time, or `always`.
        /// Outside it, uploaded graphs wait until the window opens or `graph index` is called.
        #[arg(long, env = "AGENT_MEMORY_INDEX_WINDOW", default_value = "00:00-08:00")]
        index_window: String,
        /// IANA time zone of the index window.
        #[arg(long, env = "AGENT_MEMORY_TIMEZONE", default_value = "Europe/Berlin")]
        timezone: String,
        /// Directory of the built web application, served for every path no route claims.
        #[arg(long, env = "AGENT_MEMORY_WEB_DIR")]
        web_dir: Option<PathBuf>,
        /// Cosine distance up to which a vector match counts as a search hit.
        #[arg(long, env = "AGENT_MEMORY_VECTOR_MAX_DISTANCE", default_value_t = DEFAULT_VECTOR_MAX_DISTANCE)]
        vector_max_distance: f64,
    },
    /// Manage API clients.
    #[command(subcommand)]
    Client(ClientCommand),
}

#[derive(Debug, Subcommand)]
enum ClientCommand {
    /// Register a client and print its token once.
    Add { name: String },
    /// List registered clients.
    List,
    /// Remove a client; its token stops working.
    Remove { name: String },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let args = Args::parse();
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&args.database_url)
        .await
        .context("cannot connect to the database")?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("cannot apply database migrations")?;

    match args.command {
        Command::Serve {
            bind,
            embeddings_url,
            hashing_embeddings,
            allowed_hosts,
            index_window,
            timezone,
            vector_max_distance,
            web_dir,
        } => {
            let window =
                IndexWindow::parse(&index_window, &timezone).context("invalid index window")?;
            let embedder = match (embeddings_url, hashing_embeddings) {
                (_, true) => {
                    tracing::warn!(
                        "using word-hash embeddings; semantic search is only approximate"
                    );
                    Embedder::hashing()
                }
                (Some(url), false) => Embedder::tei(url)?,
                (None, false) => bail!("no embeddings service configured"),
            };
            let store = Store::new(pool, embedder)
                .with_index_window(window)
                .with_vector_max_distance(vector_max_distance)?;
            tracing::info!(
                vector_max_distance,
                "vector matches count up to this cosine distance"
            );
            serve(store, bind, allowed_hosts, web_dir).await
        }
        Command::Client(command) => {
            manage_clients(Store::new(pool, Embedder::hashing()), command).await
        }
    }
}

async fn serve(
    store: Store,
    bind: SocketAddr,
    allowed_hosts: Vec<String>,
    web_dir: Option<PathBuf>,
) -> anyhow::Result<()> {
    store.spawn_scheduler();
    if let Some(dir) = &web_dir {
        if !dir.join("index.html").is_file() {
            bail!("no index.html in the web directory {}", dir.display());
        }
        tracing::info!(dir = %dir.display(), "serving the web interface");
    }
    let app = agent_memory_server::api::app(store, allowed_hosts, web_dir.as_deref());
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("cannot bind {bind}"))?;
    tracing::info!(address = %bind, "listening");

    let close_streams = app.close_streams;
    axum::serve(listener, app.router)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("shutting down");
            close_streams();
        })
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    let mut terminate =
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(signal) => signal,
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                let _ = ctrl_c.await;
                return;
            }
        };
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate.recv() => {}
    }
}

async fn manage_clients(store: Store, command: ClientCommand) -> anyhow::Result<()> {
    match command {
        ClientCommand::Add { name } => {
            let token = store.create_client(&name).await?;
            println!("{token}");
            eprintln!("Store this token now; it cannot be shown again.");
        }
        ClientCommand::List => {
            for client in store.list_clients().await? {
                let last = client.last_used_at.map_or_else(
                    || "never".to_owned(),
                    |t| t.format("%Y-%m-%d %H:%M UTC").to_string(),
                );
                println!(
                    "{}\tcreated {}\tlast used {}",
                    client.name,
                    client.created_at.format("%Y-%m-%d"),
                    last
                );
            }
        }
        ClientCommand::Remove { name } => {
            if !store.remove_client(&name).await? {
                bail!("no client named `{name}`");
            }
            println!("Removed {name}.");
        }
    }
    Ok(())
}

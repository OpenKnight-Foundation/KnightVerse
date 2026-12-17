use tracing_subscriber::EnvFilter;

fn main() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info"));

    // Initialise tracing once here; the API server uses `try_init()` so a
    // second global-subscriber registration does not panic.
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    api::server::main();
}

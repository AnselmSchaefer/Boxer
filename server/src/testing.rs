use laravel::Application;
use laravel::foundation::ApplicationBuilder;

/// A fresh application for tests: an empty in-memory database.
pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    crate::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([
        ("APP_ENV", "testing"),
        ("APP_DEBUG", "true"),
        ("BOXER_DB", ":memory:"),
        ("BOXER_SAMPLE", "0"),
        ("BOXER_READ_ONLY", "false"),
    ])
}

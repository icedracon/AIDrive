fn main() {
    // Without the `app` feature this crate is a library inside another app,
    // whose own tauri-build stages the resources (see README, Embedding).
    if std::env::var_os("CARGO_FEATURE_APP").is_some() {
        tauri_build::build()
    }
}

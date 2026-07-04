mod api;
mod events;
mod state;
mod tango_json;

use state::AppState;

#[tokio::main]
async fn main() {
    let app_state = AppState::new().await;
    let device_count = app_state.devices.read().await.len();
    println!(
        "tango-webview: discovered {device_count} device(s) via TANGO_HOST={}:{}",
        app_state.host, app_state.port
    );

    let app = api::router(app_state);
    let addr = std::env::var("TANGO_WEBVIEW_ADDR").unwrap_or_else(|_| "0.0.0.0:8089".to_string());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("bind {addr}: {e}"));
    println!("tango-webview listening on http://{addr}");
    axum::serve(listener, app).await.expect("serve");
}

use app_demo_core::App;
use edgezero_adapter_axum::dev_server::run_generated_app;

fn main() -> anyhow::Result<()> {
    run_generated_app::<App>()
}

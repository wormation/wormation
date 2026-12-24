fn main() -> anyhow::Result<()> {
    wormation_integrations::oracle_child();
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    wormation_worker::cli().await
}

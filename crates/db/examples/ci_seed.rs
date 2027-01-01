//! Prepare the disposable CI seed with exactly the schema used by sqlx::test.
//! Server bootstrap also activates protocols and first-admin setup.
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options: PgConnectOptions = std::env::var("DATABASE_URL")?.parse()?;
    let mut conn = PgConnection::connect_with(&options.database("wormation_ci_seed")).await?;
    wormation_db::MIGRATOR.run(&mut conn).await?;
    conn.close().await?;
    Ok(())
}

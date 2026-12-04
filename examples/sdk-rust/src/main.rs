use opx_connect_sdk::OpxConnect;
use std::io::{self, Write};
use uuid::Uuid;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let opx = OpxConnect::discover().await?;
    let servers = opx.servers().await?;
    for server in &servers {
        println!("{}  {}", server.id, server.name);
    }
    if std::env::args().any(|argument| argument == "--list-only") { return Ok(()); }
    print!("Select a registered server UUID: ");
    io::stdout().flush()?;
    let mut server_id = String::new();
    io::stdin().read_line(&mut server_id)?;
    let server = opx.server(Uuid::parse_str(server_id.trim())?);
    let home = server.files().list(".").await?;
    for entry in home.entries {
        println!("{}\t{}", entry.entry_type, entry.name);
    }
    Ok(())
}

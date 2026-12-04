use opx_connect_sdk::OpxConnect;
use serde_json::json;
use std::{error::Error, io::{self, Write}, path::PathBuf};
use uuid::Uuid;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let opx = OpxConnect::discover().await?;
    let info = opx.system().info().await?;
    println!("OPX Connect {}", info.version);

    let servers = opx.servers().await?;
    for server in &servers {
        println!("{}  {}", server.id, server.name);
    }
    let server_id = prompt("Select a registered server UUID: ")?.parse::<Uuid>()?;
    if !servers.iter().any(|server| server.id == server_id) {
        return Err("That UUID is not in the registered server list".into());
    }
    let approved_root = prompt("Enter the remote OPX storage root approved by the user: ")?;

    let storage = opx
        .storage()
        .open("com.opx.business", server_id, Some(&approved_root))
        .await?;
    let reopened = opx
        .storage()
        .open("com.opx.business", server_id, None)
        .await?;
    assert_eq!(storage.binding().remote_root, reopened.binding().remote_root);

    if std::env::args().any(|arg| arg == "--initialize-storage") {
        for directory in ["Documents", "Data", "Attachments", "Backups"] {
            storage.mkdir(directory).await?;
        }
    }

    let local_document = PathBuf::from(prompt("Local document to upload: ")?);
    let document_path = format!("Documents/document-{}", Uuid::new_v4());
    storage.upload(&local_document, &document_path).await?;
    let downloaded = PathBuf::from(prompt("Local destination for the download: ")?);
    reopened.download(&document_path, &downloaded).await?;

    let record_path = format!("Data/onboarding-{}.json", Uuid::new_v4());
    storage
        .create_json(&record_path, &json!({"schemaVersion": 1, "ready": true}))
        .await?;
    let record: serde_json::Value = reopened.read_json(&record_path).await?;
    println!("Created and read application data: {record}");
    Ok(())
}

fn prompt(label: &str) -> io::Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_owned())
}

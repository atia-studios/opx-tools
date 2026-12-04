use opx_connect_sdk::{OpxConnect, TransferOptions};
use std::{env, path::PathBuf, process::Command};
use uuid::Uuid;

fn required(name: &str) -> String {
    env::var(name)
        .unwrap_or_else(|_| panic!("Set {name} to run this opt-in OpenSSH acceptance test."))
}

fn sha256(path: &std::path::Path) -> String {
    let output = Command::new("shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .expect("shasum must be installed for the acceptance test");
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

#[test]
fn managed_storage_sdk_uses_registered_openssh_server_and_preserves_legacy_binding() {
    if env::var_os("OPX_ACCEPTANCE_CLIENT").is_none() {
        eprintln!("Skipping live managed-storage acceptance; OPX_ACCEPTANCE_CLIENT is not set.");
        return;
    }
    let binary = PathBuf::from(required("OPX_ACCEPTANCE_CLIENT"));
    let server_id = Uuid::parse_str(&required("OPX_ACCEPTANCE_SERVER_ID")).unwrap();
    let local_source = PathBuf::from(required("OPX_ACCEPTANCE_SOURCE"));
    let app_id = env::var("OPX_ACCEPTANCE_APP_ID").unwrap_or_else(|_| "com.opx.acceptance".into());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();

    runtime.block_on(async {
        let opx = OpxConnect::from_path(binary).await.unwrap();
        let servers = opx.servers().await.unwrap();
        assert!(servers.iter().any(|server| server.id == server_id));

        let capabilities = opx.storage().managed_capabilities(server_id).await.unwrap();
        assert!(capabilities.available);
        assert_eq!(capabilities.protocol_version, 1);
        assert!(capabilities.storage_classes.iter().any(|class| class == "default"));

        let storage = opx
            .storage()
            .open_managed(&app_id, server_id, Some("default"))
            .await
            .unwrap();
        assert!(!storage.namespace_id().is_empty());
        let name = format!("sdk-rust/{}.bin", Uuid::new_v4());
        let upload = storage
            .upload(&local_source, &name, TransferOptions::default())
            .await
            .unwrap();
        assert_eq!(upload.state, "completed");
        assert_eq!(upload.sha256, sha256(&local_source));

        let stat = storage.stat(&name).await.unwrap();
        assert_eq!(stat.id, upload.object_id);
        assert_eq!(stat.sha256, upload.sha256);
        let page = storage.list(None, Some(100)).await.unwrap();
        assert!(page.objects.iter().any(|object| object.id == upload.object_id));

        let downloaded = env::temp_dir().join(format!("opx-rust-sdk-{}.bin", Uuid::new_v4()));
        storage
            .download(&name, &downloaded, TransferOptions::default())
            .await
            .unwrap();
        assert_eq!(sha256(&downloaded), upload.sha256);

        let denied = match opx
            .storage()
            .open_managed("com.opx.acceptance-denied", server_id, Some("default"))
            .await
        {
            Ok(_) => panic!("ungranted application namespace unexpectedly opened"),
            Err(error) => error,
        };
        assert_eq!(denied.code, "OPX_STORAGE_AUTHORIZATION_DENIED");

        let legacy = opx
            .storage()
            .open("com.opx.legacy.acceptance", server_id, Some("/home/opx-test"))
            .await
            .unwrap();
        let reopened = opx
            .storage()
            .open("com.opx.legacy.acceptance", server_id, None)
            .await
            .unwrap();
        assert_eq!(legacy.binding().remote_root, reopened.binding().remote_root);
        reopened.list(".").await.unwrap();

        storage.delete(&name).await.unwrap();
        let missing = storage.stat(&name).await.unwrap_err();
        assert_eq!(missing.code, "OPX_STORAGE_OBJECT_NOT_FOUND");

        if let Ok(missing_id) = env::var("OPX_ACCEPTANCE_NO_MANAGED_SERVER_ID") {
            let missing_id = Uuid::parse_str(&missing_id).unwrap();
            let capabilities_error = opx
                .storage()
                .managed_capabilities(missing_id)
                .await
                .unwrap_err();
            assert_eq!(capabilities_error.code, "OPX_MANAGED_STORAGE_UNSUPPORTED");
            let unsupported = match opx
                .storage()
                .open_managed(&app_id, missing_id, Some("default"))
                .await
            {
                Ok(_) => panic!("server without the service unexpectedly opened managed storage"),
                Err(error) => error,
            };
            assert_eq!(unsupported.code, "OPX_MANAGED_STORAGE_UNSUPPORTED");
        }
        std::fs::remove_file(downloaded).unwrap();
        eprintln!("Rust managed-storage SDK acceptance: capabilities/open/upload/list/stat/download/delete/auth/legacy binding passed");
    });
}

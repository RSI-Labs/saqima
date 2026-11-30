use std::time::Duration;

use saqima_client::{wait_for_action_artifact, ClientError, GlobalManager, HttpGlobalManager};
use saqima_common::{hash_bytes, ActionRequirements, ContentHash, WorkerResources};
use saqima_server::{router, AppState, ServerConfig};

async fn start_server() -> (String, tokio::task::JoinHandle<()>, tempfile::TempDir) {
    start_server_with_token(None).await
}

async fn start_server_with_token(
    token: Option<&str>,
) -> (String, tokio::task::JoinHandle<()>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let config = ServerConfig {
        bind: "127.0.0.1:0".to_string(),
        db_path: directory.path().join("manager.db"),
        cas_root: directory.path().join("cas"),
        worker_token: token.map(str::to_string),
        ..ServerConfig::default()
    };
    let state = AppState::new(config).unwrap();
    let app = router(state);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let task = tokio::spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), task, directory)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_and_worker_complete_an_action_over_http() {
    let (url, server, _directory) = start_server().await;
    let result = tokio::task::spawn_blocking(move || {
        let manager = HttpGlobalManager::new(&url);
        let worker = manager
            .register_worker_with_resources(
                "remote",
                "http://worker",
                &["arm64".to_string()],
                &WorkerResources::new(8, 8192, true),
            )
            .expect("register worker");
        assert!(worker.lease_expires_at.is_some());
        let requirements = ActionRequirements::default()
            .with_capability("arm64")
            .with_cpus(4)
            .with_memory_mb(4096)
            .with_sandbox(true);
        manager
            .queue_action_with_requirements(
                "remote-action",
                Some(r#"{"module":"demo"}"#),
                &requirements,
            )
            .expect("queue");

        let claimed = manager
            .claim_action(&worker.worker_id)
            .expect("claim")
            .expect("claimed action");
        assert_eq!(claimed.state, "running");
        assert_eq!(claimed.attempts, 1);
        assert_eq!(claimed.payload.as_deref(), Some(r#"{"module":"demo"}"#));
        assert_eq!(claimed.requirements, requirements);

        let renewed = manager
            .heartbeat_action(&claimed.action_key, &worker.worker_id)
            .expect("heartbeat");
        assert_eq!(renewed.state, "running");

        let bytes = b"remote-binary";
        let hash = ContentHash::new(hash_bytes(bytes));
        manager
            .put_artifact_with_key(&hash, bytes, "binary", 0, Some("remote-action"))
            .expect("publish");
        let completed = manager
            .complete_action(
                "remote-action",
                &worker.worker_id,
                true,
                Some(&hash.to_hex()),
                Some("binary"),
                None,
            )
            .expect("complete");
        assert_eq!(completed.state, "done");

        let metadata =
            wait_for_action_artifact(&manager, "remote-action", "binary", Duration::from_secs(2))
                .expect("artifact");
        assert_eq!(metadata.content_hash, hash.to_hex());
        assert_eq!(manager.get_artifact(&hash).unwrap(), bytes);
    })
    .await;
    server.abort();
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completion_without_an_artifact_is_rejected_over_http() {
    let (url, server, _directory) = start_server().await;
    let result = tokio::task::spawn_blocking(move || {
        let manager = HttpGlobalManager::new(&url);
        let worker = manager
            .register_worker("remote", "http://worker", &[])
            .expect("register worker");
        manager
            .queue_action("remote-negative", None)
            .expect("queue");
        let claimed = manager
            .claim_action(&worker.worker_id)
            .expect("claim")
            .expect("claimed");
        assert_eq!(claimed.state, "running");

        let error = manager
            .complete_action(
                "remote-negative",
                &worker.worker_id,
                true,
                Some(&"00".repeat(32)),
                Some("binary"),
                None,
            )
            .expect_err("complete must fail without an artifact");
        match error {
            ClientError::Status { status, .. } => assert_eq!(status, 409),
            other => panic!("unexpected error: {other}"),
        }
        let action = manager
            .get_action("remote-negative")
            .expect("get action")
            .expect("action");
        assert_eq!(action.state, "running");

        // A worker-reported failure is allowed without an artifact.
        let failed = manager
            .complete_action(
                "remote-negative",
                &worker.worker_id,
                false,
                None,
                None,
                Some("compile error"),
            )
            .expect("fail action");
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.error.as_deref(), Some("compile error"));
    })
    .await;
    server.abort();
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn underpowered_worker_receives_a_blocked_report_over_http() {
    let (url, server, _directory) = start_server().await;
    let result = tokio::task::spawn_blocking(move || {
        let manager = HttpGlobalManager::new(&url);
        let worker = manager
            .register_worker_with_resources(
                "remote",
                "http://small",
                &["x86_64".to_string()],
                &WorkerResources::new(2, 2048, false),
            )
            .expect("register worker");
        manager
            .queue_action_with_requirements(
                "sandboxed",
                None,
                &ActionRequirements::default()
                    .with_capability("arm64")
                    .with_cpus(4)
                    .with_memory_mb(4096)
                    .with_sandbox(true),
            )
            .expect("queue");
        let report = manager
            .claim_action_report(&worker.worker_id)
            .expect("claim report");
        assert!(report.action.is_none());
        assert_eq!(report.blocked.len(), 1);
        assert!(report.blocked[0].reason.contains("arm64"));
        let action = manager
            .get_action("sandboxed")
            .expect("get action")
            .expect("action");
        assert_eq!(action.state, "queued");
    })
    .await;
    server.abort();
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_control_plane_rejects_anonymous_and_accepts_token_over_http() {
    let (url, server, _directory) = start_server_with_token(Some("secret")).await;
    let result = tokio::task::spawn_blocking(move || {
        let anonymous = HttpGlobalManager::new(&url);
        assert!(anonymous
            .register_worker("remote", "http://anonymous", &[])
            .is_err());

        let manager = HttpGlobalManager::with_token(&url, "secret");
        let worker = manager
            .register_worker_with_resources(
                "remote",
                "http://worker",
                &["arm64".to_string()],
                &WorkerResources::new(2, 2048, false),
            )
            .expect("authenticated registration");
        let report = manager
            .claim_action_report(&worker.worker_id)
            .expect("authenticated claim report");
        assert!(report.action.is_none());
    })
    .await;
    server.abort();
    result.unwrap();
}

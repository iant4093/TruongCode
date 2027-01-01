//! Recovery is exclusive to a fresh preview action. No request made
//! by the agent gets to restart a crashed language server.
use super::*;
use opencode_integrations::lsp::{NavigationAction, NavigationQuery};

const ORIGINAL: &str = "fn main() {}\n";

fn preview_config(root: &Path) -> LspConfig {
    let mut config = base_config(root);
    config.navigation_enabled = true;
    config
}

fn ready(method: &'static str) -> FakeServer {
    fake_server(move |mut io| async move {
        accept_initialize_with(
            &mut io,
            json!({"textDocumentSync":1,"documentSymbolProvider":true,"definitionProvider":true}),
            0,
        )
        .await;
        let open = io.expect_recv("new connection needs a fresh didOpen").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        assert_eq!(open["params"]["textDocument"]["text"], ORIGINAL);
        for name in [method, "textDocument/documentSymbol"] {
            let req = io.expect_recv("reviewed lookup").await;
            assert_eq!(req["method"], name);
            io.send(&json!({"jsonrpc":"2.0","id":req["id"],"result":[]}))
                .await;
        }
        serve_until_shutdown(&mut io).await;
    })
}

#[tokio::test]
async fn manual_preview_can_recover_a_failed_start_without_rearming_automatic_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("main.rs");
    std::fs::write(&path, ORIGINAL).unwrap();
    let working = ready("textDocument/documentSymbol");
    let next = working.transport.clone();
    let attempts = AtomicUsize::new(0);
    let transport = ScriptedTransport::new(move |lang, config| {
        if attempts.fetch_add(1, Ordering::SeqCst) < 2 {
            Err(io::Error::other("temporary startup failure"))
        } else {
            next.connect(lang, config)
        }
    });
    let manager = LspManager::with_transport(preview_config(dir.path()), transport.clone());
    let query = || NavigationQuery::new(NavigationAction::DocumentSymbol, None, None).unwrap();
    for n in 1..=2 {
        assert_eq!(
            manager.preview_symbols(&path, ORIGINAL).await,
            Err(NavigationError::Unavailable)
        );
        assert!(manager.diagnostics(&path).await.is_empty());
        assert_eq!(
            manager.document_symbols(&path).await,
            Err(NavigationError::Unavailable)
        );
        assert!(matches!(
            manager.navigate(&path, query()).await,
            Err(NavigationError::Unavailable)
        ));
        assert_eq!(
            manager.preview_symbols(&path, "stale").await,
            Err(NavigationError::Changed)
        );
        assert_eq!(transport.call_count(), n);
    }
    assert!(manager
        .preview_symbols(&path, ORIGINAL)
        .await
        .unwrap()
        .symbols
        .is_empty());
    assert!(manager
        .document_symbols(&path)
        .await
        .unwrap()
        .symbols
        .is_empty());
    assert_eq!(transport.call_count(), 3);
    manager.shutdown().await;
    assert_eq!(
        manager.preview_symbols(&path, ORIGINAL).await,
        Err(NavigationError::Unavailable)
    );
    assert_eq!(transport.call_count(), 3);
    assert_eq!(working.transport.call_count(), 1);
}

#[tokio::test]
async fn manual_definition_after_server_exit_opens_only_the_current_approved_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("main.rs");
    std::fs::write(&path, ORIGINAL).unwrap();
    let crashed = fake_server(|mut io| async move {
        accept_initialize_with(
            &mut io,
            json!({"textDocumentSync":1,"documentSymbolProvider":true}),
            0,
        )
        .await;
        assert_eq!(
            io.expect_recv("open").await["method"],
            "textDocument/didOpen"
        );
        assert_eq!(
            io.expect_recv("symbols").await["method"],
            "textDocument/documentSymbol"
        );
        // Drop the connection before replying.
    });
    let recovered = ready("textDocument/definition");
    let first = crashed.transport.clone();
    let second = recovered.transport.clone();
    let transport = ScriptedTransport::new(move |language, config| {
        if first.call_count() == 0 {
            first.connect(language, config)
        } else {
            second.connect(language, config)
        }
    });
    let manager = LspManager::with_transport(preview_config(dir.path()), transport.clone());
    assert_eq!(
        manager.preview_symbols(&path, ORIGINAL).await,
        Err(NavigationError::Unavailable)
    );
    assert!(manager.diagnostics(&path).await.is_empty());
    assert_eq!(transport.call_count(), 1);
    std::fs::write(&path, "fn changed() {}\n").unwrap();
    assert!(matches!(
        manager.preview_definition(&path, ORIGINAL, 1, 5).await,
        Err(NavigationError::Changed)
    ));
    assert_eq!(transport.call_count(), 1);
    std::fs::write(&path, ORIGINAL).unwrap();
    assert!(manager
        .preview_definition(&path, ORIGINAL, 1, 5)
        .await
        .is_ok());
    assert!(manager
        .preview_symbols(&path, ORIGINAL)
        .await
        .unwrap()
        .symbols
        .is_empty());
    assert_eq!(transport.call_count(), 2);
    manager.shutdown().await;
    assert_eq!(crashed.transport.call_count(), 1);
    assert_eq!(recovered.transport.call_count(), 1);
}

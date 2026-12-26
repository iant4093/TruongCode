use super::*;

struct Queue {
    entered: AtomicUsize,
    resumed: AtomicUsize,
    before_control: AtomicUsize,
    signal: tokio::sync::Semaphore,
    cancel: bool,
}

struct Probe(&'static str, Arc<Queue>);

#[async_trait]
impl Tool for Probe {
    fn name(&self) -> &str {
        self.0
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(), "batch limits probe", json!({"type":"object"}))
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        match self.0 {
            "read" | "read_mcp_resource" => Some(PermissionAction::Read),
            "server_work" => Some(PermissionAction::Mcp),
            _ => None,
        }
    }
    fn is_read_only(&self) -> bool {
        self.0 != "server_work"
    }
    async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let q = &self.1;
        if self.0 == "control_probe" || ctx.call_id == "free-reader" {
            let entered = q.entered.load(Ordering::SeqCst);
            q.before_control.store(entered, Ordering::SeqCst);
            if q.cancel {
                return Err(ToolError::Cancelled);
            }
            q.signal.add_permits(64);
        } else {
            q.entered.fetch_add(1, Ordering::SeqCst);
            q.signal.acquire().await.unwrap().forget();
            q.resumed.fetch_add(1, Ordering::SeqCst);
        }
        Ok(ToolOutput::text(ctx.call_id.clone()))
    }
}

async fn run_batch(cancel: bool) {
    let q = Arc::new(Queue {
        entered: AtomicUsize::new(0),
        resumed: AtomicUsize::new(0),
        before_control: AtomicUsize::new(0),
        signal: tokio::sync::Semaphore::new(0),
        cancel,
    });
    let readers = ["read", "read_mcp_resource", "webfetch", "websearch"];
    let mut stream = Vec::new();
    let ids: Vec<_> = (0..48).map(|i| format!("read_{i}")).collect();
    for (i, id) in ids.iter().enumerate() {
        stream.extend([
            call_start(id, readers[i % readers.len()]),
            call_args(id, "{}"),
        ]);
    }
    stream.extend([
        call_start("last", "control_probe"),
        call_args("last", "{}"),
        done(),
    ]);
    let tools = readers
        .into_iter()
        .chain(["control_probe"])
        .map(|name| Arc::new(Probe(name, q.clone())) as Arc<dyn Tool>)
        .collect();
    let mut h = harness(
        Options::new(vec![
            Script::ok(stream),
            Script::ok(vec![text("finished"), done()]),
        ])
        .with_tools(tools),
    );
    let result = tokio::time::timeout(Duration::from_secs(5), h.run("batch"))
        .await
        .unwrap()
        .unwrap();
    let started = q.before_control.load(Ordering::SeqCst);
    assert!(
        (2..=8).contains(&started),
        "readers already active when the control ran: {started}"
    );
    let receipts = tool_completed(h.events());
    assert_eq!(receipts.len(), ids.len() + 1);
    for (row, id) in receipts
        .iter()
        .zip(ids.iter().map(String::as_str).chain(["last"]))
    {
        assert_eq!(row.call_id, id);
        assert_eq!(row.cancelled, cancel);
        if !cancel {
            assert_eq!(row.output, id);
        }
    }
    assert_tool_calls_paired(&h.messages());
    if cancel {
        assert_eq!(q.entered.load(Ordering::SeqCst), started);
        assert_eq!(q.resumed.load(Ordering::SeqCst), 0);
        assert_eq!(result.reason, TurnStopReason::Cancelled);
        assert_eq!(h.requests().len(), 1);
    } else {
        assert_eq!(q.resumed.load(Ordering::SeqCst), ids.len());
        assert_eq!(result.final_text.as_deref(), Some("finished"));
        assert_eq!(h.requests().len(), 2);
    }
}

#[tokio::test]
async fn bounded_readers_preserve_independent_tools_and_ordered_receipts() {
    run_batch(false).await;
}

#[tokio::test]
async fn cancellation_in_the_last_control_never_launches_waiting_readers() {
    run_batch(true).await;
}

#[tokio::test]
async fn callers_waiting_for_the_mcp_mutation_lock_cannot_occupy_every_reader_slot() {
    let q = Arc::new(Queue {
        entered: AtomicUsize::new(0),
        resumed: AtomicUsize::new(0),
        before_control: AtomicUsize::new(0),
        signal: tokio::sync::Semaphore::new(0),
        cancel: false,
    });
    let mut stream = Vec::new();
    for i in 0..16 {
        let id = format!("tool-{i}");
        stream.extend([call_start(&id, "server_work"), call_args(&id, "{}")]);
    }
    stream.extend([
        call_start("free-reader", "read"),
        call_args("free-reader", "{}"),
        done(),
    ]);
    let mut h = harness(
        Options::new(vec![
            Script::ok(stream),
            Script::ok(vec![text("finished"), done()]),
        ])
        .with_tools(vec![
            Arc::new(Probe("server_work", q.clone())),
            Arc::new(Probe("read", q.clone())),
        ]),
    );
    let result = tokio::time::timeout(Duration::from_secs(5), h.run("batch"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.final_text.as_deref(), Some("finished"));
    assert_eq!(q.before_control.load(Ordering::SeqCst), 1);
    assert_eq!(q.resumed.load(Ordering::SeqCst), 16);
    assert_tool_calls_paired(&h.messages());
}

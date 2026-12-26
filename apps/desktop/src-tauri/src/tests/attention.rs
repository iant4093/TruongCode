use super::*;

#[test]
fn attention_ipc_accepts_only_the_local_main_and_bounded_counts() {
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let main = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&shell, "aux", Default::default())
        .build()
        .unwrap();
    let name = "set_taskbar_attention";
    assert!(invoke_ipc(&other, name, json!({"count":1})).is_err());
    for bad in [
        json!({}),
        json!({"count":"1"}),
        json!({"count":-1}),
        json!({"count":1.2}),
        json!({"count":100}),
        json!({"count":65535}),
    ] {
        assert!(invoke_ipc(&main, name, bad).is_err());
    }
    for count in [0, 1, 99, 0] {
        assert_eq!(
            invoke_ipc(&main, name, json!({"count":count})).unwrap(),
            Value::Null
        );
    }
}

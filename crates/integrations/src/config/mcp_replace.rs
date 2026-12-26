use toml_edit::{DocumentMut, Item};

/// Replace an existing global MCP table wholesale, retaining its original
/// position and inline or dotted representation. The caller checks account
/// and policy ownership and validates the result with the settings loader.
/// Never return parser diagnostics containing the original settings.
pub fn replace_mcp_registration(
    source: &str,
    name: &str,
    replacement: &toml::Table,
) -> Option<String> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut document = body.parse::<DocumentMut>().ok()?;
    let server = document
        .get_mut("mcp")?
        .get_mut("servers")?
        .get_mut(name)?
        .as_table_like_mut()?;
    // Convert nested fields (headers, environment and timeouts) to values
    // before inserting them so these also work inside an inline table.
    let next = toml::to_string(replacement)
        .ok()?
        .parse::<DocumentMut>()
        .ok()?
        .into_table()
        .into_inline_table();
    // A dotted registration has no header. Its leading comments belong to
    // the first leaf, which is about to be removed with the old settings.
    let mut leading = if server.is_dotted() {
        server
            .get_values()
            .first()?
            .0
            .last()?
            .leaf_decor()
            .prefix()
            .cloned()
    } else {
        None
    };
    server.clear();
    for (key, value) in next {
        server.insert(&key, Item::Value(value));
        if let Some(prefix) = leading.take() {
            server.key_mut(&key)?.leaf_decor_mut().set_prefix(prefix);
        }
    }

    let mut rendered = document.to_string();
    if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
        rendered = rendered.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if body.len() != source.len() {
        rendered.insert(0, '\u{feff}');
    }
    let mut expected = toml::from_str::<toml::Table>(body).ok()?;
    *expected.get_mut("mcp")?.get_mut("servers")?.get_mut(name)? =
        toml::Value::Table(replacement.clone());
    (toml::from_str::<toml::Table>(&rendered).ok()? == expected).then_some(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_keeps_neighbor_comments_and_dotted_or_inline_servers() {
        let fresh = toml::from_str::<toml::Table>(
            "transport = 'stdio'\ncommand='new'\nargs=['raw string']\n[env]\nTEST = 'fresh'\n",
        )
        .unwrap();
        for rows in [
            "[mcp.servers.'local']\nurl='previous'\n[mcp.servers.local.headers]\nVALUE='previous'\n[mcp.servers.other]\ncommand='neighbor'",
            "[mcp.servers]\nlocal={ url='previous' }\nother={command='neighbor'}",
            "mcp = {servers = { local={url='previous'}, other={command='neighbor'} }}",
            "mcp.servers.local.url='previous'\nmcp.servers.other.command='neighbor'",
        ] {
            let source = format!("# keep\n{rows} # nearby\n# trailing\n").replace('\n', "\r\n");
            let updated = replace_mcp_registration(&source, "local", &fresh).unwrap();
            assert!(updated.starts_with("# keep\r\n"), "{updated:?}");
            assert!(updated.ends_with(" # nearby\r\n# trailing\r\n"));
            assert!(updated.contains("'neighbor'") && updated.contains("fresh"));
            assert!(!updated.contains("previous"));
            assert!(replace_mcp_registration(&source, "LOCAL", &fresh).is_none());
        }
    }
}

use super::*;

impl SqliteRepository {
    /// Recover only changes belonging to an adjacent call/result pair in
    /// this exact displayed window. A partial replay cannot reveal older
    /// edits. Apply current path and secret checks before displaying a body.
    pub fn saved_tool_changes(
        &self,
        expected: &SessionRecord,
        visible: &[Message],
        identity: (u64, u64),
    ) -> Result<Vec<SavedToolChange>, StorageError> {
        if visible.len() < 2
            || expected.parent_id.is_some()
            || visible.iter().any(|m| m.session_id != expected.id)
        {
            return Ok(Vec::new());
        }
        let mut index = HashMap::new();
        for pair in visible.windows(2) {
            if pair[0].role == Role::Assistant
                && pair[1].role == Role::Tool
                && index.insert(pair[0].id, (&pair[0], &pair[1])).is_some()
            {
                return Ok(Vec::new());
            }
        }
        if index.is_empty() {
            return Ok(Vec::new());
        }
        self.read_changes(expected, identity, |message, result, id| {
            let &(a, r) = index.get(&message)?;
            if r.id != result {
                return None;
            }
            Pair::match_parts(a, r, id)?.key().ok()
        })
    }

    /// Materialize previews only at explicit review time. Keys are checked
    /// against today's rows, ownership, retention window and paired proof.
    pub fn saved_changes_for_keys<'a>(
        &self,
        expected: &SessionRecord,
        keys: impl IntoIterator<Item = &'a SavedChangeKey>,
        identity: (u64, u64),
    ) -> Result<Vec<SavedToolChange>, StorageError> {
        let mut index = HashMap::new();
        for key in keys {
            if expected.parent_id.is_some()
                || key.session != expected.id
                || index.len() >= MAX_CHANGES
                || index
                    .insert((key.message, key.call.as_str()), key)
                    .is_some()
            {
                return Ok(Vec::new());
            }
        }
        if index.is_empty() {
            return Ok(Vec::new());
        }
        self.read_changes(expected, identity, |message, result, id| {
            let key = *index.get(&(message, id))?;
            (key.result == result).then(|| key.clone())
        })
    }

    fn read_changes(
        &self,
        expected: &SessionRecord,
        identity: (u64, u64),
        lookup: impl Fn(Uuid, Uuid, &str) -> Option<SavedChangeKey>,
    ) -> Result<Vec<SavedToolChange>, StorageError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        if select_session(&tx, expected.id)?.as_ref() != Some(expected)
            || !active(&tx, expected.id)?
            || !tx.table_exists(None, "tool_changes")?
        {
            return Ok(Vec::new());
        }
        let mut query = tx.prepare_cached(
            "SELECT a.id,r.id,c.call_id,c.body,c.proof
               FROM tool_changes c
               JOIN message_parts p ON p.id=c.call_part JOIN message_parts q ON q.id=c.result_part
               JOIN messages a ON a.id=p.message_id JOIN messages r ON r.id=q.message_id
              WHERE c.owner=?1 AND c.created_at>?2 AND c.created_at<=?3
                AND a.session_id=?1 AND r.session_id=?1 AND a.role='assistant' AND r.role='tool'
                AND p.kind='tool_call' AND q.kind='tool_result'
                AND c.bytes BETWEEN 1 AND 1048576 AND octet_length(c.body)=c.bytes
                AND octet_length(c.call_id)<=256 AND octet_length(c.proof)=32
                AND r.seq=(SELECT min(seq) FROM messages WHERE session_id=?1 AND seq>a.seq)
              ORDER BY c.created_at DESC,c.call_part LIMIT ?4",
        )?;
        let now = now_millis();
        let mut rows = query.query(params![
            expected.id.to_string(),
            now - TTL,
            now,
            MAX_CHANGES as i64
        ])?;
        let mut changes = Vec::new();
        let mut budget = MAX_PER_SESSION as usize;
        let mut seen = HashSet::new();
        while let Some(row) = rows.next()? {
            let message_id = super::super::parse_uuid("messages.id", &row.get::<_, String>(0)?)?;
            let result_id = super::super::parse_uuid("messages.id", &row.get::<_, String>(1)?)?;
            let id: String = row.get(2)?;
            let Some(pair) = lookup(message_id, result_id, &id) else {
                continue;
            };
            let diff: String = row.get(3)?;
            let Some(left) = budget.checked_sub(diff.len()) else {
                break;
            };
            budget = left;
            let proof: Vec<u8> = row.get(4)?;
            if pair.proof(expected, &diff, identity)?.as_bytes().as_slice() != proof
                || !seen.insert((message_id, id.clone()))
            {
                continue;
            }
            let Some(names) = paths::parse(&diff) else {
                continue;
            };
            changes.push(SavedToolChange {
                message_id,
                result_id,
                call_id: id,
                name: pair.name,
                paths: names.into_iter().map(str::to_owned).collect(),
                diff,
            });
        }
        Ok(changes)
    }
}
